//! Narrow Calendar capsule inline editing: the caret follows a title wider than the capsule,
//! and no day shows its `+` button while an event is edited or dragged.

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use ui::{
    EntityInputHandler, Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource,
    TouchPhase, point, px,
};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::{
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::open_authoring_window,
};

#[test]
fn narrow_calendar_capsule_inline_edit_follows_caret_and_hides_day_plus_while_editing_or_dragging()
{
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
            v.set_database_active_view(&db_id, "v-cal", cx)
        })
        .unwrap()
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

    // Screen points of the single-day week 1 capsule of `r1` and of two day cells away from it.
    let (capsule_pt, capsule_day, day_pts, other_day_plus_pt) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let layout = v.flow_layout().unwrap();
            let block = layout.block(&db_id).unwrap();
            let to_screen = |x: f32, y: f32| {
                point(
                    px(geom.column_x + block.x + x),
                    px(crate::TOPBAR_HEIGHT + block.y + y - v.scroll_y),
                )
            };
            let hits = v.flow.database_authoring_hits(&db_id);
            let (day, rect) = hits
                .iter()
                .find_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index }
                        if row_id == "r1" =>
                    {
                        Some((*day_index, h.rect))
                    }
                    _ => None,
                })
                .expect("r1 capsule");
            assert!(
                rect.w < 140.0,
                "week 1 capsule must be narrow, got {rect:?}"
            );
            let mut other_plus = point(px(0.0), px(0.0));
            let days: Vec<_> = hits
                .iter()
                .filter_map(|h| match h.kind {
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                        if (day_index - day).abs() >= 2 =>
                    {
                        other_plus = to_screen(h.rect.x + 12.0, h.rect.y + 12.0);
                        Some(to_screen(h.rect.x + h.rect.w * 0.5, h.rect.bottom() - 8.0))
                    }
                    _ => None,
                })
                .take(2)
                .collect();
            (
                to_screen(rect.x + 18.0, rect.y + rect.h * 0.5),
                day,
                days,
                other_plus,
            )
        })
        .unwrap()
    });
    let hover = |pt: ui::Point<ui::Pixels>| {
        mouse_move(&headless, f32::from(pt.x), f32::from(pt.y), false);
        tick();
    };
    // Whether the paint-only day `+ New row` button is shown this frame, and whether a day is hovered.
    let plus_state = || {
        let snap = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let painted = usize::from(snap.elements.contains_key("overlay.calendar_day_new_row"));
        let hovered = app.update(|cx| {
            win.read(cx)
                .unwrap()
                .database_hover
                .target
                .as_ref()
                .is_some_and(|t| {
                    matches!(t, super::hover::DatabaseHoverTargetKind::CalendarDay { .. })
                })
        });
        (painted, hovered)
    };
    hover(day_pts[0]);
    let (idle_plus, idle_hovered) = plus_state();
    assert!(
        idle_hovered && idle_plus == 1,
        "idle hovered day must show paint-only `+ New row`"
    );

    // 1. Single-clicking the event capsule opens desktop CenterPeek; close it and open inline
    //    title editing on the narrow capsule to verify caret-follow scrolling.
    headless.simulate_click(capsule_pt);
    tick();
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
        "single-clicking a desktop Calendar event capsule must open CenterPeek"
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
                draft: "Sprint Kickoff".to_string(),
                error: None,
                select_filter: String::new(),
                calendar_day_index: Some(capsule_day),
            });
            v.sync_database_authoring_input(Some(w), cx);
            cx.notify();
        })
        .unwrap();
    });
    tick();
    let typed = "Calendar Long Event Title 2026";
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let len = v
                .database_input
                .as_ref()
                .expect("capsule inline input")
                .anchored
                .input
                .display_text()
                .encode_utf16()
                .count();
            v.replace_text_in_range(Some(0..len), typed, w, cx);
        })
        .unwrap()
    });
    tick();
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let caret = &snap
        .elements
        .get("page.database_cell_caret")
        .expect("capsule caret")
        .bounds;
    let (scrolled_x, mid_click_pt, inner_x, inner_right) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let session = v.database_input.as_ref().unwrap();
            assert_eq!(session.anchored.input.display_text(), typed);
            let (rect, (font_px, weight)) = v.database_inline_screen_box(w).unwrap();
            let b = super::paint::InlineBoxLayout::new(
                &session.anchored.input,
                Some(&session.scroll_x),
                Some(&session.laid_cache),
                true,
                rect,
                font_px,
                weight,
                &v.theme.palette(),
                w,
            );
            assert!(b.scroll_x > 0.0, "typed title must overflow the capsule");
            assert!(
                caret.x >= b.inner_x && caret.x + caret.width <= b.inner_right() + 0.01,
                "caret {caret:?} must stay inside the capsule text clip [{}, {}]",
                b.inner_x,
                b.inner_right()
            );
            // Narrow-box guard (< 17.5 px width): must never panic on clamp.
            let tiny_b = super::paint::InlineBoxLayout::new(
                &session.anchored.input,
                None,
                None,
                true,
                blocksuite_editor::block_flow::FlowRect::new(rect.x, rect.y, 8.0, rect.h),
                font_px,
                weight,
                &v.theme.palette(),
                w,
            );
            assert!(tiny_b.inner_w >= super::paint::INLINE_CARET_WIDTH_PX);

            // A click at the clip's right edge lands on the visible tail, the end of the text.
            let end = typed.encode_utf16().count();
            let tail = point(px(b.inner_right() - 1.0), px(rect.y + rect.h * 0.5));
            assert_eq!(
                v.database_inline_character_index_for_point(tail, w),
                Some(end)
            );
            let mid_x = b.inner_x + (b.inner_w * 0.4).min(40.0);
            (
                b.scroll_x,
                point(px(mid_x), px(rect.y + rect.h * 0.5)),
                b.inner_x,
                b.inner_right(),
            )
        })
        .unwrap()
    });

    // Clicking inside the middle of the scrolled visible text repositions the caret at that
    // character WITHOUT snapping the viewport back to the right edge on the next frame, and
    // pressing Left steps one character left with a stable scroll_x and matching IME bounds.
    headless.simulate_click(mid_click_pt);
    tick();
    let snap_mid = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let mid_caret = &snap_mid
        .elements
        .get("page.database_cell_caret")
        .expect("caret after middle click")
        .bounds;
    let mid_sel_off = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let session = v.database_input.as_ref().expect("still editing capsule");
            assert!(
                (session.scroll_x.get() - scrolled_x).abs() < 0.01,
                "middle click must preserve scroll_x (expected {scrolled_x}, got {})",
                session.scroll_x.get()
            );
            let sel = session.anchored.input.shown_selection().0;
            assert!(sel.start < typed.encode_utf16().count());
            assert!(
                mid_caret.x < inner_right - 12.0 && mid_caret.x >= inner_x,
                "middle-clicked caret x={} must stay near click x={}, not pinned to right edge {inner_right}",
                mid_caret.x,
                f32::from(mid_click_pt.x)
            );
            let ime = v
                .database_authoring_input_bounds(sel.clone(), w)
                .expect("IME bounds");
            assert!(
                (f32::from(ime.origin.x) - mid_caret.x).abs() < 0.5,
                "IME bounds x={} must match painted caret x={}",
                f32::from(ime.origin.x),
                mid_caret.x
            );
            sel.start
        })
        .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let left_ev = ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("left").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            v.database_authoring_key_down(&left_ev, w, cx);
        })
        .unwrap()
    });
    tick();
    let snap_left = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let left_caret = &snap_left
        .elements
        .get("page.database_cell_caret")
        .expect("caret after Left arrow")
        .bounds;
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let session = v.database_input.as_ref().expect("still editing after Left");
            let sel = session.anchored.input.shown_selection().0;
            assert_eq!(sel.start + 1, mid_sel_off);
            assert!(
                (session.scroll_x.get() - scrolled_x).abs() < 0.01,
                "Left arrow inside visible viewport must keep scroll_x stable"
            );
            assert!(left_caret.x < mid_caret.x);
            let ime = v
                .database_authoring_input_bounds(sel, w)
                .expect("IME bounds");
            assert!((f32::from(ime.origin.x) - left_caret.x).abs() < 0.5);
        })
        .unwrap()
    });

    // 2. No day shows `+` while the event is being edited (nor leaves a hidden clickable `+` hit).
    hover(day_pts[1]);
    assert_eq!(plus_state().0, 0, "`+` must hide while editing");
    let rows_before_plus_click = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .database_snapshot_data(&db_id)
            .unwrap()
            .rows
            .len()
    });
    headless.simulate_click(other_day_plus_pt);
    tick();
    let rows_after_plus_click = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .database_snapshot_data(&db_id)
            .unwrap()
            .rows
            .len()
    });
    assert_eq!(
        rows_after_plus_click, rows_before_plus_click,
        "clicking hidden `+` corner while editing must not create a new calendar event"
    );
    assert!(app.update(|cx| win.read(cx).unwrap().database_input.is_none()));
    assert_eq!(
        app.update(|cx| {
            win.read(cx)
                .unwrap()
                .flow
                .database_state
                .state_for(&db_id)
                .calendar_selected_day
        }),
        None,
        "clicking to dismiss active Calendar inline edit must consume the click without selecting a day"
    );
    // On desktop, selecting a non-today day without hovering it must NOT keep `+` visible.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.flow
                .database_state
                .set_calendar_selected_day(&db_id, Some(capsule_day));
            v.clear_database_hover(cx);
            cx.notify();
        })
        .unwrap();
    });
    tick();
    let (selected_only_plus, selected_only_hovered) = plus_state();
    assert!(!selected_only_hovered);
    assert!(
        selected_only_plus <= 1,
        "desktop calendar_selected_day must not force `+` visible on non-hovered days, got {selected_only_plus}"
    );

    // 3. No day shows `+` while the event is dragged, neither the source nor the target day.
    let (cx0, cy0) = (f32::from(capsule_pt.x), f32::from(capsule_pt.y));
    let (tx, ty) = (f32::from(day_pts[0].x), f32::from(day_pts[0].y));
    mouse_down(&headless, cx0, cy0);
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        mouse_move(&headless, cx0 + (tx - cx0) * t, cy0 + (ty - cy0) * t, true);
    }
    tick();
    let dragging = app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .calendar_drag
            .as_ref()
            .map(|d| (d.origin_day, d.target_day))
    });
    assert!(
        dragging.is_some_and(|(o, t)| o == capsule_day && t != o),
        "capsule drag must target another day, got {dragging:?}"
    );
    assert_eq!(plus_state().0, 0, "`+` must hide while dragging");
    mouse_up(&headless, tx, ty);
    tick();
}

#[test]
fn fast_double_click_on_calendar_event_without_intermediate_frame_enters_inline_edit() {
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
            v.set_database_active_view(&db_id, "v-cal", cx)
        })
        .unwrap()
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

    let (capsule_pt, capsule_day) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let layout = v.flow_layout().unwrap();
            let block = layout.block(&db_id).unwrap();
            let (day, rect) = v
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .find_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index }
                        if row_id == "r1" =>
                    {
                        Some((*day_index, h.rect))
                    }
                    _ => None,
                })
                .expect("r1 capsule");
            (
                point(
                    px(geom.column_x + block.x + rect.x + 18.0),
                    px(crate::TOPBAR_HEIGHT + block.y + rect.y + rect.h * 0.5 - v.scroll_y),
                ),
                day,
            )
        })
        .unwrap()
    });

    // Click 1 (click_count = 1) followed IMMEDIATELY by Click 2 (click_count = 2) with ZERO
    // render frame in between, reproducing a fast 20-35ms browser double-click before RecordPeek
    // mounts in the hit-test tree.
    let send_press_release = |click_count: usize| {
        headless.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: capsule_pt,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        }));
        headless.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: capsule_pt,
            modifiers: Modifiers::default(),
            click_count,
        }));
        platform.run_until_parked();
    };
    send_press_release(1);
    assert!(
        app.update(|cx| win.read(cx).unwrap().database_record_sheet().is_some()),
        "click 1 arms RecordPeek before any intermediate frame"
    );
    // Intentionally NO `headless.request_frame()` between click 1 and click 2!
    send_press_release(2);
    tick();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(
                v.database_record_sheet().is_none(),
                "fast double-click must dismiss pending RecordPeek"
            );
            let db_state = v.flow.database_state.state_for(&db_id);
            let active = db_state
                .authoring
                .active_cell
                .as_ref()
                .expect("fast double-click must open Calendar inline title edit");
            assert_eq!(active.row_id, "r1");
            assert_eq!(active.col_type, "title");
            assert_eq!(active.calendar_day_index, Some(capsule_day));
            assert!(
                v.database_input.is_some(),
                "database inline input session must be active"
            );
        })
        .unwrap()
    });
}
