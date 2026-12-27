//! Overflow and inline-edit tests on one Table + Calendar database:
//! - Desktop `"N More"` overflow view popover toggle (`true -> false`), `Escape` dismissal,
//!   mutual exclusion with `Filter`/`Sort`/`GroupBy` toolbar panels, clicking an overflow view item
//!   to switch active view, and single-source `database_overflow_tabs` across unnamed views;
//! - Table row grip and row drag under horizontal grid scroll (`scroll_x > 0`): the grip stays in
//!   the fixed left gutter, a row drag keeps `scroll_x`, and the drop line clips to the grid;
//! - Multi-week Calendar event inline editing (`calendar_day_index`), aligning the inline editor
//!   and hidden underlying chip label on whichever week segment was clicked while keeping all
//!   other week segments' titles visible.

use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        ActiveToolbarPanel, DatabaseAuthoringHitKind, DatabaseHitKind, DatabasePrim,
        DatabaseViewAction,
    },
};
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use serde_json::json;
use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, room_client::DocState};

use super::{
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_inline_and_popovers::open_authoring_window,
};

pub(super) fn build_roadmap_doc() -> (DocState, String) {
    let mut doc = DocState::new("db-roadmap", 88).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Roadmap", 1_773_000_000_000)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Roadmap".into(),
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
    let db_id = "db-roadmap".to_string();
    let mut cells = BTreeMap::new();
    // Span `r1` across Sat 2026-03-07 .. Tue 2026-03-10 (`1_772_841_600_000` .. `1_773_100_800_000`)
    // so Calendar view renders two distinct week segments in March 2026.
    cells.insert(
        "r1".into(),
        BTreeMap::from([
            ("c-status".into(), DatabaseCellSpec::Text("opt-todo".into())),
            ("c-due".into(), DatabaseCellSpec::Integer(1_772_841_600_000)),
            ("c-end".into(), DatabaseCellSpec::Integer(1_773_100_800_000)),
        ]),
    );
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Release Roadmap".into(),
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
                            { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                            { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "c-due".into(),
                    column_type: "date".into(),
                    name: "Start".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "c-end".into(),
                    column_type: "date".into(),
                    name: "End".into(),
                    data: json!({}),
                },
            ],
            // Include unnamed views (`""`) so `"Table View"` / `"Kanban View"` fallback labels
            // overflow on narrow desktop (`390px`) and test single-source `database_overflow_tabs`.
            views: vec![
                DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Main Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 260 },
                            { "id": "c-status", "width": 240 },
                            { "id": "c-due", "width": 240 },
                            { "id": "c-end", "width": 240 }
                        ]
                    }),
                },
                DatabaseViewSpec {
                    id: "v-cal".into(),
                    name: "Release Calendar".into(),
                    mode: "calendar".into(),
                    raw: json!({
                        "date": {
                            "startColumnId": "c-due",
                            "endColumnId": "c-end"
                        }
                    }),
                },
                DatabaseViewSpec {
                    id: "v-unnamed-table".into(),
                    name: String::new(),
                    mode: "table".into(),
                    raw: json!({}),
                },
                DatabaseViewSpec {
                    id: "v-unnamed-kanban".into(),
                    name: String::new(),
                    mode: "kanban".into(),
                    raw: json!({
                        "groupBy": {
                            "type": "groupBy",
                            "columnId": "c-status",
                            "name": "select"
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
    page.add_block(
        "r1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Ship Wiring".into(),
        },
        Some(&db_id),
        None,
        4,
    )
    .unwrap();
    page.add_block(
        "r2",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Draft Notes".into(),
        },
        Some(&db_id),
        None,
        5,
    )
    .unwrap();
    page.stop_capturing().unwrap();
    (doc, db_id)
}

#[test]
fn database_right_edge_is_reachable_at_752_px() {
    use DatabaseAuthoringHitKind as Hit;

    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) =
        open_authoring_window(1280, 800, PlaygroundOptions::default(), state);
    let tick = || {
        headless.request_frame();
        platform.run_until_parked();
    };
    for (view_id, end_control, expected_scroll, expected_right) in [
        ("v-table", Hit::AddColumn, 284.0, 1028.0),
        (
            "v-unnamed-kanban",
            Hit::View(DatabaseViewAction::OpenAddGroup),
            128.0,
            872.0,
        ),
    ] {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_database_active_view(&db_id, view_id, cx)
            })
            .unwrap()
        });
        tick();
        let (scroll, origin, targets) = app.update(|cx| {
            win.update(cx, |view, window, _| {
                let layout = view.flow_layout().unwrap();
                let block = layout.block(&db_id).unwrap();
                assert_eq!(block.body.width, 752.0);
                let scroll = block.body.code_scroll.expect("horizontal overflow");
                assert_eq!(scroll.max_x, expected_scroll);
                let hits = view.database_authoring_hits(&db_id);
                let control = hits.iter().find(|hit| hit.kind == end_control).unwrap();
                assert!(control.scrolls_x);
                assert_eq!(control.rect.right(), expected_right);
                let mut targets = vec![control.rect];
                let lanes: Vec<_> = hits
                    .iter()
                    .filter(|hit| matches!(hit.kind, Hit::KanbanLaneDropTarget { .. }))
                    .map(|hit| hit.rect)
                    .collect();
                if view_id == "v-unnamed-kanban" {
                    assert_eq!(
                        lanes.iter().map(|r| r.x).collect::<Vec<_>>(),
                        [8.0, 288.0, 568.0]
                    );
                    assert_eq!(lanes[2].w, 260.0);
                    assert!(lanes[2].right() > scroll.area.right());
                    targets.push(lanes[2]);
                } else {
                    assert_eq!(control.rect.w, 40.0);
                }
                assert!(control.rect.x > scroll.area.right());
                let origin = view
                    .database_local_rect_to_screen(&db_id, scroll.area, false, window)
                    .unwrap();
                (scroll, origin, targets)
            })
            .unwrap()
        });
        headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(origin.x + origin.w * 0.5), px(origin.y + 20.0)),
            delta: ScrollDelta::Pixels(point(px(-10_000.0), px(0.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
        tick();
        app.update(|cx| {
            win.update(cx, |view, window, _| {
                assert_eq!(view.database_block_scroll_x(&db_id, Some(scroll)), expected_scroll);
                for local in targets {
                    let screen = view.database_local_rect_to_screen(&db_id, local, true, window)
                        .unwrap();
                    assert_eq!(screen.w, local.w);
                    assert!(screen.x >= origin.x && screen.right() <= origin.right());
                }
                eprintln!("{view_id}: viewport=752 max_scroll={expected_scroll} control_right={expected_right} visible_right={}", expected_right - expected_scroll);
            })
            .unwrap()
        });
    }
}

/// The database primitives the view paints for `db_id` this frame: the block is laid out again
/// with the exact inputs the page layout used, and the authoring hits are checked to match the
/// ones the view hit-tests against.
pub(super) fn rendered_view_prims(
    v: &crate::PlaygroundView,
    w: &ui::Window,
    db_id: &str,
) -> Vec<DatabasePrim> {
    let layout = v.flow_layout().expect("layout");
    let width = layout.block(db_id).expect("db block").body.width;
    let st = v.flow.database_state.state_for(db_id);
    let db = v.database_snapshot_data(db_id).expect("db data");
    let offset_at = v.utc_offset_resolver();
    let out = blocksuite_editor::database::layout_database_block(
        &db,
        &st,
        width,
        v.theme,
        ui::Direction::Ltr,
        ui_i18n::Locale::En,
        v.form_factor,
        v.flow.database_state.mobile_readonly,
        v.flow.database_state.clock_ms,
        &offset_at,
        &v.page_titles,
        w,
    );
    let view_hits: Vec<FlowRect> = v
        .flow
        .database_authoring_hits(db_id)
        .iter()
        .map(|h| h.rect)
        .collect();
    let laid_hits: Vec<FlowRect> = out.authoring_hits.iter().map(|h| h.rect).collect();
    assert_eq!(
        laid_hits, view_hits,
        "re-laid database must match the painted frame"
    );
    out.prims
}

#[test]
fn more_views_popover_toggles_escapes_and_switches_view() {
    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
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

    let more_center = || {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
                let layout = v.flow_layout().expect("layout");
                let block = layout.block(&db_id).expect("db block");
                let hit = v
                    .flow
                    .database_hits(&db_id)
                    .iter()
                    .find(|h| matches!(h.kind, DatabaseHitKind::ToggleMoreViews))
                    .expect("ToggleMoreViews hit");
                point(
                    px(geom.column_x + block.x + hit.rect.x + hit.rect.w * 0.5),
                    px(crate::TOPBAR_HEIGHT + block.y + hit.rect.y + hit.rect.h * 0.5 - v.scroll_y),
                )
            })
            .unwrap()
        })
    };

    // 1. Click `N More` -> opens; click `N More` again -> closes cleanly (`true -> false`).
    let pt = more_center();
    headless.simulate_click(pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert!(v.flow.database_state.state_for(&db_id).more_views_open);
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v
                .database_popover_overlay(&layout, w)
                .expect("More popover overlay");
            assert!(v.flow.database_overflow_tabs(&db_id).len() >= 2);
            let switch_ids: Vec<&str> = overlay
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::SwitchView { view_id } => Some(view_id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(switch_ids.len(), 4);
            assert_eq!(switch_ids[0], "v-table");
            assert_eq!(switch_ids[3], "v-unnamed-kanban");
        })
        .unwrap();
    });
    headless.simulate_click(pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert!(
                !v.flow.database_state.state_for(&db_id).more_views_open,
                "second click on N More button must toggle More menu closed"
            );
            let layout = v.flow_layout().unwrap();
            assert!(v.database_popover_overlay(&layout, w).is_none());
        })
        .unwrap();
    });

    // 2. Open `N More` -> press `Escape` -> closes cleanly.
    headless.simulate_click(pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(v.flow.database_state.state_for(&db_id).more_views_open);
            let esc = ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            v.editor_key_down(&esc, w, cx);
            assert!(w.default_prevented());
            assert!(
                !v.flow.database_state.state_for(&db_id).more_views_open,
                "Escape must dismiss open More views popover"
            );
        })
        .unwrap();
    });
    tick();

    // 3. Open `N More` -> click `Filter` -> `More` closes immediately so dismissing `Filter`
    //    never resurrects `More`.
    headless.simulate_click(pt);
    tick();
    let filter_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            v.database_authoring_hit_screen_center(&db_id, w, |k| {
                matches!(k, DatabaseAuthoringHitKind::ToolbarToggleFilter)
            })
            .map(|(x, y)| point(px(x), px(y)))
            .expect("Filter button")
        })
        .unwrap()
    });
    headless.simulate_click(filter_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let st = v.flow.database_state.state_for(&db_id);
            assert!(
                !st.more_views_open,
                "opening Filter must immediately clear more_views_open"
            );
            assert_eq!(st.authoring.toolbar_panel, Some(ActiveToolbarPanel::Filter));
            let esc = ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            v.editor_key_down(&esc, w, cx);
            assert!(w.default_prevented());
            let after = v.flow.database_state.state_for(&db_id);
            assert!(!after.more_views_open);
            assert!(after.authoring.toolbar_panel.is_none());
        })
        .unwrap();
    });
    tick();

    // 4. Open `N More` -> click the last overflow item (`v-unnamed-kanban`) -> switches view & closes.
    let pt = more_center();
    headless.simulate_click(pt);
    tick();
    let (target_view_id, item_pt) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
            let (vid, rect) = overlay
                .hits
                .iter()
                .rev()
                .find_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::SwitchView { view_id } => {
                        Some((view_id.clone(), h.rect))
                    }
                    _ => None,
                })
                .expect("overflow item");
            (vid, point(px(rect.x + 28.0), px(rect.y + rect.h * 0.5)))
        })
        .unwrap()
    });
    headless.simulate_click(item_pt);
    tick();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&db_id);
            assert!(!st.more_views_open);
            assert_eq!(
                st.active_view_id.as_deref(),
                Some(target_view_id.as_str()),
                "clicking an item in N More popover must switch active view"
            );
        })
        .unwrap();
    });
}

#[test]
fn multi_week_calendar_event_inline_edit_aligns_chip_segment_and_preserves_other_week_label() {
    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        1024,
        820,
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
        win.update(cx, |v, _, cx| {
            v.set_database_active_view(&db_id, "v-cal", cx);
        })
        .unwrap();
    });
    tick();
    headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(512.0), px(400.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    }));
    tick();

    let segments: Vec<(i64, FlowRect, ui::Point<ui::Pixels>)> = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let layout = v.flow_layout().unwrap();
            let block = layout.block(&db_id).unwrap();
            v.flow
                .database_authoring_hits(&db_id)
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index }
                        if row_id == "r1" =>
                    {
                        Some((
                            *day_index,
                            h.rect,
                            point(
                                px(geom.column_x + block.x + h.rect.x + 18.0),
                                px(crate::TOPBAR_HEIGHT + block.y + h.rect.y + h.rect.h * 0.5
                                    - v.scroll_y),
                            ),
                        ))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap()
    });
    assert_eq!(
        segments.len(),
        2,
        "2-week March event must emit 2 CalendarDragEventStart week segments"
    );
    assert!(
        (segments[0].1.y - segments[1].1.y).abs() > 40.0,
        "Week 1 and Week 2 segments must be on distinct calendar rows"
    );

    let chip_label_ys = |v: &crate::PlaygroundView, w: &ui::Window| -> Vec<f32> {
        rendered_view_prims(v, w, &db_id)
            .iter()
            .filter_map(|p| match p {
                DatabasePrim::Text {
                    y, clip: Some(c), ..
                } if (c.h - 22.0).abs() < 0.1 => Some(*y),
                _ => None,
            })
            .collect()
    };

    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert_eq!(
                chip_label_ys(v, w).len(),
                2,
                "both week segments must render chip labels when idle"
            );
        })
        .unwrap();
    });

    // Click Week 1 segment -> opens desktop CenterPeek; then open inline editor on Week 1
    // segment and verify it overlays Week 1 while Week 2 keeps its label primitive.
    headless.simulate_click(segments[0].2);
    tick();
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
        "clicking a desktop Calendar event segment must open CenterPeek"
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.close_database_record_sheet(cx);
            let auth = v.flow.database_state.authoring_mut(&db_id);
            auth.dismiss_popovers();
            auth.active_cell = Some(blocksuite_editor::database::ActiveCellEditor {
                row_id: "r1".to_string(),
                column_id: "title".to_string(),
                col_type: "title".to_string(),
                draft: "Multi-week".to_string(),
                error: None,
                select_filter: String::new(),
                calendar_day_index: Some(segments[0].0),
            });
            v.sync_database_authoring_input(Some(w), cx);
            cx.notify();
        })
        .unwrap();
    });
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let st = v.flow.database_state.state_for(&db_id);
            assert_eq!(
                st.authoring
                    .active_cell
                    .as_ref()
                    .and_then(|e| e.calendar_day_index),
                Some(segments[0].0)
            );
            let (box_rect, _) = v.database_inline_screen_box(w).expect("week 1 inline box");
            assert!(
                (box_rect.y - f32::from(segments[0].2.y)).abs() < 16.0,
                "clicking Week 1 segment must place inline editor on Week 1 row"
            );
            let ys = chip_label_ys(v, w);
            assert_eq!(ys.len(), 1);
            assert!(
                (ys[0] - segments[1].1.y).abs() < 20.0,
                "Week 2 segment must remain visible while editing Week 1"
            );
        })
        .unwrap();
    });

    // Switch inline editor to Week 2 segment -> overlays Week 2 while Week 1 keeps its label!
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let auth = v.flow.database_state.authoring_mut(&db_id);
            auth.dismiss_popovers();
            auth.active_cell = Some(blocksuite_editor::database::ActiveCellEditor {
                row_id: "r1".to_string(),
                column_id: "title".to_string(),
                col_type: "title".to_string(),
                draft: "Multi-week".to_string(),
                error: None,
                select_filter: String::new(),
                calendar_day_index: Some(segments[1].0),
            });
            v.sync_database_authoring_input(Some(w), cx);
            cx.notify();
        })
        .unwrap();
    });
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let st = v.flow.database_state.state_for(&db_id);
            assert_eq!(
                st.authoring
                    .active_cell
                    .as_ref()
                    .and_then(|e| e.calendar_day_index),
                Some(segments[1].0)
            );
            let (box_rect, _) = v.database_inline_screen_box(w).expect("week 2 inline box");
            assert!(
                (box_rect.y - f32::from(segments[1].2.y)).abs() < 16.0,
                "clicking Week 2 segment must place inline editor on Week 2 row"
            );
            let ys = chip_label_ys(v, w);
            assert_eq!(ys.len(), 1);
            assert!(
                (ys[0] - segments[0].1.y).abs() < 20.0,
                "Week 1 segment must remain visible while editing Week 2"
            );
        })
        .unwrap();
    });
}

#[test]
fn table_row_grip_under_horizontal_scroll_stays_in_fixed_gutter_keeps_scroll_and_clips_drop_line() {
    let (state, db_id) = build_roadmap_doc();
    let (platform, app, win, headless) = open_authoring_window(
        640,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: crate::FormFactor::Desktop,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let scroll_x = || {
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            v.flow_layout()
                .and_then(|l| l.block(&db_id).and_then(|b| b.body.code_scroll))
                .map_or(0.0, |cs| v.overlays.code_scroll_x_for(&db_id, cs))
        })
    };
    let snapshot = || {
        app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap()
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.scroll_database_x(&db_id, 40.0, cx))
            .unwrap()
    });
    tick();
    assert_eq!(scroll_x(), 40.0);

    // Block screen origin, grid area, and unscrolled row bands of `r1` / `r2`.
    let (origin_x, origin_y, area, r1, r2) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let layout = v.flow_layout().unwrap();
            let block = layout.block(&db_id).unwrap();
            let cs = block.body.code_scroll.expect("table overflows at 640 px");
            assert!(cs.max_x > 40.0);
            let rows =
                super::dnd_table::collect_table_row_rects(v.flow.database_authoring_hits(&db_id));
            let row = |id: &str| rows.iter().find(|(r, _)| *r == id).expect("row").1;
            (
                geom.column_x + block.x,
                crate::TOPBAR_HEIGHT + block.y - v.scroll_y,
                cs.area,
                row("r1"),
                row("r2"),
            )
        })
        .unwrap()
    });
    let grip_x = origin_x + r1.x - 23.0;
    let r1_y = origin_y + r1.y + r1.h * 0.5;

    // 1. Hovering the left gutter paints the grip right beside the grid's fixed left edge.
    mouse_move(&headless, grip_x, r1_y, false);
    tick();
    let snap = snapshot();
    let grip = &snap
        .elements
        .get("overlay.table_row_drag_handle")
        .expect("row grip painted under scroll_x = 40")
        .bounds;
    assert!(
        (grip.x - (origin_x + r1.x - 28.0)).abs() < 0.5 && grip.x + grip.width <= origin_x + r1.x,
        "grip must sit in the fixed gutter left of the row (row x {}), got {grip:?}",
        origin_x + r1.x
    );

    // 2. Dragging the grip below `r2` reorders the row and never scrolls the grid sideways.
    mouse_down(&headless, grip_x, r1_y);
    let below_r2 = origin_y + r2.bottom() - 2.0;
    for step in 1..=4 {
        mouse_move(
            &headless,
            grip_x,
            r1_y + (below_r2 - r1_y) * step as f32 / 4.0,
            true,
        );
    }
    tick();
    assert_eq!(scroll_x(), 40.0, "a row drag must keep scroll_x");
    let snap = snapshot();
    assert!(snap.elements.contains_key("overlay.table_row_drag_ghost"));
    let line = &snap
        .elements
        .get("overlay.table_row_drop_indicator")
        .expect("row drop line")
        .bounds;
    assert!(
        line.x >= origin_x + area.x - 0.5 && line.x + line.width <= origin_x + area.right() + 0.5,
        "scrolled row drop line must clip to the grid area {area:?}, got {line:?}"
    );
    mouse_up(&headless, grip_x, below_r2);
    tick();
    assert_eq!(scroll_x(), 40.0);
    let order = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .database_snapshot_data(&db_id)
            .unwrap()
            .rows
            .iter()
            .map(|r| r.row_id.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(order, vec!["r2".to_string(), "r1".to_string()]);
}
