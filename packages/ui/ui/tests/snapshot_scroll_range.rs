#![cfg(feature = "harness")]

use std::{cell::RefCell, rc::Rc};

use frame_audit::{CursorStyle as SnapshotCursor, ScrollRange};
use ui::{
    Application, Bounds, Context, CursorStyle, FrameSnapshot, HeadlessPlatform, IntoElement,
    Overflow, Render, Window, WindowBounds, WindowHandle, WindowOptions, div, point, prelude::*,
    px, size,
};

struct ScrollProbeView;

/// A 100 x 100 box over 300 x 300 content.
fn scroller(id: &'static str) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot(id, None)
        .w(px(100.0))
        .h(px(100.0))
        .flex_shrink(0.0)
        .child(div().w(px(300.0)).h(px(300.0)).flex_shrink(0.0))
}

impl Render for ScrollProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let declared = point(px(50.0), px(120.0));
        let mut built_in = scroller("built_in");
        built_in.style().overflow.y = Some(Overflow::Scroll);
        let mut vertical_listener = scroller("vertical_listener")
            .on_scroll(|_, _, _| {})
            .snapshot_scroll_range(declared);
        vertical_listener.style().overflow.y = Some(Overflow::Hidden);
        div()
            .flex()
            .flex_wrap()
            .child(built_in)
            .child(
                scroller("listener")
                    .overflow_hidden()
                    .on_scroll(|_, _, _| {})
                    .snapshot_scroll_range(declared),
            )
            .child(vertical_listener)
            .child(
                scroller("no_listener")
                    .overflow_hidden()
                    .snapshot_scroll_range(declared),
            )
            .child(scroller("plain").overflow_hidden())
            .child(scroller("sash_column").cursor(CursorStyle::ResizeLeftRight))
            .child(scroller("sash_row").cursor(CursorStyle::ResizeUpDown))
            .child(scroller("pointer").cursor(CursorStyle::PointingHand))
    }
}

fn render_snapshot() -> FrameSnapshot {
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
    headless.request_frame();
    app.update(|cx| {
        window
            .update(cx, |_, window, _| window.frame_snapshot().clone())
            .expect("read frame snapshot")
    })
}

#[test]
fn snapshot_records_scroll_range_and_resize_cursor_from_element_style() {
    let snapshot = render_snapshot();
    let range = |x, y| Some(ScrollRange { x, y });
    let cases: [(&str, Option<ScrollRange>, Option<SnapshotCursor>); 8] = [
        ("built_in", range(0.0, 200.0), None),
        ("listener", range(50.0, 120.0), None),
        ("vertical_listener", range(0.0, 120.0), None),
        ("no_listener", None, None),
        ("plain", None, None),
        ("sash_column", None, Some(SnapshotCursor::ResizeColumn)),
        ("sash_row", None, Some(SnapshotCursor::ResizeRow)),
        ("pointer", None, None),
    ];
    for (id, scroll_range, cursor) in cases {
        let el = snapshot.elements.get(id).expect(id);
        assert_eq!((el.scroll_range, el.cursor), (scroll_range, cursor), "{id}");
    }
}
