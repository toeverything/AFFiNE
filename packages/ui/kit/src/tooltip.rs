//! Stateless tooltip wrapper and bubble primitive for `Interactivity::tooltip`.

use ui::{
    AnyView, App, AppContext as _, Context, Div, Hsla, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, px,
};

struct StaticTooltip<F>(F);

impl<E, F> Render for StaticTooltip<F>
where
    E: IntoElement,
    F: Fn(&mut Window, &mut App) -> E + 'static,
{
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.0)(window, cx)
    }
}

/// Builds a stateless tooltip callback compatible with `Interactivity::tooltip`.
pub fn static_tooltip<E, F>(render: F) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static
where
    E: IntoElement,
    F: Fn(&mut Window, &mut App) -> E + Clone + 'static,
{
    move |_window, cx| {
        let render = render.clone();
        cx.new(|_| StaticTooltip(render)).into()
    }
}

/// Renders a compact `12 px` tooltip bubble with `8 × 4 px` padding and `4 px` radius.
pub fn tooltip_bubble(text: impl Into<SharedString>, bg: Hsla, fg: Hsla) -> Div {
    div()
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.0))
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, time::Duration};

    use ui::{
        AppContext as _, Application, Bounds, Context, HeadlessPlatform, InteractiveElement,
        IntoElement, Modifiers, MouseMoveEvent, ParentElement, PlatformInput, Render, Styled,
        Window, WindowBounds, WindowOptions, div, point, px, rgb, size,
    };

    use super::{static_tooltip, tooltip_bubble};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut target = div()
                .id("tooltip-target")
                .w(px(80.0))
                .h(px(30.0))
                .snapshot(ui::snap_id!("tooltip.target"), None);
            target.interactivity().tooltip(static_tooltip(|_, _| {
                tooltip_bubble("Tip", rgb(0x112233).into(), rgb(0xffffff).into())
                    .font_family(ui_tokens::FONT_SANS)
                    .snapshot(ui::snap_id!("tooltip.bubble"), None)
                    .snapshot_text("Tip")
            }));
            div().size_full().child(target)
        }
    }

    #[test]
    fn static_tooltip_renders_tooltip_bubble_on_hover() {
        let platform = HeadlessPlatform::new(300, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app
            .update(|cx| {
                let fonts: Vec<Cow<'static, [u8]>> = ui_tokens::bundled_font_bytes()
                    .iter()
                    .map(|bytes| Cow::Borrowed(*bytes))
                    .collect();
                cx.text_system().add_fonts(fonts).expect("register fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(300.0), px(200.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Host),
                )
            })
            .expect("open window");
        let window = platform.windows()[0].clone();
        window.request_frame();
        platform.run_until_parked();

        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(20.0), px(15.0)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(550));
        window.request_frame();
        platform.run_until_parked();

        let frame = app
            .update(|cx| handle.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .expect("snapshot");
        let bubble = &frame.elements["tooltip.bubble"];
        let paint = bubble.paint.as_ref().expect("paint");
        assert_eq!(bubble.text.as_deref(), Some("Tip"));
        assert_eq!(paint.bg_rgba, Some([0x11, 0x22, 0x33, 0xff]));
        assert_eq!(paint.padding, Some([4.0, 8.0, 4.0, 8.0]));
        assert_eq!(paint.corner_radii, Some([4.0, 4.0, 4.0, 4.0]));
        assert_eq!(paint.font_size, Some(12.0));
    }
}
