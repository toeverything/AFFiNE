use ui::{
    BackPhase, Direction, PanHandoff, Point, ScrollAxis, TouchEvent, TouchGesture,
    TouchGestureRecognizer, TouchId, TouchPhase, point, px,
};

fn touch(id: u64, phase: TouchPhase, x: f32, y: f32) -> TouchEvent {
    TouchEvent {
        id: TouchId(id),
        phase,
        position: point(px(x), px(y)),
        predicted_position: None,
        force: None,
        timestamp_ms: None,
    }
}

#[test]
fn touch_gesture_recognizer_table_driven_scenarios() {
    let vw = px(390.0);
    let f = |r: &mut TouchGestureRecognizer, id, ph, x, y, t| {
        r.feed(&touch(id, ph, x, y), t, Direction::Ltr, vw)
    };
    let mut rec = TouchGestureRecognizer::default();
    // 1. Tap (including 350ms release below 500ms long-press threshold, no dead zone) and DoubleTap.
    assert!(f(&mut rec, 1, TouchPhase::Started, 100.0, 200.0, 0).is_empty());
    assert_eq!(
        f(&mut rec, 1, TouchPhase::Ended, 102.0, 201.0, 350).as_slice(),
        &[TouchGesture::Tap {
            position: point(px(102.0), px(201.0)),
            count: 1
        }]
    );
    assert!(f(&mut rec, 2, TouchPhase::Started, 104.0, 202.0, 450).is_empty());
    assert_eq!(
        f(&mut rec, 2, TouchPhase::Ended, 105.0, 202.0, 500).as_slice(),
        &[
            TouchGesture::Tap {
                position: point(px(105.0), px(202.0)),
                count: 2
            },
            TouchGesture::DoubleTap {
                position: point(px(105.0), px(202.0))
            },
        ]
    );

    // 2. LongPress via scheduler tick (zero wall clock).
    let mut lp = TouchGestureRecognizer::default();
    f(&mut lp, 3, TouchPhase::Started, 120.0, 120.0, 1000);
    assert!(lp.tick(1499).is_empty());
    assert_eq!(
        lp.tick(1500).as_slice(),
        &[TouchGesture::LongPress {
            position: point(px(120.0), px(120.0))
        }]
    );
    let lp_end = f(&mut lp, 3, TouchPhase::Ended, 120.0, 120.0, 1600);
    assert_eq!(
        lp_end.as_slice(),
        &[TouchGesture::LongPressEnd {
            position: point(px(120.0), px(120.0))
        }]
    );

    // 3. Nested pan handoff and Panning to Pinching emit PanEnd(cancelled: true) first.
    let mut pan = TouchGestureRecognizer::default();
    let fb = |r: &mut TouchGestureRecognizer, ph, x, y, t| {
        r.feed_with_scroll_bounds(&touch(4, ph, x, y), t, Direction::Ltr, vw, false, true)
    };
    fb(&mut pan, TouchPhase::Started, 100.0, 100.0, 0);
    assert!(matches!(
        fb(&mut pan, TouchPhase::Moved, 130.0, 102.0, 16).as_slice(),
        [
            TouchGesture::PanStart {
                axis: Some(ScrollAxis::Horizontal),
                ..
            },
            TouchGesture::PanUpdate {
                axis: Some(ScrollAxis::Horizontal),
                handoff: PanHandoff::Parent,
                ..
            }
        ]
    ));
    assert!(matches!(
        f(&mut pan, 5, TouchPhase::Started, 230.0, 102.0, 24).as_slice(),
        [
            TouchGesture::PanEnd {
                cancelled: true,
                ..
            },
            TouchGesture::PinchStart { .. }
        ]
    ));
    // 4. Double-finger cancel deduplication emits PinchEnd once.
    assert!(matches!(
        f(&mut pan, 4, TouchPhase::Cancelled, 130.0, 102.0, 32).as_slice(),
        [TouchGesture::PinchEnd { .. }]
    ));
    assert!(f(&mut pan, 5, TouchPhase::Cancelled, 230.0, 102.0, 32).is_empty());

    // 5. Stale velocity resets to zero when a finger pauses more than 80ms before lift.
    let mut pause_pan = TouchGestureRecognizer::default();
    f(&mut pause_pan, 6, TouchPhase::Started, 50.0, 50.0, 0);
    f(&mut pause_pan, 6, TouchPhase::Moved, 120.0, 50.0, 16);
    assert!(matches!(
        f(&mut pause_pan, 6, TouchPhase::Ended, 120.0, 50.0, 150).as_slice(),
        [TouchGesture::PanEnd { velocity, cancelled: false, .. }] if *velocity == Point::default()
    ));

    // 6. Three-finger pinch lifting one finger re-anchors without a scale jump.
    let mut pinch = TouchGestureRecognizer::default();
    f(&mut pinch, 10, TouchPhase::Started, 100.0, 200.0, 0);
    f(&mut pinch, 11, TouchPhase::Started, 200.0, 200.0, 10);
    f(&mut pinch, 11, TouchPhase::Moved, 300.0, 200.0, 26);
    f(&mut pinch, 12, TouchPhase::Started, 150.0, 300.0, 30);
    // Lift finger 11 so fingers 10 and 12 re-anchor at total_scale == 2.0.
    assert!(f(&mut pinch, 11, TouchPhase::Ended, 300.0, 200.0, 40).is_empty());
    match f(&mut pinch, 12, TouchPhase::Moved, 150.0, 300.0, 50)[0] {
        TouchGesture::PinchUpdate {
            scale_delta,
            total_scale,
            ..
        } => {
            assert!((scale_delta - 1.0).abs() < 1e-4);
            assert!((total_scale - 2.0).abs() < 1e-4);
        }
        other => panic!("expected PinchUpdate after 3-finger re-anchor, got {other:?}"),
    }

    // 7. Direction-aware edge back gesture (LTR left edge and RTL right edge).
    let edge_cases = [
        (Direction::Ltr, 8.0_f32, 70.0_f32, true),
        (Direction::Ltr, 8.0_f32, 26.0_f32, false),
        (Direction::Rtl, 382.0_f32, 320.0_f32, true),
        (Direction::Rtl, 382.0_f32, 364.0_f32, false),
    ];
    for (dir, start_x, end_x, expect_commit) in edge_cases {
        let mut back = TouchGestureRecognizer::default();
        back.feed(&touch(20, TouchPhase::Started, start_x, 200.0), 0, dir, vw);
        let moved = back.feed(&touch(20, TouchPhase::Moved, end_x, 200.0), 200, dir, vw);
        assert!(matches!(moved[0], TouchGesture::EdgeBack(BackPhase::Start)));
        assert!(matches!(
            moved[1],
            TouchGesture::EdgeBack(BackPhase::Progress(_))
        ));
        let ended = back.feed(&touch(20, TouchPhase::Ended, end_x, 200.0), 260, dir, vw);
        let expected = if expect_commit {
            BackPhase::Commit
        } else {
            BackPhase::Cancel
        };
        assert_eq!(
            ended.as_slice(),
            &[TouchGesture::EdgeBack(expected)],
            "dir={dir:?}"
        );
    }
}
