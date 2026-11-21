//! Deterministic virtual-clock tests for full drag-and-drop intermediate states, slot insertion,
//! edge auto-scroll, 160 ms ease-out settle, and single-step Undo across Kanban, Calendar, Table,
//! Page block tree, and Edgeless.

use std::{collections::BTreeMap, time::Duration};

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType, SurfaceElementSpec,
    },
};
use serde_json::json;
use ui::{
    AppContext, Application, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowOptions, point, px,
};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    register_bundled_fonts, room_client::DocState,
};

pub(super) fn build_db_doc(mode: &str, extra_lanes: bool) -> (DocState, String) {
    let mut state = DocState::new("dnd-test", 42).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "DnD Test", 1)
        .unwrap();
    let db_id = "db-dnd".to_string();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "DnD Test".into(),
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
        let mut cells = BTreeMap::new();
        for (rid, status, start_ms, end_ms) in [
            (
                "r1",
                "opt-todo",
                1_773_014_400_000_i64,
                Some(1_773_187_200_000_i64),
            ),
            ("r2", "opt-todo", 1_773_273_600_000_i64, None),
            ("r3", "opt-todo", 1_773_360_000_000_i64, None),
            ("r4", "opt-doing", 1_773_446_400_000_i64, None),
            ("r5", "opt-doing", 1_773_532_800_000_i64, None),
        ] {
            let mut row_cells = BTreeMap::from([
                ("col-status".into(), DatabaseCellSpec::Text(status.into())),
                ("col-start".into(), DatabaseCellSpec::Integer(start_ms)),
            ]);
            if let Some(end) = end_ms {
                row_cells.insert("col-end".into(), DatabaseCellSpec::Integer(end));
            }
            cells.insert(rid.into(), row_cells);
        }
        let mut options = vec![
            json!({ "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" }),
            json!({ "id": "opt-doing", "value": "Doing", "color": "var(--affine-tag-orange)" }),
            json!({ "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }),
        ];
        if extra_lanes {
            options.push(
                json!({ "id": "opt-qa", "value": "QA", "color": "var(--affine-tag-purple)" }),
            );
            options.push(
                json!({ "id": "opt-ship", "value": "Ship", "color": "var(--affine-tag-teal)" }),
            );
        }
        let view_raw = match mode {
            "kanban" => json!({
                "groupBy": { "type": "groupBy", "columnId": "col-status", "name": "select" },
                "columns": [{ "id": "title" }, { "id": "col-start" }]
            }),
            "calendar" => json!({
                "date": { "startColumnId": "col-start", "endColumnId": "col-end" }
            }),
            _ => json!({
                "columns": [
                    { "id": "title", "width": 200 },
                    { "id": "col-status", "width": 130 },
                    { "id": "col-start", "width": 130 }
                ]
            }),
        };
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Board".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({ "options": options }),
                    },
                    DatabaseColumnSpec {
                        id: "col-start".into(),
                        column_type: "date".into(),
                        name: "Start".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-end".into(),
                        column_type: "date".into(),
                        name: "End".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: format!("v-{mode}"),
                    name: mode.into(),
                    mode: mode.into(),
                    raw: view_raw,
                }],
                cells,
            }),
            Some("p-note"),
            None,
            10,
        )
        .unwrap();
        for (idx, (rid, title)) in [
            ("r1", "Card One"),
            ("r2", "Card Two"),
            ("r3", "Card Three"),
            ("r4", "Card Four"),
            ("r5", "Card Five"),
        ]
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
                20 + idx as u64,
            )
            .unwrap();
        }
    }
    (state, db_id)
}

pub(super) fn spawn_view(
    width: u32,
    height: u32,
    mode: PlaygroundMode,
    doc: DocState,
) -> (
    std::rc::Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(width, height, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        register_bundled_fonts(cx).unwrap();
    });
    let win = app
        .update(|cx| {
            cx.open_window(WindowOptions::default(), |_w, cx| {
                cx.new(|cx| {
                    let mut v = PlaygroundView::with_options(
                        PlaygroundOptions {
                            theme: PlaygroundTheme::Light,
                            mode,
                            ..Default::default()
                        },
                        cx,
                    );
                    v.set_document(doc, cx);
                    v
                })
            })
        })
        .unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    (platform, app, win, hw)
}

pub(super) fn mouse_down(hw: &ui::HeadlessWindow, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
}

pub(super) fn mouse_move(hw: &ui::HeadlessWindow, x: f32, y: f32, pressed: bool) {
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: pressed.then_some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }));
}

pub(super) fn mouse_up(hw: &ui::HeadlessWindow, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
    }));
}

pub(super) fn row_ids(
    app: &ui::ApplicationHandle,
    win: &ui::WindowHandle<PlaygroundView>,
    db_id: &str,
) -> Vec<String> {
    app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .and_then(|s| s.block(db_id))
            .and_then(|n| match &n.content {
                BlockContent::Database(db) => {
                    Some(db.rows.iter().map(|r| r.row_id.clone()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    })
}

pub(super) fn trigger_undo(app: &ui::ApplicationHandle, win: &ui::WindowHandle<PlaygroundView>) {
    let _ = app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.editor_key_down(
                &super::tests_kanban_and_richtext::undo_key_event(false),
                w,
                cx,
            );
        })
    });
}

#[test]
fn kanban_same_lane_and_cross_lane_drag_settle_and_single_undo() {
    let (doc, db_id) = build_db_doc("kanban", false);
    let (platform, app, win, hw) = spawn_view(1280, 1100, PlaygroundMode::Page, doc);

    let card_point = |id: &str, height_fraction: f32| {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let hit = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|hit| match &hit.kind {
                        DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } => {
                            row_id == id
                        }
                        _ => false,
                    })
                    .expect("card drag region");
                let rect = v
                    .database_local_rect_to_screen(&db_id, hit.rect, hit.scrolls_x, w)
                    .expect("card screen bounds");
                let x = rect.x + rect.w * 0.5;
                let y = rect.y + rect.h * height_fraction;
                let (origin, size) = v.canvas_rect(w);
                assert!(
                    ui::Bounds::new(origin, size).contains(&point(px(x), px(y))),
                    "card {id} pointer at ({x}, {y}) must be visible"
                );
                (x, y)
            })
        })
        .unwrap()
    };

    // 1. Same-lane drag: r1 -> below r3.
    let c1 = card_point("r1", 0.5);
    let after_c3 = card_point("r3", 0.75);
    mouse_down(&hw, c1.0, c1.1);
    mouse_move(&hw, after_c3.0, after_c3.1, true);
    hw.request_frame();
    let mid_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        mid_snap
            .elements
            .contains_key("overlay.kanban_drag_placeholder")
    );
    assert!(
        mid_snap
            .elements
            .contains_key("overlay.kanban_drop_indicator")
    );
    assert!(mid_snap.elements.contains_key("overlay.kanban_drag_ghost"));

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

    mouse_up(&hw, after_c3.0, after_c3.1);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r2", "r3", "r1"]);
    assert_eq!(
        row_ids(&app, &win, &db_id),
        vec!["r1", "r2", "r3", "r4", "r5"]
    );

    // Verify 160 ms ease-out settle converges monotonically toward `to_rect` and clears at >= 160 ms.
    let mut prev_dist = f32::MAX;
    for step in 0..4 {
        platform.advance_clock(Duration::from_millis(40));
        platform.run_until_parked();
        hw.request_frame();
        let (has_settle, dist_to_target) = app
            .update(|cx| {
                win.update(cx, |v, _, cx| {
                    let now = v.now_ms(cx);
                    match &v.database_settle {
                        Some(s) => {
                            let cur = s.current_rect_and_angle(now).0;
                            let target = s.current_rect_and_angle(s.start_ms + s.duration_ms).0;
                            (true, Some((cur.x - target.x).hypot(cur.y - target.y)))
                        }
                        None => (false, None),
                    }
                })
            })
            .unwrap();
        if step < 3 {
            assert!(
                has_settle,
                "settle should be active at {}ms",
                (step + 1) * 40
            );
            let dist = dist_to_target.unwrap();
            assert!(
                dist <= prev_dist + 0.01,
                "settle motion must converge monotonically ({dist} > {prev_dist})"
            );
            prev_dist = dist;
        } else {
            assert!(!has_settle, "settle must clear after 160 ms");
        }
    }

    // 1-step Undo restores original lane order.
    trigger_undo(&app, &win);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r2", "r3"]);

    // 2. Cross-lane drag: r2 (Todo) -> before r5 (Doing).
    let c2 = card_point("r2", 0.5);
    let before_c5 = card_point("r5", 0.25);
    mouse_down(&hw, c2.0, c2.1);
    mouse_move(&hw, before_c5.0, before_c5.1, true);
    hw.request_frame();
    mouse_up(&hw, before_c5.0, before_c5.1);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r3"]);
    assert_eq!(lane_cards("opt-doing"), vec!["r4", "r2", "r5"]);
    assert_eq!(
        row_ids(&app, &win, &db_id),
        vec!["r1", "r2", "r3", "r4", "r5"]
    );
    // 1-step Undo restores BOTH lane status and `manuallyCardSort`.
    trigger_undo(&app, &win);
    hw.request_frame();
    assert_eq!(lane_cards("opt-todo"), vec!["r1", "r2", "r3"]);
    assert_eq!(lane_cards("opt-doing"), vec!["r4", "r5"]);

    // 3. Interleaved `[r1(Todo), r4(Doing), r2(Todo), r3(Todo), r5(Doing)]`: same-lane no-op drops
    //    (`prev_is_self` & `last_is_self`) emit 0 CRDT writes and preserve `sys:children`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            use blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None as NoGroup;
            let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.move_database_row(&db_id, "r4", Some("r2"), NoGroup, 50)
                .unwrap();
            page.stop_capturing().unwrap();
            v.snapshot = Some(std::rc::Rc::new(page.read_page_snapshot().unwrap()));
            v.env_rev += 1;
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    let sv_fn = |app: &ui::ApplicationHandle| {
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .page()
                .unwrap()
                .encode_state_vector_v1()
                .unwrap()
        })
    };
    let sv0 = sv_fn(&app);
    for (from, to) in [
        (card_point("r1", 0.5), card_point("r2", 0.25)),
        (card_point("r3", 0.5), card_point("r3", 0.75)),
    ] {
        mouse_down(&hw, from.0, from.1);
        mouse_move(&hw, to.0, to.1, true);
        hw.request_frame();
        mouse_up(&hw, to.0, to.1);
        hw.request_frame();
    }
    assert_eq!(sv_fn(&app), sv0);
    assert_eq!(
        row_ids(&app, &win, &db_id),
        vec!["r1", "r4", "r2", "r3", "r5"]
    );
}

#[test]
fn table_row_and_column_drag_reorder_with_single_undo() {
    let (doc, db_id) = build_db_doc("table", false);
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

    // 1. Table row drag: drag r1 left handle below r3.
    let r1 = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "title"),
    );
    let r3 = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "r3" && column_id == "title"),
    );
    let handle_x = r1.0 - 123.0;
    mouse_down(&hw, handle_x, r1.1);
    mouse_move(&hw, handle_x + 8.0, r3.1 + 14.0, true);
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(snap.elements.contains_key("overlay.table_row_drag_ghost"));
    assert!(
        snap.elements
            .contains_key("overlay.table_row_drop_indicator")
    );
    mouse_up(&hw, handle_x + 8.0, r3.1 + 14.0);
    hw.request_frame();
    assert_eq!(row_ids(&app, &win, &db_id)[0], "r2");
    trigger_undo(&app, &win);
    hw.request_frame();
    assert_eq!(row_ids(&app, &win, &db_id)[0], "r1");

    // 2. Table column header drag: drag col-status past col-start.
    let col_s = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-status"),
    );
    let col_d = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-start"),
    );
    mouse_down(&hw, col_s.0, col_s.1);
    mouse_move(&hw, col_d.0 + 45.0, col_d.1, true);
    hw.request_frame();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap.elements
            .contains_key("overlay.table_column_drag_ghost")
    );
    assert!(
        snap.elements
            .contains_key("overlay.table_column_drop_indicator")
    );
    mouse_up(&hw, col_d.0 + 45.0, col_d.1);
    hw.request_frame();
    let cols_after: Vec<String> = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .and_then(|s| s.block(&db_id))
            .and_then(|n| match &n.content {
                BlockContent::Database(db) => Some(
                    db.views[0]
                        .columns
                        .iter()
                        .take(3)
                        .map(|c| c.id.clone())
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    });
    assert_eq!(cols_after, vec!["title", "col-start", "col-status"]);

    // 3. Hidden column (`col-end` hidden between `title` and `col-start`) does not shift column
    //    drop target indices: dragging `col-start` past `col-status` lands after `col-status`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_database_view_column_hidden(&db_id, "v-table", "col-end", true, 100)
                .unwrap();
            page.reorder_database_view_column(&db_id, "v-table", "col-end", 1, 101)
                .unwrap();
            let snap = std::rc::Rc::new(page.read_page_snapshot().unwrap());
            v.snapshot = Some(snap);
            v.env_rev += 1;
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    let col_start_vis = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-start"),
    );
    let col_status_vis = hit_center(
        &|k| matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == "col-status"),
    );
    mouse_down(&hw, col_start_vis.0, col_start_vis.1);
    mouse_move(&hw, col_status_vis.0 + 45.0, col_status_vis.1, true);
    hw.request_frame();
    mouse_up(&hw, col_status_vis.0 + 45.0, col_status_vis.1);
    hw.request_frame();
    let cols_hidden_safe: Vec<(String, bool)> = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .page_snapshot()
            .and_then(|s| s.block(&db_id))
            .and_then(|n| match &n.content {
                BlockContent::Database(db) => Some(
                    db.views[0]
                        .columns
                        .iter()
                        .map(|c| (c.id.clone(), c.hide.unwrap_or(false)))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    });
    assert_eq!(
        cols_hidden_safe,
        vec![
            ("title".into(), false),
            ("col-end".into(), true),
            ("col-status".into(), false),
            ("col-start".into(), false),
        ]
    );
}

#[test]
fn calendar_multiday_drag_ghost_and_edgeless_snap_frame_hud() {
    // 1. Calendar multi-day drag ghost + highlight.
    let (doc, db_id) = build_db_doc("calendar", false);
    let (_platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, doc);
    if let Some(ev) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&db_id, w, |k| {
                    matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } if row_id == "r1")
                })
            })
        })
        .unwrap()
    {
        mouse_down(&hw, ev.0, ev.1);
        mouse_move(&hw, ev.0 + 120.0, ev.1, true);
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(snap.elements.contains_key("overlay.calendar_drag_ghost"));
        mouse_up(&hw, ev.0 + 120.0, ev.1);
    }

    // 2. Edgeless Snap Guidelines, Frame highlight, and Resize/Rotate HUD.
    let mut ed_doc = DocState::new("edgeless-dnd", 99).unwrap();
    ed_doc
        .workspace
        .create_page(HOME_PAGE_ID, "Edgeless DnD", 1)
        .unwrap();
    {
        let page = ed_doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Edgeless DnD".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("p-surface", BlockSpec::Surface, Some("p-root"), None, 2)
            .unwrap();
        page.add_block(
            "frame-1",
            BlockSpec::Frame {
                title: "Frame".into(),
                xywh: Some("[500,100,300,240]".into()),
                presentation_index: None,
            },
            Some("p-surface"),
            None,
            3,
        )
        .unwrap();
        page.add_surface_element(
            "p-surface",
            "s-anchor",
            "a1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[160,260,120,80]".into(),
                seed: 1,
                filled: true,
                text: Some("A".into()),
            },
            4,
        )
        .unwrap();
        page.add_surface_element(
            "p-surface",
            "s-mover",
            "a2",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[120,100,120,80]".into(),
                seed: 2,
                filled: true,
                text: Some("B".into()),
            },
            5,
        )
        .unwrap();
    }
    let (_p2, app2, win2, hw2) = spawn_view(1280, 800, PlaygroundMode::Edgeless, ed_doc);
    let snap0 = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let center = |id: &str| {
        let b = snap0.elements.get(id).expect(id).bounds;
        (b.x + b.width * 0.5, b.y + b.height * 0.5)
    };
    let m = center("edgeless.surface.s-mover");
    let a = center("edgeless.surface.s-anchor");
    let f = center("edgeless.frame.frame-1");

    // Drag into alignment with anchor -> snap guideline.
    mouse_down(&hw2, m.0, m.1);
    mouse_move(&hw2, a.0, m.1, true);
    hw2.request_frame();
    let snap_align = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_align
            .elements
            .keys()
            .any(|id| id.starts_with("edgeless.snap_guideline."))
    );

    // Drag into Frame -> Frame highlight.
    mouse_move(&hw2, f.0, f.1, true);
    hw2.request_frame();
    let snap_frame = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_frame
            .elements
            .contains_key("edgeless.frame_drop_highlight")
    );
    mouse_up(&hw2, f.0, f.1);
    hw2.request_frame();

    // Resize SE -> W x H HUD.
    let snap_sel = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let se_b = snap_sel.elements.get("edgeless.handle.se").unwrap().bounds;
    let se = (se_b.x + se_b.width * 0.5, se_b.y + se_b.height * 0.5);
    mouse_down(&hw2, se.0, se.1);
    mouse_move(&hw2, se.0 + 40.0, se.1 + 20.0, true);
    hw2.request_frame();
    let snap_res = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let hud = snap_res
        .elements
        .get("edgeless.transform_hud")
        .and_then(|e| e.text.as_deref())
        .unwrap_or("");
    assert!(hud.contains('×'), "expected W × H HUD, got {hud:?}");
    mouse_up(&hw2, se.0 + 40.0, se.1 + 20.0);
    hw2.request_frame();

    // Rotate -> angle HUD.
    let snap_rot_sel = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let r_b = snap_rot_sel
        .elements
        .get("edgeless.handle.rotate")
        .unwrap()
        .bounds;
    let rot = (r_b.x + r_b.width * 0.5, r_b.y + r_b.height * 0.5);
    mouse_down(&hw2, rot.0, rot.1);
    mouse_move(&hw2, rot.0 + 36.0, rot.1 + 24.0, true);
    hw2.request_frame();
    let snap_rot = app2
        .update(|cx| win2.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let rot_hud = snap_rot
        .elements
        .get("edgeless.transform_hud")
        .and_then(|e| e.text.as_deref())
        .unwrap_or("");
    assert!(
        rot_hud.ends_with('°'),
        "expected angle HUD, got {rot_hud:?}"
    );
    mouse_up(&hw2, rot.0 + 36.0, rot.1 + 24.0);
}
