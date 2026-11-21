//! The frame probe of `Window`: it reads no clock and keeps no record without a frame listener,
//! and with one it records the invalidation latency, the phase times, and the layout work of
//! each frame.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use crate::bidi_multiline_controls::DeterministicBidiTextSystem;
use ui::telemetry::{
    self, Batch, DrainMode, FRAME_INPUT, FRAME_PRESENTED, FrameRecord, ManualClock, Pipeline,
    PruneTier, ScopeId, ScopeKey, ScopeValue, Sink,
};
use ui::{
    Bounds, Context, HeadlessPlatform, HeadlessWindow, IntoElement, Render, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, prelude::*, px, size,
};

struct Lines(usize);

impl Render for Lines {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .children((0..self.0).map(|i| div().h(px(20.)).child(format!("line {i}"))))
    }
}

#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<FrameRecord>>>);

impl Sink for Frames {
    fn accept(&mut self, batch: &Batch<'_>) {
        let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        frames.extend_from_slice(&batch.frames);
    }
}

impl Frames {
    /// Takes the collected frames of `scope`. Other tests of this binary draw windows on their
    /// own threads while the pipeline is installed; their frames carry another scope.
    fn take(&self, scope: ScopeId) -> Vec<FrameRecord> {
        telemetry::flush();
        let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (ours, rest) = std::mem::take(&mut *frames)
            .into_iter()
            .partition(|frame| frame.window_scope == scope.0);
        *frames = rest;
        ours
    }
}

fn open() -> (HeadlessWindow, WindowHandle<Lines>, ui::ApplicationHandle) {
    let platform = HeadlessPlatform::new_with_text_system(
        390,
        844,
        1.0,
        Arc::new(DeterministicBidiTextSystem),
    );
    let handle = Rc::new(RefCell::new(None));
    let slot = handle.clone();
    let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(390.), px(844.)),
            ))),
            ..WindowOptions::default()
        };
        let window = cx
            .open_window(options, |_, cx| cx.new(|_| Lines(3)))
            .expect("open headless window");
        *slot.borrow_mut() = Some(window);
    });
    let window = handle.borrow_mut().take().expect("window handle");
    let headless = platform.windows().into_iter().next().expect("window");
    (headless, window, app)
}

fn drain(app: &ui::ApplicationHandle, window: WindowHandle<Lines>) -> Vec<FrameRecord> {
    let mut out = Vec::new();
    app.update(|cx| window.update(cx, |_, w, _| w.drain_frame_records(&mut out)))
        .expect("window");
    out
}

#[test]
fn frame_probe_records_invalidation_latency_and_work_only_while_frames_listen() {
    telemetry::shutdown();
    let (headless, window, app) = open();
    headless.request_frame();
    assert!(drain(&app, window).is_empty(), "no listener, no record");

    let frames = Frames::default();
    let mut pipeline = Pipeline::new(Arc::new(ManualClock::new(7, 9)), frames.clone());
    pipeline.drain = DrainMode::Manual;
    telemetry::install(pipeline);
    telemetry::set_prune_tier(PruneTier::TierC);
    let scope = telemetry::scopes().intern(
        ScopeId::ROOT,
        [(ScopeKey::Pane, ScopeValue::from("frame probe test"))],
    );
    let _scope = telemetry::enter_scope(scope);
    // The first probed frame of a window keeps the work totals since the window opened.
    app.update(|cx| window.update(cx, |_, w, _| w.refresh()))
        .expect("window");
    headless.request_frame();
    assert_eq!(frames.take(scope).len(), 1);

    // Each case invalidates the window one way and presents one frame.
    type Invalidate = fn(&mut Lines, &mut Window, &mut Context<Lines>);
    let cases: [(&str, Invalidate); 3] = [
        ("refresh", |_, window, _| window.refresh()),
        ("notify", |_, _, cx| cx.notify()),
        ("notify with more lines", |view, _, cx| {
            view.0 = 6;
            cx.notify();
        }),
    ];
    let mut seen = Vec::new();
    for (name, invalidate) in cases {
        let before = app
            .update(|cx| window.update(cx, |_, w, _| w.layout_stats()))
            .expect("window");
        app.update(|cx| window.update(cx, invalidate))
            .expect("window");
        headless.request_frame();
        let after = app
            .update(|cx| window.update(cx, |_, w, _| w.layout_stats()))
            .expect("window");
        let presented = frames.take(scope);
        let [frame] = presented.as_slice() else {
            panic!("{name}: expected one presented frame, got {presented:?}");
        };
        assert_eq!(frame.flags, FRAME_INPUT | FRAME_PRESENTED, "{name}");
        assert!(frame.input_to_frame_us > 0, "{name}: {frame:?}");
        assert!(frame.total_us >= frame.build_us + frame.paint_us, "{name}");
        assert_eq!(
            frame.mono_us, 7,
            "{name}: the pipeline clock stamps the frame"
        );
        let work = [
            frame.nodes_created,
            frame.nodes_reused,
            frame.lines_shaped,
            u32::from(frame.layers_demoted),
        ];
        let expected = [
            after.nodes_created - before.nodes_created,
            after.nodes_reused - before.nodes_reused,
            after.lines_shaped - before.lines_shaped,
            after.layers_demoted - before.layers_demoted,
        ]
        .map(|n| u32::try_from(n).expect("small"));
        assert_eq!(work, expected, "{name}");
        seen.push(work);
    }
    let total = seen
        .iter()
        .fold([0; 4], |sum, w| std::array::from_fn(|i| sum[i] + w[i]));
    assert!(total[0] > 0 && total[1] > 0 && total[2] > 0, "{seen:?}");

    // A draw without a present stays in the window for `drain_frame_records`. The draw renders
    // the root view, so it runs on the window and not inside an update of that view.
    app.update(|cx| {
        cx.update_window(window.into(), |_, w, cx| {
            w.refresh();
            w.draw(cx).clear(cx);
        })
    })
    .expect("window");
    let unpresented = drain(&app, window);
    assert_eq!(unpresented.len(), 1);
    assert_eq!(unpresented[0].flags & FRAME_PRESENTED, 0);
    assert!(frames.take(scope).is_empty());

    telemetry::shutdown();
    telemetry::set_prune_tier(PruneTier::TierA);
    app.update(|cx| window.update(cx, |_, w, _| w.refresh()))
        .expect("window");
    headless.request_frame();
    assert!(drain(&app, window).is_empty(), "the listener is gone");
}
