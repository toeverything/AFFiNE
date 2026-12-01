//! Desktop settings interactions through the shipping shell.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use affine_desktop::{DesktopAppState, DesktopShellView, WorkspaceKind, register_desktop_fonts};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, PlatformWindow, WindowBounds, WindowHandle, WindowOptions, point,
    px, size,
};
use ui_tokens::ThemeMode;

const ACCOUNT: &str = "desktop.settings.account";
const PREFERENCE: &str = "desktop.settings.preference";
const NAME: &str = "desktop.settings.preference.workspace_name";
const SAVE: &str = "desktop.settings.preference.save_name";
const FEEDBACK: &str = "desktop.settings.preference.name_feedback";
const AVATAR: &str = "desktop.settings.preference.avatar";
const REMOVE_AVATAR: &str = "desktop.settings.preference.avatar.remove";
const STORAGE: &str = "desktop.settings.storage";
const ENABLE_CLOUD: &str = "desktop.settings.storage.enable_cloud";
const SIGN_IN: &str = "desktop.shell.cloud_email";

struct Settings {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Settings {
    fn new(kind: WorkspaceKind) -> Self {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.store.workspaces[state.store.active_workspace_idx].kind = kind;
        Self::open(state)
    }

    fn open(mut state: DesktopAppState) -> Self {
        state.navigate_active_pane(affine_desktop::DesktopRoute::Trash);
        state.open_settings();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|app| {
            register_desktop_fonts(app).unwrap();
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();
        let settings = Self {
            platform,
            app,
            handle,
            window,
        };
        settings.frame();
        settings
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn has(&self, id: &str) -> bool {
        self.app.update(|app| {
            self.handle
                .update(app, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
                .unwrap()
        })
    }

    fn focused(&self, id: &str) -> bool {
        self.app.update(|app| {
            self.handle
                .update(app, |_, window, _| {
                    window.frame_snapshot().elements[id].focused
                })
                .unwrap()
        })
    }

    fn text(&self, id: &str) -> String {
        self.app.update(|app| {
            self.handle
                .update(app, |_, window, _| {
                    window.frame_snapshot().elements[id]
                        .text
                        .clone()
                        .unwrap_or_default()
                        .to_string()
                })
                .unwrap()
        })
    }

    fn click(&self, id: &str) {
        let bounds = self.app.update(|app| {
            self.handle
                .update(app, |_, window, _| {
                    window.frame_snapshot().elements[id].bounds
                })
                .unwrap()
        });
        self.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|app| {
            AnyWindowHandle::from(self.handle)
                .update(app, |_, window, app| {
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), app);
                })
                .unwrap();
        });
        self.frame();
    }

    fn rename_draft(&self, name: &str) {
        self.click(NAME);
        self.key("ctrl-a");
        let mut window = self.window.clone();
        let mut input = window.take_input_handler().expect("workspace name input");
        input.replace_text_in_range(None, name);
        window.set_input_handler(input);
        self.frame();
    }

    fn mark_rename_draft(&self, name: &str) {
        let mut window = self.window.clone();
        let mut input = window.take_input_handler().expect("workspace name input");
        input.replace_and_mark_text_in_range(None, name, None);
        window.set_input_handler(input);
        self.frame();
    }

    fn workspace_name(&self) -> String {
        self.app.update(|app| {
            self.handle
                .update(app, |shell, _, _| {
                    shell.state.store.active_workspace().name.clone()
                })
                .unwrap()
        })
    }
}

#[test]
fn signed_out_account_card_and_storage_open_sign_in() {
    for entry in [ACCOUNT, ENABLE_CLOUD] {
        let settings = Settings::new(WorkspaceKind::Local);
        if entry == ENABLE_CLOUD {
            settings.click(STORAGE);
        } else {
            assert_eq!(
                settings.text(ACCOUNT),
                "Sign in / Sign up\nSync with AFFiNE Cloud"
            );
        }
        settings.click(entry);
        assert!(settings.has(SIGN_IN));
        assert!(!settings.has("desktop.settings.account.title"));
    }
}

#[test]
fn workspace_name_save_enter_escape_and_avatar_picker() {
    use affine_desktop::LOCAL_REGISTRY_WORKSPACE_ID;
    use affine_store::workspace_db::{LOCAL_USER_ID, WorkspaceDb};
    use y_octo::{
        Any, DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionValue, TypeTarget,
        YTypeKind,
    };

    let workspace = "local-settings-profile";
    let mut db = WorkspaceDb::new(workspace, LOCAL_USER_ID, 1);
    db.initialize_meta().unwrap();
    let mut root = DocSession::<()>::with_config(
        DocOptions::from_identity(2, workspace.to_owned()),
        SessionConfig::default(),
    );
    root.apply_update_v1(&db.root().encode_update_v1().unwrap())
        .unwrap();
    let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).unwrap());
    root.begin_tx(SessionTxOrigin::Untracked).unwrap();
    let key = affine_store::blob::compute_blob_key(b"synthetic photo");
    root.map_set(&meta, "avatar".into(), SessionValue::Any(Any::String(key)))
        .unwrap();
    root.commit_tx().unwrap();
    let registry = serde_json::to_vec(&serde_json::json!([
        { "id": workspace, "name": "Studio fixture", "cloud": false }
    ]))
    .unwrap();
    let stored = BTreeMap::from([
        (
            workspace.into(),
            BTreeMap::from([(workspace.into(), vec![root.encode_update_v1().unwrap()])]),
        ),
        (
            LOCAL_REGISTRY_WORKSPACE_ID.into(),
            BTreeMap::from([("workspaces".into(), vec![registry])]),
        ),
    ]);
    let (state, _) =
        DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-02", 0).unwrap();
    let settings = Settings::open(state);
    settings.click(PREFERENCE);
    settings.rename_draft("Research");
    assert!(settings.has(SAVE));
    settings.click(SAVE);
    assert_eq!(settings.workspace_name(), "Research");
    assert_eq!(settings.text(FEEDBACK), "Saved");

    settings.rename_draft("Scratch");
    settings.key("escape");
    assert_eq!(settings.workspace_name(), "Research");
    assert!(!settings.has(SAVE));

    settings.click(NAME);
    settings.mark_rename_draft("候補");
    settings.key("enter");
    assert_eq!(settings.workspace_name(), "Research");
    settings.key("escape");
    assert!(!settings.has(SAVE));

    settings.rename_draft("Studio");
    settings.key("enter");
    assert_eq!(settings.workspace_name(), "Studio");
    assert_eq!(settings.text(FEEDBACK), "Saved");
    assert_eq!(
        settings.text("desktop.settings.navigation.workspace"),
        "Workspace"
    );

    assert!(settings.has(REMOVE_AVATAR));
    settings.click(AVATAR);
    assert!(
        settings.has(REMOVE_AVATAR),
        "canceling the file picker keeps the photo"
    );
    assert!(settings.focused(AVATAR));
    settings.key("tab");
    assert!(settings.focused(REMOVE_AVATAR));
    settings.key("enter");
    assert!(!settings.has(REMOVE_AVATAR));
    settings.click(AVATAR);
    assert!(settings.focused(AVATAR));
    settings.key("tab");
    assert!(settings.focused(NAME));
    assert!(settings.has("desktop.settings.preference.title"));
}

#[test]
fn cloud_profile_requires_workspace_owner_permission() {
    let settings = Settings::new(WorkspaceKind::Cloud);
    settings.click(PREFERENCE);
    assert!(settings.has(NAME));
    assert!(!settings.has(AVATAR));
    assert!(!settings.has(SAVE));
    settings.click(STORAGE);
    assert!(!settings.has("desktop.settings.storage.export"));
    assert!(
        !settings
            .text("desktop.settings.storage.description")
            .contains("export")
    );
}

#[test]
fn workspace_name_limits_replacement_paste_and_ime_to_64_utf16_units() {
    for (ch, units) in [("文", 64), ("🐈", 32)] {
        for extra in [0, 1] {
            let name = ch.repeat(units + extra);
            let expected = ch.repeat(units);
            let settings = Settings::new(WorkspaceKind::Local);
            settings.click(PREFERENCE);
            settings.rename_draft(&name);
            settings.key("enter");
            assert_eq!(settings.workspace_name(), expected);

            settings.rename_draft("Backup");
            settings.key("enter");
            settings.click(NAME);
            settings.key("ctrl-a");
            settings.app.update(|app| {
                app.write_to_clipboard(ui::ClipboardItem::new_string(name.clone()));
            });
            settings.key("ctrl-v");
            settings.key("enter");
            assert_eq!(settings.workspace_name(), expected);

            settings.rename_draft("Backup");
            settings.key("enter");
            settings.click(NAME);
            settings.key("ctrl-a");
            settings.mark_rename_draft(&name);
            let mut window = settings.window.clone();
            let mut input = window.take_input_handler().expect("workspace name input");
            input.unmark_text();
            window.set_input_handler(input);
            settings.frame();
            settings.key("enter");
            assert_eq!(settings.workspace_name(), expected);
        }
    }
}

#[test]
fn native_storage_counts_loaded_blobs_without_copying_their_payload() {
    use affine_desktop::workbench::LocalDocStore;

    struct BlobStore(Arc<Vec<u8>>);

    impl LocalDocStore for BlobStore {
        fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
        fn delete_doc(&self, _: &str, _: &str) {}
        fn set_route(&self, _: &str, _: Option<&str>) {}

        fn load_blobs(&self, _: &str) -> BTreeMap<String, Arc<Vec<u8>>> {
            BTreeMap::from([("fixture".into(), self.0.clone())])
        }
    }

    for size_mib in [8, 32] {
        let (state, sessions) =
            DesktopAppState::open_local(&BTreeMap::new(), ThemeMode::Light, "2026-12-02", 0)
                .unwrap();
        let settings = Settings::open(state);
        let blobs = Rc::new(BlobStore(Arc::new(vec![0x5a; size_mib * 1024 * 1024])));
        settings.app.update(|app| {
            settings
                .handle
                .update(app, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, blobs, 0, cx);
                })
                .unwrap();
        });
        settings.frame();

        let ((), stats) = crate::alloc::measure(|| settings.click(STORAGE));
        let largest = stats.max_bytes;
        assert!(
            largest < 1024 * 1024,
            "{size_mib} MiB fixture: allocated {largest} bytes"
        );
        assert_eq!(
            settings.text("desktop.settings.storage.blobs"),
            format!("1 blobs, {size_mib}.0 MB"),
        );
    }
}

#[test]
fn native_backup_usage_keeps_the_sqlite_blob_count_and_size_across_frames() {
    use affine_desktop::{DesktopDocStore, sqlite_loader::open_sqlite_workspace};
    use std::{collections::BTreeMap, fs};

    const BLOBS: &str = "desktop.settings.storage.blobs";
    let mut source = DesktopDocStore::seed_showcase("2026-12-02");
    let bytes = vec![0x5a; 2048];
    let key = affine_store::blob::compute_blob_key(&bytes);
    let backup = source
        .export_workspace_backup_with_blobs(&BTreeMap::from([(key, bytes)]), 0)
        .unwrap();
    let id = blocksuite_playground_doc::try_random_client_id().unwrap();
    let path = std::env::temp_dir().join(format!("settings-parity-{id:x}.affine"));
    fs::write(&path, backup.bytes).unwrap();

    let (store, _) = open_sqlite_workspace(&path).unwrap();
    let docs = store.docs.len();
    let settings = Settings::open(DesktopAppState::from_doc_store_in_memory(
        store,
        ThemeMode::Light,
        "2026-12-02",
    ));
    settings.click(STORAGE);
    // The click renders the loading state and drains the scheduler. Render the result.
    settings.frame();
    assert_eq!(
        settings.text("desktop.settings.storage.documents"),
        format!("{docs} documents")
    );
    assert_eq!(settings.text(BLOBS), "1 blobs, 2.0 KB");

    fs::remove_file(path).unwrap();
    settings.frame();
    settings.frame();
    assert_eq!(settings.text(BLOBS), "1 blobs, 2.0 KB");
}
