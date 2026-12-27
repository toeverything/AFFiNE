use std::ops::Range;

use ui::{
    App, AppContext, Application, Bounds, Context, FocusHandle, HeadlessPlatform, InputHandler,
    InteractiveElement, IntoElement, ParentElement, Pixels, PlatformWindow, Point, Render,
    UTF16Selection, Window, WindowOptions, canvas, div,
};

struct TextInput;

impl InputHandler for TextInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        None
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }
}

struct TextInputs {
    first: FocusHandle,
    second: FocusHandle,
    switch_in_paint: bool,
    replace_tracked_input: bool,
}

impl Render for TextInputs {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let switch_in_paint = std::mem::take(&mut self.switch_in_paint);
        let show_first =
            !self.replace_tracked_input || (!switch_in_paint && self.first.is_focused(window));
        let first = self.first.clone();
        let second = self.second.clone();
        let paint = canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                if show_first {
                    window.handle_input(&first, TextInput, cx);
                }
                window.handle_input(&second, TextInput, cx);
                if switch_in_paint {
                    window.focus(&second, cx);
                }
            },
        );
        if self.replace_tracked_input {
            let tracked = if show_first {
                &self.first
            } else {
                &self.second
            };
            div().track_focus(tracked).child(paint).into_any_element()
        } else {
            paint.into_any_element()
        }
    }
}

#[test]
fn paint_focus_change_requests_a_frame_with_the_new_text_handler() -> anyhow::Result<()> {
    check_late_focus_switch(false)
}

#[test]
fn paint_focus_change_requests_a_frame_after_the_old_focus_node_is_removed() -> anyhow::Result<()> {
    check_late_focus_switch(true)
}

fn check_late_focus_switch(replace_tracked_input: bool) -> anyhow::Result<()> {
    let platform = HeadlessPlatform::new(32, 24, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |window, cx| {
            let first = cx.focus_handle();
            let second = cx.focus_handle();
            window.focus(&first, cx);
            cx.new(|_| TextInputs {
                first,
                second,
                switch_in_paint: false,
                replace_tracked_input,
            })
        })
    })?;
    let mut headless = platform.windows().pop().expect("headless window");
    headless.request_frame();
    let initial = headless.take_input_handler().expect("first input handler");
    let first_focus = initial.focus_id().expect("first input focus");
    headless.set_input_handler(initial);

    app.update(|cx| {
        handle.update(cx, |view, window, _| {
            view.switch_in_paint = true;
            window.refresh();
        })
    })?;
    headless.request_frame();
    // The focus changed after both inputs painted. The platform can get FocusLost in this
    // frame and FocusGained in the next frame.
    assert!(headless.take_input_handler().is_none());

    // A display tick draws only if the window requested another frame.
    headless.request_frame();
    let handler = headless.take_input_handler().expect("new input handler");
    let focus = handler.focus_id().expect("new input focus");
    assert_ne!(focus, first_focus);
    app.update(|cx| {
        handle.update(cx, |view, window, _| {
            assert!(view.second.is_focused(window) && focus.is_focused(window));
        })
    })?;
    Ok(())
}
