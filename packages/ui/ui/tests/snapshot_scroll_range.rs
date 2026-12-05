#![cfg(feature = "harness")]

use std::{cell::RefCell, rc::Rc};

use frame_audit::{CursorStyle as SnapshotCursor, SnapshotRect};
use ui::{
    AnyElement, Application, Bounds, Context, CursorStyle, FrameSnapshot, HeadlessPlatform,
    HeadlessWindow, IntoElement, Overflow, Render, Window, WindowBounds, WindowHandle,
    WindowOptions, div, point, prelude::*, px, size,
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

struct Probe {
    app: ui::ApplicationHandle,
    headless: HeadlessWindow,
    window: WindowHandle<ScrollProbeView>,
}

impl Probe {
    fn open() -> Self {
        let platform = HeadlessPlatform::new(1200, 400, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<ScrollProbeView>>>> =
            Rc::new(RefCell::new(None));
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
                    |_, cx| cx.new(|_| ScrollProbeView),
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
}

#[test]
fn snapshot_records_reachable_mask_and_resize_cursor_from_element_style() {
    let probe = Probe::open();
    let rect = |x, y, w, h| Some(SnapshotRect::new(x, y, w, h));
    let cases: [(&str, Option<SnapshotRect>, Option<SnapshotCursor>); 8] = [
        ("built_in.content", None, None),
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
