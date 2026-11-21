//! End-to-end hover, alignment, cursor, click, and cleanup tests for databases inside an
//! Edgeless Active Note (`Table` & `Kanban`).

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{DatabaseAuthoringHitKind, DatabaseHitKind},
};
use ui::{CursorStyle, Modifiers};
use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundTheme, PlaygroundView, showcase::seed_showcase_doc,
};

use super::{
    active_note_database_tests::{
        DB, database_hit_screen, edit_database_note, edit_database_note_at,
    },
    active_note_interaction_tests::{
        click_pt, first_note_id, is_editing_note, mouse, spawn_edgeless_view,
    },
    edgeless_canvas_media_tests::{frame, keystroke, save_evidence},
};

fn db_authoring_hit_screen(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    pred: impl Fn(&DatabaseAuthoringHitKind) -> bool,
) -> Option<FlowRect> {
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        let (_, layout, transform) = v.active_overlay_target()?;
        let b = layout.block(DB)?;
        let hit = v
            .flow
            .database_authoring_hits(DB)
            .iter()
            .find(|h| pred(&h.kind))?;
        Some(transform?.rect_to_screen(&hit.rect.translated(b.x, b.y)))
    })
}

fn assert_snapshot_rect_close(
    actual: &ui::SnapshotRect,
    expected: FlowRect,
    tol: f32,
    label: &str,
) {
    assert!(
        (actual.x - expected.x).abs() <= tol
            && (actual.y - expected.y).abs() <= tol
            && (actual.width - expected.w).abs() <= tol
            && (actual.height - expected.h).abs() <= tol,
        "{label} mismatch: actual={actual:?} expected={expected:?} (tol={tol})"
    );
}

fn assert_no_database_hover_state(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    hw: &ui::HeadlessWindow,
    label: &str,
) {
    let (cursor, has_target, has_block) = app.update(|cx| {
        let v = win.read(cx).unwrap();
        (
            v.database_hover_cursor(),
            v.database_hover.target.is_some(),
            v.database_hover.block_id.is_some(),
        )
    });
    assert!(
        cursor.is_none() && !has_target && !has_block,
        "{label}: expected cleared database hover, got cursor={cursor:?} target={has_target} block={has_block}"
    );
    let snap = frame(app, win, hw);
    let residual: Vec<&String> = snap
        .elements
        .keys()
        .filter(|k| {
            k.starts_with("overlay.table_")
                || k.starts_with("overlay.kanban_")
                || k.starts_with("overlay.calendar_")
                || k.ends_with(".toolbar.filter")
                || k.ends_with(".toolbar.sort")
                || k.ends_with(".toolbar.search")
                || k.ends_with(".toolbar.view_settings")
        })
        .collect();
    assert!(
        residual.is_empty(),
        "{label}: unexpected residual hover overlays: {residual:?}"
    );
}

#[test]
fn edgeless_non_active_selected_note_shows_no_database_hover_controls() {
    let (handles, note_id) = edit_database_note(1.0);
    let (platform, app, win, hw) = (&handles.0, &handles.1, handles.2, &handles.3);
    let row_screen = db_authoring_hit_screen(app, win, |k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                if row_id == "showcase-db-row-1" && col_type == "title"
        )
    })
    .expect("showcase row-1 title cell while editing");

    // Exit Active Note via Escape, clear selection on blank canvas, click once on the DB area to
    // select the Note (still non-active), then hover the DB row pixels and confirm zero overlays.
    keystroke(app, win, hw, platform, "escape", Modifiers::default());
    assert!(!is_editing_note(app, win));
    let blank_pt = app.update(|cx| {
        let o = win.read(cx).unwrap().canvas_origin();
        (f32::from(o.x) + 8.0, f32::from(o.y) + 80.0)
    });
    click_pt(
        platform,
        hw,
        blank_pt.0,
        blank_pt.1,
        1,
        Modifiers::default(),
    );
    let db_pt = (
        row_screen.x + row_screen.w * 0.5,
        row_screen.y + row_screen.h * 0.5,
    );
    click_pt(platform, hw, db_pt.0, db_pt.1, 1, Modifiers::default());
    assert!(!is_editing_note(app, win));
    assert!(
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .edgeless
                .authoring
                .selection
                .contains(&note_id)
        }),
        "single-click should select the non-active Note"
    );

    mouse(hw, platform, "move", db_pt.0 - 20.0, db_pt.1);
    mouse(hw, platform, "move", db_pt.0, db_pt.1);
    assert_no_database_hover_state(app, win, hw, "selected non-active Note");
}

#[test]
fn edgeless_active_note_table_and_kanban_hover_controls_align_and_click() {
    for (zoom, tag) in [(1.0_f32, "z100"), (1.5_f32, "z150")] {
        let (handles, note_id) = edit_database_note(zoom);
        let (platform, app, win, hw) = (&handles.0, &handles.1, handles.2, &handles.3);
        assert!(is_editing_note(app, win));

        // 1. Table view hover, alignment, screenshot evidence, click OPEN & resize cursor.
        let title_screen = db_authoring_hit_screen(app, win, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                    if row_id == "showcase-db-row-1" && col_type == "title"
            )
        })
        .expect("Table row-1 title cell");
        let resize_screen = db_authoring_hit_screen(app, win, |k| {
            matches!(k, DatabaseAuthoringHitKind::ResizeColumnHandle { .. })
        })
        .expect("Table resize handle");

        mouse(
            hw,
            platform,
            "move",
            title_screen.x + 12.0 * zoom,
            title_screen.y + title_screen.h * 0.5,
        );
        let snap = frame(app, win, hw);
        for key in [
            "overlay.table_row_drag_handle",
            "overlay.table_row_checkbox",
            "overlay.table_select_all",
            "overlay.table_row_op_peek",
            "overlay.table_row_op_menu",
        ] {
            // A row checkbox carries its row ID.
            assert!(
                snap.elements.contains_key(key)
                    || snap
                        .elements
                        .keys()
                        .any(|k| k.starts_with(&format!("{key}."))),
                "missing Table hover element {key} at zoom={zoom}"
            );
        }
        for suffix in [
            ".toolbar.filter",
            ".toolbar.sort",
            ".toolbar.search",
            ".toolbar.view_settings",
        ] {
            assert!(
                snap.elements.keys().any(|k| k.ends_with(suffix)),
                "missing Table hover view tool {suffix} at zoom={zoom}"
            );
        }
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::IBeam)
        );
        assert_snapshot_rect_close(
            &snap.elements["overlay.table_row_op_peek"].bounds,
            FlowRect::new(
                title_screen.right() - 60.0 * zoom,
                title_screen.y + 4.0 * zoom,
                24.0 * zoom,
                (title_screen.h - 8.0 * zoom).clamp(18.0 * zoom, 24.0 * zoom),
            ),
            2.0,
            &format!("table OPEN op bounds z={zoom}"),
        );

        let open_bounds = &snap.elements["overlay.table_row_op_peek"].bounds;
        let open_center = (
            open_bounds.x + open_bounds.width * 0.5,
            open_bounds.y + open_bounds.height * 0.5,
        );
        mouse(hw, platform, "move", open_center.0, open_center.1);
        let _ = frame(app, win, hw);
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        save_evidence(app, win, &format!("486-table-hover-{tag}.png"));

        click_pt(
            platform,
            hw,
            open_center.0,
            open_center.1,
            1,
            Modifiers::default(),
        );
        assert!(
            app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
            "clicking Table OPEN inside Active Note should open record sheet at zoom={zoom}"
        );
        app.update(|cx| {
            win.update(cx, |v, _, cx| v.close_database_record_sheet(cx))
                .unwrap();
        });
        platform.run_until_parked();

        mouse(
            hw,
            platform,
            "move",
            resize_screen.x + resize_screen.w * 0.5,
            resize_screen.y + resize_screen.h * 0.5,
        );
        let resize_snap = frame(app, win, hw);
        assert!(
            resize_snap
                .elements
                .contains_key("overlay.table_resize_guide")
        );
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::ResizeLeftRight)
        );

        // 2. Switch to Kanban view, verify card + lane hover ops, alignment, evidence, and click.
        let kanban_tab = database_hit_screen(
            app,
            win,
            |k| matches!(k, DatabaseHitKind::SwitchView { view_id } if view_id == "view-kanban"),
        )
        .expect("Kanban View tab");
        click_pt(
            platform,
            hw,
            kanban_tab.0,
            kanban_tab.1,
            1,
            Modifiers::default(),
        );
        let _ = frame(app, win, hw);

        let card_screen = db_authoring_hit_screen(app, win, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                    if row_id == "showcase-db-row-1"
            )
        })
        .expect("Kanban card row-1");
        mouse(
            hw,
            platform,
            "move",
            card_screen.x + card_screen.w * 0.35,
            card_screen.y + card_screen.h * 0.5,
        );
        let ksnap = frame(app, win, hw);
        for key in [
            "overlay.kanban_card_hover",
            "overlay.kanban_card_op_peek",
            "overlay.kanban_card_op_menu",
            "overlay.kanban_lane_op_add",
            "overlay.kanban_lane_op_menu",
        ] {
            assert!(
                ksnap.elements.contains_key(key),
                "missing Kanban hover element {key} at zoom={zoom}"
            );
        }
        if zoom <= 1.05 {
            assert!(
                ksnap
                    .elements
                    .contains_key("overlay.kanban_lane_footer_add"),
                "missing Kanban footer + Add at zoom={zoom}"
            );
        } else {
            // At zoom=1.5 the lane footer sits below the 714px window bottom until scrolled down.
            assert!(
                !ksnap
                    .elements
                    .contains_key("overlay.kanban_lane_footer_add")
            );
        }
        assert!(
            ksnap
                .elements
                .keys()
                .any(|k| k.ends_with(".toolbar.filter")),
            "missing Kanban hover view tools at zoom={zoom}"
        );
        assert_snapshot_rect_close(
            &ksnap.elements["overlay.kanban_card_hover"].bounds,
            card_screen,
            2.0,
            &format!("kanban card hover bounds z={zoom}"),
        );
        let k_open_bounds = &ksnap.elements["overlay.kanban_card_op_peek"].bounds;
        assert_snapshot_rect_close(
            k_open_bounds,
            FlowRect::new(
                card_screen.right() - 58.0 * zoom,
                card_screen.y + 6.0 * zoom,
                24.0 * zoom,
                24.0 * zoom,
            ),
            2.0,
            &format!("kanban OPEN op bounds z={zoom}"),
        );
        let k_open_center = (
            k_open_bounds.x + k_open_bounds.width * 0.5,
            k_open_bounds.y + k_open_bounds.height * 0.5,
        );
        mouse(hw, platform, "move", k_open_center.0, k_open_center.1);
        let _ = frame(app, win, hw);
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
            Some(CursorStyle::PointingHand)
        );
        save_evidence(app, win, &format!("486-kanban-hover-{tag}.png"));

        click_pt(
            platform,
            hw,
            k_open_center.0,
            k_open_center.1,
            1,
            Modifiers::default(),
        );
        assert!(
            app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
            "clicking Kanban OPEN inside Active Note should open record sheet at zoom={zoom}"
        );
        app.update(|cx| {
            win.update(cx, |v, _, cx| v.close_database_record_sheet(cx))
                .unwrap();
        });
        platform.run_until_parked();

        if zoom > 1.05 {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let c = v.edgeless.camera;
                    v.set_edgeless_camera(c.pan_x, c.pan_y + 260.0, zoom, cx);
                })
                .unwrap();
            });
            platform.run_until_parked();
            let _ = frame(app, win, hw);
            let card3_screen = db_authoring_hit_screen(app, win, |k| {
                matches!(
                    k,
                    DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                        if row_id == "showcase-db-row-3"
                )
            })
            .expect("Kanban card row-3");
            mouse(
                hw,
                platform,
                "move",
                card3_screen.x + card3_screen.w * 0.35,
                card3_screen.y + card3_screen.h * 0.5,
            );
            let scrolled_snap = frame(app, win, hw);
            assert!(
                scrolled_snap
                    .elements
                    .contains_key("overlay.kanban_lane_footer_add"),
                "scrolled Kanban footer + Add must paint at zoom={zoom}"
            );
            edit_database_note_at(&handles, &note_id, zoom);
            let kanban_tab2 = database_hit_screen(
                app,
                win,
                |k| matches!(k, DatabaseHitKind::SwitchView { view_id } if view_id == "view-kanban"),
            )
            .expect("Kanban View tab after scroll check");
            click_pt(
                platform,
                hw,
                kanban_tab2.0,
                kanban_tab2.1,
                1,
                Modifiers::default(),
            );
            let _ = frame(app, win, hw);
        }

        // 3. Camera pan/zoom and exiting Active Note (Escape & blank click) clear hover state.
        mouse(
            hw,
            platform,
            "move",
            card_screen.x + card_screen.w * 0.35,
            card_screen.y + card_screen.h * 0.5,
        );
        let _ = frame(app, win, hw);
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let c = v.edgeless.camera;
                v.set_edgeless_camera(c.pan_x + 40.0, c.pan_y - 24.0, zoom * 1.1, cx);
            })
            .unwrap();
        });
        platform.run_until_parked();
        assert_no_database_hover_state(app, win, hw, &format!("after pan/zoom z={zoom}"));

        // Re-center and hover card again, then press Escape to exit Active Note cleanly.
        edit_database_note_at(&handles, &note_id, zoom);
        let card_screen2 = db_authoring_hit_screen(app, win, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                    if row_id == "showcase-db-row-1"
            )
        })
        .expect("Kanban card after recenter");
        mouse(
            hw,
            platform,
            "move",
            card_screen2.x + card_screen2.w * 0.35,
            card_screen2.y + card_screen2.h * 0.5,
        );
        let before_esc = frame(app, win, hw);
        assert!(
            before_esc
                .elements
                .contains_key("overlay.kanban_card_hover")
        );

        keystroke(app, win, hw, platform, "escape", Modifiers::default());
        assert!(!is_editing_note(app, win));
        assert_no_database_hover_state(app, win, hw, &format!("after Escape exit z={zoom}"));

        // Re-enter Active Note, hover again, and exit by clicking blank canvas outside the Note.
        edit_database_note_at(&handles, &note_id, zoom);
        let card_screen3 = db_authoring_hit_screen(app, win, |k| {
            matches!(
                k,
                DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                    if row_id == "showcase-db-row-1"
            )
        })
        .expect("Kanban card before blank click");
        mouse(
            hw,
            platform,
            "move",
            card_screen3.x + card_screen3.w * 0.35,
            card_screen3.y + card_screen3.h * 0.5,
        );
        let before_blank = frame(app, win, hw);
        assert!(
            before_blank
                .elements
                .contains_key("overlay.kanban_card_hover")
        );
        let blank_pt = app.update(|cx| {
            let o = win.read(cx).unwrap().canvas_origin();
            (f32::from(o.x) + 8.0, f32::from(o.y) + 80.0)
        });
        click_pt(
            platform,
            hw,
            blank_pt.0,
            blank_pt.1,
            1,
            Modifiers::default(),
        );
        assert!(!is_editing_note(app, win));
        assert_no_database_hover_state(app, win, hw, &format!("after blank click z={zoom}"));
    }
}

#[test]
fn page_horizontal_scroll_then_edgeless_active_note_keeps_hover_and_input_aligned() {
    let (handles, note_id) = edit_database_note(1.0);
    let (platform, app, win, hw) = (&handles.0, &handles.1, handles.2, &handles.3);

    // Switch to Page mode and store a nonzero horizontal code scroll for the database block.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_mode_immediate(PlaygroundMode::Page, cx);
        })
        .unwrap();
    });
    platform.run_until_parked();
    let _ = frame(app, win, hw);
    let page_cs = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let cs = v
                .flow_layout()
                .unwrap()
                .block(DB)
                .unwrap()
                .body
                .code_scroll
                .expect("Page database horizontal scroll");
            v.overlays.set_code_scroll_x(DB, 80.0);
            assert!(v.overlays.code_scroll_x_for(DB, cs) >= 60.0);
            cs
        })
        .unwrap()
    });

    // Return to Edgeless Active Note without resetting `Overlays::code_scroll` so the stale Page
    // scroll offset stays present in `Overlays` while Active Note paths must use `scroll_x = 0.0`.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.mode = PlaygroundMode::Edgeless;
            cx.notify();
        })
        .unwrap();
    });
    platform.run_until_parked();
    edit_database_note_at(&handles, &note_id, 1.0);

    let due_screen = db_authoring_hit_screen(app, win, |k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                if row_id == "showcase-db-row-1" && column_id == "col-start"
        )
    })
    .expect("Due cell in Active Note");

    let (raw_scroll, active_scroll) = app.update(|cx| {
        let v = win.read(cx).unwrap();
        (
            v.overlays.code_scroll_x_for(DB, page_cs),
            v.database_block_scroll_x(DB, Some(page_cs)),
        )
    });
    assert!(
        raw_scroll >= 60.0,
        "expected Page scroll preserved: {raw_scroll}"
    );
    assert_eq!(active_scroll, 0.0);

    mouse(
        hw,
        platform,
        "move",
        due_screen.x + due_screen.w * 0.5,
        due_screen.y + due_screen.h * 0.5,
    );
    let _ = frame(app, win, hw);
    assert_eq!(
        app.update(|cx| win.read(cx).unwrap().database_hover_cursor()),
        Some(CursorStyle::IBeam)
    );
    let hover_block_hit = app.update(|cx| {
        let v = win.read(cx).unwrap();
        matches!(v.database_hover.block_id.as_deref(), Some(DB))
            && v.database_hover.target.is_some()
    });
    assert!(
        hover_block_hit,
        "hover must resolve at Due cell screen coords"
    );

    click_pt(
        platform,
        hw,
        due_screen.x + due_screen.w * 0.5,
        due_screen.y + due_screen.h * 0.5,
        1,
        Modifiers::default(),
    );
    let due_snap = frame(app, win, hw);
    assert!(
        due_snap.elements.contains_key("overlay.database_popover"),
        "clicking Due cell must open its date picker popover"
    );
    let pop_rect = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let st = v.flow.database_state.ui_state(DB)?;
                assert_eq!(
                    st.focused_cell,
                    Some(("showcase-db-row-1".into(), "col-start".into()))
                );
                let (_, layout, _) = v.active_overlay_target()?;
                Some(v.database_popover_overlay(&layout, w)?.1.bounds)
            })
            .unwrap()
        })
        .expect("Due date picker overlay");
    assert!(
        (pop_rect.x - due_screen.x).abs() <= 4.0,
        "Due date picker {pop_rect:?} must anchor at Due cell {due_screen:?} rather than Page scroll"
    );

    // Dismiss the picker and verify an inline cell editor (`title`) also aligns with zero drift.
    keystroke(app, win, hw, platform, "escape", Modifiers::default());
    let title_screen = db_authoring_hit_screen(app, win, |k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                if row_id == "showcase-db-row-1" && col_type == "title"
        )
    })
    .expect("Title cell in Active Note");
    click_pt(
        platform,
        hw,
        title_screen.x + 12.0,
        title_screen.y + title_screen.h * 0.5,
        1,
        Modifiers::default(),
    );
    click_pt(
        platform,
        hw,
        title_screen.x + 12.0,
        title_screen.y + title_screen.h * 0.5,
        2,
        Modifiers::default(),
    );
    let _ = frame(app, win, hw);
    let inline_rect = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let st = v.flow.database_state.ui_state(DB)?;
                let cell = st.authoring.active_cell.as_ref()?;
                assert_eq!(cell.row_id, "showcase-db-row-1");
                assert_eq!(cell.column_id, "title");
                Some(v.database_inline_screen_box(w)?.0)
            })
            .unwrap()
        })
        .expect("inline input opened on clicked Title cell");
    assert!(
        (inline_rect.x - title_screen.x).abs() <= 4.0
            && (inline_rect.y - title_screen.y).abs() <= 4.0,
        "inline input {inline_rect:?} must align with hovered/clicked cell {title_screen:?}"
    );
}

#[test]
fn straight_to_edgeless_narrow_active_note_keeps_sticky_title_ops_and_right_clip() {
    let mut doc = seed_showcase_doc().unwrap();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.set_block_prop(
        "showcase-note",
        "prop:xywh",
        SessionValue::Any(Any::String("[0,0,420,1180]".to_string())),
        9_000,
    )
    .unwrap();
    let handles = spawn_edgeless_view(doc, PlaygroundTheme::Light);
    let (platform, app, win, hw) = (&handles.0, &handles.1, handles.2, &handles.3);
    let note_id = first_note_id(app, win);
    assert!(
        app.update(|cx| win.read(cx).unwrap().flow_layout().is_none()),
        "test must start straight in Edgeless with Page flow_layout == None"
    );
    edit_database_note_at(&handles, &note_id, 1.0);

    let (title_screen, note_right_screen) = app
        .update(|cx| {
            let v = win.read(cx).unwrap();
            let target = v.active_overlay_target_with_bounds()?;
            let b = target.layout.block(DB)?;
            let cs = b
                .body
                .code_scroll
                .expect("narrow Note horizontal code_scroll");
            assert!(
                cs.area.x > 8.0,
                "expected sticky title gutter > 8px: {:?}",
                cs
            );
            let tr = target.transform?;
            let cb = target.content_bounds?;
            let hit = v.flow.database_authoring_hits(DB).iter().find(|h| {
                matches!(
                    &h.kind,
                    DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                        if row_id == "showcase-db-row-1" && col_type == "title"
                )
            })?;
            Some((
                tr.rect_to_screen(&hit.rect.translated(b.x, b.y)),
                tr.rect_to_screen(&cb).right(),
            ))
        })
        .expect("narrow Active Note target");

    mouse(
        hw,
        platform,
        "move",
        title_screen.x + 12.0,
        title_screen.y + title_screen.h * 0.5,
    );
    let snap = frame(app, win, hw);
    assert!(
        snap.elements.contains_key("overlay.table_row_op_peek")
            && snap.elements.contains_key("overlay.table_row_op_menu"),
        "sticky Title hover ops must stay visible when Page flow_layout is None"
    );
    for (id, el) in &snap.elements {
        if id.starts_with("overlay.table_") || id.ends_with(".toolbar.view_settings") {
            assert!(
                el.bounds.x + el.bounds.width <= note_right_screen + 1.0,
                "overlay {id} ({:?}) must clip to Note content right edge {note_right_screen}",
                el.bounds
            );
        }
    }

    let peek = &snap.elements["overlay.table_row_op_peek"].bounds;
    click_pt(
        platform,
        hw,
        peek.x + peek.width * 0.5,
        peek.y + peek.height * 0.5,
        1,
        Modifiers::default(),
    );
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
        "sticky Title OPEN button must click cleanly without prior Page layout"
    );
}
