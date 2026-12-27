//! Regression tests for atomic single-step Undo across Table/Kanban row ops, Kanban lane `…`
//! menu, single-date-column Calendar resize guard, readonly Link cell opening, per-row edit
//! hover suppression, and modal/popover isolation.

use std::collections::BTreeMap;

use blocksuite_editor::{
    database::{
        ActiveCellEditor, ActiveToolbarPanel, DatabaseAuthoringHitKind, DatabaseAuthoringKey,
        handle_authoring_key, resize_calendar_event_day,
    },
    overlays::OverlayEvent,
};
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use serde_json::json;
use ui::{CursorStyle, point, px};
use y_octo::{TypePath, TypeTarget};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, room_client::DocState};

use super::{
    hover::table_row_ops_rects, tests_dnd_motion::mouse_move,
    tests_inline_and_popovers::open_authoring_window,
};

pub(super) fn build_regression_doc() -> (DocState, String) {
    let mut doc = DocState::new("db-hover-reg", 91).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Regression", 1_773_000_000_000)
        .unwrap();
    let db_id = "db-reg".to_string();
    {
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Regression".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "p-note",
            BlockSpec::Note { xywh: None },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        let cells = BTreeMap::from([
            (
                "r1".into(),
                BTreeMap::from([
                    ("c-status".into(), DatabaseCellSpec::Text("opt-todo".into())),
                    (
                        "c-link".into(),
                        DatabaseCellSpec::Text("https://affine.pro".into()),
                    ),
                    ("c-due".into(), DatabaseCellSpec::Integer(1_773_014_400_000)),
                ]),
            ),
            (
                "r2".into(),
                BTreeMap::from([
                    ("c-status".into(), DatabaseCellSpec::Text("opt-done".into())),
                    ("c-due".into(), DatabaseCellSpec::Integer(1_773_100_800_000)),
                ]),
            ),
        ]);
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Regression DB".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Task".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)"},
                                {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-link".into(),
                        column_type: "link".into(),
                        name: "Link".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-due".into(),
                        column_type: "date".into(),
                        name: "Due".into(),
                        data: json!({}),
                    },
                ],
                views: vec![
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({
                            "columns": [
                                {"id": "title", "width": 200},
                                {"id": "c-status", "width": 120},
                                {"id": "c-link", "width": 180},
                                {"id": "c-due", "width": 140}
                            ]
                        }),
                    },
                    DatabaseViewSpec {
                        id: "v-kanban".into(),
                        name: "Kanban".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": {
                                "type": "groupBy",
                                "columnId": "c-status",
                                "name": "select"
                            }
                        }),
                    },
                    DatabaseViewSpec {
                        id: "v-cal-single".into(),
                        name: "Single Date Cal".into(),
                        mode: "calendar".into(),
                        raw: json!({
                            "date": {
                                "startColumnId": "c-due"
                            }
                        }),
                    },
                ],
                cells,
            }),
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
        for (idx, (id, txt)) in [("r1", "Alpha"), ("r2", "Beta")].into_iter().enumerate() {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: txt.into(),
                },
                Some(&db_id),
                None,
                4 + idx as u64,
            )
            .unwrap();
        }
        let _ = page.stop_capturing();
    }
    (doc, db_id)
}

#[test]
fn database_atomic_undo_lane_menu_single_date_calendar_readonly_link_and_modal_isolation() {
    let (doc, db_id) = build_regression_doc();
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        900,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        doc,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let snapshot = || {
        app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        })
    };
    let row_ids = || -> Vec<String> {
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .database_snapshot_data(&db_id)
                .unwrap()
                .rows
                .iter()
                .map(|r| r.row_id.clone())
                .collect()
        })
    };
    let undo_once = || {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let page_id = v.page_id.clone().unwrap();
                let page = v.state.workspace.page_mut(&page_id).unwrap();
                assert!(page.undo().unwrap().is_some(), "expected 1 undo step");
                v.refresh_document();
                cx.notify();
            })
            .unwrap()
        });
        tick();
    };
    let to_screen = |lx: f32, ly: f32, scrolls_x: bool| -> (f32, f32) {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let r = v
                    .database_local_rect_to_screen(
                        &db_id,
                        blocksuite_editor::block_flow::FlowRect::new(lx, ly, 1.0, 1.0),
                        scrolls_x,
                        w,
                    )
                    .expect("screen rect");
                (r.x, r.y)
            })
            .unwrap()
        })
    };
    tick();

    // 1. Table row menu: Insert Before, Insert After, Delete each undo in 1 step,
    //    and Delete cleans prop:cells[r1].
    let open_r1_menu = || {
        let menu_r = app.update(|cx| {
            let title = win
                .read(cx)
                .unwrap()
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::EditCell {
                            row_id,
                            col_type,
                            ..
                        } if row_id == "r1" && col_type == "title"
                    )
                })
                .expect("r1 title")
                .rect;
            table_row_ops_rects(title).1
        });
        let (sx, sy) = to_screen(menu_r.x + menu_r.w * 0.5, menu_r.y + menu_r.h * 0.5, true);
        mouse_move(&headless, sx, sy, false);
        tick();
        headless.simulate_click(point(px(sx), px(sy)));
        tick();
    };
    let click_popover_hit = |pred: fn(&DatabaseAuthoringHitKind) -> bool| {
        let pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, ov) = v.database_popover_overlay(&layout, w).expect("popover");
                let h = ov.hits.iter().find(|h| pred(&h.kind)).expect("popover hit");
                (h.rect.x + 12.0, h.rect.y + h.rect.h * 0.5)
            })
            .unwrap()
        });
        headless.simulate_click(point(px(pt.0), px(pt.1)));
        tick();
    };

    for (label, pred) in [
        (
            "InsertAbove",
            (|k: &DatabaseAuthoringHitKind| {
                matches!(k, DatabaseAuthoringHitKind::RowMenuInsertAbove { .. })
            }) as fn(&DatabaseAuthoringHitKind) -> bool,
        ),
        ("InsertBelow", |k| {
            matches!(k, DatabaseAuthoringHitKind::RowMenuInsertBelow { .. })
        }),
    ] {
        open_r1_menu();
        click_popover_hit(pred);
        assert_eq!(row_ids().len(), 3, "{label} must add 1 row");
        undo_once();
        assert_eq!(
            row_ids(),
            vec!["r1", "r2"],
            "{label} must undo cleanly in 1 step"
        );
    }

    // Delete Row removes prop:cells[r1] and undoes in 1 step.
    open_r1_menu();
    click_popover_hit(|k| matches!(k, DatabaseAuthoringHitKind::RowMenuDelete { .. }));
    assert_eq!(row_ids(), vec!["r2"]);
    let has_orphan_cell = app.update(|cx| {
        let page = win.read(cx).unwrap().page().unwrap();
        let cells_target = TypeTarget::Path(TypePath::root("blocks").key(&db_id).key("prop:cells"));
        page.inner()
            .get_map_value(&cells_target, "r1")
            .unwrap()
            .is_some()
    });
    assert!(!has_orphan_cell, "RowMenuDelete must remove prop:cells[r1]");
    undo_once();
    assert_eq!(
        row_ids(),
        vec!["r1", "r2"],
        "RowMenuDelete must undo in 1 step"
    );

    // 2. Escape dismisses Sort / GroupBy, and opening ImageLightbox auto-dismisses row_menu.
    open_r1_menu();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(
                v.flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .row_menu
                    .is_some()
            );
            v.dispatch_overlay(OverlayEvent::OpenImageLightbox("img-1".into()), w, cx);
            assert!(
                v.flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .row_menu
                    .is_none()
            );
            v.dispatch_overlay(OverlayEvent::CloseImageLightbox, w, cx);
        })
        .unwrap()
    });
    tick();
    for panel in [ActiveToolbarPanel::Sort, ActiveToolbarPanel::GroupBy] {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                v.flow.database_state.authoring_mut(&db_id).toolbar_panel = Some(panel);
                let data = v.database_snapshot_data(&db_id).unwrap();
                let pid = v.page_id.clone().unwrap();
                let page = v.state.workspace.page_mut(&pid).unwrap();
                assert!(
                    handle_authoring_key(
                        page,
                        &mut v.flow.database_state,
                        &db_id,
                        &data,
                        &BTreeMap::new(),
                        DatabaseAuthoringKey::Escape,
                        &|_| 0,
                        500,
                    )
                    .unwrap()
                    .handled
                );
                assert!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .toolbar_panel
                        .is_none()
                );
            })
            .unwrap()
        });
    }

    // 3. Per-row editing suppression: editing r1 hides r1 hover ops, hovering r2 still shows r2 hover ops.
    let r2_title = app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.flow.database_state.authoring_mut(&db_id).active_cell = Some(ActiveCellEditor {
                row_id: "r1".into(),
                column_id: "title".into(),
                col_type: "title".into(),
                draft: "Alpha".into(),
                error: None,
                select_filter: String::new(),
                calendar_day_index: None,
            });
            cx.notify();
            v.flow
                .database_authoring_hits(&db_id)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::EditCell {
                            row_id,
                            col_type,
                            ..
                        } if row_id == "r2" && col_type == "title"
                    )
                })
                .expect("r2 title")
                .rect
        })
        .unwrap()
    });
    tick();
    let (r2x, r2y) = to_screen(r2_title.x + 12.0, r2_title.y + r2_title.h * 0.5, true);
    mouse_move(&headless, r2x, r2y, false);
    tick();
    assert!(
        snapshot()
            .elements
            .contains_key("overlay.table_row_op_peek")
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.dismiss_all_database_authoring(None, cx))
            .unwrap()
    });
    tick();

    // 4. Kanban lane `…` opens lane menu without mutating rows; `+` adds at start and undoes in 1 step.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-kanban", cx)
        })
        .unwrap()
    });
    tick();
    let lane_rect = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_authoring_hits(&db_id)
            .iter()
            .find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. }
                    if bucket_key == "opt-todo" =>
                {
                    Some(h.rect)
                }
                _ => None,
            })
            .expect("assigned kanban lane")
    });
    let (ladd, lmenu) = blocksuite_editor::database::group_header_ops_rects(
        crate::block_flow::FlowRect::new(
            lane_rect.x,
            lane_rect.y,
            lane_rect.w,
            blocksuite_editor::database::KANBAN_LANE_HEADER_HEIGHT,
        ),
        false,
    );
    let (lmx, lmy) = to_screen(lmenu.x + lmenu.w * 0.5, lmenu.y + lmenu.h * 0.5, true);
    let open_lane_menu = || {
        mouse_move(&headless, lmx, lmy, false);
        tick();
        for id in [
            "overlay.kanban_lane_op_add",
            "overlay.kanban_lane_op_menu",
            "overlay.kanban_lane_footer_add",
        ] {
            assert!(snapshot().elements.contains_key(id), "{id}");
        }
        headless.simulate_click(point(px(lmx), px(lmy)));
        tick();
    };
    let lane_cells = || {
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .database_snapshot_data(&db_id)
                .unwrap()
                .cells
        })
    };
    let before = lane_cells();
    open_lane_menu();
    assert_eq!(
        row_ids(),
        vec!["r1", "r2"],
        "opening lane menu cannot change rows"
    );
    click_popover_hit(|kind| {
        matches!(
            kind,
            DatabaseAuthoringHitKind::KanbanLaneCards { delete: false, .. }
        )
    });
    let after_ungroup = lane_cells();
    let r1_status = ("r1".to_string(), "c-status".to_string());
    let r2_status = ("r2".to_string(), "c-status".to_string());
    assert!(
        after_ungroup
            .get(&r1_status)
            .is_none_or(blocksuite_playground_doc::read::DatabaseCellValue::is_empty)
    );
    assert_eq!(after_ungroup.get(&r2_status), before.get(&r2_status));
    assert_eq!(row_ids(), vec!["r1", "r2"], "Ungroup preserves the cards");
    undo_once();
    assert_eq!(lane_cells(), before);
    open_lane_menu();
    click_popover_hit(|kind| {
        matches!(
            kind,
            DatabaseAuthoringHitKind::KanbanLaneCards { delete: true, .. }
        )
    });
    assert_eq!(
        row_ids(),
        vec!["r2"],
        "Delete Cards removes the assigned cards"
    );
    undo_once();
    assert_eq!(row_ids(), vec!["r1", "r2"]);
    assert_eq!(lane_cells(), before);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let now = v.now_ms(cx) as u64;
            let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.set_database_cell_value(
                &db_id,
                "r2",
                "c-status",
                DatabaseCellSpec::Text("opt-todo".into()),
                now,
            )
            .unwrap();
            page.stop_capturing().unwrap();
            v.refresh_document();
            v.flow.database_state.set_search_query(&db_id, "Alpha");
            cx.notify();
        })
        .unwrap()
    });
    tick();
    open_lane_menu();
    click_popover_hit(|kind| {
        matches!(
            kind,
            DatabaseAuthoringHitKind::KanbanLaneCards { delete: true, .. }
        )
    });
    assert_eq!(
        row_ids(),
        vec!["r2"],
        "Delete Cards preserves rows outside the search"
    );
    undo_once();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.flow.database_state.set_search_query(&db_id, "");
            cx.notify();
        })
        .unwrap()
    });
    undo_once();
    assert_eq!(lane_cells(), before);
    let (lax, lay) = to_screen(ladd.x + ladd.w * 0.5, ladd.y + ladd.h * 0.5, true);
    mouse_move(&headless, lax, lay, false);
    tick();
    headless.simulate_click(point(px(lax), px(lay)));
    tick();
    assert_eq!(row_ids().len(), 3, "KanbanAddRowAtStart must add 1 card");
    undo_once();
    assert_eq!(
        row_ids(),
        vec!["r1", "r2"],
        "KanbanAddRowAtStart must undo in 1 step"
    );

    // 5. Single-date-column Calendar: NO ResizeLeftRight cursor, NO resize handles, 0 CRDT writes.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-cal-single", cx)
        })
        .unwrap()
    });
    tick();
    let ev_rect = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_authoring_hits(&db_id)
            .iter()
            .find_map(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::CalendarDragEventStart { .. }
                )
                .then_some(h.rect)
            })
            .expect("single-date calendar event")
    });
    let (ex, ey) = to_screen(ev_rect.right() - 2.0, ev_rect.y + ev_rect.h * 0.5, false);
    mouse_move(&headless, ex, ey, false);
    tick();
    assert_ne!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::ResizeLeftRight)
    );
    assert!(
        !snapshot()
            .elements
            .contains_key("overlay.calendar_event_resize_end")
    );
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let data = v.database_snapshot_data(&db_id).unwrap();
            let view = data
                .views
                .iter()
                .find(|vw| vw.id == "v-cal-single")
                .unwrap();
            let pid = v.page_id.clone().unwrap();
            let page = v.state.workspace.page_mut(&pid).unwrap();
            let rev_before = page.revision();
            assert!(
                !resize_calendar_event_day(
                    page,
                    &db_id,
                    view,
                    &data,
                    "r1",
                    20_530,
                    true,
                    &|_| 0,
                    999
                )
                .unwrap()
            );
            assert_eq!(page.revision(), rev_before);
        })
        .unwrap()
    });

    // 6. Readonly mode permits safe OpenLinkUrl clicks with zero CRDT writes.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-table", cx);
            v.page_readonly = true;
            cx.notify();
        })
        .unwrap()
    });
    tick();
    let link_rect = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_authoring_hits(&db_id)
            .iter()
            .find_map(|h| {
                matches!(h.kind, DatabaseAuthoringHitKind::OpenLinkUrl { .. }).then_some(h.rect)
            })
            .expect("link cell hit")
    });
    let rev_before = app.update(|cx| win.read(cx).unwrap().page().unwrap().revision());
    let (lx, ly) = to_screen(link_rect.x + 12.0, link_rect.y + link_rect.h * 0.5, true);
    headless.simulate_click(point(px(lx), px(ly)));
    tick();
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        assert_eq!(
            v.last_opened_link_url.as_deref(),
            Some("https://affine.pro")
        );
        assert_eq!(v.page().unwrap().revision(), rev_before);
    });
}
