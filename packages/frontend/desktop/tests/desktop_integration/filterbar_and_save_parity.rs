//! Integration tests for the `All Docs` filter bar rule value shapes, live Light/Dark theme
//! switching on open `TextField` instances, and `Save as New Collection` read-only guards,
//! failure feedback, pending retry, and cancel cleanup.

use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, PlatformWindow, Point, WindowBounds, WindowHandle, WindowOptions,
    point, px, size,
};
use ui_tokens::ThemeMode;

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(theme: ThemeMode) -> Self {
        Self::open(DesktopAppState::seed_showcase(theme, "2026-12-02"))
    }

    fn open(state: DesktopAppState) -> Self {
        Self::open_at_height(state, 1200)
    }

    fn open_at_height(state: DesktopAppState, height: u32) -> Self {
        let platform = HeadlessPlatform::new(1280, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        Self {
            app,
            handle,
            window,
        }
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn frame(&self) {
        self.window.request_frame();
    }

    fn contains(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    }

    fn bounds(&self, id: &str) -> ui::harness::SnapshotRect {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .map(|element| element.bounds)
                .unwrap_or_else(|| panic!("{id} is not mounted"))
        })
    }

    fn center(&self, id: &str) -> Point<ui::Pixels> {
        let bounds = self.bounds(id);
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(self.center(id));
        self.frame();
    }

    fn type_text(&self, text: &str) {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text field");
        handler.replace_text_in_range(None, text);
        window.set_input_handler(handler);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    fn set_theme(&self, theme: ThemeMode) {
        self.update(|view, _, cx| {
            view.state.theme = theme;
            cx.notify();
        });
        self.frame();
    }

    fn count_pixels_in(&self, id: &str, x_offset: f32, pred: impl Fn([u8; 4]) -> bool) -> usize {
        let bounds = self.bounds(id);
        let image = self
            .update(|_, window, _| window.render_to_image())
            .expect("frame image");
        let x0 = (bounds.x + x_offset).max(0.0) as u32;
        let x1 = ((bounds.x + bounds.width - 2.0).max(x0 as f32) as u32).min(image.width());
        let y0 = (bounds.y + 2.0).max(0.0) as u32;
        let y1 = ((bounds.y + bounds.height - 2.0).max(y0 as f32) as u32).min(image.height());
        (x0..x1)
            .flat_map(|x| (y0..y1).map(move |y| (x, y)))
            .filter(|&(x, y)| pred(image.get_pixel(x, y).0))
            .count()
    }
}

fn pixel_luma([r, g, b, _]: [u8; 4]) -> u32 {
    (u32::from(r) + u32::from(g) + u32::from(b)) / 3
}

fn is_accent_caret([r, _, b, _]: [u8; 4]) -> bool {
    i32::from(b) > i32::from(r) + 40 && b > 140
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_as_collection_readonly_guard_error_retry_and_cancel_cleanup() {
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};

    const SPACE: &str = "ws-affine-desktop";
    let dir = std::env::temp_dir().join(format!(
        "desktop-filterbar-save-parity-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);

    let open_store = || async {
        Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                .await
                .expect("open workspace sqlite"),
        )
    };
    let make_host = |store: &Arc<SqliteWorkspaceStore>| {
        SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "desktop",
            ))),
            "wss://example.com/socket.io/?EIO=4&transport=websocket".into(),
            tokio::runtime::Handle::current(),
        )
    };

    let store = open_store().await;
    let session = Arc::new(Mutex::new(
        store
            .load_workspace_session(
                "desktop",
                41,
                HostKind::Native,
                "local",
                "https://example.com",
                1_000,
            )
            .await
            .expect("load session"),
    ));
    let prefs_path = PathBuf::from(format!("{}.explorer-prefs.json", store.storage().path()));

    let shell = Shell::new(ThemeMode::Light);
    shell.update(|view, _, cx| {
        view.connect_workspace(session.clone(), make_host(&store), 1_000, |_| {}, cx)
            .expect("connect workspace");
    });
    shell.frame();

    // Open All Docs and add a `Doc mode is Edgeless` filter.
    let add_edgeless_filter = || {
        shell.click("desktop.sidebar.all_docs");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        shell.click("desktop.explorer.filters.menu.item.6");
        shell.click("desktop.explorer.filters.menu.item.1");
        assert!(shell.contains("desktop.explorer.filters.filter.0"));
    };

    // 1. Read-only workspace switched AFTER opening Save dialog blocks commit & cancel writes.
    add_edgeless_filter();
    let count_before_readonly = shell.update(|view, _, _| view.state.store.collections.len());
    shell.click("desktop.explorer.filters.save");
    assert!(shell.contains("desktop.explorer.save_filters"));
    shell.type_text("Blocked");
    assert_eq!(
        shell.text("desktop.explorer.save_filters.name").as_deref(),
        Some("Blocked")
    );
    shell.update(|view, _, cx| {
        view.state.store.sqlite_backing =
            Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
        cx.notify();
    });
    shell.frame();
    assert!(shell.contains("desktop.explorer.save_filters.error"));
    shell.click("desktop.explorer.save_filters.confirm");
    shell.key("enter");
    assert!(shell.contains("desktop.explorer.save_filters"));
    assert_eq!(
        shell.update(|view, _, _| view.state.store.collections.len()),
        count_before_readonly
    );
    shell.click("desktop.explorer.save_filters.cancel");
    assert!(!shell.contains("desktop.explorer.save_filters"));
    assert!(shell.contains("desktop.explorer.filters.filter.0"));
    assert_eq!(
        shell.update(|view, _, _| view.state.store.collections.len()),
        count_before_readonly
    );

    // Restore writable workspace for persistence failure, retry, and cancel cleanup.
    shell.update(|view, _, cx| {
        view.state.store.sqlite_backing = None;
        cx.notify();
    });
    shell.frame();

    // Block `ExplorerPrefsFile::flush()` deterministically by placing a directory at its target
    // path (fails even under root on Linux), then trigger a preference edit so flush is dirty.
    let block_persistence = |toggle_id: &str| {
        let _ = std::fs::remove_file(&prefs_path);
        std::fs::create_dir_all(&prefs_path).expect("create blocking directory");
        shell.click("desktop.explorer.display");
        shell.click(toggle_id);
        shell.key("escape");
    };
    let unblock_persistence = || {
        std::fs::remove_dir(&prefs_path).expect("remove blocking directory");
    };

    // 2. Failed explorer-prefs persistence shows visible inline error, rolls back the
    //    half-committed collection immediately while writable, preserves name & filters, and
    //    retries cleanly into a single saved collection.
    block_persistence("desktop.explorer.display.body");
    shell.click("desktop.explorer.filters.save");
    shell.type_text("Boards");
    shell.click("desktop.explorer.save_filters.confirm");
    assert!(shell.contains("desktop.explorer.save_filters"));
    assert!(
        shell
            .text("desktop.explorer.save_filters.error")
            .is_some_and(|text| !text.is_empty()),
        "failed persistence must show an inline error"
    );
    assert_eq!(
        shell.text("desktop.explorer.save_filters.name").as_deref(),
        Some("Boards")
    );
    assert!(shell.contains("desktop.explorer.filters.filter.0"));
    assert!(
        shell.update(|view, _, _| !view
            .state
            .store
            .collections
            .iter()
            .any(|c| c.name == "Boards")),
        "prefs flush failure must roll back the new collection immediately"
    );

    unblock_persistence();
    shell.click("desktop.explorer.save_filters.confirm");
    assert!(!shell.contains("desktop.explorer.save_filters"));
    assert!(!shell.contains("desktop.explorer.filters.filter.0"));
    let saved_id = shell.update(|view, _, _| {
        view.state
            .store
            .collections
            .iter()
            .find(|c| c.name == "Boards")
            .map(|c| c.id.clone())
            .expect("saved Boards collection")
    });
    assert!(shell.contains(&format!("desktop.explorer.pinned.remove.{saved_id}")));

    // 3. Cancel after a failed save leaves no orphaned collection and keeps the filters.
    add_edgeless_filter();
    block_persistence("desktop.explorer.display.body");
    shell.click("desktop.explorer.filters.save");
    shell.type_text("Dropped");
    shell.click("desktop.explorer.save_filters.confirm");
    assert!(shell.contains("desktop.explorer.save_filters.error"));
    unblock_persistence();
    shell.click("desktop.explorer.save_filters.cancel");
    assert!(!shell.contains("desktop.explorer.save_filters"));
    assert!(shell.contains("desktop.explorer.filters.filter.0"));

    // 4. Failed save followed by switching to read-only, clicking Cancel, and closing the window
    //    directly without returning to writable must perform zero writes while read-only and
    //    leave zero `DroppedReadonly` entry when SQLite is cold-reopened.
    block_persistence("desktop.explorer.display.icon");
    shell.click("desktop.explorer.filters.save");
    shell.type_text("DroppedReadonly");
    shell.click("desktop.explorer.save_filters.confirm");
    assert!(shell.contains("desktop.explorer.save_filters.error"));
    let count_before_readonly_cancel =
        shell.update(|view, _, _| view.state.store.collections.len());
    shell.update(|view, _, cx| {
        view.state.store.sqlite_backing =
            Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
        cx.notify();
    });
    shell.frame();
    shell.click("desktop.explorer.save_filters.cancel");
    assert!(!shell.contains("desktop.explorer.save_filters"));
    assert_eq!(
        shell.update(|view, _, _| view.state.store.collections.len()),
        count_before_readonly_cancel
    );

    // Close the window directly while still read-only (never restoring writable mode) and
    // cold-reopen SQLite from disk.
    drop(shell);
    store.close().await;
    unblock_persistence();

    // Reopen SQLite from disk and verify only `Boards` (single entry) survived.
    let reopened = open_store().await;
    let reopened_session = reopened
        .load_workspace_session(
            "desktop",
            43,
            HostKind::Native,
            "local",
            "https://example.com",
            2_000,
        )
        .await
        .expect("reopen session");
    let saved_names: Vec<(String, String)> = {
        let directory = reopened_session.directory().lock_directory();
        let db = directory.db();
        db.root()
            .navigation_collections()
            .expect("collections table")
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.name == "Boards" || c.name == "Dropped" || c.name == "DroppedReadonly")
            .map(|c| (c.id, c.name))
            .collect()
    };
    assert_eq!(saved_names, vec![(saved_id, "Boards".to_owned())]);
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn filterbar_method_shapes_focus_and_spelling_parity() {
    let shell = Shell::new(ThemeMode::Light);
    shell.click("desktop.sidebar.all_docs");
    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");

    // 1. Tags: verify `"does not contain"` spelling and that switching to `is-empty` clears
    //    residual tag IDs instead of carrying them back when switching to a tag-value method.
    // `Add Filter Rule` lists `Tags` at index 2.
    shell.click("desktop.explorer.filters.menu.item.2");
    shell.click("desktop.explorer.filters.filter.method.0");
    assert_eq!(
        shell
            .text("desktop.explorer.filters.menu.item.2")
            .as_deref(),
        Some("does not contain all")
    );
    assert_eq!(
        shell
            .text("desktop.explorer.filters.menu.item.3")
            .as_deref(),
        Some("does not contain one of")
    );
    // Choose `contains all` (index 0) and select the first tag.
    shell.click("desktop.explorer.filters.menu.item.0");
    shell.click("desktop.explorer.filters.filter.value.0");
    shell.click("desktop.explorer.filters.menu.item.0");
    shell.key("escape");
    let chosen_tag = shell
        .text("desktop.explorer.filters.filter.value.0")
        .expect("selected tag label");
    assert!(!chosen_tag.is_empty() && chosen_tag != "Empty");

    // Switch to `is empty` (index 5) -> value segment hides and stored value is cleared.
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.5");
    assert!(!shell.contains("desktop.explorer.filters.filter.value.0"));

    // Switch back to `contains all` (index 0) -> residual tag ID must be gone (`Empty`).
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.0");
    assert_eq!(
        shell
            .text("desktop.explorer.filters.filter.value.0")
            .as_deref(),
        Some("Empty")
    );

    // Remove Tags condition so Created becomes index 0.
    shell.click("desktop.explorer.filters.filter.remove.0");

    // 2. Created (`createdAt`, index 4 in Add Filter Rule):
    //    - `after` -> type `2026-12-01` -> switch to `before` (same shape): keeps text & focus!
    //    - `before` -> switch to `between` (different shape): clears text & refreshes placeholder!
    shell.click("desktop.explorer.filters.add_filter");
    shell.click("desktop.explorer.filters.menu.item.4");
    // Open method menu and pick `after` (index 0).
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.0");
    let date_field = "desktop.explorer.filters.filter.date.0";
    assert!(shell.contains(date_field));
    let single_width = shell.bounds(date_field).width;
    let single_ink = shell.count_pixels_in(date_field, 4.0, |p| pixel_luma(p) < 200);
    assert!(
        single_ink > 20,
        "expected visible YYYY-MM-DD placeholder ink, got {single_ink}"
    );

    shell.type_text("2026-12-0");
    assert_eq!(shell.text(date_field).as_deref(), Some("2026-12-0"));

    // Switch `after` -> `before` (index 1): preserves typed text AND focus without clicking again.
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.1");
    assert_eq!(shell.text(date_field).as_deref(), Some("2026-12-0"));
    shell.type_text("1");
    assert_eq!(shell.text(date_field).as_deref(), Some("2026-12-01"));

    // Switch `before` -> `between` (index 2): clears invalid single date & refreshes placeholder
    // to the wider `YYYY-MM-DD,YYYY-MM-DD` range format.
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.2");
    assert_eq!(shell.text(date_field), None);
    assert!(shell.bounds(date_field).width > single_width + 50.0);
    let range_tail_ink = shell.count_pixels_in(date_field, 100.0, |p| pixel_luma(p) < 200);
    assert!(
        range_tail_ink > 20,
        "expected visible range placeholder ink past x+100px, got {range_tail_ink}"
    );
}

#[test]
fn text_field_live_theme_switch_updates_colors_and_keeps_text_and_focus() {
    let shell = Shell::new(ThemeMode::Light);
    shell.click("desktop.sidebar.all_docs");
    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");

    // 1. Open FilterBar date `TextField` (`Created` -> `after`), type a date, keep focus.
    shell.click("desktop.explorer.filters.menu.item.4");
    shell.click("desktop.explorer.filters.filter.method.0");
    shell.click("desktop.explorer.filters.menu.item.0");
    let date_field = "desktop.explorer.filters.filter.date.0";
    shell.type_text("2026-12");

    let assert_theme_pixels = |field_id: &str, theme: ThemeMode| {
        let dark_ink = shell.count_pixels_in(field_id, 4.0, |p| pixel_luma(p) < 100);
        let light_ink = shell.count_pixels_in(field_id, 4.0, |p| pixel_luma(p) > 180);
        let caret = shell.count_pixels_in(field_id, 4.0, is_accent_caret);
        assert!(
            caret >= 10,
            "{field_id} ({theme:?}): missing accent caret ({caret} px)"
        );
        match theme {
            ThemeMode::Light => {
                assert!(
                    dark_ink > 30 && light_ink > 500,
                    "{field_id} (Light): expected dark text on light surface (dark={dark_ink}, light={light_ink})"
                );
            }
            ThemeMode::Dark => {
                assert!(
                    light_ink > 30 && dark_ink > 500,
                    "{field_id} (Dark): expected light text on dark surface (dark={dark_ink}, light={light_ink})"
                );
            }
        }
    };

    for (theme, append, expected) in [
        (ThemeMode::Light, "", "2026-12"),
        (ThemeMode::Dark, "-0", "2026-12-0"),
        (ThemeMode::Light, "2", "2026-12-02"),
    ] {
        shell.set_theme(theme);
        if !append.is_empty() {
            shell.type_text(append);
        }
        assert_eq!(shell.text(date_field).as_deref(), Some(expected));
        assert_theme_pixels(date_field, theme);
    }

    // 2. Open `Save as New Collection` prompt `TextField`, type a name, switch Light -> Dark ->
    //    Light while keeping the dialog open and focused.
    shell.click("desktop.explorer.filters.save");
    let name_field = "desktop.explorer.save_filters.name";
    shell.type_text("Plan");

    for (theme, append, expected) in [
        (ThemeMode::Light, "", "Plan"),
        (ThemeMode::Dark, "s", "Plans"),
        (ThemeMode::Light, "!", "Plans!"),
    ] {
        shell.set_theme(theme);
        if !append.is_empty() {
            shell.type_text(append);
        }
        assert_eq!(shell.text(name_field).as_deref(), Some(expected));
        assert_theme_pixels(name_field, theme);
    }

    // 3. Open Explorer tag switcher search `TextField` (`header.rs`), type `"architecture"`, and
    //    hot-switch Light -> Dark -> Light without losing text, focus, or theme contrast.
    shell.click("desktop.explorer.save_filters.cancel");
    shell.update(|view, _, cx| {
        view.state
            .navigate_active_pane(DesktopRoute::Tag("rust".into()));
        cx.notify();
    });
    shell.frame();
    shell.click("desktop.explorer.breadcrumb.tag");
    let tag_search = "desktop.explorer.tag_search";
    assert!(shell.contains(tag_search));
    shell.type_text("architecture");
    for (theme, append, expected) in [
        (ThemeMode::Light, "", "architecture"),
        (ThemeMode::Dark, "1", "architecture1"),
        (ThemeMode::Light, "2", "architecture12"),
    ] {
        shell.set_theme(theme);
        if !append.is_empty() {
            shell.type_text(append);
        }
        assert_eq!(shell.text(tag_search).as_deref(), Some(expected));
        assert_theme_pixels(tag_search, theme);
    }
}

#[test]
fn custom_property_filters_offer_real_operators_and_keep_tag_choices() {
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        for (name, kind) in [
            ("Estimate", "number"),
            ("Status", "text"),
            ("Reviewed", "checkbox"),
            ("Due date", "date"),
        ] {
            assert!(
                state
                    .store
                    .create_workspace_custom_property(name, kind)
                    .is_some()
            );
        }
        let shell = Shell::open_at_height(state, 800);
        shell.click("desktop.sidebar.all_docs");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        let menu = |index| format!("desktop.explorer.filters.menu.item.{index}");
        let option = |label| {
            (8..12)
                .map(menu)
                .find(|id| shell.text(id).as_deref() == Some(label))
                .expect("custom property option")
        };
        for name in ["Estimate", "Status", "Reviewed", "Due date"] {
            assert!(!option(name).is_empty());
        }
        if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
            shell
                .update(|_, window, _| window.render_to_image())
                .expect("filter image")
                .save(std::path::Path::new(&dir).join(format!("filters-{name}.png")))
                .expect("save image");
        }
        shell.click(&option("Estimate"));
        assert!(shell.contains("desktop.explorer.filters.filter.0"));
        shell.click("desktop.explorer.filters.filter.method.0");
        assert!(
            (0..8)
                .map(menu)
                .any(|id| shell.text(&id).as_deref() == Some("≥"))
        );
        shell.key("escape");
        shell.click("desktop.explorer.filters.add_filter");
        shell.click(&menu(2));
        shell.click("desktop.explorer.filters.filter.method.1");
        shell.click(&menu(0));
        shell.click("desktop.explorer.filters.filter.value.1");
        assert!(shell.contains(&menu(0)));
        if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
            shell
                .update(|_, window, _| window.render_to_image())
                .expect("tag menu image")
                .save(std::path::Path::new(&dir).join(format!("filter-tags-{name}.png")))
                .expect("save image");
        }
    }
}

#[test]
fn deleting_a_selected_property_does_not_save_its_neighbor() {
    for key in [None, Some("enter"), Some("space")] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let a = state
            .store
            .create_workspace_custom_property("A", "text")
            .expect("A");
        let b = state
            .store
            .create_workspace_custom_property("B", "text")
            .expect("B");
        let shell = Shell::open_at_height(state, 800);
        shell.click("desktop.sidebar.all_docs");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        let option = |label| {
            (8..10)
                .map(|i| format!("desktop.explorer.filters.menu.item.{i}"))
                .find(|id| shell.text(id).as_deref() == Some(label))
                .expect("custom property option")
        };
        assert_eq!(option("A"), "desktop.explorer.filters.menu.item.8");
        let stale = shell.center(&option("A"));
        if key.is_some() {
            for _ in 0..9 {
                shell.key("down");
            }
        }
        shell.app.update(|cx| {
            assert!(
                shell
                    .handle
                    .update(cx, |view, _, _| {
                        view.state
                            .store
                            .edit_workspace_custom_property(&a, None, None, true)
                    })
                    .expect("delete A between frames")
            );
            AnyWindowHandle::from(shell.handle)
                .update(cx, |_, window, cx| {
                    if let Some(key) = key {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    } else {
                        window.dispatch_event(
                            ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                                position: stale,
                                pressed_button: None,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                                button: ui::MouseButton::Left,
                                position: stale,
                                modifiers: Default::default(),
                                click_count: 1,
                                first_mouse: false,
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                                button: ui::MouseButton::Left,
                                position: stale,
                                modifiers: Default::default(),
                                click_count: 1,
                            }),
                            cx,
                        );
                    }
                })
                .expect("choose the rendered A before the next frame");
        });
        shell.update(|_, _, cx| cx.notify());
        shell.frame();
        assert!(!shell.contains("desktop.explorer.filters.filter.0"));
        assert_eq!(option("B"), "desktop.explorer.filters.menu.item.8");
        if let Some(key) = key {
            for _ in 0..9 {
                shell.key("down");
            }
            shell.key(key);
        } else {
            shell.click(&option("B"));
        }
        shell.click("desktop.explorer.filters.save");
        shell.type_text("Saved B");
        shell.click("desktop.explorer.save_filters.confirm");
        shell.update(|view, _, _| {
            let saved = view
                .state
                .store
                .collections
                .iter()
                .find(|c| c.name == "Saved B")
                .expect("saved collection");
            let [affine_client::domain::CollectionRule::Filter(filter)] = saved.rules.as_slice()
            else {
                panic!("expected a single filter");
            };
            assert_eq!(filter.params().kind, "property");
            assert_eq!(filter.params().key, b);
        });
    }
}

#[test]
fn adding_a_custom_property_filter_narrows_the_visible_documents() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let property = state
        .store
        .create_workspace_custom_property("Reviewed by", "text")
        .expect("custom property");
    assert!(
        state
            .store
            .set_custom_property_value("doc-arch", &property, "Lin")
    );
    let shell = Shell::open_at_height(state, 800);
    shell.click("desktop.sidebar.all_docs");
    assert!(shell.contains("desktop.list.doc.doc-arch"));
    assert!(shell.contains("desktop.list.doc.doc-sync"));
    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");
    let option = "desktop.explorer.filters.menu.item.8";
    assert_eq!(shell.text(option).as_deref(), Some("Reviewed by"));
    shell.click(option);
    assert!(shell.contains("desktop.list.doc.doc-arch"));
    assert!(!shell.contains("desktop.list.doc.doc-sync"));
}

#[test]
fn template_property_filter_uses_document_metadata_and_keeps_its_definition_id() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    assert!(state.store.set_doc_is_template("doc-arch", true));
    let settings = Shell::open_at_height(state, 800);
    settings.click("desktop.sidebar.settings");
    settings.click("desktop.settings.properties");
    let before = settings.update(|view, _, _| view.state.store.workspace_custom_properties());
    settings.click("desktop.settings.properties.add");
    settings.click("desktop.settings.properties.create.template");
    let id = settings.update(|view, _, _| {
        let created = view
            .state
            .store
            .workspace_custom_properties()
            .into_iter()
            .find(|row| before.iter().all(|old| old.id != row.id))
            .expect("template definition");
        assert_eq!(created.property_type, "template");
        assert_eq!(created.name.as_deref(), Some("Template"));
        created.id
    });
    settings.click(&format!("desktop.settings.properties.item.{id}.more"));
    settings.click("desktop.settings.properties.menu.name");
    settings.key("ctrl-a");
    settings.type_text("Project template");
    settings.key("enter");
    settings.key("escape");
    settings.key("escape");
    settings.click("desktop.sidebar.all_docs");
    assert!(settings.contains("desktop.list.doc.doc-arch"));
    assert!(settings.contains("desktop.list.doc.doc-sync"));
    settings.click("desktop.explorer.pinned.add");
    settings.click("desktop.explorer.pinned.filter");
    let option = settings.update(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .iter()
            .find_map(|(id, element)| {
                (ui::harness::local_id_of(id).starts_with("desktop.explorer.filters.menu.item.")
                    && element.text.as_deref() == Some("Project template"))
                .then(|| id.clone())
            })
            .expect("new template filter")
    });
    settings.click(&option);
    assert!(settings.contains("desktop.list.doc.doc-arch"));
    assert!(!settings.contains("desktop.list.doc.doc-sync"));
    settings.key("escape");
    settings.click("desktop.explorer.filters.save");
    settings.type_text("Templates");
    settings.click("desktop.explorer.save_filters.confirm");
    settings.update(|view, _, _| {
        let store = &view.state.store;
        let saved = store
            .collections
            .iter()
            .find(|collection| collection.name == "Templates")
            .expect("saved collection");
        let [affine_client::domain::CollectionRule::Filter(filter)] = saved.rules.as_slice() else {
            panic!("expected a single property filter");
        };
        assert_eq!(filter.params().key, id);
        assert_eq!(filter.params().kind, "property");
        assert_eq!(
            store
                .docs_for_collection(&saved.id)
                .iter()
                .map(|doc| doc.id.as_str())
                .collect::<Vec<_>>(),
            ["doc-arch"]
        );
    });
}
