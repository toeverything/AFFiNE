//! Deterministic timelines of the closed-form motion primitives: the desktop notification stack
//! and the progress ring, with the frames each one asks for while it waits, and the progress ring
//! coverage that a headless window paints.

use std::{
    cell::RefCell,
    f32::consts::{FRAC_PI_2, PI, TAU},
    rc::Rc,
};

use ui::{
    Application, Bounds, Context, Direction, HeadlessPlatform, IntoElement, Render,
    TransformationMatrix, Window, WindowBounds, WindowHandle, WindowOptions, div, hsla, point,
    prelude::*, px, size,
};
use ui_kit::{
    MotionPolicy, ProgressRing, ProgressRingArc, ProgressRingMode, ProgressRingState,
    notification::{
        CloseCause, ClosedNotice, DEFAULT_DURATION_MS, DESKTOP_VISIBLE_COUNT,
        DesktopNotificationState, Notification, NotificationAction, NotificationCheck,
        UNMOUNT_DELAY_MS,
    },
};

const LIVE: MotionPolicy = MotionPolicy::LIVE;
const REDUCED: MotionPolicy = MotionPolicy::REDUCED;
const EPS: f32 = 1e-4;

#[test]
fn desktop_notification_enter_expiry_and_200ms_exit_truncation() {
    let mut stack = DesktopNotificationState::new();
    let id = stack.notify(Notification::success("Copied link"), 0.0, LIVE);
    for (now_ms, animating, wakeup) in [
        (0.0, true, Some(DEFAULT_DURATION_MS)),
        (200.0, true, Some(3_800.0)),
        (400.0, false, Some(3_600.0)),
        (3_999.0, false, Some(1.0)),
    ] {
        assert!(stack.advance(now_ms, LIVE).is_empty(), "{now_ms}");
        assert_eq!(stack.is_animating(now_ms, LIVE), animating, "{now_ms}");
        assert_eq!(stack.next_wakeup_ms(now_ms, LIVE), wakeup, "{now_ms}");
    }
    let closed = stack.advance(4_000.0, LIVE);
    assert_eq!(
        closed,
        vec![ClosedNotice {
            id,
            key: None,
            cause: CloseCause::AutoClose,
        }]
    );
    assert_eq!(stack.next_wakeup_ms(4_000.0, LIVE), Some(UNMOUNT_DELAY_MS));
    let near_cutoff = stack.entries(4_199.9, LIVE);
    assert_eq!(near_cutoff.len(), 1);
    assert!(!near_cutoff[0].layout.accepts_input);
    assert!(
        (near_cutoff[0].layout.exit_progress - 0.8024).abs() < 0.01,
        "expected ~0.8024 exit progress at 200 ms cutoff, got {}",
        near_cutoff[0].layout.exit_progress
    );
    assert!(stack.advance(4_200.0, LIVE).is_empty());
    assert!(stack.is_empty());
}

#[test]
fn desktop_notification_visibility_cap_and_hidden_fourth_expiry() {
    let mut stack = DesktopNotificationState::new();
    let oldest = stack.notify(Notification::info("Oldest").duration_ms(1_000.0), 0.0, LIVE);
    for i in 1..4 {
        stack.notify(Notification::info(format!("Notice {i}")), 0.0, LIVE);
    }
    let views = stack.entries(400.0, LIVE);
    assert_eq!(views.len(), 4);
    for (idx, view) in views.iter().enumerate() {
        assert_eq!(
            view.layout.visible,
            idx < DESKTOP_VISIBLE_COUNT,
            "idx {idx}"
        );
    }
    // When the hidden 4th card expires, it must never flash visible for 200 ms.
    let closed = stack.advance(1_000.0, LIVE);
    assert_eq!(
        closed,
        vec![ClosedNotice {
            id: oldest,
            key: None,
            cause: CloseCause::AutoClose,
        }]
    );
    assert_eq!(stack.len(), 3);
    assert!(stack.entries(1_000.0, LIVE).iter().all(|v| v.id != oldest));
}

#[test]
fn desktop_notification_hover_pause_hotkey_and_single_card_guard() {
    // 1. Single card: Alt+T is ignored and card still expires at 4000 ms.
    let mut single = DesktopNotificationState::new();
    let single_id = single.notify(Notification::info("Solo"), 0.0, LIVE);
    assert!(!single.handle_hotkey("t", true, 500.0, LIVE));
    assert!(!single.is_paused());
    assert_eq!(single.next_wakeup_ms(500.0, LIVE), Some(3_500.0));
    assert_eq!(
        single.advance(4_000.0, LIVE),
        vec![ClosedNotice {
            id: single_id,
            key: None,
            cause: CloseCause::AutoClose,
        }]
    );

    // 2. Two cards: Alt+T expands and pauses; dismissing one resumes timer on the remaining card.
    let mut pair = DesktopNotificationState::new();
    let a = pair.notify(Notification::info("A"), 0.0, LIVE);
    let b = pair.notify(Notification::info("B"), 0.0, LIVE);
    assert!(pair.handle_hotkey("t", true, 1_000.0, LIVE));
    assert!(pair.is_expanded());
    assert!(pair.is_paused());
    assert_eq!(pair.next_wakeup_ms(1_000.0, LIVE), None);
    assert!(pair.dismiss_by_user(b, 5_000.0, LIVE));
    assert!(!pair.is_expanded());
    assert!(!pair.is_paused());
    assert_eq!(pair.advance(5_200.0, LIVE).len(), 1);
    assert_eq!(pair.next_wakeup_ms(5_200.0, LIVE), Some(2_800.0));
    assert_eq!(
        pair.advance(8_000.0, LIVE),
        vec![ClosedNotice {
            id: a,
            key: None,
            cause: CloseCause::AutoClose,
        }]
    );

    // 3. Hover pauses all timers; leaving resumes remaining time; Escape collapses Alt+T.
    let mut stack = DesktopNotificationState::new();
    stack.notify(Notification::info("One"), 0.0, LIVE);
    stack.notify(Notification::info("Two"), 0.0, LIVE);
    stack.set_hovered(true, 1_000.0, LIVE);
    assert!(stack.is_expanded());
    assert!(stack.is_paused());
    assert!(stack.advance(10_000.0, LIVE).is_empty());
    stack.set_hovered(false, 10_000.0, LIVE);
    assert!(!stack.is_expanded());
    assert_eq!(stack.next_wakeup_ms(10_000.0, LIVE), Some(3_000.0));
    assert!(stack.handle_hotkey("t", true, 10_100.0, LIVE));
    assert!(stack.handle_hotkey("escape", false, 10_200.0, LIVE));
    assert!(!stack.is_expanded());
}

#[test]
fn desktop_notification_clears_hover_when_last_card_unmounts() {
    // LIVE: hover -> close only card -> advance 200 ms to unmount -> next card runs timer normally.
    let mut live = DesktopNotificationState::new();
    let id = live.notify(Notification::info("Only card"), 0.0, LIVE);
    live.set_hovered(true, 500.0, LIVE);
    assert!(live.is_paused());
    assert!(live.dismiss_by_user(id, 600.0, LIVE));
    assert_eq!(live.advance(800.0, LIVE).len(), 1);
    assert!(live.is_empty());
    assert!(!live.is_paused());
    live.notify(Notification::success("Next card"), 900.0, LIVE);
    assert!(!live.is_paused());
    assert_eq!(live.next_wakeup_ms(900.0, LIVE), Some(DEFAULT_DURATION_MS));

    // REDUCED: hover -> close only card -> immediate unmount -> next card runs timer normally.
    let mut reduced = DesktopNotificationState::new();
    let id = reduced.notify(Notification::info("Only reduced"), 0.0, REDUCED);
    reduced.set_hovered(true, 100.0, REDUCED);
    assert!(reduced.is_paused());
    assert!(reduced.dismiss_by_user(id, 200.0, REDUCED));
    assert!(reduced.is_empty());
    assert!(!reduced.is_paused());
    reduced.notify(Notification::success("Next reduced"), 300.0, REDUCED);
    assert!(!reduced.is_paused());
    assert_eq!(
        reduced.next_wakeup_ms(300.0, REDUCED),
        Some(DEFAULT_DURATION_MS)
    );
}

#[test]
fn desktop_notification_keyed_update_exit_window_and_actions() {
    let mut stack = DesktopNotificationState::new();
    let k1 = stack.notify_keyed(
        "split-folder",
        Notification::warning("Split warning")
            .check(NotificationCheck::new("Do not show again", false))
            .action(NotificationAction::new("keep", "Details").auto_close(false))
            .action(NotificationAction::new("done", "OK")),
        0.0,
        LIVE,
    );
    assert_eq!(stack.toggle_check(k1), Some(true));
    let k2 = stack.notify_keyed(
        "split-folder",
        Notification::warning("Split warning updated")
            .check(NotificationCheck::new("Do not show again", false))
            .action(NotificationAction::new("keep", "Details").auto_close(false))
            .action(NotificationAction::new("done", "OK")),
        500.0,
        LIVE,
    );
    assert_eq!(k1, k2);
    assert_eq!(stack.len(), 1);
    assert_eq!(
        stack.entries(500.0, LIVE)[0]
            .notification
            .check
            .as_ref()
            .map(|c| c.checked),
        Some(false)
    );
    assert!(stack.trigger_action(k1, "keep", 600.0, LIVE));
    assert_eq!(stack.active_count(), 1);
    assert!(stack.trigger_action(k1, "done", 700.0, LIVE));
    // Re-emitting the same key during the 200 ms exit window leaves only 1 active card.
    let k3 = stack.notify_keyed(
        "split-folder",
        Notification::warning("Replacement"),
        750.0,
        LIVE,
    );
    assert_ne!(k3, k1);
    let active_entries: Vec<_> = stack
        .entries(750.0, LIVE)
        .into_iter()
        .filter(|e| e.layout.accepts_input)
        .collect();
    assert_eq!(active_entries.len(), 1);
    assert_eq!(active_entries[0].id, k3);
    assert_eq!(
        stack.advance(750.0, LIVE),
        vec![ClosedNotice {
            id: k1,
            key: Some("split-folder"),
            cause: CloseCause::ActionDismiss,
        }]
    );
}

#[test]
fn desktop_notification_swipe_thresholds_and_continuous_exit() {
    for (case, dir, end_pos, end_ms, expected_dismiss) in [
        ("down short slow", Direction::Ltr, (0.0, 20.0), 500.0, false),
        ("down distance", Direction::Ltr, (0.0, 45.0), 1_000.0, true),
        ("down velocity", Direction::Ltr, (0.0, 20.0), 100.0, true),
        ("ltr inline-end", Direction::Ltr, (46.0, 0.0), 1_000.0, true),
        ("ltr wrong dir", Direction::Ltr, (-60.0, 0.0), 100.0, false),
        (
            "rtl inline-end",
            Direction::Rtl,
            (-46.0, 0.0),
            1_000.0,
            true,
        ),
        ("rtl wrong dir", Direction::Rtl, (60.0, 0.0), 100.0, false),
    ] {
        let mut stack = DesktopNotificationState::new();
        let id = stack.notify(Notification::info("Swipe me"), 0.0, LIVE);
        stack.begin_swipe(id, (0.0, 0.0), 0.0);
        let dismissed = stack.end_swipe(end_pos, dir, end_ms, LIVE);
        assert_eq!(dismissed, expected_dismiss, "{case}");
    }

    // Swiping right continues outward from the release offset without snapping back to 0.
    let mut stack = DesktopNotificationState::new();
    let id = stack.notify(Notification::info("Glide out"), 0.0, LIVE);
    stack.begin_swipe(id, (0.0, 0.0), 0.0);
    assert!(stack.end_swipe((60.0, 0.0), Direction::Ltr, 500.0, LIVE));
    let at_release = stack.entries(500.0, LIVE)[0].layout.translate_x;
    let at_mid = stack.entries(600.0, LIVE)[0].layout.translate_x;
    assert!((at_release - 60.0).abs() < 1e-3, "release tx={at_release}");
    assert!(at_mid > at_release + 20.0, "mid tx={at_mid}");
}

#[test]
fn desktop_notification_slot_reorder_and_collapsed_height_interpolation() {
    let mut stack = DesktopNotificationState::new();
    let a = stack.notify(Notification::info("A"), 0.0, LIVE);
    stack.record_height(a, 84.0, 400.0, LIVE);
    let _b = stack.notify(Notification::info("B"), 400.0, LIVE);
    // Card A smoothly transitions from bottom=0, scale=1.0 to bottom=14, scale=0.95 over 400 ms.
    let a_start = stack
        .entries(400.0, LIVE)
        .into_iter()
        .find(|e| e.id == a)
        .unwrap()
        .layout;
    let a_mid = stack
        .entries(600.0, LIVE)
        .into_iter()
        .find(|e| e.id == a)
        .unwrap()
        .layout;
    let a_end = stack
        .entries(800.0, LIVE)
        .into_iter()
        .find(|e| e.id == a)
        .unwrap()
        .layout;
    assert!((a_start.bottom_offset_px - 0.0).abs() < 1e-3);
    assert!(a_mid.bottom_offset_px > 5.0 && a_mid.bottom_offset_px < 14.0);
    assert!((a_end.bottom_offset_px - 14.0).abs() < 1e-3);
    assert!(a_mid.scale < 1.0 && a_mid.scale > 0.95);
    assert!((a_end.scale - 0.95).abs() < 1e-3);

    // Expanding smoothly interpolates collapsed_height_px from front_height (58) toward 84.
    stack.set_hovered(true, 800.0, LIVE);
    let h_mid = stack
        .entries(1_000.0, LIVE)
        .into_iter()
        .find(|e| e.id == a)
        .unwrap()
        .layout
        .collapsed_height_px
        .expect("interpolated height mid-expand");
    assert!(h_mid > 58.0 && h_mid < 84.0, "h_mid={h_mid}");
    let h_end = stack
        .entries(1_200.0, LIVE)
        .into_iter()
        .find(|e| e.id == a)
        .unwrap()
        .layout
        .collapsed_height_px;
    assert_eq!(h_end, None);
}

#[test]
fn desktop_notification_infinite_and_reduced_instant_policies() {
    let mut stack = DesktopNotificationState::new();
    let _inf = stack.notify(
        Notification::error("Persistent").duration_ms(f64::INFINITY),
        0.0,
        LIVE,
    );
    assert_eq!(stack.next_wakeup_ms(0.0, LIVE), None);
    assert!(stack.advance(1_000_000.0, LIVE).is_empty());
    assert_eq!(stack.active_count(), 1);

    for policy in [MotionPolicy::REDUCED, MotionPolicy::INSTANT] {
        let mut stack = DesktopNotificationState::new();
        let id = stack.notify(
            Notification::info("Static").duration_ms(1_000.0),
            0.0,
            policy,
        );
        assert!(!stack.is_animating(0.0, policy));
        assert_eq!(stack.entries(0.0, policy)[0].layout.opacity, 1.0);
        assert_eq!(stack.next_wakeup_ms(0.0, policy), Some(1_000.0));
        assert!(stack.advance(999.0, policy).is_empty());
        assert_eq!(stack.len(), 1);
        assert_eq!(
            stack.advance(1_000.0, policy),
            vec![ClosedNotice {
                id,
                key: None,
                cause: CloseCause::AutoClose,
            }]
        );
        assert!(stack.is_empty());
        assert!(!stack.has_pending_closed());
        assert_eq!(stack.next_wakeup_ms(1_000.0, policy), None);

        // Closing an infinite card under REDUCED/INSTANT queues pending_closed until advance().
        let inf = stack.notify(
            Notification::error("Inf").duration_ms(f64::INFINITY),
            0.0,
            policy,
        );
        assert!(stack.dismiss_by_user(inf, 100.0, policy));
        assert!(stack.is_empty());
        assert!(stack.has_pending_closed());
        assert_eq!(
            stack.advance(100.0, policy),
            vec![ClosedNotice {
                id: inf,
                key: None,
                cause: CloseCause::UserDismiss,
            }]
        );
        assert!(!stack.has_pending_closed());
    }
}

#[test]
fn progress_ring_arc_follows_the_mode_value_transition_and_policy() {
    let mut ring = ProgressRingState::default();
    ring.set_mode(ProgressRingMode::Determinate(0.5), 0.0, LIVE);
    assert_eq!(ring.arc(0.0, LIVE).sweep, PI);
    assert!(!ring.is_animating(0.0, LIVE));
    ring.set_mode(ProgressRingMode::Determinate(1.5), 100.0, LIVE);
    assert!(ring.is_animating(150.0, LIVE));
    let sweep = ring.arc(150.0, LIVE).sweep;
    assert!(sweep > PI && sweep < TAU);
    assert_eq!(ring.arc(300.0, LIVE).sweep, TAU);
    assert!(!ring.is_animating(300.0, LIVE));
    ring.set_mode(ProgressRingMode::Determinate(f32::NAN), 300.0, REDUCED);
    assert_eq!(ring.arc(300.0, REDUCED).sweep, 0.0);

    ring.set_mode(ProgressRingMode::Indeterminate, 300.0, LIVE);
    // (now, policy, start, animating)
    for (now_ms, policy, start, animating) in [
        (0.0, LIVE, -FRAC_PI_2, true),
        (250.0, LIVE, 0.0, true),
        (1500.0, LIVE, FRAC_PI_2, true),
        (250.0, REDUCED, -FRAC_PI_2, false),
        (250.0, MotionPolicy::INSTANT, -FRAC_PI_2, false),
    ] {
        let arc = ring.arc(now_ms, policy);
        assert!((arc.start - start).abs() < EPS, "{now_ms}: {arc:?}");
        assert!((arc.sweep - FRAC_PI_2).abs() < EPS);
        assert_eq!(ring.is_animating(now_ms, policy), animating);
    }

    ring.set_mode(ProgressRingMode::Determinate(0.25), 400.0, LIVE);
    assert_eq!(ring.arc(400.0, LIVE).sweep, FRAC_PI_2);
    assert!(!ring.is_animating(400.0, LIVE));
}

struct RingView(ProgressRingArc);

impl Render for RingView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(8.0)).child(
            ProgressRing::new(self.0, hsla(0.0, 0.0, 0.5, 1.0), hsla(0.6, 0.8, 0.5, 1.0))
                .size(px(48.0))
                .stroke_width(px(6.0)),
        )
    }
}

const SCALE: f32 = 2.0;
const GRID: usize = 128;

/// Paints one ring in a headless window and samples the painted triangles at each device
/// pixel center. Each pixel holds the number of the last path that covers it, or zero.
fn ring_coverage(arc: ProgressRingArc) -> Vec<u8> {
    let platform = HeadlessPlatform::new(64, 64, SCALE);
    let handle: Rc<RefCell<Option<WindowHandle<RingView>>>> = Rc::default();
    let handle_out = handle.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(64.0), px(64.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| RingView(arc)),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle.borrow_mut().take().expect("window handle");
    platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window")
        .request_frame();

    let triangles: Vec<Vec<[(f32, f32); 3]>> = app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                let mut paths: Vec<_> = window.rendered_scene().paths.iter().collect();
                paths.sort_by_key(|path| path.order);
                paths
                    .iter()
                    .map(|path| {
                        assert_eq!(path.transformation, TransformationMatrix::unit());
                        let scale = path.scale_factor;
                        path.vertices
                            .chunks_exact(3)
                            .map(|tri| {
                                std::array::from_fn(|i| {
                                    let p = tri[i].xy_position;
                                    (f32::from(p.x) * scale, f32::from(p.y) * scale)
                                })
                            })
                            .collect()
                    })
                    .collect()
            })
            .expect("window")
    });

    let mut grid = vec![0u8; GRID * GRID];
    for (index, path) in triangles.iter().enumerate() {
        for &[a, b, c] in path {
            let cross = |p: (f32, f32), q: (f32, f32), r: (f32, f32)| {
                (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
            };
            let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as usize;
            let max_x = (a.0.max(b.0).max(c.0).ceil() as usize).min(GRID);
            let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as usize;
            let max_y = (a.1.max(b.1).max(c.1).ceil() as usize).min(GRID);
            for y in min_y..max_y {
                for x in min_x..max_x {
                    let p = (x as f32 + 0.5, y as f32 + 0.5);
                    let (d0, d1, d2) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
                    let inside = (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0)
                        || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0);
                    if inside {
                        grid[y * GRID + x] = index as u8 + 1;
                    }
                }
            }
        }
    }
    grid
}

#[test]
fn progress_ring_paints_track_and_arc_coverage_in_a_headless_window() {
    let determinate = |fraction: f32| {
        let mut ring = ProgressRingState::default();
        ring.set_mode(ProgressRingMode::Determinate(fraction), 0.0, LIVE);
        ring_coverage(ring.arc(0.0, LIVE))
    };
    let mut indeterminate = ProgressRingState::default();
    indeterminate.set_mode(ProgressRingMode::Indeterminate, 0.0, LIVE);

    let count = |grid: &[u8], value: u8| grid.iter().filter(|&&v| v == value).count();
    let empty = determinate(0.0);
    let track = count(&empty, 1);
    assert_eq!(count(&empty, 2), 0, "no arc at 0%");
    // The ring of radius 21 and width 6 at scale 2 covers about 2 * PI * 42 * 12 pixels.
    let expected_track = 2.0 * PI * 42.0 * 12.0;
    assert!(
        (track as f32 - expected_track).abs() < 0.05 * expected_track,
        "track {track}"
    );
    // The ring center at (32, 32) stays empty.
    assert_eq!(empty[64 * GRID + 64], 0);

    let mut previous = 0;
    for fraction in [0.25, 0.5, 1.0] {
        let grid = determinate(fraction);
        let arc = count(&grid, 2);
        let ratio = arc as f32 / track as f32;
        assert!((ratio - fraction).abs() < 0.03, "{fraction}: ratio {ratio}");
        assert!(arc > previous, "{fraction}: {arc} <= {previous}");
        assert_eq!(count(&grid, 0) + arc + count(&grid, 1), GRID * GRID);
        previous = arc;
    }

    // A quarter arc covers the top end clockwise from 12 o'clock and not the bottom end.
    let quarter = determinate(0.25);
    assert_eq!(quarter[22 * GRID + 70], 2, "just after 12 o'clock");
    assert_eq!(quarter[22 * GRID + 58], 1, "just before 12 o'clock");
    assert_eq!(quarter[70 * GRID + 106], 1, "just after 3 o'clock");

    // The static reduced arc matches 25%; the turning arc differs from it.
    let reduced = ring_coverage(indeterminate.arc(250.0, REDUCED));
    assert_eq!(reduced, quarter);
    let turning = ring_coverage(indeterminate.arc(250.0, LIVE));
    let changed = turning.iter().zip(&quarter).filter(|(a, b)| a != b).count();
    assert!(changed > count(&quarter, 2), "changed {changed}");
    let turned_arc = count(&turning, 2) as f32;
    let quarter_arc = count(&quarter, 2) as f32;
    assert!((turned_arc - quarter_arc).abs() < 0.03 * quarter_arc);
}
