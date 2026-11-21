//! Deterministic timelines of the closed-form motion primitives: color interpolation, hover
//! progress, the placeholder pulse, the delayed hover card, the toast queue, the overlay
//! scrollbar and the progress ring, with the frames each one asks for while it waits, and the
//! progress ring coverage that a headless window paints.

use std::{
    cell::RefCell,
    f32::consts::{FRAC_PI_2, PI, TAU},
    rc::Rc,
};

use ui::{
    Application, Bounds, Context, HeadlessPlatform, Hsla, IntoElement, Render,
    TransformationMatrix, Window, WindowBounds, WindowHandle, WindowOptions, div, hsla, point,
    prelude::*, px, size,
};
use ui_kit::{
    DelayedHoverPresence, HoverTransition, MotionPolicy, ProgressRing, ProgressRingArc,
    ProgressRingMode, ProgressRingState, ScrollbarFadeState, SkeletonPulse, ToastQueueState,
    lerp_hsla,
};

const LIVE: MotionPolicy = MotionPolicy::LIVE;
const REDUCED: MotionPolicy = MotionPolicy::REDUCED;
const EPS: f32 = 1e-4;

fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(1.0);
    d.min(1.0 - d)
}

fn assert_hsla_near(actual: Hsla, expected: Hsla, case: &str) {
    assert!(
        hue_distance(actual.h, expected.h) < EPS
            && (actual.s - expected.s).abs() < EPS
            && (actual.l - expected.l).abs() < EPS
            && (actual.a - expected.a).abs() < EPS,
        "{case}: {actual:?} != {expected:?}"
    );
    assert!((0.0..1.0).contains(&actual.h), "{case}: hue {}", actual.h);
}

#[test]
fn lerp_hsla_keeps_the_visible_color_at_transparent_ends_and_takes_the_short_hue_path() {
    let clear = hsla(0.0, 0.0, 0.0, 0.0);
    let red = hsla(0.0, 0.8, 0.5, 1.0);
    let blue = hsla(0.6, 0.7, 0.4, 0.8);
    // (case, from, to, t, expected)
    let cases = [
        ("fade in", clear, red, 0.5, hsla(0.0, 0.8, 0.5, 0.5)),
        ("fade in start", clear, blue, 0.0, hsla(0.6, 0.7, 0.4, 0.0)),
        ("fade out", red, clear, 0.25, hsla(0.0, 0.8, 0.5, 0.75)),
        ("fade out end", blue, clear, 1.0, hsla(0.6, 0.7, 0.4, 0.0)),
        (
            "both clear",
            hsla(0.2, 0.4, 0.6, 0.0),
            hsla(0.4, 0.6, 0.2, 0.0),
            0.5,
            hsla(0.3, 0.5, 0.4, 0.0),
        ),
        (
            "hue wraps up",
            hsla(0.9, 0.5, 0.5, 1.0),
            hsla(0.1, 0.5, 0.5, 1.0),
            0.5,
            hsla(0.0, 0.5, 0.5, 1.0),
        ),
        (
            "hue wraps down",
            hsla(0.1, 0.5, 0.5, 1.0),
            hsla(0.9, 0.5, 0.5, 1.0),
            0.25,
            hsla(0.05, 0.5, 0.5, 1.0),
        ),
        ("t above one", red, blue, 2.0, blue),
        ("t below zero", red, blue, -1.0, red),
    ];
    for (case, from, to, t, expected) in cases {
        assert_hsla_near(lerp_hsla(from, to, t), expected, case);
    }
}

#[test]
fn hover_transition_reverses_from_the_current_progress_and_settles_without_motion() {
    let normal = hsla(0.0, 0.0, 0.0, 0.0);
    let hovered = hsla(0.6, 0.5, 0.5, 1.0);

    let mut hover = HoverTransition::default();
    assert_eq!(hover.progress(0.0, LIVE), 0.0);
    hover.set_hovered(true, 0.0, LIVE);
    let mid = hover.progress(60.0, LIVE);
    assert!(mid > 0.0 && mid < 1.0);
    assert!(hover.is_animating(60.0, LIVE));
    assert_hsla_near(
        hover.color(normal, hovered, 60.0, LIVE),
        hsla(0.6, 0.5, 0.5, mid),
        "hover color",
    );
    hover.set_hovered(false, 60.0, LIVE);
    assert_eq!(hover.progress(60.0, LIVE), mid);
    assert!(hover.progress(90.0, LIVE) < mid);
    assert_eq!(hover.progress(180.0, LIVE), 0.0);
    assert!(!hover.is_animating(180.0, LIVE));

    for policy in [MotionPolicy::REDUCED, MotionPolicy::INSTANT] {
        let mut hover = HoverTransition::default();
        hover.set_hovered(true, 0.0, policy);
        assert_eq!(hover.progress(0.0, policy), 1.0);
        assert!(!hover.is_animating(0.0, policy));
    }
}

#[test]
fn skeleton_pulse_follows_the_shared_cosine_and_stays_static_without_motion() {
    let pulse = SkeletonPulse::default();
    for (now_ms, expected) in [
        (0.0, 0.5),
        (500.0, 0.75),
        (1000.0, 1.0),
        (1500.0, 0.75),
        (2000.0, 0.5),
        (2500.0, 0.75),
        (-500.0, 0.75),
    ] {
        let alpha = pulse.alpha(now_ms, LIVE);
        assert!((alpha - expected).abs() < EPS, "{now_ms}: {alpha}");
    }
    assert!(pulse.is_animating(LIVE));
    for policy in [MotionPolicy::REDUCED, MotionPolicy::INSTANT] {
        assert!(!pulse.is_animating(policy));
        for now_ms in [0.0, 500.0, 1000.0] {
            assert_eq!(pulse.alpha(now_ms, policy), 0.75);
        }
    }
}

#[test]
fn delayed_hover_waits_without_frames_and_opens_warm_targets_at_once() {
    let mut card = DelayedHoverPresence::default();
    card.pointer_enter("a", 0.0, LIVE);
    // (now, waiting time, animating)
    for (now_ms, wakeup, animating) in [(0.0, Some(400.0), false), (250.0, Some(150.0), false)] {
        card.advance(now_ms, LIVE);
        assert_eq!(card.item(), None);
        assert_eq!(card.next_wakeup_ms(now_ms, LIVE), wakeup);
        assert_eq!(card.is_animating(now_ms, LIVE), animating);
    }
    card.pointer_enter("a", 300.0, LIVE);
    assert_eq!(card.next_wakeup_ms(300.0, LIVE), Some(100.0));
    assert!(card.is_animating(400.0, LIVE));
    card.advance(400.0, LIVE);
    assert_eq!(card.item(), Some(&"a"));
    assert_eq!(card.opacity(400.0), 0.0);
    assert_eq!(card.next_wakeup_ms(400.0, LIVE), None);
    assert!(card.is_animating(460.0, LIVE));
    assert_eq!(card.opacity(520.0), 1.0);
    assert!(!card.is_animating(520.0, LIVE));

    // An open card hands off to a new target at once.
    card.pointer_enter("b", 600.0, LIVE);
    assert_eq!(card.item(), Some(&"b"));
    assert_eq!(card.opacity(600.0), 1.0);

    // The exit keeps the card mounted without input for 80 ms.
    card.pointer_leave(700.0, LIVE);
    assert!(!card.accepts_input());
    assert!(card.is_animating(740.0, LIVE));
    card.advance(780.0, LIVE);
    assert_eq!(card.item(), None);
    assert!(!card.is_animating(780.0, LIVE));

    // (enter time after a leave at 1000, opens at once)
    for (enter_ms, warm) in [(1150.0, true), (1151.0, false)] {
        let mut card = DelayedHoverPresence::default();
        card.pointer_enter("a", 0.0, LIVE);
        card.advance(400.0, LIVE);
        card.pointer_leave(1000.0, LIVE);
        card.pointer_enter("c", enter_ms, LIVE);
        assert_eq!(card.accepts_input(), warm, "{enter_ms}");
        let wakeup = card.next_wakeup_ms(enter_ms, LIVE);
        assert_eq!(wakeup, (!warm).then_some(400.0), "{enter_ms}");
    }

    // A late wakeup anchors the fade-in at the end of the delay.
    let mut prompt = DelayedHoverPresence::default();
    let mut late = DelayedHoverPresence::default();
    for card in [&mut prompt, &mut late] {
        card.pointer_enter("a", 0.0, LIVE);
    }
    prompt.advance(400.0, LIVE);
    late.advance(460.0, LIVE);
    let opacity = late.opacity(460.0);
    assert!(opacity > 0.0 && opacity < 1.0);
    assert_eq!(opacity, prompt.opacity(460.0));

    // Reduced motion keeps the delay and removes the fades.
    let mut card = DelayedHoverPresence::default();
    card.pointer_enter("a", 0.0, REDUCED);
    assert_eq!(card.next_wakeup_ms(0.0, REDUCED), Some(400.0));
    card.advance(400.0, REDUCED);
    assert_eq!(card.opacity(400.0), 1.0);
    assert!(!card.is_animating(400.0, REDUCED));
    card.pointer_leave(500.0, REDUCED);
    assert_eq!(card.item(), None);
}

#[test]
fn toast_queue_waits_without_frames_pauses_expiry_and_keeps_ttl_under_reduced_motion() {
    let mut toasts = ToastQueueState::default();
    toasts.push("a", "saved", 3000.0, 0.0, LIVE);
    toasts.push("b", "copied", 1000.0, 100.0, LIVE);
    // (now, animating, waiting time)
    for (now_ms, animating, wakeup) in [
        (200.0, true, Some(900.0)),
        (300.0, false, Some(800.0)),
        (1000.0, false, Some(100.0)),
    ] {
        toasts.prune(now_ms, LIVE);
        assert_eq!(toasts.is_animating(now_ms, LIVE), animating, "{now_ms}");
        assert_eq!(toasts.next_wakeup_ms(now_ms, LIVE), wakeup, "{now_ms}");
    }

    toasts.pause(&"b", 1050.0);
    toasts.prune(1200.0, LIVE);
    assert_eq!(toasts.len(), 2);
    assert_eq!(toasts.next_wakeup_ms(1200.0, LIVE), Some(1800.0));
    toasts.resume(&"b", 2000.0);
    assert_eq!(toasts.next_wakeup_ms(2000.0, LIVE), Some(50.0));

    // A late prune anchors the exit at the expiry time.
    toasts.prune(2100.0, LIVE);
    let views: Vec<_> = toasts
        .items(2100.0)
        .map(|v| (*v.id, v.accepts_input))
        .collect();
    assert_eq!(views, [("a", true), ("b", false)]);
    assert!(toasts.is_animating(2100.0, LIVE));
    toasts.prune(2200.0, LIVE);
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts.next_wakeup_ms(2200.0, LIVE), Some(800.0));

    toasts.dismiss(&"a", 2300.0, LIVE);
    assert_eq!(toasts.next_wakeup_ms(2300.0, LIVE), None);
    toasts.prune(2450.0, LIVE);
    assert!(toasts.is_empty());

    let mut toasts = ToastQueueState::default();
    toasts.push(1, (), 1000.0, 0.0, REDUCED);
    assert_eq!(toasts.items(0.0).next().map(|v| v.progress), Some(1.0));
    // (now, toasts left, waiting time)
    for (now_ms, len, wakeup) in [
        (0.0, 1, Some(1000.0)),
        (999.0, 1, Some(1.0)),
        (1000.0, 0, None),
    ] {
        toasts.prune(now_ms, REDUCED);
        assert_eq!(toasts.len(), len, "{now_ms}");
        assert!(!toasts.is_animating(now_ms, REDUCED));
        assert_eq!(toasts.next_wakeup_ms(now_ms, REDUCED), wakeup, "{now_ms}");
    }
}

#[test]
fn scrollbar_fade_holds_without_frames_and_stays_visible_while_hovered_or_dragged() {
    let mut bar = ScrollbarFadeState::default();
    assert_eq!(bar.opacity(0.0, LIVE), 0.0);
    bar.on_scroll(0.0, LIVE);
    // (now, animating, waiting time, opacity; NaN means between 0 and 1)
    for (now_ms, animating, wakeup, opacity) in [
        (50.0, true, Some(850.0), f32::NAN),
        (100.0, false, Some(800.0), 1.0),
        (500.0, false, Some(400.0), 1.0),
        (899.0, false, Some(1.0), 1.0),
        (1000.0, true, None, f32::NAN),
        (1150.0, false, None, 0.0),
    ] {
        assert_eq!(bar.is_animating(now_ms, LIVE), animating, "{now_ms}");
        assert_eq!(bar.next_wakeup_ms(now_ms, LIVE), wakeup, "{now_ms}");
        let actual = bar.opacity(now_ms, LIVE);
        if opacity.is_nan() {
            assert!(actual > 0.0 && actual < 1.0, "{now_ms}: {actual}");
        } else {
            assert_eq!(actual, opacity, "{now_ms}");
        }
    }

    // A scroll during the fade-out starts from the current opacity.
    let mut bar = ScrollbarFadeState::default();
    bar.on_scroll(0.0, LIVE);
    let before = bar.opacity(1000.0, LIVE);
    bar.on_scroll(1000.0, LIVE);
    assert_eq!(bar.opacity(1000.0, LIVE), before);
    assert_eq!(bar.opacity(1100.0, LIVE), 1.0);

    // Hover and drag lock the scrollbar; the hold starts when both end.
    let mut bar = ScrollbarFadeState::default();
    bar.on_scroll(0.0, LIVE);
    bar.set_pointer_over(true, 500.0, LIVE);
    bar.set_dragging(true, 600.0, LIVE);
    bar.set_pointer_over(false, 700.0, LIVE);
    for now_ms in [700.0, 5000.0] {
        assert_eq!(bar.opacity(now_ms, LIVE), 1.0);
        assert_eq!(bar.next_wakeup_ms(now_ms, LIVE), None);
        assert!(!bar.is_animating(now_ms, LIVE));
    }
    bar.set_dragging(false, 5000.0, LIVE);
    assert_eq!(bar.next_wakeup_ms(5000.0, LIVE), Some(800.0));

    // A pointer that leaves a hidden scrollbar does not show it.
    let mut bar = ScrollbarFadeState::default();
    bar.set_pointer_over(false, 0.0, LIVE);
    assert_eq!(bar.opacity(0.0, LIVE), 0.0);
    assert_eq!(bar.next_wakeup_ms(0.0, LIVE), None);

    // Reduced motion keeps the hold and removes the fades.
    let mut bar = ScrollbarFadeState::default();
    bar.on_scroll(0.0, REDUCED);
    assert_eq!(bar.opacity(0.0, REDUCED), 1.0);
    assert!(!bar.is_animating(0.0, REDUCED));
    assert_eq!(bar.next_wakeup_ms(0.0, REDUCED), Some(800.0));
    assert_eq!(bar.opacity(800.0, REDUCED), 0.0);
    assert!(!bar.is_animating(800.0, REDUCED));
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
