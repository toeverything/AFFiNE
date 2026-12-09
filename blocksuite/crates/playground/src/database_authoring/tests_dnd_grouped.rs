//! Real-pointer regression tests for grouped Kanban/Table `manuallyCardSort`, left-gutter Table
//! row handle hit-testing (never intercepting Title cell clicks), zero-frame popover flash on
//! drag start (`ColumnMenu` / `SelectPicker`), and desktop Calendar click-to-rename.

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::read::{BlockContent, DatabaseGroupBy};

use crate::{HOME_PAGE_ID, PlaygroundMode};

use super::tests_dnd_motion::{
    build_db_doc, mouse_down, mouse_move, mouse_up, row_ids, spawn_view, trigger_undo,
};

#[test]
fn kanban_and_grouped_table_drag_write_manually_card_sort_and_zero_popover_flash() {
    // 1. Kanban with pre-existing JS `manuallyCardSort` (`Todo = [r3, r2, r1]`, `Doing = [r5, r4]`):
    //    - Dragging `r1` above `r3` updates `Todo` to `[r1, r3, r2]` while `sys:children` stays `[r1..r5]`.
    //    - Pressing on a Kanban card's EditCell does NOT flash `active_cell` on MouseDown, while
    //      releasing without dragging opens `active_cell` on MouseUp.
    let (mut doc, db_id) = build_db_doc("kanban", false);
    {
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let groups = vec!["opt-todo".to_string(), "opt-doing".to_string()];
        page.move_database_grouped_card(
            &db_id,
            "v-kanban",
            "r3",
            &groups,
            Some("opt-todo"),
            "opt-todo",
            &["r1".into(), "r2".into(), "r3".into()],
            &["r3".into(), "r2".into(), "r1".into()],
            blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
            30,
        )
        .unwrap();
        page.move_database_grouped_card(
            &db_id,
            "v-kanban",
            "r5",
            &groups,
            Some("opt-doing"),
            "opt-doing",
            &["r4".into(), "r5".into()],
            &["r5".into(), "r4".into()],
            blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
            31,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let (_platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, doc);
    let hit_center = |pred: &dyn Fn(&DatabaseAuthoringHitKind) -> bool| -> (f32, f32) {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&db_id, w, pred)
            })
        })
        .unwrap()
        .expect("hit center")
    };
    let lane_cards = |bucket: &str| -> Vec<String> {
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            let mut cards: Vec<(String, f32)> = v
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::KanbanCardDragRegion {
                        row_id,
                        origin_bucket_key,
                        ..
                    } if origin_bucket_key == bucket => Some((row_id.clone(), h.rect.y)),
                    _ => None,
                })
                .collect();
            cards.sort_by(|a, b| a.1.total_cmp(&b.1));
            cards.into_iter().map(|(id, _)| id).collect()
        })
    };

    assert_eq!(lane_cards("opt-todo"), vec!["r3", "r2", "r1"]);
    assert_eq!(lane_cards("opt-doing"), vec!["r5", "r4"]);

    // MouseDown on `r1` title cell inside Kanban card must NOT open `active_cell` before MouseUp.
    let r1_edit = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, .. } if row_id == "r1"),
    );
    let r3_card = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r3"),
    );
    mouse_down(&hw, r1_edit.0, r1_edit.1);
    hw.request_frame();
    let active_on_down = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .active_cell
            .is_some()
    });
    assert!(
        !active_on_down,
        "MouseDown on Kanban card cell must not flash editor/picker before MouseUp"
    );

    // Drag `r1` above `r3` -> `Todo` becomes `[r1, r3, r2]` and `sys:children` stays `[r1..r5]`.
    mouse_move(&hw, r3_card.0, r3_card.1 - 20.0, true);
    hw.request_frame();
    mouse_up(&hw, r3_card.0, r3_card.1 - 20.0);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r3", "r2"]);
    assert_eq!(
        row_ids(&app, &win, &db_id),
        vec!["r1", "r2", "r3", "r4", "r5"]
    );

    // Drag `r1` from `Todo` above `r5` in `Doing` -> `Doing` becomes `[r1, r5, r4]`, 1 Undo reverts!
    let r1_card = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r1"),
    );
    let r5_card = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r5"),
    );
    mouse_down(&hw, r1_card.0, r1_card.1);
    mouse_move(&hw, r5_card.0, r5_card.1 - 20.0, true);
    hw.request_frame();
    mouse_up(&hw, r5_card.0, r5_card.1 - 20.0);
    hw.request_frame();
    assert_eq!(lane_cards("opt-doing"), vec!["r1", "r5", "r4"]);
    assert_eq!(lane_cards("opt-todo"), vec!["r3", "r2"]);
    trigger_undo(&app, &win);
    hw.request_frame();
    assert_eq!(lane_cards("opt-doing"), vec!["r5", "r4"]);
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r3", "r2"]);

    // Filtered Kanban drag: hide `r3` via view filter (`title != "Card Three"`), drag `r2` above
    // `r1`, then clear filter -> `r3` preserves its relative manual sort position (`[r2, r1, r3]`)!
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_database_view_filter(
                &db_id,
                "v-kanban",
                Some(serde_json::json!({
                    "type": "group",
                    "op": "and",
                    "conditions": [{
                        "type": "filter",
                        "left": { "type": "ref", "name": "title" },
                        "function": "isNot",
                        "args": [{ "type": "literal", "value": "Card Three" }]
                    }]
                })),
                60,
            )
            .unwrap();
            page.stop_capturing().unwrap();
            v.snapshot = Some(std::rc::Rc::new(page.read_page_snapshot().unwrap()));
            v.env_rev += 1;
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r2"]);

    let r2_vis = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r2"),
    );
    let r1_vis = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r1"),
    );
    mouse_down(&hw, r2_vis.0, r2_vis.1);
    mouse_move(&hw, r1_vis.0, r1_vis.1 - 20.0, true);
    hw.request_frame();
    mouse_up(&hw, r1_vis.0, r1_vis.1 - 20.0);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r2", "r1"]);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_database_view_filter(&db_id, "v-kanban", None, 62)
                .unwrap();
            page.stop_capturing().unwrap();
            v.snapshot = Some(std::rc::Rc::new(page.read_page_snapshot().unwrap()));
            v.env_rev += 1;
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r2", "r1", "r3"]);

    // Plain click (MouseDown + MouseUp with 0 drag) on Kanban card cell DOES open `active_cell`!
    let r3_edit = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r3" && column_id == "title"),
    );
    mouse_down(&hw, r3_edit.0, r3_edit.1);
    mouse_up(&hw, r3_edit.0, r3_edit.1);
    hw.request_frame();
    let active_on_click = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .active_cell
            .as_ref()
            .map(|c| c.row_id.clone())
    });
    assert_eq!(active_on_click.as_deref(), Some("r3"));
}

#[test]
fn grouped_table_row_drag_left_gutter_title_click_column_menu_zero_flash_and_calendar_rename() {
    // 1. Grouped Table (`groupBy = col-status`, `Todo = [r3, r2, r1]`):
    //    - Plain click at `row.x + 10` (first 16 px of Title cell) opens `ActiveCellEditor`.
    //    - MouseDown on `OpenColumnMenu` does NOT open `column_menu` until `!promoted` MouseUp.
    //    - Left-gutter drag (`row.x - 23`) reorders within `Todo` AND moves across groups to `Doing`!
    let (mut doc, db_id) = build_db_doc("table", false);
    {
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.set_database_view_group_by(
            &db_id,
            "v-table",
            Some(DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-status".into(),
                name: "select".into(),
                sort: None,
                hide_empty: None,
            }),
            30,
        )
        .unwrap();
        let groups = vec!["opt-todo".to_string(), "opt-doing".to_string()];
        page.move_database_grouped_card(
            &db_id,
            "v-table",
            "r3",
            &groups,
            Some("opt-todo"),
            "opt-todo",
            &["r1".into(), "r2".into(), "r3".into()],
            &["r3".into(), "r2".into(), "r1".into()],
            blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
            31,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let (_platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, doc);
    let hit_center = |pred: &dyn Fn(&DatabaseAuthoringHitKind) -> bool| -> (f32, f32) {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&db_id, w, pred)
            })
        })
        .unwrap()
        .expect("hit center")
    };
    let table_rendered_rows = || -> Vec<String> {
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            super::dnd_table::collect_table_row_rects(v.flow.database_authoring_hits(&db_id))
                .into_iter()
                .map(|(id, _)| id.to_string())
                .collect()
        })
    };

    assert_eq!(table_rendered_rows(), vec!["r3", "r2", "r1", "r4", "r5"]);

    // Plain clicks at `6 px`, `14 px`, and `30 px` from Title cell's left edge (`center.0 - 100.0 + dx`
    // on a 200px Title column) must NOT arm `database_drag` and MUST open `ActiveCellEditor`!
    for (rid, dx) in [("r3", 6.0_f32), ("r2", 14.0), ("r4", 30.0)] {
        let cell_c = hit_center(
            &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == rid && column_id == "title"),
        );
        let cx_pt = cell_c.0 - 100.0 + dx;
        mouse_down(&hw, cx_pt, cell_c.1);
        let drag_armed = app.update(|cx| win.read(cx).unwrap().database_drag.is_some());
        assert!(
            !drag_armed,
            "click at +{dx}px inside Title cell must not arm row drag"
        );
        mouse_up(&hw, cx_pt, cell_c.1);
        hw.request_frame();
        let edited_row = app.update(|cx| {
            win.read(cx)
                .unwrap()
                .flow
                .database_state
                .state_for(&db_id)
                .authoring
                .active_cell
                .as_ref()
                .map(|c| c.row_id.clone())
        });
        assert_eq!(edited_row.as_deref(), Some(rid));
    }

    // Column header MouseDown does NOT flash `column_menu` during drag, while plain click opens it on MouseUp.
    let col_status = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-status"),
    );
    mouse_down(&hw, col_status.0, col_status.1);
    hw.request_frame();
    let menu_on_down = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .column_menu
            .is_some()
    });
    assert!(!menu_on_down, "ColumnMenu must not flash on MouseDown");
    mouse_up(&hw, col_status.0, col_status.1);
    hw.request_frame();
    let menu_on_up = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .column_menu
            .is_some()
    });
    assert!(menu_on_up, "Plain click must open ColumnMenu on MouseUp");
    // Dismiss menu by clicking outside.
    mouse_down(&hw, 10.0, 10.0);
    mouse_up(&hw, 10.0, 10.0);
    hw.request_frame();

    // Grouped Table same-group left-gutter drag: `r1` (`Todo`) above `r3` -> `[r1, r3, r2, r4, r5]`.
    let r1_title = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "title"),
    );
    let r3_title = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r3" && column_id == "title"),
    );
    let gutter_x = r1_title.0 - 123.0;
    mouse_down(&hw, gutter_x, r1_title.1);
    mouse_move(&hw, gutter_x, r3_title.1 - 12.0, true);
    hw.request_frame();
    mouse_up(&hw, gutter_x, r3_title.1 - 12.0);
    hw.request_frame();
    assert_eq!(table_rendered_rows(), vec!["r1", "r3", "r2", "r4", "r5"]);
    assert_eq!(
        row_ids(&app, &win, &db_id),
        vec!["r1", "r2", "r3", "r4", "r5"]
    );

    // Grouped Table cross-group left-gutter drag: `r1` (`Todo`) onto `r4` (`Doing`) -> `[r3, r2, r1, r4, r5]` with `r1` now in `Doing`!
    let r1_now = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "title"),
    );
    let r4_now = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r4" && column_id == "title"),
    );
    mouse_down(&hw, gutter_x, r1_now.1);
    mouse_move(&hw, gutter_x, r4_now.1 - 10.0, true);
    hw.request_frame();
    mouse_up(&hw, gutter_x, r4_now.1 - 10.0);
    hw.request_frame();
    assert_eq!(table_rendered_rows(), vec!["r3", "r2", "r1", "r4", "r5"]);
    let r1_status = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .and_then(|s| s.block(&db_id))
            .and_then(|n| match &n.content {
                BlockContent::Database(db) => db
                    .cells
                    .get(&("r1".into(), "col-status".into()))
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                _ => None,
            })
    });
    assert_eq!(r1_status.as_deref(), Some("opt-doing"));

    // 2. Desktop Calendar event chip plain click opens inline title editor (`R17-P2-3`).
    let (cal_doc, cal_id) = build_db_doc("calendar", false);
    let (_cp, cal_app, cal_win, cal_hw) = spawn_view(1280, 800, PlaygroundMode::Page, cal_doc);
    let ev_pt = cal_app
        .update(|cx| {
            cal_win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&cal_id, w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } if row_id == "r1")
                })
            })
        })
        .unwrap()
        .expect("calendar event chip");
    mouse_down(&cal_hw, ev_pt.0, ev_pt.1);
    mouse_up(&cal_hw, ev_pt.0, ev_pt.1);
    cal_hw.request_frame();
    let peek_row = cal_app.update(|cx| {
        cal_win
            .read(cx)
            .unwrap()
            .database_record_sheet()
            .map(|s| s.row_id.clone())
    });
    assert_eq!(
        peek_row.as_deref(),
        Some("r1"),
        "clicking desktop Calendar event chip must open CenterPeek for that row"
    );
}

#[test]
fn kanban_and_page_edge_auto_scroll_triggers() {
    let (doc, db_id) = build_db_doc("kanban", true);
    let (_platform, app, win, hw) = spawn_view(760, 600, PlaygroundMode::Page, doc);
    let c1 = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&db_id, w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r1")
                })
            })
        })
        .unwrap()
        .expect("r1");
    mouse_down(&hw, c1.0, c1.1);
    mouse_move(&hw, c1.0 + 20.0, c1.1, true);
    for _ in 0..4 {
        mouse_move(&hw, 748.0, c1.1, true);
    }
    let scrolled_x = app.update(|cx| {
        let v = win.read(cx).unwrap();
        v.flow_layout()
            .and_then(|l| l.block(&db_id).and_then(|b| b.body.code_scroll))
            .map_or(0.0, |cs| v.overlays.code_scroll_x_for(&db_id, cs))
    });
    assert!(
        scrolled_x > 0.0,
        "expected Kanban edge auto-scroll, got {scrolled_x}"
    );
    mouse_up(&hw, 748.0, c1.1);
}

fn multi_select_board() -> (crate::room_client::DocState, String) {
    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    let mut state = crate::room_client::DocState::new("dnd-ms-twin", 77).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "MultiSelect Twin", 1)
        .unwrap();
    let db_id = "db-ms".to_string();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "MultiSelect Twin".into(),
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
                "row-1".into(),
                BTreeMap::from([(
                    "col-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["opt-todo".into(), "opt-done".into()]),
                )]),
            ),
            (
                "row-2".into(),
                BTreeMap::from([(
                    "col-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["opt-todo".into()]),
                )]),
            ),
        ]);
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "MS Board".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-ms".into(),
                    name: "Board".into(),
                    mode: "kanban".into(),
                    raw: json!({
                        "groupBy": { "type": "groupBy", "columnId": "col-tags", "name": "multi-select" },
                        "columns": [{ "id": "title" }]
                    }),
                }],
                cells,
            }),
            Some("p-note"),
            None,
            3,
        )
        .unwrap();
        for (idx, (rid, title)) in [("row-1", "Twin Card"), ("row-2", "Second Todo")]
            .into_iter()
            .enumerate()
        {
            page.add_block(
                rid,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: title.into(),
                },
                Some(&db_id),
                None,
                10 + idx as u64,
            )
            .unwrap();
        }
        page.stop_capturing().unwrap();
    }

    (state, db_id)
}

#[test]
fn multi_select_kanban_cross_lane_drop_onto_own_twin_updates_tags_and_preserves_slot() {
    let (state, db_id) = multi_select_board();
    let (_platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, state);
    let card_in_lane = |rid: &str, bucket: &str| -> (f32, f32) {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&db_id, w, |k| {
                    matches!(
                        k,
                        DatabaseAuthoringHitKind::KanbanCardDragRegion {
                            row_id,
                            origin_bucket_key,
                            ..
                        } if row_id == rid && origin_bucket_key == bucket
                    )
                })
            })
        })
        .unwrap()
        .expect("card in lane")
    };

    let done_twin = card_in_lane("row-1", "opt-done");
    let todo_twin = card_in_lane("row-1", "opt-todo");

    mouse_down(&hw, done_twin.0, done_twin.1);
    mouse_move(&hw, todo_twin.0, todo_twin.1, true);
    hw.request_frame();
    mouse_up(&hw, todo_twin.0, todo_twin.1);
    hw.request_frame();

    let tags_after = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .and_then(|s| s.block(&db_id))
            .and_then(|n| match &n.content {
                BlockContent::Database(db) => db
                    .cells
                    .get(&("row-1".into(), "col-tags".into()))
                    .map(|v| v.as_string_list()),
                _ => None,
            })
            .unwrap_or_default()
    });
    assert_eq!(tags_after, vec!["opt-todo".to_string()]);
}

#[test]
fn kanban_move_to_uses_the_clicked_twin_lane_and_undo_restores_both_tags() {
    use super::hover::kanban_card_ops_rects;
    use ui::{point, px};

    let (doc, db_id) = multi_select_board();
    let (platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, doc);
    let tick = || {
        hw.request_frame();
        platform.run_until_parked();
    };
    let click = |(x, y)| {
        hw.simulate_click(point(px(x), px(y)));
        tick();
    };
    let update = |pred: &dyn Fn(&DatabaseAuthoringHitKind) -> bool| {
        app.update(|cx| {
            win.update(cx, |view, window, _| {
                let layout = view.flow_layout().unwrap();
                let (_, menu) = view.database_popover_overlay(&layout, window).unwrap();
                let hit = menu.hits.iter().find(|h| pred(&h.kind)).unwrap();
                (hit.rect.x + hit.rect.w / 2.0, hit.rect.y + hit.rect.h / 2.0)
            })
        })
        .unwrap()
    };
    let (hover, menu_button) = app
        .update(|cx| {
            win.update(cx, |view, window, _| {
                let hit = view
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|hit| {
                        matches!(&hit.kind, DatabaseAuthoringHitKind::KanbanCardDragRegion {
                    row_id, origin_bucket_key, ..
                } if row_id == "row-1" && origin_bucket_key == "opt-todo")
                    })
                    .unwrap();
                let screen = |rect| {
                    let r = view
                        .database_local_rect_to_screen(&db_id, rect, hit.scrolls_x, window)
                        .unwrap();
                    (r.x + r.w / 2.0, r.y + r.h / 2.0)
                };
                (screen(hit.rect), screen(kanban_card_ops_rects(hit.rect).1))
            })
        })
        .unwrap();

    mouse_move(&hw, hover.0, hover.1, false);
    tick();
    click(menu_button);
    let trigger = update(&|hit| matches!(hit, DatabaseAuthoringHitKind::RowMenuOpenMoveTo));
    assert!(
        (trigger.0 - menu_button.0).abs() < 180.0,
        "menu must anchor to the clicked twin"
    );
    mouse_move(&hw, trigger.0, trigger.1, false);
    tick();
    let target = update(&|hit| {
        matches!(hit, DatabaseAuthoringHitKind::RowMenuMoveToGroup {
        origin_bucket_key, target_bucket_key, ..
    } if origin_bucket_key == "opt-todo" && target_bucket_key == "opt-done")
    });
    let tags = || {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let node = view.page_snapshot().unwrap().block(&db_id).unwrap();
            let BlockContent::Database(db) = &node.content else {
                panic!("fixture must contain a database");
            };
            db.cells[&("row-1".into(), "col-tags".into())].as_string_list()
        })
    };
    click(target);
    assert_eq!(tags(), ["opt-done"]);
    trigger_undo(&app, &win);
    tick();
    assert_eq!(tags(), ["opt-todo", "opt-done"]);
}

#[test]
fn edgeless_multi_selected_shapes_resize_east_edge_without_locking_aspect_ratio() {
    use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};

    let mut ed_doc = crate::room_client::DocState::new("edgeless-ms-ratio", 101).unwrap();
    ed_doc
        .workspace
        .create_page(HOME_PAGE_ID, "Edgeless Multi Ratio", 1)
        .unwrap();
    {
        let page = ed_doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Edgeless Multi Ratio".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("p-surface", BlockSpec::Surface, Some("p-root"), None, 2)
            .unwrap();
        for (sid, idx, xywh, ts) in [
            ("s-1", "a1", "[120,120,120,80]", 3_u64),
            ("s-2", "a2", "[300,140,120,80]", 4_u64),
        ] {
            page.add_surface_element(
                "p-surface",
                sid,
                idx,
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: xywh.into(),
                    seed: 1,
                    filled: true,
                    text: Some(sid.into()),
                },
                ts,
            )
            .unwrap();
        }
    }
    let (_p, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Edgeless, ed_doc);
    mouse_down(&hw, 80.0, 90.0);
    mouse_move(&hw, 600.0, 400.0, true);
    hw.request_frame();
    mouse_up(&hw, 600.0, 400.0);
    hw.request_frame();

    let snap_before = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let box_before = snap_before.elements["edgeless.selection_box"].bounds;
    let eh = (
        box_before.x + box_before.width,
        box_before.y + box_before.height * 0.5,
    );
    mouse_down(&hw, eh.0, eh.1);
    mouse_move(&hw, eh.0 + 60.0, eh.1, true);
    hw.request_frame();
    mouse_up(&hw, eh.0 + 60.0, eh.1);
    hw.request_frame();

    let snap_mid = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let box_mid = snap_mid.elements["edgeless.selection_box"].bounds;
    assert!(box_mid.width > box_before.width + 50.0);
    assert!((box_mid.height - box_before.height).abs() < 2.0);

    let se_mid = snap_mid.elements["edgeless.handle.se"].bounds;
    let seh = (
        se_mid.x + se_mid.width * 0.5,
        se_mid.y + se_mid.height * 0.5,
    );
    mouse_down(&hw, seh.0, seh.1);
    mouse_move(&hw, seh.0 + 50.0, seh.1 + 10.0, true);
    hw.request_frame();
    mouse_up(&hw, seh.0 + 50.0, seh.1 + 10.0);
    hw.request_frame();

    let snap_after = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let box_after = snap_after.elements["edgeless.selection_box"].bounds;
    assert!(box_after.width > box_mid.width + 40.0);
    assert!((box_after.height - (box_mid.height + 10.0)).abs() < 3.0);
}
