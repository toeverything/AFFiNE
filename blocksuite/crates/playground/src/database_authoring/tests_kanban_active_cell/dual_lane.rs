//! Regression tests for multi-select grouped Kanban dual-lane rows during cross-card
//! `Tab`/`Shift+Tab` navigation, ensuring only a single lane activates and owns focus.

use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::{FlowRect, FormFactor},
    database::{DatabaseAuthoringHitKind, DatabasePrim, layout_database_block},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{KeyDownEvent, Keystroke, Modifiers, point, px};

use super::{assert_rect_approx, click_in_view, edit_cell_hit};
use crate::{
    DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
    database_authoring::tests_inline_and_popovers::open_authoring_window,
};

fn seed_kanban_multi_select_dual_lane_doc() -> (DocState, String) {
    let mut state = DocState::new("db-kanban-dual-lane", 101).expect("doc");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Kanban Dual Lane", 1_773_000_000_000)
        .unwrap();
    let db_id = "db-kanban-dual-lane".to_string();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Kanban Dual Lane".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note-1",
        BlockSpec::Note { xywh: None },
        Some("p-root"),
        None,
        2,
    )
    .unwrap();
    let col = |id: &str, ty: &str, name: &str, data| DatabaseColumnSpec {
        id: id.into(),
        column_type: ty.into(),
        name: name.into(),
        data,
    };
    let opts = json!({ "options": [
        { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
        { "id": "opt-blocked", "value": "Blocked", "color": "var(--affine-tag-red)" },
        { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
    ]});
    let mk_row = |tags: &[&str], budget: f64, due: i64| {
        BTreeMap::from([
            (
                "col-tags".into(),
                DatabaseCellSpec::MultiSelect(tags.iter().map(|s| (*s).into()).collect()),
            ),
            ("col-budget".into(), DatabaseCellSpec::Number(budget)),
            ("col-due".into(), DatabaseCellSpec::Integer(due)),
        ])
    };
    let cells = BTreeMap::from([
        (
            "r1".into(),
            mk_row(&["opt-todo", "opt-done"], 1200.0, 1_773_057_600_000),
        ),
        (
            "r2".into(),
            mk_row(&["opt-todo"], 3400.0, 1_773_144_000_000),
        ),
        (
            "r3".into(),
            mk_row(&["opt-blocked"], 5600.0, 1_773_230_400_000),
        ),
    ]);
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Board".into(),
            columns: vec![
                col("col-tags", "multi-select", "Tags", opts),
                col("col-budget", "number", "Budget", json!({})),
                col("col-due", "date", "Due", json!({})),
            ],
            views: vec![DatabaseViewSpec {
                id: "v-kanban".into(),
                name: "Kanban".into(),
                mode: "kanban".into(),
                raw: json!({
                    "columns": [
                        { "id": "col-tags", "hide": true },
                        { "id": "col-due", "hide": false },
                        { "id": "col-budget", "hide": false }
                    ],
                    "groupBy": { "type": "groupBy", "columnId": "col-tags", "name": "multi-select" }
                }),
            }],
            cells,
        }),
        Some("note-1"),
        None,
        3,
    )
    .unwrap();
    for (idx, (rid, title)) in [("r3", "BlockedOnly"), ("r1", "Shared"), ("r2", "TodoOnly")]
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
    (state, db_id)
}

#[test]
fn kanban_multi_select_dual_lane_cross_card_tab_activates_single_lane_ltr_and_rtl() {
    let cases = [
        (
            ui::Direction::Ltr,
            "r2",
            "title",
            true,
            1usize,
            "col-budget",
            "opt-todo",
        ),
        (
            ui::Direction::Ltr,
            "r2",
            "title",
            true,
            2usize,
            "col-due",
            "opt-todo",
        ),
        (
            ui::Direction::Rtl,
            "r2",
            "title",
            true,
            1usize,
            "col-budget",
            "opt-todo",
        ),
        (
            ui::Direction::Rtl,
            "r2",
            "title",
            true,
            2usize,
            "col-due",
            "opt-todo",
        ),
        (
            ui::Direction::Ltr,
            "r3",
            "col-budget",
            false,
            2usize,
            "col-due",
            "opt-todo",
        ),
        (
            ui::Direction::Rtl,
            "r3",
            "col-budget",
            false,
            2usize,
            "col-due",
            "opt-todo",
        ),
    ];
    for (dir, start_row, start_col, shift, tabs, target_col, expected_lane) in cases {
        let (state, db_id) = seed_kanban_multi_select_dual_lane_doc();
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            800,
            PlaygroundOptions {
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
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                w.set_root_layout_direction(dir);
                v.set_database_active_view(&db_id, "v-kanban", cx);
            })
            .unwrap();
        });
        tick();

        let start_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (sr, sx) = edit_cell_hit(v, &db_id, start_row, start_col);
                let s = v.database_local_rect_to_screen(&db_id, sr, sx, w).unwrap();
                point(px(s.x + s.w * 0.5), px(s.y + s.h * 0.5))
            })
            .unwrap()
        });
        app.update(|cx| {
            win.update(cx, |v, w, cx| click_in_view(v, w, cx, start_pt))
                .unwrap();
        });
        tick();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert!(
                    auth.active_cell
                        .as_ref()
                        .is_some_and(|a| a.row_id == start_row && a.column_id == start_col),
                    "click must activate {start_row}.{start_col} ({dir:?}), got {:?}",
                    auth.active_cell
                );
            })
            .unwrap();
        });

        for _ in 0..tabs {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let ev = KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers {
                                shift,
                                ..Modifiers::default()
                            },
                            key: "tab".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    v.editor_key_down(&ev, w, cx);
                })
                .unwrap();
            });
            tick();
        }

        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                let active = auth.active_cell.as_ref().expect("active cell");
                assert_eq!(active.row_id, "r1", "{dir:?} {start_row}->{target_col}");
                assert_eq!(active.column_id, target_col);
                assert_eq!(
                    auth.kanban_cell_origin.as_deref(),
                    Some(expected_lane),
                    "dual-lane row must pin to single lane ({dir:?} {start_row}->{target_col})"
                );

                let lane_rect = |key: &str| {
                    v.flow
                        .database_authoring_hits(&db_id)
                        .iter()
                        .find_map(|h| match &h.kind {
                            DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                                bucket_key, ..
                            } if bucket_key == key => Some(h.rect),
                            _ => None,
                        })
                        .expect("lane drop target")
                };
                let active_lane = lane_rect(expected_lane);
                let other_lane = lane_rect("opt-done");
                let hits: Vec<FlowRect> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::EditCell {
                            row_id, column_id, ..
                        } if row_id == "r1" && column_id == target_col => Some(h.rect),
                        _ => None,
                    })
                    .collect();
                assert_eq!(hits.len(), 2, "r1 appears in 2 visible lanes");
                let active_hit = *hits
                    .iter()
                    .find(|r| active_lane.contains(r.x + 1.0, r.y + 1.0))
                    .expect("active lane hit");
                let other_hit = *hits
                    .iter()
                    .find(|r| other_lane.contains(r.x + 1.0, r.y + 1.0))
                    .expect("other lane hit");
                let (vr, _) = v
                    .flow
                    .database_active_cell_rect_for(&db_id, "r1", target_col)
                    .expect("active cell rect");
                assert_rect_approx(
                    active_hit,
                    vr,
                    "active lane EditCell narrowed to value_rect",
                );
                assert!(
                    other_hit.w >= vr.w + 25.0,
                    "inactive lane must retain full prop_rect width: other={} vs active={}",
                    other_hit.w,
                    vr.w
                );

                let snap = v.snapshot.as_ref().unwrap().clone();
                let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                    unreachable!()
                };
                let ui_state = v.flow.database_state.state_for(&db_id);
                let out = layout_database_block(
                    db,
                    &ui_state,
                    v.flow_layout().unwrap().block(&db_id).unwrap().body.width,
                    v.theme,
                    dir,
                    v.locale(),
                    FormFactor::Desktop,
                    false,
                    0,
                    &|_| 0,
                    &BTreeMap::new(),
                    w,
                );
                let palette = v.theme.palette();
                let other_has_text = out.prims.iter().any(|p| match p {
                    DatabasePrim::Text { x, y, .. } => {
                        other_hit.contains(*x + 2.0, *y + other_hit.h * 0.5)
                    }
                    _ => false,
                });
                assert!(
                    other_has_text,
                    "inactive opt-done card must still paint normal text"
                );
                let other_brand_quads = out
                    .prims
                    .iter()
                    .filter(|p| match p {
                        DatabasePrim::Quad {
                            rect,
                            border: Some(b),
                            ..
                        } if *b == palette.brand
                            && other_hit.contains(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5) =>
                        {
                            true
                        }
                        _ => false,
                    })
                    .count();
                assert_eq!(
                    other_brand_quads, 0,
                    "inactive opt-done card must have 0 blue borders"
                );
                if target_col == "col-due" {
                    let total_date_borders = out
                        .prims
                        .iter()
                        .filter(|p| match p {
                            DatabasePrim::Quad {
                                rect,
                                border: Some(b),
                                ..
                            } if *b == palette.brand
                                && rect.w <= other_hit.w + 0.5
                                && rect.h <= other_hit.h + 0.5 =>
                            {
                                true
                            }
                            _ => false,
                        })
                        .count();
                    assert_eq!(
                        total_date_borders, 1,
                        "globally exactly 1 date focus border"
                    );
                    let anchor = out.popover_anchor.expect("date popover anchor");
                    assert!(
                        (anchor.rect.x - vr.x).abs() <= 40.0 && (anchor.rect.y - vr.y).abs() <= 2.0,
                        "date popover anchor must land on active opt-todo card"
                    );
                }
            })
            .unwrap();
        });
    }
}
