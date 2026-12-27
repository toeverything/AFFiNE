//! Regressions for W21-J R2:
//! - Non-select (`number`) Table group `+` seed_value + view filter defaults + 1-step Undo
//! - Clicking `+` on a collapsed Table group auto-expands and focuses the new row title
//! - Wide Table (`total_table_w > viewport`) with frozen first column: unscrolled `ToggleGroup`
//!   and visible `+`/`⋯` hover ops without duplicate fixed hit cloning
//! - RTL Kanban lane header hover `+`/`⋯` aligned with shared `group_header_ops_rects`

use std::collections::BTreeMap;
use std::rc::Rc;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        DatabaseAuthoringHitKind, DatabaseHitKind, KANBAN_LANE_HEADER_HEIGHT,
        group_header_ops_rects,
    },
};
use blocksuite_playground_doc::{
    read::DatabaseCellValue,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{
    AppContext, Application, Bounds, Direction, HeadlessPlatform, Modifiers, MouseMoveEvent,
    PlatformInput, WindowBounds, WindowOptions, point, px, size,
};

use super::{DatabaseHoverTargetKind, KanbanLaneOpHover, open_group_title_view, undo_key_event};
use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView, register_bundled_fonts,
    room_client::DocState,
};

pub(super) fn open_custom_database(
    doc: DocState,
    width: u32,
    height: u32,
    direction: Direction,
) -> (
    Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(width, height, 1.0);
    let cell = Rc::new(std::cell::RefCell::new(None));
    let out = cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let _ = register_bundled_fonts(cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width as f32), px(height as f32)),
            ))),
            ..WindowOptions::default()
        };
        let win = cx
            .open_window(opts, move |window, cx| {
                window.set_root_layout_direction(direction);
                cx.new(|cx| {
                    let mut v = PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme: PlaygroundTheme::Light,
                            ..Default::default()
                        },
                        cx,
                    );
                    v.set_document(doc, cx);
                    v
                })
            })
            .expect("open window");
        *out.borrow_mut() = Some(win);
    });
    let win = cell.borrow_mut().take().expect("window handle");
    let hw = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    hw.request_frame();
    hw.request_frame();
    (platform, app, win, hw)
}

#[test]
fn desktop_table_group_add_preserves_number_seed_filter_defaults_and_single_undo() {
    let mut doc = DocState::new("table-number-filter-add", 77).expect("doc state");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Number Filter Add", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Number Filter Add".into(),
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

    let db_id = "db-num".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "row-1".into(),
        BTreeMap::from([
            ("col-score".into(), DatabaseCellSpec::Number(14.0)),
            (
                "col-status".into(),
                DatabaseCellSpec::Text("opt-todo".into()),
            ),
        ]),
    );
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Scores".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    name: "Task".into(),
                    column_type: "title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-score".into(),
                    name: "Score".into(),
                    column_type: "number".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-status".into(),
                    name: "Status".into(),
                    column_type: "select".into(),
                    data: json!({
                        "options": [
                            { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                            { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                        ]
                    }),
                },
            ],
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-num".into(),
                name: "By Score".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": [
                        { "id": "title", "width": 200 },
                        { "id": "col-score", "width": 120 },
                        { "id": "col-status", "width": 140 }
                    ],
                    "groupBy": { "type": "groupBy", "columnId": "col-score", "name": "number" },
                    "filter": {
                        "type": "group",
                        "op": "and",
                        "conditions": [
                            {
                                "type": "filter",
                                "left": { "type": "ref", "name": "col-status" },
                                "function": "isOneOf",
                                "args": [{ "type": "literal", "value": ["opt-todo"] }]
                            }
                        ]
                    }
                }),
            }],
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    page.add_block(
        "row-1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Existing".into(),
        },
        Some(&db_id),
        None,
        4,
    )
    .unwrap();

    let (_platform, app, win, hw) = open_custom_database(doc, 1000, 700, Direction::Ltr);

    let add_pt = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (group_rect, scrolls_x) = v
                    .database_hits(&db_id)
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key } if group_key == "g:1" => {
                            Some((h.rect, h.scrolls_x))
                        }
                        _ => None,
                    })
                    .expect("number group g:1");
                let (add_r, _) = group_header_ops_rects(group_rect, false);
                let sr = v
                    .database_local_rect_to_screen(&db_id, add_r, scrolls_x, w)
                    .expect("add screen rect");
                point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
            })
        })
        .expect("add_pt");

    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(
                db.rows.len(),
                2,
                "clicking + on number group must insert 1 row"
            );
            let new_row = db
                .rows
                .iter()
                .find(|r| r.row_id != "row-1")
                .expect("inserted row");
            assert_eq!(
                db.cell(&new_row.row_id, "col-score")
                    .and_then(DatabaseCellValue::as_f64),
                Some(10.0),
                "number group seed_value (g:1 -> 10) must be written on insert"
            );
            assert_eq!(
                db.cell(&new_row.row_id, "col-status")
                    .and_then(DatabaseCellValue::as_str),
                Some("opt-todo"),
                "view filter default must also be applied in the same transaction"
            );
            v.dismiss_database_transient_on_escape(w, cx);
            let undo_ev = undo_key_event(false);
            v.editor_key_down(&undo_ev, w, cx);
            let after_undo = v.database_data(&db_id).expect("db after undo");
            assert_eq!(
                after_undo.rows.len(),
                1,
                "one undo step must remove the entire newly inserted row"
            );
        })
        .unwrap();
    });
}

#[test]
fn desktop_table_group_add_on_collapsed_group_auto_expands_and_focuses() {
    let (_platform, app, win, hw, table_id, _) =
        open_group_title_view(PlaygroundTheme::Light, Direction::Ltr);

    // Collapse `opt-done` first.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.flow.database_state.toggle_group(&table_id, "opt-done");
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();

    let add_pt = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let (group_rect, scrolls_x) = v
                    .database_hits(&table_id)
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key } if group_key == "opt-done" => {
                            Some((h.rect, h.scrolls_x))
                        }
                        _ => None,
                    })
                    .expect("collapsed opt-done rect");
                let (add_r, _) = group_header_ops_rects(group_rect, false);
                let sr = v
                    .database_local_rect_to_screen(&table_id, add_r, scrolls_x, w)
                    .expect("add screen rect");
                point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
            })
        })
        .expect("add_pt");

    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&table_id);
            assert!(
                !st.collapsed_groups.contains("opt-done"),
                "clicking + on a collapsed Table group must auto-expand it"
            );
            assert!(
                st.authoring.active_cell.is_some(),
                "new row title editor must be focused after auto-expanding"
            );
            let db = v.database_data(&table_id).expect("db");
            assert_eq!(db.rows.len(), 4);
        })
        .unwrap();
    });
}

#[test]
fn desktop_wide_table_with_frozen_first_column_shows_unscrolled_group_ops_and_single_toggle_hit() {
    let mut doc = DocState::new("wide-frozen-table", 88).expect("doc state");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Wide Frozen Table", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Wide Frozen Table".into(),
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

    let db_id = "db-wide".to_string();
    let mut cols = vec![
        DatabaseColumnSpec {
            id: "title".into(),
            name: "Task".into(),
            column_type: "title".into(),
            data: json!({}),
        },
        DatabaseColumnSpec {
            id: "col-status".into(),
            name: "Status".into(),
            column_type: "select".into(),
            data: json!({
                "options": [
                    { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                ]
            }),
        },
    ];
    let mut view_cols = vec![
        json!({ "id": "title", "width": 220 }),
        json!({ "id": "col-status", "width": 200 }),
    ];
    for idx in 1..=5 {
        let id = format!("col-extra-{idx}");
        cols.push(DatabaseColumnSpec {
            id: id.clone(),
            name: format!("Extra {idx}"),
            column_type: "rich-text".into(),
            data: json!({}),
        });
        view_cols.push(json!({ "id": id, "width": 220 }));
    }
    let mut cells = BTreeMap::new();
    cells.insert(
        "w-row-1".into(),
        BTreeMap::from([(
            "col-status".into(),
            DatabaseCellSpec::Text("opt-done".into()),
        )]),
    );
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Wide Table".into(),
            columns: cols,
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-wide".into(),
                name: "Wide Grouped".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": view_cols,
                    "groupBy": { "type": "groupBy", "columnId": "col-status", "name": "select" }
                }),
            }],
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    page.add_block(
        "w-row-1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Wide Row".into(),
        },
        Some(&db_id),
        None,
        4,
    )
    .unwrap();

    let (_platform, app, win, hw) = open_custom_database(doc, 800, 700, Direction::Ltr);

    let (frozen_hover_pt, add_pt) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let toggle_hits: Vec<_> = v
                    .database_hits(&db_id)
                    .iter()
                    .filter(|h| {
                        matches!(
                            &h.kind,
                            DatabaseHitKind::ToggleGroup { group_key } if group_key == "opt-done"
                        )
                    })
                    .collect();
                assert_eq!(
                    toggle_hits.len(),
                    1,
                    "frozen wide table must emit exactly one unscrolled ToggleGroup hit per group"
                );
                assert!(
                    !toggle_hits[0].scrolls_x,
                    "Desktop Table ToggleGroup hit must be unscrolled (scrolls_x == false)"
                );
                let group_rect = toggle_hits[0].rect;
                let (add_r, _) = group_header_ops_rects(group_rect, false);
                let sr_frozen = v
                    .database_local_rect_to_screen(&db_id, group_rect, false, w)
                    .expect("group screen rect");
                let sr_add = v
                    .database_local_rect_to_screen(&db_id, add_r, false, w)
                    .expect("add screen rect");
                assert!(
                    sr_add.right() <= 800.0,
                    "wide table + button must stay inside 800px viewport, got {sr_add:?}"
                );
                (
                    point(px(sr_frozen.x + 60.0), px(sr_frozen.y + sr_frozen.h * 0.5)),
                    point(px(sr_add.x + sr_add.w * 0.5), px(sr_add.y + sr_add.h * 0.5)),
                )
            })
        })
        .expect("wide points");

    // Hover over frozen column 0 part of the group header -> hover fill & +/⋯ must be visible.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: frozen_hover_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |_, w, _| {
            let snap = w.frame_snapshot();
            assert!(
                snap.elements.contains_key("overlay.table_group_hover"),
                "hovering frozen column 0 of wide Table group must paint group hover fill"
            );
            assert!(
                snap.elements.contains_key("overlay.table_group_op_add"),
                "hovering frozen column 0 of wide Table group must show + button inside viewport"
            );
            assert!(
                snap.elements.contains_key("overlay.table_group_op_menu"),
                "hovering frozen column 0 of wide Table group must show ⋯ button inside viewport"
            );
        })
        .unwrap();
    });

    // Click `+` at visible right edge -> adds row without scrolling.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(v.database_data(&db_id).expect("db").rows.len(), 2);
        })
        .unwrap();
    });
}

#[test]
fn desktop_kanban_rtl_lane_hover_ops_align_with_group_title_left_edge() {
    let mut doc = DocState::new("rtl-kanban-ops", 99).expect("doc state");
    doc.workspace
        .create_page(HOME_PAGE_ID, "RTL Kanban Ops", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "RTL Kanban Ops".into(),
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
    let kanban_id = "db-rtl-kanban".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "k-r1".into(),
        BTreeMap::from([("col-done".into(), DatabaseCellSpec::Bool(true))]),
    );
    cells.insert(
        "k-r2".into(),
        BTreeMap::from([("col-done".into(), DatabaseCellSpec::Bool(false))]),
    );
    page.add_block(
        &kanban_id,
        BlockSpec::Database(DatabaseSpec {
            title: "RTL Checkbox Kanban".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    name: "Task".into(),
                    column_type: "title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-done".into(),
                    name: "Done".into(),
                    column_type: "checkbox".into(),
                    data: json!({}),
                },
            ],
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-kb".into(),
                name: "Board".into(),
                mode: "kanban".into(),
                raw: json!({
                    "columns": [
                        { "id": "title", "hide": false },
                        { "id": "col-done", "hide": false }
                    ],
                    "groupBy": { "type": "groupBy", "columnId": "col-done", "name": "checkbox" }
                }),
            }],
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    for (idx, text) in ["Checked card", "Unchecked card"].into_iter().enumerate() {
        page.add_block(
            &format!("k-r{}", idx + 1),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some(&kanban_id),
            None,
            4 + idx as u64,
        )
        .unwrap();
    }
    let (_platform, app, win, hw) = open_custom_database(doc, 1280, 800, Direction::Rtl);

    let (menu_screen, expected_menu_x, lane_right) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let lane_rect = v
                    .flow
                    .database_authoring_hits(&kanban_id)
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. }
                            if bucket_key == "true" =>
                        {
                            Some(h.rect)
                        }
                        _ => None,
                    })
                    .expect("RTL kanban true lane");
                let (add_r, menu_r) = group_header_ops_rects(
                    FlowRect::new(
                        lane_rect.x,
                        lane_rect.y,
                        lane_rect.w,
                        KANBAN_LANE_HEADER_HEIGHT,
                    ),
                    true,
                );
                assert!(
                    menu_r.x < add_r.x,
                    "RTL lane ops must place ⋯ left of + on the left edge: menu={menu_r:?}, add={add_r:?}"
                );
                assert!(
                    (add_r.y - (lane_rect.y + 6.0)).abs() < 0.5,
                    "lane hover ops y must match group_header_ops_rects (top + 6.0 for 36px header)"
                );
                let sr = v
                    .database_local_rect_to_screen(&kanban_id, menu_r, true, w)
                    .expect("RTL menu screen rect");
                let lane_sr = v
                    .database_local_rect_to_screen(&kanban_id, lane_rect, true, w)
                    .expect("RTL lane screen rect");
                (
                    point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5)),
                    sr.x,
                    lane_sr.right(),
                )
            })
        })
        .expect("RTL kanban menu point");

    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: menu_screen,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert!(matches!(
                v.database_hover.target,
                Some(DatabaseHoverTargetKind::KanbanLane {
                    op_hover: Some(KanbanLaneOpHover::Menu),
                    ..
                })
            ));
            let snap = w.frame_snapshot();
            let menu_btn = snap.elements["overlay.kanban_lane_op_menu"].bounds;
            assert!(
                (menu_btn.x - expected_menu_x).abs() <= 1.5,
                "RTL painted ⋯ button must match left-aligned group_header_ops_rects: got {menu_btn:?}, expected x={expected_menu_x}"
            );
            assert!(
                menu_btn.x + menu_btn.width < lane_right - 100.0,
                "RTL ⋯ button must sit on the left edge, not over the right-aligned group title"
            );
        })
        .unwrap();
    });

    hw.simulate_click(menu_screen);
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&kanban_id);
            let menu = st
                .authoring
                .lane_menu
                .as_ref()
                .expect("RTL lane_menu opened");
            assert_eq!(menu.bucket_key, "true");
        })
        .unwrap();
    });
}
