use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions, point, px};
use ui_tokens::ThemeMode;

use super::*;
use crate::{DesktopAppState, register_desktop_fonts};

struct PickError(Option<ImportWorkspaceError>);

impl ImportWorkspacePort for PickError {
    fn import_workspace(&self, _: &'static str, _: &App) -> ImportWorkspaceFuture {
        Box::pin(std::future::ready(self.0.map_or(Ok(None), Err)))
    }
}

#[test]
fn workspace_import_shows_the_error_toast_and_keeps_cancel_silent() {
    for (error, expected) in [
        (None, None),
        (
            Some(ImportWorkspaceError::InvalidPath),
            Some("Database file path invalid"),
        ),
        (
            Some(ImportWorkspaceError::InvalidFile),
            Some("Invalid database file"),
        ),
        (
            Some(ImportWorkspaceError::Failed),
            Some("Could not import workspace"),
        ),
    ] {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            set_import_workspace_port(cx, Rc::new(PickError(error)));
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2025-11-29");
                    DesktopShellView::new(state, cx)
                })
            })
            .unwrap()
        });
        let window = platform.windows().remove(0);
        let click = |id: &str| {
            window.request_frame();
            let bounds = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .unwrap()
            });
            window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.center_y()),
            ));
            platform.run_until_parked();
        };
        click("desktop.sidebar.workspace_switcher");
        click("desktop.sidebar.import_workspace");
        window.request_frame();
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    let toast = window.frame_snapshot().elements.get("desktop.line_toast");
                    assert_eq!(toast.and_then(|entry| entry.text.as_deref()), expected);
                })
                .unwrap()
        });
    }
}

#[test]
fn dropping_the_workspace_import_task_releases_the_shared_busy_flag() {
    for poll_once in [false, true] {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|_| {});
        let busy = app.update(|cx| {
            set_import_workspace_port(cx, Rc::new(PickError(None)));
            Rc::clone(&cx.global::<ImportWorkspace>().busy)
        });
        let guard = BusyGuard::acquire(&busy).unwrap();
        let mut task = Box::pin(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        if poll_once {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        let reopened = app.update(|cx| {
            set_import_workspace_port(cx, Rc::new(PickError(None)));
            Rc::clone(&cx.global::<ImportWorkspace>().busy)
        });
        assert!(BusyGuard::acquire(&reopened).is_none());
        drop(task);
        assert!(BusyGuard::acquire(&reopened).is_some());
    }
}
