use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use frame_audit::{CursorStyle as SnapshotCursor, SnapshotRect};
use ui::{
    AnyElement, Application, Bounds, Context, CursorStyle, Entity, FrameSnapshot, HeadlessPlatform,
    HeadlessWindow, IntoElement, MouseButton, MouseDownEvent, Overflow, PlatformInput, Render,
    ScrollDelta, ScrollEvent, StyleRefinement, TouchPhase, Window, WindowBounds, WindowHandle,
    WindowOptions, div, point, prelude::*, px, rgb, size,
};

struct ScrollProbeView;

/// A 100 x 100 box over 300 x 300 content that records `<id>.content`.
fn probe(id: &'static str, overflow: Overflow) -> ui::Div {
    let mut el = div()
        .snapshot(ui::snap_id!("{id}"), None)
        .w(px(100.0))
        .h(px(100.0))
        .flex_shrink(0.0)
        .child(
            div()
                .snapshot(ui::snap_id!("{id}.content"), Some(ui::snap_id!("{id}")))
                .w(px(300.0))
                .h(px(300.0))
                .flex_shrink(0.0),
        );
    el.style().overflow.x = Some(overflow);
    el.style().overflow.y = Some(overflow);
    el
}

impl Render for ScrollProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (offset, max) = (point(px(10.0), px(20.0)), point(px(50.0), px(120.0)));
        // A fixed 24 high clip at the top of a scroller that scrolls 224.
        let fixed_in_scroller = div()
            .id("fixed_in_scroller")
            .snapshot(ui::snap_id!("fixed_in_scroller"), None)
            .flex()
            .flex_col()
            .w(px(100.0))
            .h(px(100.0))
            .flex_shrink(0.0)
            .child(
                div().flex_shrink(0.0).h(px(24.0)).overflow_hidden().child(
                    div()
                        .snapshot(
                            ui::snap_id!("fixed_in_scroller.row"),
                            Some(ui::snap_id!("fixed_in_scroller")),
                        )
                        .mt(px(5.0))
                        .h(px(24.0)),
                ),
            )
            .child(div().flex_shrink(0.0).h(px(300.0)));
        let children: [AnyElement; 8] = [
            probe("built_in", Overflow::Scroll)
                .id("built_in")
                .into_any_element(),
            probe("stateless", Overflow::Scroll).into_any_element(),
            probe("listener", Overflow::Hidden)
                .on_scroll(|_, _, _| {})
                .snapshot_scroll_range(offset, max)
                .into_any_element(),
            probe("no_listener", Overflow::Hidden)
                .snapshot_scroll_range(offset, max)
                .into_any_element(),
            fixed_in_scroller
                .overflow_hidden()
                .on_scroll(|_, _, _| {})
                .snapshot_scroll_range(point(px(0.0), px(0.0)), point(px(0.0), px(224.0)))
                .into_any_element(),
            probe("sash_column", Overflow::Visible)
                .cursor(CursorStyle::ResizeLeftRight)
                .into_any_element(),
            probe("sash_row", Overflow::Visible)
                .cursor(CursorStyle::ResizeUpDown)
                .into_any_element(),
            probe("pointer", Overflow::Visible)
                .cursor(CursorStyle::PointingHand)
                .into_any_element(),
        ];
        div().flex().children(children)
    }
}

struct Probe<V: 'static> {
    app: ui::ApplicationHandle,
    headless: HeadlessWindow,
    window: WindowHandle<V>,
}

impl<V: Render> Probe<V> {
    fn open(view: impl FnOnce() -> V + 'static) -> Self {
        let platform = HeadlessPlatform::new(1200, 400, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<V>>>> = Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1200.0), px(400.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|_| view()),
                )
                .expect("open headless window");
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().expect("window handle");
        let headless = platform.windows().into_iter().next().expect("headless win");
        Self {
            app,
            headless,
            window,
        }
    }

    fn snapshot(&self) -> FrameSnapshot {
        self.headless.request_frame();
        self.app.update(|cx| {
            self.window
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .expect("read frame snapshot")
        })
    }

    fn pixels(&self) -> Vec<u8> {
        self.app.update(|cx| {
            self.window
                .update(cx, |_, window, _| window.render_to_image())
                .expect("read window")
                .expect("render frame")
                .into_raw()
        })
    }
}

#[test]
fn snapshot_records_reachable_mask_and_resize_cursor_from_element_style() {
    let probe = Probe::open(|| ScrollProbeView);
    let rect = |x, y, w, h| Some(SnapshotRect::new(x, y, w, h));
    let cases: [(&str, Option<SnapshotRect>, Option<SnapshotCursor>); 8] = [
        ("built_in.content", rect(0.0, 0.0, 300.0, 300.0), None),
        ("stateless.content", None, None),
        ("listener.content", rect(190.0, -20.0, 150.0, 220.0), None),
        ("no_listener.content", None, None),
        ("fixed_in_scroller.row", None, None),
        ("sash_column", None, Some(SnapshotCursor::ResizeColumn)),
        ("sash_row", None, Some(SnapshotCursor::ResizeRow)),
        ("pointer", None, None),
    ];
    let snapshot = probe.snapshot();
    for (id, reachable_mask, cursor) in cases {
        let el = snapshot.elements.get(id).expect(id);
        assert_eq!(
            (el.reachable_mask, el.cursor),
            (reachable_mask, cursor),
            "{id}"
        );
    }
}

/// A 100 x 100 scroller with an element ID over 100 x 300 content. The
/// content holds a red 20 px band at y = 150 that counts its presses.
struct BuiltInScrollView(Rc<Cell<u32>>);

impl Render for BuiltInScrollView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let presses = self.0.clone();
        let band = div()
            .snapshot(
                ui::snap_id!("scroller.band"),
                Some(ui::snap_id!("scroller.content")),
            )
            .h(px(20.0))
            .bg(rgb(0xff0000))
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                presses.set(presses.get() + 1)
            });
        let content = div()
            .snapshot(
                ui::snap_id!("scroller.content"),
                Some(ui::snap_id!("scroller")),
            )
            .flex_shrink(0.0)
            .w(px(100.0))
            .h(px(300.0))
            .pt(px(150.0))
            .child(band);
        let mut scroller = div()
            .id("scroller")
            .snapshot(ui::snap_id!("scroller"), None)
            .w(px(100.0))
            .h(px(100.0))
            .child(content);
        scroller.style().overflow.y = Some(Overflow::Scroll);
        div().bg(rgb(0xffffff)).size_full().child(scroller)
    }
}

#[test]
fn built_in_scroll_moves_content_pixels_hitboxes_and_reachable_mask() {
    let presses = Rc::new(Cell::new(0));
    let counter = presses.clone();
    let probe = Probe::open(move || BuiltInScrollView(counter));
    let wheel = |dy: f32| {
        probe
            .headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(50.0), px(50.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                touch_phase: TouchPhase::Moved,
                ..ScrollEvent::default()
            }));
    };
    let press = |y: f32| {
        probe
            .headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(50.0), px(y)),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
    };
    // The green channel at (50, 30), inside the scroller viewport: 0 on the
    // red band and 0xff on the white page.
    let green_at_probe = |pixels: &[u8]| pixels[(30 * 1200 + 50) * 4 + 1];
    let rect = |y| Some(SnapshotRect::new(0.0, y, 100.0, 300.0));

    let at_rest = probe.snapshot();
    let rest_pixels = probe.pixels();
    press(30.0);
    assert_eq!((green_at_probe(&rest_pixels), presses.get()), (0xff, 0));
    // Rows: the wheel delta, the band top, the reachable mask of the content,
    // the green channel at the probe point, and the presses after a press there.
    for (dy, band_y, reachable, green, count) in [
        (-128.0, 22.0, rect(-128.0), 0, 1),
        (128.0, 150.0, rect(0.0), 0xff, 1),
    ] {
        wheel(dy);
        let snapshot = probe.snapshot();
        let (band, content) = (
            &snapshot.elements["scroller.band"],
            &snapshot.elements["scroller.content"],
        );
        let pixels = probe.pixels();
        press(30.0);
        assert_eq!(
            (
                band.bounds.y,
                content.bounds.y + 150.0,
                content.reachable_mask
            ),
            (band_y, band_y, reachable),
            "wheel {dy}"
        );
        assert_eq!(
            (green_at_probe(&pixels), presses.get()),
            (green, count),
            "wheel {dy}"
        );
    }
    assert_eq!(
        probe.snapshot().elements["scroller.band"].bounds,
        at_rest.elements["scroller.band"].bounds
    );
    assert!(probe.pixels() == rest_pixels, "scrolled back frame differs");
}

/// A 100 x 100 box that scrolls its 300 x 300 content on the vertical axis only, with a row at
/// x = 140 behind the hidden horizontal axis, and with or without a recorded scroll range.
struct MixedAxesView(bool);

impl Render for MixedAxesView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let row = div()
            .snapshot(ui::snap_id!("axis.row"), Some(ui::snap_id!("axis")))
            .relative()
            .left(px(140.0))
            .w(px(20.0))
            .h(px(20.0));
        let mut scroller = div()
            .id("axis")
            .snapshot(ui::snap_id!("axis"), None)
            .w(px(100.0))
            .h(px(100.0))
            .flex_shrink(0.0)
            .child(div().w(px(300.0)).h(px(300.0)).child(row));
        scroller.style().overflow.x = Some(Overflow::Hidden);
        scroller.style().overflow.y = Some(Overflow::Scroll);
        if self.0 {
            scroller = scroller
                .snapshot_scroll_range(point(px(0.0), px(0.0)), point(px(200.0), px(200.0)));
        }
        div().size_full().child(scroller)
    }
}

#[test]
fn built_in_scroll_axis_leaves_an_unlistened_hidden_axis_clipped() {
    for recorded in [false, true] {
        let probe = Probe::open(move || MixedAxesView(recorded));
        let snapshot = probe.snapshot();
        let row = &snapshot.elements["axis.row"];
        let clipped = ui::audit_frame_snapshot(&snapshot)
            .iter()
            .any(|v| v.element_id == "axis.row" && v.rule == "parent-clip-fault");
        assert_eq!(
            (row.reachable_mask, clipped),
            (Some(SnapshotRect::new(0.0, 0.0, 100.0, 300.0)), true),
            "recorded range: {recorded}"
        );
    }
}

#[test]
fn track_caller_and_sources_at_work() {
    let mut frame = FrameSnapshot::new(800.0, 600.0, 1.0);
    let snap = ui::harness::DebugElementSnapshot::new(
        "toolbar.button",
        SnapshotRect::new(10.0, 20.0, 48.0, 32.0),
        SnapshotRect::new(0.0, 0.0, 800.0, 600.0),
    )
    .with_interactive(true);
    assert!(snap.callsite.contains("snapshot_scroll_range.rs:"));
    frame.record(snap);

    assert_eq!(frame.debug_element_snapshots().len(), 1);
    let hits = frame.sources_at(20.0, 30.0);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].starts_with("toolbar.button @ "));
    assert!(frame.sources_at(500.0, 500.0).is_empty());
    assert!(ui::harness::audit_frame_snapshot(&frame).is_empty());
}

struct CachedInner;

impl Render for CachedInner {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .snapshot(
                ui::snap_id!("cached.inner"),
                Some(ui::snap_id!("cached.outer")),
            )
            .w(px(40.0))
            .h(px(40.0))
    }
}

struct CachedOuter(Entity<CachedInner>);

impl Render for CachedOuter {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .snapshot(ui::snap_id!("cached.outer"), None)
            .w(px(80.0))
            .h(px(80.0))
            .child(self.0.clone().cached(StyleRefinement::default()))
    }
}

/// A 100 x 100 scroller around nested cached views. `max` is how far it
/// scrolls down, which sets their reachable mask and nothing else.
struct CachedScrollView {
    outer: Option<Entity<CachedOuter>>,
    max: f32,
}

impl Render for CachedScrollView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let outer = self
            .outer
            .get_or_insert_with(|| {
                let inner = cx.new(|_| CachedInner);
                cx.new(|_| CachedOuter(inner))
            })
            .clone();
        div().flex().child(
            div()
                .w(px(100.0))
                .h(px(100.0))
                .flex_shrink(0.0)
                .overflow_hidden()
                .on_scroll(|_, _, _| {})
                .snapshot_scroll_range(point(px(0.0), px(0.0)), point(px(0.0), px(self.max)))
                .child(outer.cached(StyleRefinement::default())),
        )
    }
}

#[test]
fn cached_views_replay_snapshots_and_rebuild_after_reachable_mask_change() {
    let probe = Probe::open(|| CachedScrollView {
        outer: None,
        max: 60.0,
    });
    let render_root = |max: f32| {
        probe.app.update(|cx| {
            probe
                .window
                .update(cx, |view, _, cx| {
                    view.max = max;
                    cx.notify();
                })
                .expect("update root view")
        })
    };
    let views_reused = || {
        probe.app.update(|cx| {
            probe
                .window
                .update(cx, |_, window, _| window.layout_stats().views_reused)
                .expect("read layout stats")
        })
    };
    let reachable = |frame: &FrameSnapshot| {
        ["cached.outer", "cached.inner"].map(|id| frame.elements.get(id).expect(id).reachable_mask)
    };
    let mask = |height| Some(SnapshotRect::new(0.0, 0.0, 100.0, height));

    let first = probe.snapshot();
    assert_eq!(reachable(&first), [mask(160.0); 2]);

    // The root renders again. Both cached views reuse their last frame.
    render_root(60.0);
    let replayed = probe.snapshot();
    assert!(views_reused() > 0, "no cached view was reused");
    assert_eq!(
        serde_json::to_vec(&replayed.elements).unwrap(),
        serde_json::to_vec(&first.elements).unwrap()
    );

    // A new scroll range leaves the views in place. They reuse their last
    // frame once more, and the next frame builds them again.
    render_root(120.0);
    assert_eq!(reachable(&probe.snapshot()), [mask(160.0); 2]);
    assert_eq!(reachable(&probe.snapshot()), [mask(220.0); 2]);
}

struct SplicedInner;

impl Render for SplicedInner {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .snapshot(ui::snap_id!("spliced.inner"), None)
            .w(px(40.0))
            .h(px(40.0))
    }
}

struct SplicedOuter(Entity<SplicedInner>);

impl Render for SplicedOuter {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().child(self.0.clone())
    }
}

/// A 100 x 100 scroller that scrolls 60 down, around a view that holds a
/// view. It counts its renders.
struct SplicedScroller(Entity<SplicedOuter>, Rc<Cell<u32>>);

impl Render for SplicedScroller {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.1.set(self.1.get() + 1);
        div()
            .w(px(100.0))
            .h(px(100.0))
            .overflow_hidden()
            .on_scroll(|_, _, _| {})
            .snapshot_scroll_range(point(px(0.0), px(0.0)), point(px(0.0), px(60.0)))
            .child(self.0.clone())
    }
}

struct SplicedRoot {
    inner: Option<Entity<SplicedInner>>,
    scroller: Option<Entity<SplicedScroller>>,
    renders: Rc<Cell<u32>>,
}

impl Render for SplicedRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inner = self
            .inner
            .get_or_insert_with(|| cx.new(|_| SplicedInner))
            .clone();
        let renders = self.renders.clone();
        let scroller = self
            .scroller
            .get_or_insert_with(|| {
                let outer = cx.new(|_| SplicedOuter(inner));
                cx.new(|_| SplicedScroller(outer, renders))
            })
            .clone();
        div().child(scroller)
    }
}

#[test]
fn spliced_inner_view_keeps_reachable_mask_of_scroller() {
    let renders = Rc::new(Cell::new(0));
    let counter = renders.clone();
    let probe = Probe::open(move || SplicedRoot {
        inner: None,
        scroller: None,
        renders: counter,
    });
    let mask = Some(SnapshotRect::new(0.0, 0.0, 100.0, 160.0));
    assert_eq!(
        probe.snapshot().elements["spliced.inner"].reachable_mask,
        mask
    );
    let inner = probe.app.update(|cx| {
        probe
            .window
            .update(cx, |root, _, _| root.inner.clone().expect("inner view"))
            .expect("read inner view")
    });
    // Only the inner view renders again. The scroller splices it into its
    // last frame without a render, and the next frame reuses that frame.
    probe.app.update(|cx| inner.update(cx, |_, cx| cx.notify()));
    for frame in ["spliced", "reused"] {
        let snapshot = probe.snapshot();
        assert_eq!(
            (
                snapshot.elements["spliced.inner"].reachable_mask,
                renders.get()
            ),
            (mask, 1),
            "{frame}"
        );
    }
}

#[test]
fn snap_id_formats_literals_and_captures() {
    let bar = "val";
    let index = 3;
    let cases: [(ui::SnapshotId, &str); 4] = [
        (ui::snap_id!("foo.bar"), "foo.bar"),
        (ui::snap_id!("foo.{bar}"), "foo.val"),
        (ui::snap_id!("foo.{}.{index}", bar), "foo.val.3"),
        (ui::snap_id!("foo.{{bar}}"), "foo.{bar}"),
    ];
    for (id, expected) in cases {
        assert_eq!(ui::SharedString::from(id).as_ref(), expected);
    }
}
