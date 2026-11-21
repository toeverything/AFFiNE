//! Regression tests for database popover Z-order (`rendered_scene().quads`) and
//! overlapping hit-testing over database hover tools in Page and Edgeless Active Note modes.

use std::{collections::BTreeMap, rc::Rc};

use blocksuite_editor::database::{
    ActiveCellEditor, ColumnMenuState, DatabaseAuthoringHitKind as Hit, DatabaseViewAction,
};
use blocksuite_playground_doc::{
    read::DatabaseCellValue,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{SnapshotRect, audit_frame_snapshot};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, room_client::DocState,
};

use super::hover::DatabaseHoverTargetKind;
use super::tests::read_db;
use super::tests_dnd_motion::mouse_down;
use super::tests_inline_and_popovers::open_authoring_window;

const INITIAL_DUE_DAY: i64 = 1_772_928_000_000 / 86_400_000;

fn build_zorder_doc() -> (DocState, String, String) {
    let mut state = DocState::new("db-popover-zorder", 107).expect("new doc");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Database Popover Z-Order", 1_773_000_000_000)
        .unwrap();
    let note_id = "p-note".to_string();
    let db_id = "db-zorder".to_string();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Database Popover Z-Order".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            &note_id,
            BlockSpec::Note {
                xywh: Some("[0,0,760,900]".into()),
            },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        for i in 0..13 {
            page.add_block(
                &format!("p-fill-{i}"),
                BlockSpec::Paragraph {
                    text: format!("Context line {}", i + 1),
                    paragraph_type: ParagraphType::Text,
                },
                Some(&note_id),
                None,
                10,
            )
            .unwrap();
        }
        let cells = BTreeMap::from([
            (
                "row-1".into(),
                BTreeMap::from([
                    (
                        "col-status".into(),
                        DatabaseCellSpec::Text("opt-doing".into()),
                    ),
                    (
                        "col-due".into(),
                        DatabaseCellSpec::Integer(INITIAL_DUE_DAY * 86_400_000),
                    ),
                ]),
            ),
            (
                "row-2".into(),
                BTreeMap::from([
                    (
                        "col-status".into(),
                        DatabaseCellSpec::Text("opt-todo".into()),
                    ),
                    (
                        "col-due".into(),
                        DatabaseCellSpec::Integer((INITIAL_DUE_DAY + 4) * 86_400_000),
                    ),
                ]),
            ),
        ]);
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Z-Order Check".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Task".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" },
                                { "id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-orange)" },
                                { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-due".into(),
                        column_type: "date".into(),
                        name: "Due".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 460 },
                            { "id": "col-due", "width": 120 },
                            { "id": "col-status", "width": 120 }
                        ]
                    }),
                }],
                cells,
            }),
            Some(&note_id),
            None,
            10,
        )
        .unwrap();
        for (rid, title) in [("row-1", "Ship Z-order fix"), ("row-2", "Verify CI")] {
            page.add_block(
                rid,
                BlockSpec::Paragraph {
                    text: title.into(),
                    paragraph_type: ParagraphType::Text,
                },
                Some(&db_id),
                None,
                10,
            )
            .unwrap();
        }
    }
    (state, note_id, db_id)
}

#[derive(Clone, Copy, Debug)]
enum PopoverCase {
    Date,
    Select,
    ColumnMenu,
}

fn rect_intersection_center(a: SnapshotRect, b: SnapshotRect) -> Option<(f32, f32)> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    (x1 - x0 > 1.0 && y1 - y0 > 1.0).then_some(((x0 + x1) * 0.5, (y0 + y1) * 0.5))
}

fn quad_matching_bounds(window: &ui::Window, rect: SnapshotRect) -> ui::DrawOrder {
    window
        .rendered_scene()
        .quads
        .iter()
        .filter(|q| {
            (q.bounds.origin.x.0 - rect.x).abs() <= 1.0
                && (q.bounds.origin.y.0 - rect.y).abs() <= 1.0
                && (q.bounds.size.width.0 - rect.width).abs() <= 1.0
                && (q.bounds.size.height.0 - rect.height).abs() <= 1.0
        })
        .map(|q| q.order)
        .max()
        .unwrap_or_else(|| panic!("no rendered quad matching {rect:?}"))
}

fn assert_popover_zorder_and_hit_for_mode(mode: PlaygroundMode) {
    for case in [
        PopoverCase::Date,
        PopoverCase::Select,
        PopoverCase::ColumnMenu,
    ] {
        let (state, note_id, db_id) = build_zorder_doc();
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            800,
            PlaygroundOptions {
                mode,
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        tick();

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_calendar_clock(Some(Rc::new(|| (1_773_057_600_000, 0))));
                if mode == PlaygroundMode::Edgeless {
                    // Position the Note so the bottom database sits near the bottom of the 800px
                    // viewport, forcing popovers to flip upward over the view toolbar.
                    v.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                    assert!(v.edgeless_begin_inline_edit(&note_id, w, cx));
                }
                v.flow.database_state.toggle_row_selected(&db_id, "row-1");
                v.update_database_authoring(
                    &db_id,
                    |a| match case {
                        PopoverCase::Date | PopoverCase::Select => {
                            let (col_id, col_type) = match case {
                                PopoverCase::Date => ("col-due", "date"),
                                PopoverCase::Select => ("col-status", "select"),
                                PopoverCase::ColumnMenu => unreachable!(),
                            };
                            a.active_cell = Some(ActiveCellEditor {
                                row_id: "row-1".into(),
                                column_id: col_id.into(),
                                col_type: col_type.into(),
                                draft: String::new(),
                                error: None,
                                select_filter: String::new(),
                                calendar_day_index: None,
                            });
                        }
                        PopoverCase::ColumnMenu => {
                            a.column_menu = Some(ColumnMenuState {
                                column_id: "col-due".into(),
                                rename_draft: "Due".into(),
                                type_submenu_open: false,
                            });
                        }
                    },
                    cx,
                );
            })
            .unwrap();
        });
        tick();

        // Find the exact positive-area overlap point between the popover action and the database
        // view toolbar, hover it, and verify `PopoverItem` isolation.
        let (click_pt, picked_day, picked_option) = app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let (_, layout, _) = v.active_overlay_target().unwrap();
                let (_, overlay) = v.database_popover_overlay(&layout, w).expect("popover");
                let toolbar_rects: Vec<_> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter(|h| h.kind.view_tool_icon().is_some())
                    .filter_map(|h| v.database_local_rect_to_screen(&db_id, h.rect, false, w))
                    .map(|r| SnapshotRect::new(r.x, r.y, r.w, r.h))
                    .collect();
                assert!(!toolbar_rects.is_empty(), "expected view tool hit rects");

                let mut picked_day = None;
                let mut picked_option = None;
                let overlap_pt = overlay.hits.iter().find_map(|hit| {
                    let is_target = match case {
                        PopoverCase::Date => matches!(
                            hit.kind,
                            Hit::View(DatabaseViewAction::DatePickerPick { day_index })
                                if day_index != INITIAL_DUE_DAY
                        ),
                        PopoverCase::Select => matches!(
                            hit.kind,
                            Hit::SelectToggleOption { ref option_id, .. }
                                if option_id != "opt-doing"
                        ),
                        PopoverCase::ColumnMenu => matches!(
                            hit.kind,
                            Hit::ColumnMenuDelete { ref column_id } if column_id == "col-due"
                        ),
                    };
                    if !is_target {
                        return None;
                    }
                    let hr = SnapshotRect::new(hit.rect.x, hit.rect.y, hit.rect.w, hit.rect.h);
                    toolbar_rects
                        .iter()
                        .find_map(|tr| rect_intersection_center(hr, *tr))
                        .inspect(|_| match &hit.kind {
                            Hit::View(DatabaseViewAction::DatePickerPick { day_index }) => {
                                picked_day = Some(*day_index);
                            }
                            Hit::SelectToggleOption { option_id, .. } => {
                                picked_option = Some(option_id.clone());
                            }
                            _ => {}
                        })
                });

                let click_pt = match (case, overlap_pt) {
                    (PopoverCase::Date | PopoverCase::Select, Some(pt)) => pt,
                    (PopoverCase::Date | PopoverCase::Select, None) => panic!(
                        "{mode:?} {case:?}: expected positive-area overlap between target action and view toolbar"
                    ),
                    (PopoverCase::ColumnMenu, Some(pt)) => pt,
                    (PopoverCase::ColumnMenu, None) => {
                        let delete_hit = overlay
                            .hits
                            .iter()
                            .find(|h| {
                                matches!(
                                    h.kind,
                                    Hit::ColumnMenuDelete { ref column_id } if column_id == "col-due"
                                )
                            })
                            .expect("ColumnMenuDelete hit");
                        (
                            delete_hit.rect.x + delete_hit.rect.w * 0.5,
                            delete_hit.rect.y + delete_hit.rect.h * 0.5,
                        )
                    }
                };

                v.update_database_hover(Some(click_pt), w, cx);
                assert!(
                    matches!(
                        v.database_hover.target,
                        Some(DatabaseHoverTargetKind::PopoverItem { .. })
                    ),
                    "{mode:?} {case:?}: hover at {click_pt:?} must hit PopoverItem, got {:?}",
                    v.database_hover.target
                );
                (click_pt, picked_day, picked_option)
            })
            .unwrap()
        });
        tick();

        // 1. Real paint order (Z-order) via `rendered_scene().quads`:
        //    locate `*.toolbar.new_record` and `overlay.database_popover` quads, assert positive-area
        //    intersection, and assert `tool_order < popover_order`.
        app.update(|cx| {
            win.update(cx, |_, w, _| {
                let frame = w.frame_snapshot().clone();
                let violations = audit_frame_snapshot(&frame);
                assert!(violations.is_empty(), "{mode:?} {case:?}: {violations:#?}");

                let popover_bounds = frame
                    .elements
                    .get("overlay.database_popover")
                    .expect("overlay.database_popover snapshot")
                    .bounds;
                let tool_bounds = frame
                    .elements
                    .iter()
                    .find(|(k, _)| k.ends_with(".toolbar.new_record"))
                    .expect("toolbar.new_record snapshot")
                    .1
                    .bounds;
                assert!(
                    rect_intersection_center(tool_bounds, popover_bounds).is_some(),
                    "{mode:?} {case:?}: expected positive-area overlap between toolbar.new_record ({tool_bounds:?}) and overlay.database_popover ({popover_bounds:?})"
                );
                let tool_order = quad_matching_bounds(w, tool_bounds);
                let popover_order = quad_matching_bounds(w, popover_bounds);
                assert!(
                    tool_order < popover_order,
                    "{mode:?} {case:?}: toolbar.new_record quad order ({tool_order}) must be < overlay.database_popover quad order ({popover_order})"
                );
            })
            .unwrap()
        });

        // 2. Hit-testing: clicking the overlapping point must trigger the exact popover action
        //    and must not fall through to the underlying database toolbar.
        let before_rows = app.update(|cx| {
            win.update(cx, |v, _, _| read_db(v, &db_id).rows.len())
                .unwrap()
        });
        mouse_down(&headless, click_pt.0, click_pt.1);
        tick();

        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let db = read_db(v, &db_id);
                assert_eq!(
                    db.rows.len(),
                    before_rows,
                    "{mode:?} {case:?}: clicking overlapping popover must not trigger + New Record"
                );
                let st = v.flow.database_state.state_for(&db_id);
                assert!(
                    st.authoring.toolbar_panel.is_none(),
                    "{mode:?} {case:?}: clicking overlapping popover must not open toolbar panel"
                );
                match case {
                    PopoverCase::Date => {
                        let day = picked_day.expect("picked_day");
                        assert_eq!(
                            db.cells
                                .get(&("row-1".into(), "col-due".into()))
                                .and_then(|v| v.as_i64()),
                            Some(day * 86_400_000),
                            "{mode:?}: overlapping click must pick date day {day}"
                        );
                    }
                    PopoverCase::Select => {
                        let expected = picked_option.expect("picked_option");
                        assert_eq!(
                            db.cells.get(&("row-1".into(), "col-status".into())),
                            Some(&DatabaseCellValue::Text(expected.clone())),
                            "{mode:?}: overlapping click must select {expected}"
                        );
                    }
                    PopoverCase::ColumnMenu => {
                        assert!(
                            !db.columns.iter().any(|c| c.id == "col-due"),
                            "{mode:?}: ColumnMenuDelete must remove col-due"
                        );
                        assert!(db.columns.iter().any(|c| c.id == "title"));
                        assert!(db.columns.iter().any(|c| c.id == "col-status"));
                        assert!(
                            st.authoring.column_menu.is_none(),
                            "{mode:?}: ColumnMenuDelete must close column_menu"
                        );
                    }
                }
            })
            .unwrap()
        });
    }
}

#[test]
fn page_date_and_select_popovers_paint_above_hover_tools_and_capture_overlapping_clicks() {
    assert_popover_zorder_and_hit_for_mode(PlaygroundMode::Page);
}

#[test]
fn edgeless_active_note_date_and_select_popovers_paint_above_hover_tools_and_capture_clicks() {
    assert_popover_zorder_and_hit_for_mode(PlaygroundMode::Edgeless);
}
