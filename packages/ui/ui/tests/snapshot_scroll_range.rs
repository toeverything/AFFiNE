#![cfg(feature = "harness")]

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use frame_audit::{CursorStyle as SnapshotCursor, SnapshotRect};
use ui::{
    AnyElement, Application, Bounds, Context, CursorStyle, FrameSnapshot, HeadlessPlatform,
    HeadlessWindow, IntoElement, MouseButton, MouseDownEvent, Overflow, PlatformInput, Render,
    ScrollDelta, ScrollEvent, TouchPhase, Window, WindowBounds, WindowHandle, WindowOptions, div,
    point, prelude::*, px, rgb, size,
};

struct ScrollProbeView;

/// A 100 x 100 box over 300 x 300 content that records `<id>.content`.
fn probe(id: &'static str, overflow: Overflow) -> ui::Div {
    let mut el = div()
        .snapshot(id, None)
        .w(px(100.0))
        .h(px(100.0))
        .flex_shrink(0.0)
        .child(
            div()
                .snapshot(format!("{id}.content"), Some(id))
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
            .snapshot("fixed_in_scroller", None)
            .flex()
            .flex_col()
            .w(px(100.0))
            .h(px(100.0))
            .flex_shrink(0.0)
            .child(
                div().flex_shrink(0.0).h(px(24.0)).overflow_hidden().child(
                    div()
                        .snapshot("fixed_in_scroller.row", Some("fixed_in_scroller"))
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
            .snapshot("scroller.band", Some("scroller.content"))
            .h(px(20.0))
            .bg(rgb(0xff0000))
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                presses.set(presses.get() + 1)
            });
        let content = div()
            .snapshot("scroller.content", Some("scroller"))
            .flex_shrink(0.0)
            .w(px(100.0))
            .h(px(300.0))
            .pt(px(150.0))
            .child(band);
        let mut scroller = div()
            .id("scroller")
            .snapshot("scroller", None)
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
            .snapshot("axis.row", Some("axis"))
            .relative()
            .left(px(140.0))
            .w(px(20.0))
            .h(px(20.0));
        let mut scroller = div()
            .id("axis")
            .snapshot("axis", None)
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
