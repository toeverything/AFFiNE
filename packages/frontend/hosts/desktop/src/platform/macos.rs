//! AppKit window, menu bar, and `affine://` delivery of the native desktop app.

use std::{cell::OnceCell, rc::Rc};

use affine_desktop::DesktopShellView;
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc};
use ui::{
    App, AppContext as _, KeyBinding, Keystroke, Menu, MenuItem, PromptLevel, TitlebarOptions,
    Window, WindowAppearance, WindowBounds, WindowHandle, WindowOptions, px, size,
};
use ui_tokens::ThemeMode;

use crate::{
    deep_link::DeepLink,
    launch::{Boot, LaunchArgs, Running, boot, default_data_dir, open_target},
    local_host::HostClock,
    platform::unix_ms,
};

ui::actions!(
    affine_desktop,
    [
        Quit,
        Settings,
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

/// Start the app and run the AppKit event loop. Returns only when the app cannot start.
pub fn run(args: LaunchArgs) -> Result<()> {
    let data_dir = args
        .data_dir
        .or_else(default_data_dir)
        .context("find the data directory: HOME is not set")?;
    let clock: HostClock = Rc::new(unix_ms);
    let target = match &args.link {
        Some(DeepLink::Open(target)) => Some(target),
        _ => None,
    };
    let boot = boot(&data_dir, target, ThemeMode::Light, clock)?;
    let (links, received) = mpsc::unbounded::<Vec<String>>();
    let app = ui::Application::with_platform(Rc::new(ui::MacPlatform::new(false)));
    app.on_open_urls(move |urls| {
        let _ = links.unbounded_send(urls);
    });
    app.run(move |cx| {
        if let Err(error) = launch(boot, received, cx) {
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
    mut boot: Boot,
    mut received: mpsc::UnboundedReceiver<Vec<String>>,
    cx: &mut App,
) -> Result<()> {
    affine_desktop::register_desktop_fonts(cx)?;
    boot.state
        .set_system_theme(system_theme(cx.window_appearance()));
    let running: Rc<OnceCell<Running>> = Rc::default();
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx)),
        // The shell keeps no room for the window buttons, so the window keeps the system
        // titlebar, which AppKit moves.
        titlebar: Some(TitlebarOptions {
            title: Some("AFFiNE".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(640.), px(480.))),
        ..Default::default()
    };
    let window = cx.open_window(window_options, {
        let running = running.clone();
        move |window, cx| {
            cx.new(|cx| {
                let (shell, started) = boot.mount(cx);
                let _ = running.set(started);
                cx.observe_window_appearance(window, |shell, window, cx| {
                    shell
                        .state_mut()
                        .set_system_theme(system_theme(window.appearance()));
                    shell.sync_editors(cx);
                    cx.notify();
                })
                .detach();
                // One window: the app quits when it closes.
                cx.on_release(|_, cx| cx.quit()).detach();
                shell
            })
        }
    })?;
    let _ = window.update(cx, |_, window, cx| {
        let running = running.clone();
        window.on_window_should_close(cx, move |window, cx| saved_or_asked(&running, window, cx));
    });
    // A quit that no window can stop (the Dock, a log out) still writes what it can.
    cx.on_app_quit({
        let running = running.clone();
        move |_| {
            if let Some(Err(error)) = running.get().map(Running::close) {
                eprintln!("AFFiNE could not save every change: {error:#}");
            }
            async {}
        }
    })
    .detach();
    bind_menus(window, running, cx);
    cx.spawn(async move |cx| {
        while let Some(urls) = received.next().await {
            for link in urls.iter().filter_map(|url| DeepLink::parse(url)) {
                // Sign-in callbacks wait for cloud accounts in the native host.
                let DeepLink::Open(target) = link else {
                    continue;
                };
                let _ = window.update(cx, |shell, window, cx| {
                    if open_target(shell, &target) {
                        shell.sync_editors(cx);
                        cx.notify();
                    }
                    window.activate_window();
                });
            }
        }
    })
    .detach();
    cx.activate(true);
    Ok(())
}

/// Save before the window closes or the app quits. When the save fails, keep the window
/// and the unsaved changes, and ask whether to quit without them.
fn saved_or_asked(running: &OnceCell<Running>, window: &mut Window, cx: &mut App) -> bool {
    let Some(Err(error)) = running.get().map(Running::save) else {
        return true;
    };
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
    false
}

fn bind_menus(
    window: WindowHandle<DesktopShellView>,
    running: Rc<OnceCell<Running>>,
    cx: &mut App,
) {
    let quit = move |cx: &mut App| {
        let saved = window.update(cx, |_, window, cx| saved_or_asked(&running, window, cx));
        if saved.unwrap_or(true) {
            cx.quit();
        }
    };
    let close = quit.clone();
    cx.on_action(move |_: &Quit, cx| quit(cx));
    cx.on_action(move |_: &CloseWindow, cx| close(cx));
    let shell_action = move |cx: &mut App, act: fn(&mut DesktopShellView)| {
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
        if let Ok(keystroke) = Keystroke::parse(source) {
            let _ = window.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx));
        }
    };
    cx.on_action(move |_: &Undo, cx| keystroke(cx, "cmd-z"));
    cx.on_action(move |_: &Redo, cx| keystroke(cx, "cmd-shift-z"));
    cx.on_action(move |_: &Cut, cx| keystroke(cx, "cmd-x"));
    cx.on_action(move |_: &Copy, cx| keystroke(cx, "cmd-c"));
    cx.on_action(move |_: &Paste, cx| keystroke(cx, "cmd-v"));
    cx.on_action(move |_: &SelectAll, cx| keystroke(cx, "cmd-a"));
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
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
