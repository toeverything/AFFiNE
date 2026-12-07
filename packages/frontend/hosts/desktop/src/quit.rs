//! Quit: save every window, else ask in the front window.

use anyhow::Result;
use ui::{App, Window, WindowHandle};

ui::actions!(affine_desktop, [Quit]);

/// The active window with root view `V`, else any window with root view `V`.
pub(crate) fn front_window<V: 'static>(cx: &App) -> Option<WindowHandle<V>> {
    cx.active_window()
        .and_then(|window| window.downcast())
        .or_else(|| cx.windows().iter().find_map(|window| window.downcast()))
}

/// Bind `Quit`. It quits after `save` succeeds. When `save` fails, `ask` runs in the front
/// window of root view `V` with the error.
///
/// A key binding dispatches `Quit` while the front window updates, so the save and the
/// question run after that dispatch, when the front window is free again.
pub(crate) fn bind_quit<V: 'static>(
    cx: &mut App,
    save: impl Fn() -> Result<()> + 'static,
    ask: impl Fn(&anyhow::Error, &mut Window, &mut App) + 'static,
) {
    let quit = std::rc::Rc::new(move |cx: &mut App| {
        let Err(error) = save() else {
            cx.quit();
            return;
        };
        let Some(window) = front_window::<V>(cx) else {
            cx.quit();
            return;
        };
        if window
            .update(cx, |_, window, cx| ask(&error, window, cx))
            .is_err()
        {
            eprintln!("AFFiNE could not save your changes and kept running: {error:#}");
        }
    });
    cx.on_action(move |_: &Quit, cx| {
        let quit = quit.clone();
        cx.defer(move |cx| quit(cx));
    });
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use ui::{
        AppContext as _, Application, Context, HeadlessPlatform, IntoElement, Render,
        WindowOptions, div,
    };

    use super::*;

    struct Front;

    impl Render for Front {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn quit_from_the_front_window_asks_there_after_a_failed_save() {
        let platform = HeadlessPlatform::new(400, 300, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let asked = Rc::new(Cell::new(0));
        let window = app
            .update(|cx| {
                let asked = asked.clone();
                bind_quit::<Front>(
                    cx,
                    || Err(anyhow::anyhow!("disk full")),
                    move |error, _, _| {
                        assert_eq!(error.to_string(), "disk full");
                        asked.set(asked.get() + 1);
                    },
                );
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Front))
            })
            .expect("open the window");
        // Cmd+Q reaches the handler while the window updates.
        app.update(|cx| {
            window
                .update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(Quit), cx)
                })
                .expect("dispatch Quit");
        });
        platform.run_until_parked();
        assert_eq!(asked.get(), 1);
    }
}
