//! Regressions for W21-J R3 P1-1:
//! - Desktop wide Table sticky group headers (LTR scroll_x=200, LTR frozen column, RTL initial_x)
//! - Touch RTL wide Table 0px header alignment (`header_x - initial_x == 8.0`)

use std::collections::BTreeMap;

use blocksuite_editor::{
    FormFactor,
    database::{
        DatabaseHitKind, DatabasePrim, DatabaseUiState, group_header_ops_rects,
        layout_database_block,
    },
};
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use serde_json::json;
use ui::{Direction, Modifiers, MouseMoveEvent, PlatformInput, point, px};

use super::wide_and_rtl::open_custom_database;
use crate::{HOME_PAGE_ID, PlaygroundTheme, room_client::DocState};

pub(super) fn seed_db_doc(
    name: &str,
    seed: u64,
    db_id: &str,
    spec: DatabaseSpec,
    extra_pages: &[(&str, &str)],
) -> DocState {
    let mut doc = DocState::new(name, seed).expect("doc state");
    doc.workspace.create_page(HOME_PAGE_ID, name, 1).unwrap();
    for (idx, &(pid, title)) in extra_pages.iter().enumerate() {
        doc.workspace
            .create_page(pid, title, 2 + idx as i64)
            .unwrap();
    }
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page { title: name.into() },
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
    page.add_block(db_id, BlockSpec::Database(spec), Some("p-note"), None, 3)
        .unwrap();
    doc
}

pub(super) fn add_row(doc: &mut DocState, db_id: &str, row_id: &str, text: &str, ts: u64) {
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        row_id,
        BlockSpec::Paragraph {
            text: text.into(),
            paragraph_type: ParagraphType::Text,
        },
        Some(db_id),
        None,
        ts,
    )
    .unwrap();
}

fn build_wide_grouped_table_doc() -> (DocState, String) {
    let mut columns = vec![
        DatabaseColumnSpec {
            id: "title".into(),
            name: "Task".into(),
            column_type: "title".into(),
            data: json!({}),
        },
        DatabaseColumnSpec {
            id: "c-status".into(),
            name: "Status".into(),
            column_type: "select".into(),
            data: json!({
                "options": [{
                    "id": "opt-long",
                    "value": "Very Long Sticky Group Header Title For Frozen Column Check",
                    "color": "var(--affine-tag-blue)"
                }]
            }),
        },
    ];
    let mut view_cols = vec![
        json!({"id": "title", "width": 200}),
        json!({"id": "c-status", "width": 240}),
    ];
    for idx in 1..=6 {
        let col_id = format!("c-extra-{idx}");
        columns.push(DatabaseColumnSpec {
            id: col_id.clone(),
            name: format!("Extra {idx}"),
            column_type: "rich-text".into(),
            data: json!({}),
        });
        view_cols.push(json!({"id": col_id, "width": 220}));
    }
    let db_id = "db-wide-sticky".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "r-1".into(),
        BTreeMap::from([("c-status".into(), DatabaseCellSpec::Text("opt-long".into()))]),
    );
    let mut doc = seed_db_doc(
        "w21j-r3-wide-sticky",
        51,
        &db_id,
        DatabaseSpec {
            title: "Wide Sticky".into(),
            columns,
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": view_cols,
                    "groupBy": {
                        "type": "groupBy",
                        "columnId": "c-status",
                        "name": "select",
                        "hideEmpty": true
                    }
                }),
            }],
        },
        &[],
    );
    add_row(&mut doc, &db_id, "r-1", "Alpha Task", 4);
    let _ = doc
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .stop_capturing();
    (doc, db_id)
}

#[test]
fn desktop_wide_table_sticky_group_header_ltr_scroll_frozen_and_rtl_initial_and_touch_rtl_zero_drift()
 {
    // 1. Desktop LTR wide table with frozen first column + scroll_x = 200.0
    {
        let (doc, db_id) = build_wide_grouped_table_doc();
        let (_platform, app, win, hw) = open_custom_database(doc, 1000, 760, Direction::Ltr);

        let (add_screen, toggle_rect, max_scroll_x) = app
            .update(|cx| {
                win.update(cx, |v, w, cx| {
                    let (_, layout, _) = v.active_overlay_target().expect("wide db overlay target");
                    let block = layout.block(&db_id).expect("wide db block");
                    let scroll_cfg = block.body.code_scroll.expect("wide table code_scroll");
                    assert!(scroll_cfg.max_x > 250.0, "table must overflow horizontally");
                    let sticky = block.body.sticky_prim_ranges();
                    assert!(
                        !sticky.is_empty(),
                        "Desktop grouped Table must record sticky_prim_ranges"
                    );
                    for range in sticky {
                        assert!(
                            range.start > 0 && range.end > range.start,
                            "sticky range {range:?} must be shifted past outer_bg and non-empty"
                        );
                    }
                    v.overlays.set_code_scroll_x(&db_id, 200.0);
                    cx.notify();

                    let hits = v.database_hits(&db_id);
                    let toggles: Vec<_> = hits
                        .iter()
                        .filter(|h| matches!(h.kind, DatabaseHitKind::ToggleGroup { .. }))
                        .collect();
                    assert_eq!(
                        toggles.len(),
                        1,
                        "must not duplicate ToggleGroup on frozen col"
                    );
                    assert!(
                        !toggles[0].scrolls_x,
                        "Desktop ToggleGroup must be unscrolled (sticky)"
                    );
                    let (add_r, _) = group_header_ops_rects(toggles[0].rect, false);
                    let sr = v
                        .database_local_rect_to_screen(&db_id, add_r, false, w)
                        .expect("unscrolled add_r screen rect");
                    (
                        point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5)),
                        toggles[0].rect,
                        scroll_cfg.max_x,
                    )
                })
            })
            .expect("LTR wide table state");

        hw.request_frame();
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: add_screen,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_v, w, _| {
                let snap = w.frame_snapshot();
                assert!(
                    snap.elements.contains_key("overlay.table_group_op_add"),
                    "scrolled LTR wide table (scroll_x=200, max={max_scroll_x}) must show sticky + op at {toggle_rect:?}"
                );
                assert!(snap.elements.contains_key("overlay.table_group_op_menu"));
            })
            .unwrap();
        });
    }

    // 2. Desktop RTL wide table initial frame (initial_x = max_scroll_x)
    {
        let (doc, db_id) = build_wide_grouped_table_doc();
        let (_platform, app, win, hw) = open_custom_database(doc, 1000, 760, Direction::Rtl);

        let menu_screen = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    let (_, layout, _) = v
                        .active_overlay_target()
                        .expect("RTL wide db overlay target");
                    let block = layout.block(&db_id).expect("RTL wide db block");
                    let scroll_cfg = block.body.code_scroll.expect("RTL wide table code_scroll");
                    assert!(
                        scroll_cfg.max_x > 250.0
                            && (scroll_cfg.initial_x - scroll_cfg.max_x).abs() < 0.01,
                        "RTL wide table must start at initial_x == max_scroll_x: {scroll_cfg:?}"
                    );
                    assert!(!block.body.sticky_prim_ranges().is_empty());
                    let toggle = v
                        .database_hits(&db_id)
                        .iter()
                        .find(|h| matches!(h.kind, DatabaseHitKind::ToggleGroup { .. }))
                        .expect("RTL ToggleGroup");
                    assert!(
                        !toggle.scrolls_x,
                        "Desktop RTL ToggleGroup must stay sticky"
                    );
                    let (_, menu_r) = group_header_ops_rects(toggle.rect, true);
                    let sr = v
                        .database_local_rect_to_screen(&db_id, menu_r, false, w)
                        .expect("RTL sticky menu screen rect");
                    point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
                })
            })
            .expect("RTL wide table point");

        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: menu_screen,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_v, w, _| {
                assert!(
                    w.frame_snapshot()
                        .elements
                        .contains_key("overlay.table_group_op_menu"),
                    "RTL wide table initial frame must show sticky ⋯ op"
                );
            })
            .unwrap();
        });
    }

    // 3. Touch RTL wide table: 0px drift (`header_x - initial_x == start_x == 8.0`)
    {
        let (doc, db_id) = build_wide_grouped_table_doc();
        let (_platform, app, win, _hw) = open_custom_database(doc, 420, 800, Direction::Rtl);
        app.update(|cx| {
            win.update(cx, |v, window, _| {
                let data = v.database_data(&db_id).expect("db data");
                let out = layout_database_block(
                    &data,
                    &DatabaseUiState::default(),
                    390.0,
                    PlaygroundTheme::Light,
                    Direction::Rtl,
                    blocksuite_editor::i18n::Locale::En,
                    FormFactor::Phone,
                    false,
                    0,
                    &|_| 0,
                    &BTreeMap::new(),
                    window,
                );
                assert!(
                    out.sticky_prim_ranges.is_empty(),
                    "Touch must not emit sticky_prim_ranges"
                );
                let scroll_cfg = out.code_scroll.expect("Touch RTL wide table code_scroll");
                assert!(scroll_cfg.initial_x > 0.0);
                let toggle = out
                    .hits
                    .iter()
                    .find(|h| matches!(h.kind, DatabaseHitKind::ToggleGroup { .. }))
                    .expect("Touch RTL ToggleGroup");
                assert!(toggle.scrolls_x);
                assert!(
                    ((toggle.rect.x - scroll_cfg.initial_x) - 8.0).abs() < 0.01,
                    "Touch RTL header_x - initial_x must equal 8.0 (0px drift): rect={:?}, initial_x={}",
                    toggle.rect,
                    scroll_cfg.initial_x
                );
                assert!(out.prims.iter().any(|p| matches!(
                    p,
                    DatabasePrim::Quad { rect, .. } if rect.h <= 1.1 && rect.w > 1000.0
                )));
            })
            .unwrap();
        });
    }
}
