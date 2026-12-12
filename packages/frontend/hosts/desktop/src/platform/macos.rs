//! AppKit windows, menu bar, and `affine://` delivery of the native desktop app.

use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

use affine_desktop::{DesktopShellView, ThemePreference};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc};
use ui::{
    AnyWindowHandle, App, AppContext as _, KeyBinding, Keystroke, Menu, MenuItem, OsMenu,
    PromptLevel, SystemMenuType, TitlebarOptions, Window, WindowAppearance, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use affine_desktop::ShellConfigure;

use crate::{
    cloud::{NativeCloud, NativeCloudConfig, route_auth_link, shell_windows},
    compat_electron_storage,
    deep_link::DeepLink,
    launch::{Boot, LaunchArgs, Running, default_data_dir, open_target},
    local_host::HostClock,
    platform::unix_ms,
    quit::{self, Quit},
    session_pool::WorkspaceSessionPool,
};

ui::actions!(
    affine_desktop,
    [
        About,
        Settings,
        Hide,
        HideOthers,
        ShowAll,
        NewDoc,
        NewWindow,
        NewPage,
        NewEdgeless,
        CloseView,
        CloseWindow,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        QuickSearch,
        ToggleFullScreen,
        NewTab,
        UndoCloseTab,
        NextTab,
        PreviousTab,
        LearnMore,
        Documentation,
    ]
);

const KEEP_OPEN: &str = "Keep AFFiNE Open";
const QUIT_WITHOUT_SAVING: &str = "Quit Without Saving";
const KEEP_WINDOW_OPEN: &str = "Keep Window Open";
const CLOSE_WITHOUT_SAVING: &str = "Close Without Saving";
/// The window buttons sit in the app tab strip (40 px tall): 16 px from the start, centered.
const TRAFFIC_LIGHTS_X: f32 = 16.0;
const TRAFFIC_LIGHTS_Y: f32 = 13.0;
/// The strip keeps the window buttons (16 + 3 × 14 + 2 × 6 = 70 px) and a 12 px gap free, as
/// the `0.27.5` app tab header pads its start by `12 + 70` px on macOS.
const WINDOW_CONTROLS_INSET: f32 = 82.0;

/// The open windows with the pool window that each one writes through.
type Windows = Rc<RefCell<Vec<(AnyWindowHandle, Rc<OnceCell<Running>>)>>>;

enum OpenEvent {
    Link(DeepLink),
    Reopen,
}

fn queue_open_urls(events: &mpsc::UnboundedSender<OpenEvent>, urls: Vec<String>) {
    for link in urls.iter().filter_map(|url| DeepLink::parse(url)) {
        if events.unbounded_send(OpenEvent::Link(link)).is_err() {
            break;
        }
    }
}

/// Start the app and run the AppKit event loop, with `configure` on the shell of each window.
/// Returns only when the app cannot start.
pub fn run(args: LaunchArgs, configure: Option<ShellConfigure>) -> Result<()> {
    // Only the default data directory takes the workspaces of the Electron app.
    let electron = match args.data_dir {
        Some(_) => Vec::new(),
        None => compat_electron_storage::electron_data_dirs(),
    };
    let data_dir = args
        .data_dir
        .or_else(default_data_dir)
        .context("find the data directory: HOME is not set")?;
    let clock: HostClock = Rc::new(unix_ms);
    let target = match &args.link {
        Some(DeepLink::Open(target)) => Some(target),
        _ => None,
    };
    let pool = WorkspaceSessionPool::open(&data_dir, &electron, clock)?;
    let boot = pool.boot(target, ThemeMode::Light)?;
    let (events, received) = mpsc::unbounded();
    // Workspace links from the command line already go through Boot.
    if let Some(link @ DeepLink::Authentication { .. }) = args.link {
        let _ = events.unbounded_send(OpenEvent::Link(link));
    }
    let app = ui::Application::with_platform(Rc::new(ui::MacPlatform::new(false)));
    let urls = events.clone();
    app.on_open_urls(move |links| queue_open_urls(&urls, links));
    app.on_reopen(move |_| {
        let _ = events.unbounded_send(OpenEvent::Reopen);
    });
    app.run(move |cx| {
        if let Err(error) = launch(pool, boot, received, configure, cx) {
            eprintln!("AFFiNE could not open its window: {error:#}");
            cx.quit();
        }
    });
    Ok(())
}

fn system_theme(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
    }
}

fn launch(
    pool: Rc<WorkspaceSessionPool>,
    boot: Boot,
    received: mpsc::UnboundedReceiver<OpenEvent>,
    configure: Option<ShellConfigure>,
    cx: &mut App,
) -> Result<()> {
    affine_desktop::register_desktop_fonts(cx)?;
    affine_desktop::set_desktop_motion_policy(cx, affine_desktop::MotionPolicy::LIVE);
    let app = cx.to_async();
    pool.set_cloud(NativeCloud::new(NativeCloudConfig::system(
        pool.store.data_dir().to_owned(),
        pool.store.runtime_handle(),
        Rc::new(move |url| {
            let _ = app.update(|cx| cx.open_url(url));
        }),
    )?)?);
    // An update that one window wrote goes to the other windows on the next turn of the loop.
    let (wake, mut woken) = mpsc::unbounded::<()>();
    pool.set_wake(move || {
        let _ = wake.unbounded_send(());
    });
    cx.spawn({
        let pool = pool.clone();
        async move |cx| {
            while woken.next().await.is_some() {
                let _ = cx.update(|cx| pool.deliver(cx));
            }
        }
    })
    .detach();
    let windows = Windows::default();
    open_window(boot, &windows, configure, cx)?;
    // A quit that no window can stop (the Dock, a log out) still writes what it can.
    cx.on_app_quit({
        let pool = pool.clone();
        move |_| {
            if let Err(error) = pool.close() {
                eprintln!("AFFiNE could not save every change: {error:#}");
            }
            async {}
        }
    })
    .detach();
    bind_menus(pool, windows, configure, cx);
    receive_open_events(received, cx);
    cx.activate(true);
    Ok(())
}

fn receive_open_events(mut received: mpsc::UnboundedReceiver<OpenEvent>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(event) = received.next().await {
            let _ = cx.update(|cx| match event {
                OpenEvent::Link(DeepLink::Open(target)) => {
                    focus_front_window(cx, |shell, _, cx| {
                        if open_target(shell, &target) {
                            shell.sync_editors(cx);
                            cx.notify();
                        }
                    });
                }
                OpenEvent::Link(DeepLink::Authentication { link, .. }) => {
                    // The window that started the sign-in takes it, also from the back.
                    let windows = shell_windows(cx);
                    if route_auth_link(&link, &windows, cx) {
                        cx.activate(true);
                    }
                }
                OpenEvent::Reopen => focus_front_window(cx, |_, _, _| {}),
            });
        }
    })
    .detach();
}

/// Open a window with the shell of `boot`. It shares the workspace store of the pool.
fn open_window(
    mut boot: Boot,
    windows: &Windows,
    configure: Option<ShellConfigure>,
    cx: &mut App,
) -> Result<WindowHandle<DesktopShellView>> {
    // A window follows the system appearance until the user picks a theme in it.
    boot.state
        .set_system_theme(system_theme(cx.window_appearance()));
    boot.state.set_theme_preference(ThemePreference::System);
    let running: Rc<OnceCell<Running>> = Rc::default();
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx)),
        // The app tab strip is the titlebar: it keeps room for the window buttons and moves
        // the window from its empty area.
        titlebar: Some(TitlebarOptions {
            title: Some("AFFiNE".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(TRAFFIC_LIGHTS_X), px(TRAFFIC_LIGHTS_Y))),
        }),
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(640.), px(480.))),
        ..Default::default()
    };
    let window = cx.open_window(window_options, {
        let running = running.clone();
        let windows = windows.clone();
        move |window, cx| {
            let handle = window.window_handle();
            cx.new(|cx| {
                let (mut shell, started) = boot.mount(cx);
                shell.set_window_controls_inset(WINDOW_CONTROLS_INSET);
                if let Some(configure) = configure {
                    shell.configure(configure);
                }
                let _ = running.set(started);
                cx.observe_window_appearance(window, |shell, window, cx| {
                    shell
                        .state_mut()
                        .set_system_theme(system_theme(window.appearance()));
                    shell.sync_editors(cx);
                    cx.notify();
                })
                .detach();
                // The workspaces stay open for the other windows. The last window quits.
                cx.on_release(move |_, cx| {
                    windows.borrow_mut().retain(|(open, _)| *open != handle);
                    if let Some(running) = running.get() {
                        running.pool.remove_window(running.window);
                        if running.pool.window_count() == 0 {
                            cx.quit();
                        }
                    }
                })
                .detach();
                shell
            })
        }
    })?;
    windows.borrow_mut().push((window.into(), running.clone()));
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |window, cx| closed_or_asked(&running, window, cx));
    });
    Ok(window)
}

/// Save before a window closes: the last window saves every window, another window saves its
/// own changes. When the save fails, keep the window and the unsaved changes, and ask whether
/// to close without them.
fn closed_or_asked(running: &OnceCell<Running>, window: &mut Window, cx: &mut App) -> bool {
    let Some(running) = running.get() else {
        return true;
    };
    let last = running.pool.window_count() <= 1;
    let saved = if last {
        running.pool.save()
    } else {
        running.pool.save_window(running.window)
    };
    let Err(error) = saved else {
        return true;
    };
    let (keep, discard) = if last {
        (KEEP_OPEN, QUIT_WITHOUT_SAVING)
    } else {
        (KEEP_WINDOW_OPEN, CLOSE_WITHOUT_SAVING)
    };
    let answer = window.prompt(
        PromptLevel::Critical,
        "AFFiNE could not save your changes.",
        Some(&format!("{error:#}")),
        &[keep, discard],
        cx,
    );
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        if answer.await == Ok(1) {
            let _ = cx.update(|cx| match last {
                true => cx.quit(),
                false => {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            });
        }
    })
    .detach();
    false
}

/// The active window, the topmost shell, or any open shell when none is on screen.
fn front_window(cx: &App) -> Option<WindowHandle<DesktopShellView>> {
    cx.active_window()
        .and_then(|window| window.downcast())
        .or_else(|| {
            cx.window_stack()?
                .into_iter()
                .find_map(|window| window.downcast())
        })
        .or_else(|| quit::front_window(cx))
}

fn focus_front_window(
    cx: &mut App,
    act: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>),
) {
    if let Some(window) = front_window(cx)
        && window
            .update(cx, |shell, window, cx| {
                window.activate_window();
                act(shell, window, cx);
            })
            .is_ok()
    {
        cx.activate(true);
    }
}

/// Ask whether to quit without the changes that the save could not write.
fn ask_to_quit(error: &anyhow::Error, window: &mut Window, cx: &mut App) {
    let answer = window.prompt(
        PromptLevel::Critical,
        "AFFiNE could not save your changes.",
        Some(&format!("{error:#}")),
        &[KEEP_OPEN, QUIT_WITHOUT_SAVING],
        cx,
    );
    cx.spawn(async move |cx| {
        if answer.await == Ok(1) {
            let _ = cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Run `act` on the front window after the current update, outside the window that dispatched
/// the action.
fn on_front_window(
    cx: &mut App,
    act: impl FnOnce(WindowHandle<DesktopShellView>, &mut App) + 'static,
) {
    cx.defer(move |cx| {
        if let Some(window) = front_window(cx) {
            act(window, cx);
        }
    });
}

/// Close `window` after its save, as its close button does.
fn close_window(windows: &Windows, window: WindowHandle<DesktopShellView>, cx: &mut App) {
    let handle: AnyWindowHandle = window.into();
    let running = windows
        .borrow()
        .iter()
        .find(|(open, _)| *open == handle)
        .map(|(_, running)| running.clone());
    let _ = window.update(cx, |_, window, cx| {
        if running.is_none_or(|running| closed_or_asked(&running, window, cx)) {
            window.remove_window();
        }
    });
}

fn bind_menus(
    pool: Rc<WorkspaceSessionPool>,
    windows: Windows,
    configure: Option<ShellConfigure>,
    cx: &mut App,
) {
    quit::bind_quit::<DesktopShellView>(
        cx,
        {
            let pool = pool.clone();
            move || pool.save()
        },
        ask_to_quit,
    );
    // Cmd+W closes the peek view, the split view, or the tab before the window.
    cx.on_action({
        let windows = windows.clone();
        move |_: &CloseView, cx| {
            let windows = windows.clone();
            on_front_window(cx, move |window, cx| {
                let closed = window.update(cx, |shell, window, cx| shell.close_view(window, cx));
                if matches!(closed, Ok(false)) {
                    close_window(&windows, window, cx);
                }
            });
        }
    });
    cx.on_action({
        let windows = windows.clone();
        move |_: &CloseWindow, cx| {
            let windows = windows.clone();
            on_front_window(cx, move |window, cx| close_window(&windows, window, cx));
        }
    });
    cx.on_action(move |_: &NewDoc, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| shell.create_new_doc(window, cx));
        });
    });
    cx.on_action(move |_: &NewWindow, cx| {
        let opened = pool
            .boot(None, system_theme(cx.window_appearance()))
            .and_then(|boot| open_window(boot, &windows, configure, cx));
        if let Err(error) = opened {
            eprintln!("AFFiNE could not open a new window: {error:#}");
        }
    });
    cx.on_action(|_: &About, cx| {
        cx.defer(|cx| focus_front_window(cx, DesktopShellView::show_about));
    });
    cx.on_action(|_: &Settings, cx| {
        cx.defer(|cx| focus_front_window(cx, DesktopShellView::show_settings));
    });
    cx.on_action(|_: &Hide, cx| cx.defer(|cx| cx.hide()));
    cx.on_action(|_: &HideOthers, cx| cx.defer(|cx| cx.hide_other_apps()));
    cx.on_action(|_: &ShowAll, cx| cx.defer(|cx| cx.unhide_other_apps()));
    cx.on_action(move |_: &QuickSearch, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| shell.open_search(window, cx));
        });
    });
    cx.on_action(move |_: &NewPage, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| {
                shell.create_new_doc_in_mode(DocMode::Page, window, cx);
            });
        });
    });
    cx.on_action(move |_: &NewEdgeless, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| {
                shell.create_new_doc_in_mode(DocMode::Edgeless, window, cx);
            });
        });
    });
    // Edit commands send their keys to the focused input.
    let keystroke = move |cx: &mut App, source: &'static str| {
        let Ok(keystroke) = Keystroke::parse(source) else {
            return;
        };
        on_front_window(cx, move |window, cx| {
            let _ = AnyWindowHandle::from(window)
                .update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx));
        });
    };
    cx.on_action(move |_: &Undo, cx| keystroke(cx, "cmd-z"));
    cx.on_action(move |_: &Redo, cx| keystroke(cx, "cmd-shift-z"));
    cx.on_action(move |_: &Cut, cx| keystroke(cx, "cmd-x"));
    cx.on_action(move |_: &Copy, cx| keystroke(cx, "cmd-c"));
    cx.on_action(move |_: &Paste, cx| keystroke(cx, "cmd-v"));
    cx.on_action(move |_: &SelectAll, cx| keystroke(cx, "cmd-a"));
    cx.on_action(|_: &NewTab, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, DesktopShellView::open_app_tab_from_menu);
        });
    });
    cx.on_action(|_: &UndoCloseTab, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, DesktopShellView::reopen_app_tab_from_menu);
        });
    });
    cx.on_action(|_: &NextTab, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| {
                shell.cycle_app_tab_from_menu(true, window, cx)
            });
        });
    });
    cx.on_action(|_: &PreviousTab, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |shell, window, cx| {
                shell.cycle_app_tab_from_menu(false, window, cx)
            });
        });
    });
    cx.on_action(|_: &ToggleFullScreen, cx| {
        on_front_window(cx, |window, cx| {
            let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
        });
    });
    cx.on_action(|_: &LearnMore, cx| cx.defer(|cx| cx.open_url("https://affine.pro/")));
    cx.on_action(|_: &Documentation, cx| {
        cx.defer(|cx| {
            cx.open_url("https://docs.affine.pro/docs/hello-bonjour-aloha-%E4%BD%A0%E5%A5%BD");
        });
    });
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-n", NewDoc, None),
        KeyBinding::new("cmd-shift-n", NewWindow, None),
        KeyBinding::new("cmd-w", CloseView, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("cmd-,", Settings, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]);
    cx.set_menus(application_menus());
}

fn application_menus() -> [Menu; 6] {
    [
        Menu::new("AFFiNE").items([
            MenuItem::action("About AFFiNE", About),
            MenuItem::action("Settings…", Settings),
            MenuItem::separator(),
            MenuItem::SystemMenu(OsMenu {
                name: "Services".into(),
                menu_type: SystemMenuType::Services,
            }),
            MenuItem::separator(),
            MenuItem::action("Hide AFFiNE", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit AFFiNE", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Doc", NewDoc),
            MenuItem::action("New Page", NewPage),
            MenuItem::action("New Edgeless", NewEdgeless),
            MenuItem::separator(),
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Undo", Undo),
            MenuItem::action("Redo", Redo),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut),
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::action("Select All", SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Quick Search", QuickSearch),
            MenuItem::separator(),
            MenuItem::action("New tab", NewTab),
            MenuItem::action("Close view", CloseView),
            MenuItem::action("Undo close tab", UndoCloseTab),
            MenuItem::action("Switch to next tab", NextTab),
            MenuItem::action("Switch to previous tab", PreviousTab),
        ]),
        // AppKit adds the window items to the menu that is named "Window".
        Menu::new("Window"),
        Menu::new("Help").items([
            MenuItem::action("Learn More", LearnMore),
            MenuItem::action("Documentation", Documentation),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use affine_desktop::{DesktopModal, split_view::DesktopRoute};
    use ui::{Application, ApplicationHandle, HeadlessPlatform};

    use super::*;

    const NOW_MS: i64 = 1_764_400_000_000;

    /// Native windows over one pool, with the actions and the keys of the app menu.
    struct Host {
        app: ApplicationHandle,
        platform: Rc<HeadlessPlatform>,
        windows: Windows,
        dir: PathBuf,
    }

    impl Host {
        fn new(name: &str, count: usize, configure: Option<ShellConfigure>) -> Self {
            let dir =
                std::env::temp_dir().join(format!("affine-menu-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let pool = WorkspaceSessionPool::open(&dir, &[], Rc::new(|| NOW_MS)).unwrap();
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let windows = Windows::default();
            app.update(|cx| {
                affine_desktop::register_desktop_fonts(cx).unwrap();
                for _ in 0..count {
                    let boot = pool.boot(None, ThemeMode::Light).unwrap();
                    open_window(boot, &windows, configure, cx).unwrap();
                }
                bind_menus(pool, windows.clone(), configure, cx);
            });
            let host = Self {
                app,
                platform,
                windows,
                dir,
            };
            host.frame();
            host
        }

        fn frame(&self) {
            self.platform.run_until_parked();
            for window in self.platform.windows() {
                window.request_frame();
            }
        }

        /// Make the last open window the key window, as AppKit does when a window closes.
        fn front(&self) -> WindowHandle<DesktopShellView> {
            let window = self.windows.borrow().last().unwrap().0;
            let window = window.downcast::<DesktopShellView>().unwrap();
            self.app
                .update(|cx| window.update(cx, |_, window, _| window.activate_window()))
                .unwrap();
            window
        }

        fn key(&self, key: &'static str) {
            let window = AnyWindowHandle::from(self.front());
            let keystroke = Keystroke::parse(key).unwrap();
            self.app
                .update(|cx| {
                    window.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                })
                .unwrap();
            self.frame();
        }

        fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> T,
        ) -> T {
            let window = self.front();
            self.app.update(|cx| window.update(cx, f).unwrap())
        }

        /// Send `action` from the app menu to the front window.
        fn menu(&self, action: &dyn ui::Action) {
            self.front();
            self.app.update(|cx| cx.dispatch_action(action));
            self.frame();
        }

        /// Whether the front window shows a peek view and a split view, its app tabs, whether
        /// its active tab is pinned, whether it shows Quick Search, and the open windows.
        fn shown(&self) -> (bool, bool, usize, bool, bool, usize) {
            let (peek, split, tabs, pinned, search) = self.shell(|shell, _, _| {
                let state = shell.state();
                let pane = &state.split.panes[0];
                (
                    state.peek_view.is_open(),
                    state.split.is_split(),
                    pane.tabs.len(),
                    pane.active_tab().pinned,
                    state.quick_search.open,
                )
            });
            (
                peek,
                split,
                tabs,
                pinned,
                search,
                self.windows.borrow().len(),
            )
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn application_menu_order_and_system_services_submenu() {
        let menus = application_menus();
        assert_eq!(
            menus.each_ref().map(|menu| menu.name.as_ref()),
            ["AFFiNE", "File", "Edit", "View", "Window", "Help"]
        );
        assert!(matches!(
            &menus[0].items[3],
            MenuItem::SystemMenu(OsMenu { name, menu_type: SystemMenuType::Services })
                if name.as_ref() == "Services"
        ));
        let expected: [&[&str]; 6] = [
            &[
                "About AFFiNE",
                "Settings…",
                "",
                "Services",
                "",
                "Hide AFFiNE",
                "Hide Others",
                "Show All",
                "",
                "Quit AFFiNE",
            ],
            &[
                "New Doc",
                "New Page",
                "New Edgeless",
                "",
                "New Window",
                "",
                "Close Window",
            ],
            &["Undo", "Redo", "", "Cut", "Copy", "Paste", "Select All"],
            &[
                "Quick Search",
                "",
                "New tab",
                "Close view",
                "Undo close tab",
                "Switch to next tab",
                "Switch to previous tab",
            ],
            &[],
            &["Learn More", "Documentation"],
        ];
        for (menu, expected) in menus.iter().zip(expected) {
            let labels: Vec<_> =
                menu.items
                    .iter()
                    .map(|item| match item {
                        MenuItem::Action { name, .. }
                        | MenuItem::SystemMenu(OsMenu { name, .. }) => name.as_ref(),
                        MenuItem::Separator => "",
                        MenuItem::Submenu(menu) => menu.name.as_ref(),
                    })
                    .collect();
            assert_eq!(labels, expected, "{}", menu.name);
        }
    }

    #[test]
    fn view_menu_creates_cycles_closes_and_reopens_app_tabs_in_the_front_window() {
        let host = Host::new("view-tabs", 2, None);
        let back = host.windows.borrow()[0]
            .0
            .downcast::<DesktopShellView>()
            .unwrap();
        let front_tab = || {
            host.shell(|shell, _, _| {
                let pane = &shell.state().split.panes[0];
                (pane.tabs.len(), pane.active_tab().id)
            })
        };
        let first = front_tab().1;
        host.menu(&NewTab);
        let (tabs, second) = front_tab();
        assert_eq!(tabs, 2);
        assert_ne!(first, second);

        let steps: [(&dyn ui::Action, usize, u64); 3] = [
            (&NextTab, 2, first),
            (&PreviousTab, 2, second),
            (&CloseView, 1, first),
        ];
        for (action, tabs, active) in steps {
            host.menu(action);
            assert_eq!(front_tab(), (tabs, active));
        }
        host.menu(&UndoCloseTab);
        let (tabs, reopened) = front_tab();
        assert_eq!(tabs, 2);
        assert_ne!(reopened, first);
        assert_eq!(
            host.app
                .update(|cx| back.read(cx).unwrap().state().split.panes[0].tabs.len()),
            1
        );
    }

    #[test]
    fn settings_menu_and_shortcut_focus_the_dialog_and_about_selects_its_page() {
        let host = Host::new("settings", 2, None);
        let back = host.windows.borrow()[0].0;
        let back = back.downcast::<DesktopShellView>().unwrap();
        let settings =
            |shell: &mut DesktopShellView, window: &mut Window, cx: &mut ui::Context<_>| {
                assert_eq!(shell.state().modal, Some(DesktopModal::Settings));
                assert!(window.focused(cx).is_some());
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.settings.modal")
                );
            };
        for open in [
            |host: &Host| host.menu(&Settings),
            |host: &Host| host.key("cmd-,"),
        ] {
            let editor_focus = host.shell(|_, window, cx| window.focused(cx));
            open(&host);
            host.shell(|shell, window, cx| {
                settings(shell, window, cx);
                assert_ne!(window.focused(cx), editor_focus);
            });
            assert!(
                host.app
                    .update(|cx| back.read(cx).unwrap().state().modal.is_none())
            );
            host.key("escape");
        }

        host.menu(&Settings);
        host.menu(&About);
        host.shell(|shell, window, cx| {
            settings(shell, window, cx);
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .any(|id| { id.starts_with("desktop.settings.about.version.") })
            );
        });
    }

    #[test]
    fn queued_and_live_deep_links_open_in_the_front_window() {
        let host = Host::new("open-urls", 2, None);
        let front = host.front();
        let workspace = host.shell(|shell, _, _| shell.state().store.active_workspace().id.clone());
        let (send, receive) = mpsc::unbounded();
        queue_open_urls(
            &send,
            vec![format!("affine://example.com/workspace/{workspace}/all")],
        );
        host.app.update(|cx| receive_open_events(receive, cx));
        host.frame();
        assert_eq!(host.app.update(|cx| cx.active_window()), Some(front.into()));
        host.shell(|shell, _, _| {
            assert_eq!(
                shell.state().split.active().active_route(),
                &DesktopRoute::AllDocs
            );
        });

        queue_open_urls(
            &send,
            vec![
                format!("affine-beta://example.com/workspace/{workspace}/tag/linked"),
                format!("https://example.com/workspace/{workspace}/all"),
            ],
        );
        send.unbounded_send(OpenEvent::Reopen).unwrap();
        host.frame();
        assert_eq!(host.app.update(|cx| cx.active_window()), Some(front.into()));
        host.shell(|shell, _, _| {
            assert_eq!(
                shell.state().split.active().active_route(),
                &DesktopRoute::Tag("linked".into())
            );
        });
    }

    #[test]
    fn configure_runs_once_on_the_shell_of_each_new_window() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn count(_: &mut affine_desktop::WindowContributions<'_>) {
            CALLS.fetch_add(1, Ordering::SeqCst);
        }
        let host = Host::new("configure", 2, Some(count));
        let none = |_: &Host| {};
        let new_window = |host: &Host| host.menu(&NewWindow);
        type Step<'a> = &'a dyn Fn(&Host);
        // The step, then (configure calls, open windows).
        let steps: [(Step, _); 2] = [(&none, (2, 2)), (&new_window, (3, 3))];
        for (index, (step, expected)) in steps.into_iter().enumerate() {
            step(&host);
            let shown = (CALLS.load(Ordering::SeqCst), host.windows.borrow().len());
            assert_eq!(shown, expected, "step {index}");
        }
    }

    #[test]
    fn close_view_closes_the_peek_split_tab_and_search_before_the_window_and_keeps_a_pinned_tab() {
        let host = Host::new("close", 3, None);
        let doc =
            |host: &Host| host.shell(|shell, _, _| shell.state_mut().create_new_doc(DocMode::Page));
        let peek = |host: &Host| {
            let doc = doc(host);
            host.shell(|shell, _, cx| {
                shell.state_mut().open_peek_view(&doc);
                cx.notify();
            });
            host.frame();
        };
        let split = |host: &Host| {
            let doc = doc(host);
            host.shell(|shell, _, cx| {
                shell.state_mut().open_doc_in_split(&doc);
                cx.notify();
            });
            host.frame();
            assert!(host.shown().1, "split view");
        };
        let tab = |host: &Host| host.key("cmd-t");
        let pin = |host: &Host| {
            host.shell(|shell, _, cx| {
                let pane = &mut shell.state_mut().split.panes[0];
                let id = pane.active_tab().id;
                let index = pane.tabs.iter().position(|tab| tab.id == id).unwrap();
                pane.set_tab_pinned(index, true);
                cx.notify();
            });
            host.frame();
        };
        let search_over_a_pinned_tab = |host: &Host| {
            tab(host);
            pin(host);
            host.menu(&QuickSearch);
            assert!(host.shown().4, "Quick Search");
        };
        let none = |_: &Host| {};
        let close_view = |host: &Host| host.key("cmd-w");
        let close_window = |host: &Host| host.key("cmd-shift-w");
        let menu_close_view = |host: &Host| host.menu(&CloseView);
        type Step<'a> = &'a dyn Fn(&Host);
        // The setup, the close command, then (peek view, split view, app tabs, pinned active
        // tab, Quick Search, open windows).
        let steps: [(Step, Step, _); 9] = [
            (&peek, &close_view, (false, false, 1, false, false, 3)),
            (&peek, &menu_close_view, (false, false, 1, false, false, 3)),
            (&split, &close_view, (false, false, 1, false, false, 3)),
            (&tab, &close_view, (false, false, 1, false, false, 3)),
            (&pin, &close_view, (false, false, 1, true, false, 3)),
            (&none, &menu_close_view, (false, false, 1, true, false, 3)),
            (
                &search_over_a_pinned_tab,
                &menu_close_view,
                (false, false, 2, true, false, 3),
            ),
            (&none, &close_window, (false, false, 1, false, false, 2)),
            (&none, &close_view, (false, false, 1, false, false, 1)),
        ];
        for (index, (setup, close, after)) in steps.into_iter().enumerate() {
            setup(&host);
            let before = host.shown();
            close(&host);
            assert_eq!(host.shown(), after, "step {index} after {before:?}");
        }
    }

    #[test]
    fn close_view_keeps_one_tab_and_window_while_quick_search_composes() {
        use ui::PlatformWindow as _;

        let host = Host::new("close-search", 2, None);
        host.menu(&QuickSearch);
        let mut window = host.platform.windows().pop().unwrap();
        let mut input = window.take_input_handler().expect("search input");
        input.replace_and_mark_text_in_range(None, "候補", Some(2..2));
        window.set_input_handler(input);
        let front = AnyWindowHandle::from(host.front());
        let focus = host.shell(|_, window, cx| window.focused(cx));

        for menu in [true, false] {
            if menu {
                host.menu(&CloseView);
            } else {
                host.key("cmd-w");
            }
            assert!(
                host.app.update(|cx| cx.windows().contains(&front)),
                "Close View closed the composing window, menu={menu}"
            );
            host.shell(|shell, window, cx| {
                assert!(shell.state().quick_search.open);
                assert_eq!(shell.state().split.panes[0].tabs.len(), 1);
                assert_eq!(window.focused(cx), focus);
            });
        }

        let mut input = window.take_input_handler().expect("search input");
        input.unmark_text();
        window.set_input_handler(input);
        host.menu(&CloseView);
        let windows = host.app.update(|cx| cx.windows());
        assert!(!windows.contains(&front));
        assert_eq!(windows.len(), 1);
    }

    #[test]
    fn the_sidebar_switch_follows_the_window_buttons_with_the_sidebar_open_or_closed() {
        let host = Host::new("switch", 1, None);
        let switches = [
            "desktop.sidebar.collapse",
            "desktop.sidebar.switch",
            "desktop.topbar.sidebar_toggle",
        ];
        for open in [true, false, true] {
            let shown = host.shell(|shell, window, _| {
                assert_eq!(shell.state().sidebar.open, open);
                let frame = window.frame_snapshot();
                switches
                    .iter()
                    .filter_map(|id| Some((*id, frame.elements.get(*id)?.bounds.x)))
                    .collect::<Vec<_>>()
            });
            // The `0.27.5` app tab header starts its controls at 12 + 70 px.
            assert_eq!(shown, [(switches[0], 82.0)], "open: {open}");
            let center = host.shell(|_, window, _| {
                let bounds = window.frame_snapshot().elements[switches[0]].bounds;
                point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                )
            });
            host.platform.windows()[0].simulate_click(center);
            host.frame();
        }
    }

    #[test]
    fn edit_menu_select_all_keeps_quick_search_focus_and_selects_its_text() {
        let host = Host::new("edit-selection", 1, None);
        host.menu(&QuickSearch);
        host.key("a");
        host.key("b");
        let focus = host.shell(|shell, window, cx| {
            assert_eq!(shell.state().quick_search.query, "ab");
            window.focused(cx).expect("search focus")
        });

        let menus = application_menus();
        let select_all = menus[2]
            .items
            .iter()
            .find_map(|item| match item {
                MenuItem::Action { name, action, .. } if name.as_ref() == "Select All" => {
                    Some(action.as_ref())
                }
                _ => None,
            })
            .expect("Edit > Select All");
        host.menu(select_all);
        host.shell(|_, window, cx| assert_eq!(window.focused(cx), Some(focus)));
        host.key("x");
        host.shell(|shell, _, _| assert_eq!(shell.state().quick_search.query, "x"));
    }

    #[test]
    fn quick_search_of_the_view_menu_opens_with_the_focus_in_its_field() {
        let host = Host::new("search", 1, None);
        let before = host.shell(|_, window, cx| window.focused(cx));
        host.app.update(|cx| cx.dispatch_action(&QuickSearch));
        host.platform.run_until_parked();
        host.shell(|shell, window, cx| {
            assert!(shell.state().quick_search.open);
            assert!(
                window
                    .focused(cx)
                    .is_some_and(|focus| Some(&focus) != before.as_ref())
            );
        });
        host.key("a");
        host.shell(|shell, _, _| assert_eq!(shell.state().quick_search.query, "a"));
    }

    #[test]
    fn cmd_n_creates_a_doc_and_cmd_shift_n_opens_a_window() {
        let host = Host::new("new-doc", 1, None);
        let initial_docs = host.shell(|shell, _, _| shell.state().store.visible_docs().len());

        type Step<'a> = &'a dyn Fn(&Host);
        let ctrl_n = |host: &Host| host.key("ctrl-n");
        let cmd_n_edgeless = |host: &Host| {
            host.shell(|shell, _, _| {
                shell.state_mut().default_doc_mode = DocMode::Edgeless;
            });
            host.key("cmd-n");
        };
        let cmd_shift_n = |host: &Host| host.key("cmd-shift-n");
        let menu_new_doc = |host: &Host| host.menu(&NewDoc);
        let menu_new_window = |host: &Host| host.menu(&NewWindow);

        let steps: [(Step, usize, usize, Option<DocMode>); 5] = [
            (&ctrl_n, 0, 1, None),
            (&cmd_n_edgeless, 1, 1, Some(DocMode::Edgeless)),
            (&cmd_shift_n, 1, 2, None),
            (&menu_new_doc, 2, 2, Some(DocMode::Page)),
            (&menu_new_window, 2, 3, None),
        ];
        for (index, (step, added_docs, expected_windows, expected_mode)) in
            steps.into_iter().enumerate()
        {
            step(&host);
            let windows = host.windows.borrow().len();
            assert_eq!(windows, expected_windows, "step {index} windows");
            let (docs, mode) = host.shell(|shell, _, _| {
                let doc = shell.state().split.active().active_route().doc_id();
                let mode = doc
                    .and_then(|id| shell.state().store.get_doc(id))
                    .unwrap()
                    .meta
                    .default_mode;
                (shell.state().store.visible_docs().len(), mode)
            });
            assert_eq!(docs, initial_docs + added_docs, "step {index} docs");
            if let Some(expected_mode) = expected_mode {
                assert_eq!(mode, expected_mode, "step {index} mode");
            }
        }

        // Open Settings and Quick Search modals gate Cmd+N on the host keymap.
        let modal_open = |shell: &DesktopShellView| {
            shell.state().quick_search.open || shell.state().modal.is_some()
        };
        for action in [&Settings as &dyn ui::Action, &QuickSearch] {
            host.menu(action);
            assert!(host.shell(|shell, _, _| modal_open(shell)));
            host.key("cmd-n");
            host.shell(|shell, _, _| {
                assert_eq!(shell.state().store.visible_docs().len(), initial_docs + 2);
                assert!(modal_open(shell));
            });
            host.key("escape");
        }
    }
}
