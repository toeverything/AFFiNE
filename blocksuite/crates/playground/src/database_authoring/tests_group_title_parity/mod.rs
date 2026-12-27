mod clock_and_refs;
mod sticky_header;
mod wide_and_rtl;

use std::collections::BTreeMap;
use std::rc::Rc;

use blocksuite_editor::{
    FormFactor,
    block_flow::FlowRect,
    database::{
        DatabaseHitKind, DatabasePrim, column_icon_name, group_header_ops_rects,
        layout_database_block,
    },
    theme::{IconPaint, icons},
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
    AppContext, Application, Bounds, Direction, HeadlessPlatform, Modifiers, MouseMoveEvent,
    PlatformInput, WindowBounds, WindowOptions, point, px, size,
};

use super::hover::{DatabaseHoverTargetKind, KanbanLaneOpHover};
use super::tests_kanban_and_richtext::{linked_page_attrs, undo_key_event};
use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView, register_bundled_fonts,
    room_client::DocState,
};

fn build_group_title_doc() -> (DocState, String, String) {
    let mut doc = DocState::new("group-title-parity", 42).expect("doc state");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Group Title Parity", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Group Title Parity".into(),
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

    let status_col = DatabaseColumnSpec {
        id: "col-status".into(),
        name: "Status".into(),
        column_type: "select".into(),
        data: json!({
            "options": [
                { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" },
                { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                { "id": "opt-blocked", "value": "Blocked", "color": "var(--affine-tag-red)" }
            ]
        }),
    };
    let done_col = DatabaseColumnSpec {
        id: "col-done".into(),
        name: "Done".into(),
        column_type: "checkbox".into(),
        data: json!({}),
    };
    let title_col = DatabaseColumnSpec {
        id: "title".into(),
        name: "Task".into(),
        column_type: "title".into(),
        data: json!({}),
    };

    let make_cells = |prefix: &str| {
        let mut cells = BTreeMap::new();
        for (idx, (status, checked)) in
            [("opt-done", true), ("opt-done", true), ("opt-todo", false)]
                .into_iter()
                .enumerate()
        {
            cells.insert(
                format!("{prefix}-r{}", idx + 1),
                BTreeMap::from([
                    (
                        "col-status".to_string(),
                        DatabaseCellSpec::Text(status.into()),
                    ),
                    ("col-done".to_string(), DatabaseCellSpec::Bool(checked)),
                ]),
            );
        }
        cells
    };

    let table_id = "db-table".to_string();
    let kanban_id = "db-kanban".to_string();

    page.add_block(
        &table_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Grouped Table".into(),
            columns: vec![title_col.clone(), status_col.clone(), done_col.clone()],
            cells: make_cells("t"),
            views: vec![
                DatabaseViewSpec {
                    id: "v-table-status".into(),
                    name: "By Status".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 220 },
                            { "id": "col-status", "width": 140 },
                            { "id": "col-done", "width": 100 }
                        ],
                        "groupBy": { "type": "groupBy", "columnId": "col-status", "name": "select" }
                    }),
                },
                DatabaseViewSpec {
                    id: "v-table-done".into(),
                    name: "By Done".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 220 },
                            { "id": "col-status", "width": 140 },
                            { "id": "col-done", "width": 100 }
                        ],
                        "groupBy": { "type": "groupBy", "columnId": "col-done", "name": "checkbox" }
                    }),
                },
            ],
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    for (idx, text) in [
        "Ship group title",
        "Polish checkbox lane",
        "Audit RTL mirror",
    ]
    .into_iter()
    .enumerate()
    {
        page.add_block(
            &format!("t-r{}", idx + 1),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some(&table_id),
            None,
            10 + idx as u64,
        )
        .unwrap();
    }

    page.add_block(
        &kanban_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Checkbox Kanban".into(),
            columns: vec![title_col, status_col, done_col],
            cells: make_cells("k"),
            views: vec![DatabaseViewSpec {
                id: "v-kanban-done".into(),
                name: "Board".into(),
                mode: "kanban".into(),
                raw: json!({
                    "columns": [
                        { "id": "title", "hide": false },
                        { "id": "col-status", "hide": false },
                        { "id": "col-done", "hide": true }
                    ],
                    "groupBy": { "type": "groupBy", "columnId": "col-done", "name": "checkbox" }
                }),
            }],
        }),
        Some("p-note"),
        None,
        20,
    )
    .unwrap();
    for (idx, text) in [
        "Ship group title",
        "Polish checkbox lane",
        "Audit RTL mirror",
    ]
    .into_iter()
    .enumerate()
    {
        page.add_block(
            &format!("k-r{}", idx + 1),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some(&kanban_id),
            None,
            30 + idx as u64,
        )
        .unwrap();
    }

    (doc, table_id, kanban_id)
}

fn open_group_title_view(
    theme: PlaygroundTheme,
    dir: Direction,
) -> (
    Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
    String,
    String,
) {
    let (doc, table_id, kanban_id) = build_group_title_doc();
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let cell = Rc::new(std::cell::RefCell::new(None));
    let out = cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let _ = register_bundled_fonts(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(1280.0), px(800.0)),
            ))),
            ..WindowOptions::default()
        };
        let win = cx
            .open_window(options, move |w, cx| {
                w.set_root_layout_direction(dir);
                cx.new(|cx| {
                    let mut v = PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme,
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
    (platform, app, win, hw, table_id, kanban_id)
}

fn database_prims(
    v: &PlaygroundView,
    db_id: &str,
    dir: Direction,
    w: &ui::Window,
) -> Vec<DatabasePrim> {
    let snap = v.shared_page_snapshot().expect("page snapshot");
    let BlockContent::Database(db) = &snap.block(db_id).expect("db block").content else {
        panic!("expected database block");
    };
    let ui_state = v.flow.database_state.state_for(db_id).clone();
    let width = v
        .flow_layout()
        .expect("flow layout")
        .block(db_id)
        .expect("block layout")
        .body
        .width;
    layout_database_block(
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
    )
    .prims
}

fn prims_in_band(prims: &[DatabasePrim], band: FlowRect) -> Vec<&DatabasePrim> {
    prims
        .iter()
        .filter(|p| {
            let (x, y) = match p {
                DatabasePrim::Quad { rect, .. }
                | DatabasePrim::Icon { rect, .. }
                | DatabasePrim::Chevron { rect, .. } => {
                    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
                }
                DatabasePrim::Text { x, y, .. } | DatabasePrim::Rich { x, y, .. } => (*x, *y + 8.0),
            };
            x >= band.x - 1.0
                && x <= band.right() + 1.0
                && y >= band.y - 1.0
                && y <= band.bottom() + 1.0
        })
        .collect()
}

#[test]
fn table_and_kanban_group_title_select_and_checkbox_parity_ltr_and_rtl() {
    for dir in [Direction::Ltr, Direction::Rtl] {
        let rtl = dir.is_rtl();
        let (_platform, app, win, hw, table_id, kanban_id) =
            open_group_title_view(PlaygroundTheme::Light, dir);

        // 1. Table grouped by `select`: no `"Done (2)"`, leading 16x16 property icon, separate
        //    20x20 count badge, hidden count when 0 rows, strict LTR/RTL order.
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let hits = v.database_hits(&table_id);
                let done_rect = hits
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key } if group_key == "opt-done" => {
                            Some(h.rect)
                        }
                        _ => None,
                    })
                    .expect("opt-done group header");
                let blocked_rect = hits
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key }
                            if group_key == "opt-blocked" =>
                        {
                            Some(h.rect)
                        }
                        _ => None,
                    })
                    .expect("opt-blocked group header");

                let prims = database_prims(v, &table_id, dir, w);
                let done_prims = prims_in_band(&prims, done_rect);

                let chev_x = done_prims
                    .iter()
                    .find_map(|p| match p {
                        DatabasePrim::Chevron { rect, .. } => Some(rect.x),
                        _ => None,
                    })
                    .expect("chevron");
                let prop_icon_x = done_prims
                    .iter()
                    .find_map(|p| match p {
                        DatabasePrim::Icon { rect, icon, .. }
                            if (rect.w - 16.0).abs() < 0.5
                                && icon.svg_str()
                                    == IconPaint::named(column_icon_name("select")).svg_str() =>
                        {
                            Some(rect.x)
                        }
                        _ => None,
                    })
                    .expect("16x16 select property icon");
                let count_quad = done_prims
                    .iter()
                    .find_map(|p| match p {
                        DatabasePrim::Quad { rect, .. }
                            if (rect.w - 20.0).abs() < 0.5 && (rect.h - 20.0).abs() < 0.5 =>
                        {
                            Some(*rect)
                        }
                        _ => None,
                    })
                    .expect("20x20 count badge");
                let pill_quad = done_prims
                    .iter()
                    .find_map(|p| match p {
                        DatabasePrim::Quad { rect, .. }
                            if rect.h >= 19.0
                                && rect.w > 22.0
                                && rect.w < done_rect.w - 20.0 =>
                        {
                            Some(*rect)
                        }
                        _ => None,
                    })
                    .expect("tag pill");

                // Value text and count text are two separate primitives (inside pill & count badge),
                // not a single concatenated `"Done (2)"` text run.
                let text_pts: Vec<(f32, f32)> = done_prims
                    .iter()
                    .filter_map(|p| match p {
                        DatabasePrim::Text { x, y, .. } => Some((*x, *y + 6.0)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    text_pts.len(),
                    2,
                    "dir={dir:?}: expected separate value text + count text prims, got {text_pts:?}"
                );
                assert!(
                    text_pts.iter().any(|&(x, y)| pill_quad.contains(x, y))
                        && text_pts.iter().any(|&(x, y)| count_quad.contains(x, y)),
                    "dir={dir:?}: value text must sit in pill and count text in 20x20 badge"
                );

                let (add_op, menu_op) = group_header_ops_rects(done_rect, rtl);
                if rtl {
                    assert!(
                        menu_op.right() <= add_op.x
                            && add_op.right() <= count_quad.x
                            && count_quad.right() <= pill_quad.x
                            && pill_quad.right() <= prop_icon_x
                            && prop_icon_x + 16.0 <= chev_x,
                        "RTL order mismatch: menu={menu_op:?} add={add_op:?} count={count_quad:?} pill={pill_quad:?} icon={prop_icon_x} chev={chev_x}"
                    );
                } else {
                    assert!(
                        chev_x + 14.0 <= prop_icon_x
                            && prop_icon_x + 16.0 <= pill_quad.x
                            && pill_quad.right() <= count_quad.x
                            && count_quad.right() <= add_op.x
                            && add_op.right() <= menu_op.x,
                        "LTR order mismatch: chev={chev_x} icon={prop_icon_x} pill={pill_quad:?} count={count_quad:?} add={add_op:?} menu={menu_op:?}"
                    );
                }

                // 0-row group hides the 20x20 count badge completely (only 1 text prim for pill).
                let blocked_prims = prims_in_band(&prims, blocked_rect);
                let blocked_text_count = blocked_prims
                    .iter()
                    .filter(|p| matches!(p, DatabasePrim::Text { .. }))
                    .count();
                assert_eq!(
                    blocked_text_count, 1,
                    "dir={dir:?}: 0-row group must hide count badge text"
                );
                assert!(
                    !blocked_prims.iter().any(|p| matches!(
                        p,
                        DatabasePrim::Quad { rect, .. }
                            if (rect.w - 20.0).abs() < 0.5 && (rect.h - 20.0).abs() < 0.5
                    )),
                    "dir={dir:?}: 0-row group must not paint a 20x20 count quad"
                );
            }).unwrap();
        });

        // 2. Kanban grouped by `checkbox`: 16x16 property icon + 20x20 checkbox icon + column
        //    name `"Done"` + 20x20 count badge; never `"Checked"`/`"Unchecked"` pill quads.
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let prims = database_prims(v, &kanban_id, dir, w);
                let checked_20 = prims.iter().any(|p| matches!(
                    p,
                    DatabasePrim::Icon { rect, icon, .. }
                        if (rect.w - 20.0).abs() < 0.5
                            && icon.svg_str() == icons::CHECKBOX_CHECKED_SOLID.svg
                ));
                let unchecked_20 = prims.iter().any(|p| matches!(
                    p,
                    DatabasePrim::Icon { rect, icon, .. }
                        if (rect.w - 20.0).abs() < 0.5
                            && icon.svg_str() == icons::CHECKBOX_UNCHECKED.svg
                ));
                assert!(
                    checked_20 && unchecked_20,
                    "dir={dir:?}: checkbox Kanban lanes must paint 20x20 checked and unchecked icons"
                );
            }).unwrap();
        });

        // 3. Switch Table to `By Done` (`checkbox` group) and verify same shared primitive.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_database_active_view(&table_id, "v-table-done", cx);
            })
            .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let hits = v.database_hits(&table_id);
                let true_rect = hits
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key } if group_key == "true" => {
                            Some(h.rect)
                        }
                        _ => None,
                    })
                    .expect("true checkbox group header");
                let prims = database_prims(v, &table_id, dir, w);
                let true_prims = prims_in_band(&prims, true_rect);
                assert!(
                    true_prims.iter().any(|p| matches!(
                        p,
                        DatabasePrim::Icon { rect, icon, .. }
                            if (rect.w - 20.0).abs() < 0.5
                                && icon.svg_str() == icons::CHECKBOX_CHECKED_SOLID.svg
                    )),
                    "dir={dir:?}: Table checkbox true group must paint 20x20 checked icon"
                );
                // Checkbox group header must NOT paint a colored tag pill quad around the label.
                let has_tag_pill = true_prims.iter().any(|p| {
                    matches!(
                        p,
                        DatabasePrim::Quad { rect, .. }
                            if rect.h >= 19.0
                                && rect.w > 22.0
                                && rect.w < true_rect.w - 20.0
                    )
                });
                assert!(
                    !has_tag_pill,
                    "dir={dir:?}: Table checkbox group must not render a Checked pill"
                );
                assert!(
                    true_prims.iter().any(|p| matches!(
                        p,
                        DatabasePrim::Quad { rect, .. }
                            if (rect.w - 20.0).abs() < 0.5 && (rect.h - 20.0).abs() < 0.5
                    )),
                    "dir={dir:?}: Table checkbox true group must paint 20x20 count badge"
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn table_group_header_hover_add_and_menu_ops_do_not_collapse_group() {
    let (_platform, app, win, hw, table_id, _) =
        open_group_title_view(PlaygroundTheme::Light, Direction::Ltr);

    let (done_rect, add_screen, menu_screen, title_screen) = app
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
                    .expect("opt-done group rect");
                let (add_r, menu_r) = group_header_ops_rects(group_rect, false);
                let to_pt = |r: FlowRect| {
                    let sr = v
                        .database_local_rect_to_screen(&table_id, r, scrolls_x, w)
                        .expect("screen rect");
                    point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
                };
                let title_r = FlowRect::new(group_rect.x + 8.0, group_rect.y, 40.0, group_rect.h);
                (group_rect, to_pt(add_r), to_pt(menu_r), to_pt(title_r))
            })
        })
        .expect("query group rects");
    assert!(done_rect.w > 120.0);

    // Hover `+` -> reveals TableGroup hover target and snapshot buttons.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_screen,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(matches!(
                v.database_hover.target,
                Some(DatabaseHoverTargetKind::TableGroup {
                    op_hover: Some(KanbanLaneOpHover::AddStart),
                    ..
                })
            ));
        })
    })
    .unwrap();
    app.update(|cx| {
        win.update(cx, |_, w, _| {
            let snap = w.frame_snapshot();
            assert!(snap.elements.contains_key("overlay.table_group_op_add"));
            assert!(snap.elements.contains_key("overlay.table_group_op_menu"));
        })
    })
    .unwrap();

    // Click `+` -> adds a row in `opt-done` without collapsing the group.
    hw.simulate_click(add_screen);
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let db = v.database_data(&table_id).expect("db");
            assert_eq!(db.rows.len(), 4, "clicking + must add a row");
            assert!(
                !v.flow
                    .database_state
                    .state_for(&table_id)
                    .collapsed_groups
                    .contains("opt-done"),
                "clicking + must not collapse the group"
            );
            v.dismiss_database_transient_on_escape(w, cx);
            v.flow
                .database_state
                .authoring_mut(&table_id)
                .dismiss_popovers();
        })
        .unwrap();
    });
    hw.request_frame();

    // Hover `⋯` and click -> opens `lane_menu` without collapsing the group.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: menu_screen,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(menu_screen);
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&table_id);
            let menu = st.authoring.lane_menu.as_ref().expect("lane_menu opened");
            assert_eq!(menu.column_id, "col-status");
            assert_eq!(menu.bucket_key, "opt-done");
            assert!(
                !st.collapsed_groups.contains("opt-done"),
                "clicking ⋯ must not collapse the group"
            );
            v.flow
                .database_state
                .authoring_mut(&table_id)
                .dismiss_popovers();
        })
        .unwrap();
    });
    hw.request_frame();

    // Clicking the chevron/title area still collapses the group as expected.
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: title_screen,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(title_screen);
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(
                v.flow
                    .database_state
                    .state_for(&table_id)
                    .collapsed_groups
                    .contains("opt-done"),
                "clicking group header outside +/⋯ must toggle collapse"
            );
        })
        .unwrap();
    });
}
