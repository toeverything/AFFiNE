//! A desktop state in memory never reads or writes the preference file of the user.

use std::path::PathBuf;

use affine_desktop::{DesktopAppState, DesktopDocStore, DesktopShellView, register_desktop_fonts};
use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

#[test]
fn in_memory_states_never_read_or_write_the_user_preference_file() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let home = std::env::temp_dir().join(format!("affine-home-{nonce:x}"));
    let config = home.join("config");
    // SAFETY: this test binary has this one test, so no other thread reads the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("LOCALAPPDATA", &config);
        std::env::remove_var("AFFINE_DESKTOP_PREFS_PATH");
    }
    let prefs: PathBuf = config.join("affine-desktop").join("preferences.json");
    let stored =
        r#"{"language": "fr", "sidebar_open": false, "show_linked_doc_in_sidebar": false}"#;
    std::fs::create_dir_all(prefs.parent().expect("parent")).expect("config dir");
    std::fs::write(&prefs, stored).expect("user preferences");

    let states = [
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06"),
        DesktopAppState::from_doc_store_in_memory(
            DesktopDocStore::seed_showcase("2026-12-06"),
            ThemeMode::Light,
            "2026-12-06",
        ),
    ];
    for state in states {
        assert_eq!(state.display_language, "en");
        let platform = HeadlessPlatform::new(1100, 780, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1100.0), px(780.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let sidebar = &mut shell.state_mut().sidebar;
                    assert!(sidebar.open && sidebar.show_linked_doc_in_sidebar());
                    sidebar.open = false;
                    sidebar.set_show_linked_doc_in_sidebar(false);
                    cx.notify();
                })
                .expect("desktop shell")
        });
        window.request_frame();
        platform.run_until_parked();
    }
    assert_eq!(
        std::fs::read_to_string(&prefs).expect("user preferences"),
        stored
    );
    let _ = std::fs::remove_dir_all(&home);
}
