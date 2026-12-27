//! Regression tests for Kanban active-cell geometry after cross-card `Tab`/`Shift+Tab`
//! (`kanban_cell_origin == None`) and active Kanban `date` cell focus border placement.

mod dual_lane;

use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::{FlowRect, FormFactor},
    database::{DatabaseAuthoringHitKind, DatabasePrim, column_icon_name, layout_database_block},
    theme::IconPaint,
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{
    EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, point, px,
};

use super::tests_inline_and_popovers::open_authoring_window;
use crate::{DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme};

fn seed_kanban_two_card_doc(include_date: bool) -> (DocState, String) {
    let mut state = DocState::new("db-kanban-active-cell", 99).expect("doc");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Kanban Active Cell Spec", 1_773_000_000_000)
        .unwrap();
    let db_id = "db-kanban-active-cell".to_string();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Kanban Active Cell Spec".into(),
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
    let opts = json!({
        "options": [{ "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" }]
    });
    let mut cols = vec![
        col("title", "title", "Task", json!({})),
        col("col-status", "select", "Status", opts),
        col(
            "col-budget",
            "number",
            "Budget",
            json!({ "format": "currencyUSD" }),
        ),
    ];
    let mut r1 = BTreeMap::from([
        (
            "col-status".into(),
            DatabaseCellSpec::Text("opt-todo".into()),
        ),
        ("col-budget".into(), DatabaseCellSpec::Number(1200.0)),
    ]);
    let mut r2 = BTreeMap::from([
        (
            "col-status".into(),
            DatabaseCellSpec::Text("opt-todo".into()),
        ),
        ("col-budget".into(), DatabaseCellSpec::Number(3400.0)),
    ]);
    let mut view_cols = vec![
        json!({ "id": "col-status", "hide": true }),
        json!({ "id": "col-budget", "hide": false }),
    ];
    if include_date {
        cols.push(col("col-due", "date", "Due", json!({})));
        r1.insert(
            "col-due".into(),
            DatabaseCellSpec::Number(1_773_000_000_000.0),
        );
        r2.insert(
            "col-due".into(),
            DatabaseCellSpec::Number(1_773_086_400_000.0),
        );
        view_cols.push(json!({ "id": "col-due", "hide": false }));
    }
    let db = DatabaseSpec {
        title: "Kanban Board".into(),
        columns: cols,
        views: vec![DatabaseViewSpec {
            id: "v-kanban".into(),
            name: "Board".into(),
            mode: "kanban".into(),
            raw: json!({
                "columns": view_cols,
                "groupBy": { "type": "groupBy", "columnId": "col-status", "name": "select" }
            }),
        }],
        cells: BTreeMap::from([("row-1".into(), r1), ("row-2".into(), r2)]),
    };
    page.add_block(&db_id, BlockSpec::Database(db), Some("note-1"), None, 3)
        .unwrap();
    for (i, (id, text)) in [("row-1", "Alpha"), ("row-2", "Beta")]
        .into_iter()
        .enumerate()
    {
        let row = BlockSpec::Paragraph {
            text: text.into(),
            paragraph_type: ParagraphType::Text,
        };
        page.add_block(id, row, Some(&db_id), None, 4 + i as u64)
            .unwrap();
    }
    (state, db_id)
}

pub(super) fn assert_rect_approx(actual: FlowRect, expected: FlowRect, label: &str) {
    assert!(
        (actual.x - expected.x).abs() <= 0.5
            && (actual.y - expected.y).abs() <= 0.5
            && (actual.w - expected.w).abs() <= 0.5
            && (actual.h - expected.h).abs() <= 0.5,
        "{label}: actual {actual:?} != expected {expected:?}"
    );
}

pub(super) fn click_in_view(
    v: &mut crate::PlaygroundView,
    w: &mut ui::Window,
    cx: &mut ui::Context<crate::PlaygroundView>,
    pt: ui::Point<ui::Pixels>,
) {
    v.page_mouse_down(
        &MouseDownEvent {
            position: pt,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        },
        w,
        cx,
    );
    v.root_mouse_up(
        &MouseUpEvent {
            position: pt,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        },
        w,
        cx,
    );
}

pub(super) fn edit_cell_hit(
    v: &crate::PlaygroundView,
    db_id: &str,
    row: &str,
    col: &str,
) -> (FlowRect, bool) {
    v.flow
        .database_authoring_hits(db_id)
        .iter()
        .find_map(|h| match &h.kind {
            DatabaseAuthoringHitKind::EditCell {
                row_id, column_id, ..
            } if row_id == row && column_id == col => Some((h.rect, h.scrolls_x)),
            _ => None,
        })
        .expect("EditCell hit")
}

#[test]
fn kanban_cross_card_tab_scalar_geometry_click_and_ime_ltr_and_rtl() {
    let cases = [
        (
            ui::Direction::Ltr,
            false,
            "row-1",
            "col-budget",
            2usize,
            "row-2",
        ),
        (ui::Direction::Ltr, true, "row-2", "title", 1usize, "row-1"),
        (
            ui::Direction::Rtl,
            false,
            "row-1",
            "col-budget",
            2usize,
            "row-2",
        ),
        (ui::Direction::Rtl, true, "row-2", "title", 1usize, "row-1"),
    ];
    for (dir, shift, start_row, start_col, tabs, target_row) in cases {
        let (state, db_id) = seed_kanban_two_card_doc(false);
        let opts = PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        };
        let (platform, app, win, headless) = open_authoring_window(1280, 800, opts, state);
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        let click_at = |pt| {
            app.update(|cx| {
                win.update(cx, |v, w, cx| click_in_view(v, w, cx, pt))
                    .unwrap()
            });
            tick();
        };
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                w.set_root_layout_direction(dir);
                v.set_database_active_view(&db_id, "v-kanban", cx);
            })
            .unwrap();
        });
        tick();

        let (start_pt, prop_rect) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (sr, sx) = edit_cell_hit(v, &db_id, start_row, start_col);
                let s = v.database_local_rect_to_screen(&db_id, sr, sx, w).unwrap();
                let (pr, _) = edit_cell_hit(v, &db_id, target_row, "col-budget");
                (point(px(s.x + s.w * 0.5), px(s.y + s.h * 0.5)), pr)
            })
            .unwrap()
        });
        click_at(start_pt);
        for _ in 0..tabs {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let modifiers = Modifiers {
                        shift,
                        ..Modifiers::default()
                    };
                    let ev = KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers,
                            key: "tab".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    v.editor_key_down(&ev, w, cx);
                    assert!(
                        v.flow
                            .database_active_cell_rect_for(&db_id, "row-missing", "col-budget")
                            .is_none()
                    );
                    assert!(
                        v.flow
                            .database_active_cell_rect_for(&db_id, target_row, "col-missing")
                            .is_none()
                    );
                })
                .unwrap();
            });
            tick();
        }

        let (value_screen, prop_screen) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert!(
                    auth.kanban_cell_origin.is_none(),
                    "origin must clear ({dir:?}, shift={shift})"
                );
                let active = auth.active_cell.as_ref().expect("active scalar cell");
                assert_eq!(
                    (active.row_id.as_str(), active.column_id.as_str()),
                    (target_row, "col-budget")
                );
                let (vr, sx) = v
                    .flow
                    .database_active_cell_rect_for(&db_id, target_row, "col-budget")
                    .expect("active rect");
                if dir == ui::Direction::Ltr {
                    assert!(
                        vr.x >= prop_rect.x + 33.0 - 0.5,
                        "LTR {vr:?} vs {prop_rect:?}"
                    );
                } else {
                    assert!(
                        vr.right() <= prop_rect.right() - 33.0 + 0.5,
                        "RTL {vr:?} vs {prop_rect:?}"
                    );
                }
                let vs = v.database_local_rect_to_screen(&db_id, vr, sx, w).unwrap();
                let ps = v
                    .database_local_rect_to_screen(&db_id, prop_rect, sx, w)
                    .unwrap();
                let (inline_box, _) = v.database_inline_screen_box(w).expect("inline box");
                assert_rect_approx(
                    inline_box,
                    vs,
                    &format!("inline_box ({dir:?}, shift={shift})"),
                );
                let snap = w
                    .frame_snapshot()
                    .elements
                    .get("page.database_cell_focus")
                    .expect("focus snap")
                    .bounds;
                assert_rect_approx(
                    FlowRect::new(snap.x, snap.y, snap.width, snap.height),
                    vs,
                    "focus snap",
                );
                let ime = v
                    .database_authoring_input_bounds(0..0, w)
                    .expect("ime bounds");
                let (ix, iy) = (f32::from(ime.origin.x), f32::from(ime.origin.y));
                let (ir, ib) = (
                    ix + f32::from(ime.size.width),
                    iy + f32::from(ime.size.height),
                );
                assert!(
                    ix >= vs.x - 0.5
                        && ir <= vs.right() + 0.5
                        && iy >= vs.y - 0.5
                        && ib <= vs.bottom() + 0.5
                );
                (vs, ps)
            })
            .unwrap()
        });

        click_at(point(
            px(value_screen.x + 8.0),
            px(value_screen.y + value_screen.h * 0.5),
        ));
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert_eq!(
                    v.selected_text_range(false, w, cx).map(|s| s.range),
                    Some(0..0)
                );
                assert!(v.database_input.is_some());
            })
            .unwrap();
        });

        let icon_x = if dir == ui::Direction::Ltr {
            prop_screen.x + 13.0
        } else {
            prop_screen.right() - 13.0
        };
        click_at(point(px(icon_x), px(prop_screen.y + prop_screen.h * 0.5)));
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                assert!(
                    v.database_input.is_none(),
                    "icon click must exit ({dir:?}, shift={shift})"
                );
                assert!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .active_cell
                        .is_none()
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn kanban_date_cell_picker_keeps_single_focus_border_on_value_rect_ltr_and_rtl() {
    for dir in [ui::Direction::Ltr, ui::Direction::Rtl] {
        let (state, db_id) = seed_kanban_two_card_doc(true);
        let opts = PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        };
        let (platform, app, win, headless) = open_authoring_window(1280, 800, opts, state);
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

        let (prop_rect, click_pt) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (pr, sx) = edit_cell_hit(v, &db_id, "row-1", "col-due");
                let s = v.database_local_rect_to_screen(&db_id, pr, sx, w).unwrap();
                (pr, point(px(s.x + s.w * 0.5), px(s.y + s.h * 0.5)))
            })
            .unwrap()
        });
        app.update(|cx| {
            win.update(cx, |v, w, cx| click_in_view(v, w, cx, click_pt))
                .unwrap()
        });
        tick();

        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let ui_state = v.flow.database_state.state_for(&db_id);
                let active = ui_state
                    .authoring
                    .active_cell
                    .as_ref()
                    .expect("active date");
                assert_eq!(
                    (
                        active.row_id.as_str(),
                        active.column_id.as_str(),
                        active.col_type.as_str()
                    ),
                    ("row-1", "col-due", "date")
                );
                assert!(v.database_input.is_none());
                let (vr, _) = v
                    .flow
                    .database_active_cell_rect_for(&db_id, "row-1", "col-due")
                    .expect("date value_rect");
                let snap = v.shared_page_snapshot().unwrap();
                let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                    panic!("db")
                };
                let palette = v.theme.palette();
                let width = v.flow_layout().unwrap().block(&db_id).unwrap().body.width;
                let out = layout_database_block(
                    db,
                    &ui_state,
                    width,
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
                let date_icon = IconPaint::named(column_icon_name("date"));
                let icon_rect = out
                    .prims
                    .iter()
                    .find_map(|p| match p {
                        DatabasePrim::Icon { rect, icon, .. }
                            if prop_rect.contains(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
                                && icon.svg_str() == date_icon.svg_str() =>
                        {
                            Some(*rect)
                        }
                        _ => None,
                    })
                    .expect("date icon");
                let brand_quads: Vec<FlowRect> = out
                    .prims
                    .iter()
                    .filter_map(|p| match p {
                        DatabasePrim::Quad {
                            rect,
                            border: Some(b),
                            ..
                        } if *b == palette.brand
                            && rect.w <= prop_rect.w + 0.5
                            && rect.h <= prop_rect.h + 0.5
                            && prop_rect.contains(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5) =>
                        {
                            Some(*rect)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    brand_quads.len(),
                    1,
                    "expected 1 blue border ({dir:?}): {brand_quads:?}"
                );
                assert_rect_approx(brand_quads[0], vr, "date focus border");
                if dir == ui::Direction::Ltr {
                    assert!(brand_quads[0].x >= icon_rect.right() + 12.0 - 0.5);
                } else {
                    assert!(brand_quads[0].right() <= icon_rect.x - 12.0 + 0.5);
                }
            })
            .unwrap();
        });
    }
}
