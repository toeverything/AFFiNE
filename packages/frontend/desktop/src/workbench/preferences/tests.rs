#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;

use super::{
    SidebarPrefs, load_language_from, prefs_file, restore_sidebar_and_panel_widths,
    save_language_to, save_sidebar,
};
use crate::{DesktopAppState, workbench::interaction_tests::Workbench};
use ui_tokens::ThemeMode;

#[test]
fn preferences_path_uses_platform_home_and_respects_config_overrides() {
    assert_eq!(
        super::default_prefs_path(),
        None,
        "tests never read the user's file"
    );
    for (os, xdg, local, home, expected) in [
        (
            "macos",
            "",
            "",
            "home",
            Some("home/Library/Application Support"),
        ),
        ("linux", "", "local", "home", Some("home/.config")),
        ("macos", "xdg", "", "home", Some("xdg")),
        ("linux", "xdg", "", "home", Some("xdg")),
        ("windows", "xdg", "local", "home", Some("xdg")),
        ("windows", "", "local", "home", Some("local")),
        ("linux", "", "", "", None),
    ] {
        let path = prefs_file::platform_path(os, |name| {
            [
                ("XDG_CONFIG_HOME", xdg),
                ("LOCALAPPDATA", local),
                ("HOME", home),
            ]
            .into_iter()
            .find_map(|(key, value)| (key == name).then(|| value.into()))
        });
        assert_eq!(
            path,
            expected.map(|base| Path::new(base)
                .join("affine-desktop")
                .join("preferences.json")),
            "{os}"
        );
    }
}

#[test]
fn preference_file_round_trips_each_key_and_reads_corrupt_json_as_defaults() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let dir = std::env::temp_dir().join(format!("affine-prefs-{nonce:x}"));
    let path = dir.join("nested").join("preferences.json");
    let restored = |path: &Path| {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        restore_sidebar_and_panel_widths(Some(path), &mut state);
        (
            SidebarPrefs::of(&state.sidebar, None),
            load_language_from(Some(path)),
        )
    };
    let defaults = SidebarPrefs {
        open: true,
        show_linked_doc: true,
    };
    assert_eq!(restored(&path), (defaults, "en".to_owned()));

    for (raw, expected) in [
        (None, defaults),
        (Some("{ not json"), defaults),
        (Some("[true]"), defaults),
        (
            Some(r#"{"sidebar_open": "no", "show_linked_doc_in_sidebar": false}"#),
            SidebarPrefs {
                open: true,
                show_linked_doc: false,
            },
        ),
    ] {
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(raw) = raw {
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            std::fs::write(&path, raw).expect("seed");
        }
        assert_eq!(restored(&path).0, expected, "{raw:?}");
    }

    std::fs::write(&path, r#"{"theme": "dark", "language": "ja"}"#).expect("seed");
    let closed = SidebarPrefs {
        open: false,
        show_linked_doc: false,
    };
    assert!(save_sidebar(Some(&path), defaults, closed));
    assert_eq!(save_language_to(Some(&path), "zh-Hans"), "zh-Hans");
    assert_eq!(restored(&path), (closed, "zh-Hans".to_owned()));
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("valid JSON");
    assert_eq!(
        saved["theme"], "dark",
        "a write keeps the keys that it does not set"
    );
    let names: Vec<_> = std::fs::read_dir(path.parent().expect("parent"))
        .expect("dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["preferences.json"], "no temporary file stays");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_open_and_linked_docs_survive_a_restart_but_a_narrow_drawer_does_not() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let path = std::env::temp_dir().join(format!("affine-sidebar-prefs-{nonce:x}.json"));
    std::fs::write(&path, r#"{"language": "fr", "theme": "kept"}"#).expect("seed");
    let start = |width: u32| {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.bind_prefs_path(path.clone());
        Workbench::with_state(state, width, 780)
    };
    let sidebar = |app: &Workbench| {
        app.shell(|view, _, _| {
            let sidebar = &view.state.sidebar;
            (sidebar.open, sidebar.show_linked_doc_in_sidebar())
        })
    };

    let app = start(1100);
    assert_eq!(sidebar(&app), (true, true));
    app.click("desktop.sidebar.settings");
    app.click("desktop.settings.appearance.show_linked_doc");
    app.click("desktop.settings.close");
    app.shell(|view, _, cx| view.toggle_sidebar(cx));
    app.window.request_frame();
    assert_eq!(sidebar(&app), (false, false));
    drop(app);

    // A window narrower than 700 px closes the sidebar into a drawer and stores nothing.
    let narrow = start(600);
    assert_eq!(sidebar(&narrow), (false, false));
    narrow.shell(|view, _, cx| {
        view.state.sidebar.open = true;
        cx.notify();
    });
    narrow.window.request_frame();
    drop(narrow);

    let app = start(1100);
    assert_eq!(sidebar(&app), (false, false));
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("saved")).expect("valid JSON");
    assert_eq!(
        (saved["language"].as_str(), saved["theme"].as_str()),
        (Some("fr"), Some("kept"))
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn two_windows_store_only_the_sidebar_choice_that_each_one_changed() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let path = std::env::temp_dir().join(format!("affine-two-windows-{nonce:x}.json"));
    let opened = SidebarPrefs {
        open: true,
        show_linked_doc: true,
    };
    // Window A hides linked docs. Window B, which still shows them, closes the sidebar.
    let a = SidebarPrefs {
        show_linked_doc: false,
        ..opened
    };
    let b = SidebarPrefs {
        open: false,
        ..opened
    };
    assert!(save_sidebar(Some(&path), opened, a));
    assert!(save_sidebar(Some(&path), opened, b));
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    restore_sidebar_and_panel_widths(Some(&path), &mut state);
    assert_eq!(
        SidebarPrefs::of(&state.sidebar, None),
        SidebarPrefs {
            open: false,
            show_linked_doc: false,
        }
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_failed_sidebar_write_is_written_again_after_the_folder_recovers() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let blocker = std::env::temp_dir().join(format!("affine-blocked-prefs-{nonce:x}"));
    let path = blocker.join("preferences.json");
    std::fs::write(&blocker, "a file where the folder must be").expect("blocker");
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.bind_prefs_path(path.clone());
    let app = Workbench::with_state(state, 1100, 780);
    let render = || {
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
    };

    app.shell(|view, _, cx| view.toggle_sidebar(cx));
    render();
    assert!(
        !path.exists(),
        "the write fails while a file blocks the folder"
    );

    std::fs::remove_file(&blocker).expect("remove blocker");
    render();
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    restore_sidebar_and_panel_widths(Some(&path), &mut state);
    assert!(
        !state.sidebar.open,
        "the next frame writes the closed sidebar"
    );
    let _ = std::fs::remove_dir_all(&blocker);
}
