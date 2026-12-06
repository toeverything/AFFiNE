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
    AnyWindowHandle, App, AppContext as _, KeyBinding, Keystroke, Menu, MenuItem, PromptLevel,
    TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowHandle, WindowOptions, point,
    px, size,
};
use ui_tokens::ThemeMode;

use crate::{
    compat_electron_storage,
    deep_link::DeepLink,
    launch::{Boot, LaunchArgs, Running, default_data_dir, open_target},
    local_host::HostClock,
    platform::unix_ms,
    session_pool::WorkspaceSessionPool,
};

ui::actions!(
    affine_desktop,
    [
        Quit,
        Settings,
        NewWindow,
        NewPage,
        NewEdgeless,
        CloseWindow,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        QuickSearch,
    ]
);

const KEEP_OPEN: &str = "Keep AFFiNE Open";
const QUIT_WITHOUT_SAVING: &str = "Quit Without Saving";
const KEEP_WINDOW_OPEN: &str = "Keep Window Open";
const CLOSE_WITHOUT_SAVING: &str = "Close Without Saving";
/// The window buttons sit in the app tab strip (40 px tall): 16 px from the start, centered.
const TRAFFIC_LIGHTS_X: f32 = 16.0;
const TRAFFIC_LIGHTS_Y: f32 = 13.0;
/// The strip keeps the window buttons (16 + 3 × 14 + 2 × 6 = 70 px) and a 6 px gap free.
const WINDOW_CONTROLS_INSET: f32 = 76.0;

/// The open windows with the pool window that each one writes through.
type Windows = Rc<RefCell<Vec<(AnyWindowHandle, Rc<OnceCell<Running>>)>>>;

/// Start the app and run the AppKit event loop. Returns only when the app cannot start.
pub fn run(args: LaunchArgs) -> Result<()> {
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
    let (links, received) = mpsc::unbounded::<Vec<String>>();
    let app = ui::Application::with_platform(Rc::new(ui::MacPlatform::new(false)));
    app.on_open_urls(move |urls| {
        let _ = links.unbounded_send(urls);
    });
    app.run(move |cx| {
        if let Err(error) = launch(pool, boot, received, cx) {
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
    mut received: mpsc::UnboundedReceiver<Vec<String>>,
    cx: &mut App,
) -> Result<()> {
    affine_desktop::register_desktop_fonts(cx)?;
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
    open_window(boot, &windows, cx)?;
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
    bind_menus(pool, windows, cx);
    cx.spawn(async move |cx| {
        while let Some(urls) = received.next().await {
            for link in urls.iter().filter_map(|url| DeepLink::parse(url)) {
                // Sign-in callbacks wait for cloud accounts in the native host.
                let DeepLink::Open(target) = link else {
                    continue;
                };
                let _ = cx.update(|cx| {
                    let window = front_window(cx)?;
                    window
                        .update(cx, |shell, window, cx| {
                            if open_target(shell, &target) {
                                shell.sync_editors(cx);
                                cx.notify();
                            }
                            window.activate_window();
                        })
                        .ok()
                });
            }
        }
    })
    .detach();
    cx.activate(true);
    Ok(())
}

/// Open a window with the shell of `boot`. It shares the workspace store of the pool.
fn open_window(
    mut boot: Boot,
    windows: &Windows,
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

/// Save every window before a quit. When the save fails, ask in the front window.
fn quit_or_ask(pool: &WorkspaceSessionPool, cx: &mut App) {
    let Err(error) = pool.save() else {
        cx.quit();
        return;
    };
    let Some(window) = front_window(cx) else {
        cx.quit();
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        let answer = window.prompt(
            PromptLevel::Critical,
            "AFFiNE could not save your changes.",
            Some(&format!("{error:#}")),
            &[KEEP_OPEN, QUIT_WITHOUT_SAVING],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(1) {
                let _ = cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

/// The active window, else any window of the app.
fn front_window(cx: &App) -> Option<WindowHandle<DesktopShellView>> {
    cx.active_window()
        .and_then(|window| window.downcast())
        .or_else(|| cx.windows().iter().find_map(|window| window.downcast()))
}

fn bind_menus(pool: Rc<WorkspaceSessionPool>, windows: Windows, cx: &mut App) {
    cx.on_action({
        let pool = pool.clone();
        move |_: &Quit, cx| quit_or_ask(&pool, cx)
    });
    cx.on_action({
        let windows = windows.clone();
        move |_: &CloseWindow, cx| {
            let Some(window) = front_window(cx) else {
                return;
            };
            let handle: AnyWindowHandle = window.into();
            let running = windows
                .borrow()
                .iter()
                .find(|(open, _)| *open == handle)
                .map(|(_, running)| running.clone());
            let _ = window.update(cx, |_, window, cx| {
                let closes = running.is_none_or(|running| closed_or_asked(&running, window, cx));
                if closes {
                    window.remove_window();
                }
            });
        }
    });
    cx.on_action(move |_: &NewWindow, cx| {
        let opened = pool
            .boot(None, system_theme(cx.window_appearance()))
            .and_then(|boot| open_window(boot, &windows, cx));
        if let Err(error) = opened {
            eprintln!("AFFiNE could not open a new window: {error:#}");
        }
    });
    let shell_action = move |cx: &mut App, act: fn(&mut DesktopShellView)| {
        let Some(window) = front_window(cx) else {
            return;
        };
        let _ = window.update(cx, |shell, _, cx| {
            act(shell);
            shell.sync_editors(cx);
            cx.notify();
        });
    };
    cx.on_action(move |_: &Settings, cx| shell_action(cx, |s| s.state_mut().open_settings()));
    cx.on_action(move |_: &QuickSearch, cx| {
        shell_action(cx, |s| s.state_mut().open_quick_search())
    });
    cx.on_action(move |_: &NewPage, cx| {
        shell_action(cx, |s| drop(s.state_mut().create_new_doc(DocMode::Page)))
    });
    cx.on_action(move |_: &NewEdgeless, cx| {
        shell_action(cx, |s| {
            drop(s.state_mut().create_new_doc(DocMode::Edgeless))
        })
    });
    // The editor and the shell take these keys themselves. A menu click sends the same key.
    let keystroke = move |cx: &mut App, source: &'static str| {
        let (Some(window), Ok(keystroke)) = (front_window(cx), Keystroke::parse(source)) else {
            return;
        };
        let _ = window.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx));
    };
    cx.on_action(move |_: &Undo, cx| keystroke(cx, "cmd-z"));
    cx.on_action(move |_: &Redo, cx| keystroke(cx, "cmd-shift-z"));
    cx.on_action(move |_: &Cut, cx| keystroke(cx, "cmd-x"));
    cx.on_action(move |_: &Copy, cx| keystroke(cx, "cmd-c"));
    cx.on_action(move |_: &Paste, cx| keystroke(cx, "cmd-v"));
    cx.on_action(move |_: &SelectAll, cx| keystroke(cx, "cmd-a"));
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-n", NewWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-,", Settings, None),
    ]);
    cx.set_menus([
        Menu::new("AFFiNE").items([
            MenuItem::action("Settings…", Settings),
            MenuItem::separator(),
            MenuItem::action("Quit AFFiNE", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("New Page", NewPage),
            MenuItem::action("New Edgeless", NewEdgeless),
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
        Menu::new("View").items([MenuItem::action("Quick Search", QuickSearch)]),
        // AppKit adds the window items to the menu that is named "Window".
        Menu::new("Window"),
    ]);
}
