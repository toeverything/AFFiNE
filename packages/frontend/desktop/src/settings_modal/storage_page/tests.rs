#![cfg(not(target_arch = "wasm32"))]

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
    size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;
use y_octo::{Any, DocOptions, Value};

use super::{backup_allowed, blobs::PAGE_SIZE, export::BackupKind};
use crate::{
    DesktopAppState,
    doc_store::{DesktopDocStore, DocHydrationState},
    register_desktop_fonts,
    settings_modal::{file_save::replace_file, pages::Page, tests::Session},
    workbench::{DesktopShellView, LocalDocStore, StoredBlobReader, StoredBlobs, StoredWorkspaces},
};

pub(super) const NOW: i64 = 1_764_400_000_000;
pub(super) const ROWS: &str = "desktop.settings.storage.unused_blobs.row";
const NOTICE: &str = "desktop.settings.storage.unused_blobs.notice";

/// A Yjs V1 update that adds block `block_id` with `prop` set to `value` to a page.
pub(super) fn reference_update(
    client: u64,
    block_id: &str,
    flavour: &str,
    prop: &str,
    value: Any,
) -> Vec<u8> {
    let doc = DocOptions::from_identity(client, String::new()).build();
    let mut blocks = doc.get_or_create_map("blocks").unwrap();
    let mut block = doc.create_map().unwrap();
    block
        .insert("sys:id".into(), Any::String(block_id.into()))
        .unwrap();
    block
        .insert("sys:flavour".into(), Any::String(flavour.into()))
        .unwrap();
    block.insert(prop.into(), value).unwrap();
    blocks.insert(block_id.into(), Value::Map(block)).unwrap();
    doc.encode_update_v1().unwrap()
}

fn keys(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

#[test]
fn backup_requires_confirmed_ownership_for_cloud_workspaces() {
    use crate::WorkspaceKind::{Cloud, Local};
    for (kind, owner, expected) in [
        (Local, None, true),
        (Cloud, Some(true), true),
        (Cloud, Some(false), false),
        (Cloud, None, false),
    ] {
        assert_eq!(backup_allowed(kind, owner), expected);
    }
}

#[test]
fn failed_backup_preserves_the_previous_file_and_removes_the_temp_file() {
    let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
    let dir = std::env::temp_dir().join(format!("affine-backup-test-{nonce:x}"));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("Demo.affine");
    std::fs::write(&path, b"old").unwrap();
    let result = replace_file(&path, |file| {
        file.write_all(b"partial")?;
        Err(std::io::Error::other("Injected write failure"))
    });
    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    replace_file(&path, |file| file.write_all(b"replacement")).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn blob_references_cover_every_root_and_fail_closed() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    let live = store.create_doc("Live", DocMode::Page, None, NOW);
    let trashed = store.create_doc("Trashed", DocMode::Page, None, NOW);
    let nested = Any::Array(vec![Any::String("nested".into())]);
    for (doc, client, block, flavour, prop, value) in [
        (
            &live,
            71,
            "att",
            "affine:attachment",
            "prop:sourceId",
            Any::String("live".into()),
        ),
        (
            &trashed,
            72,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("trash".into()),
        ),
        (
            &live,
            73,
            "card",
            "affine:embed-custom",
            "prop:cover",
            nested,
        ),
    ] {
        let update = reference_update(client, block, flavour, prop, value);
        assert!(store.apply_remote_doc_update(doc, &update), "{block}");
    }
    assert!(store.trash_doc(&trashed, NOW + 1));
    let avatar = DocOptions::from_identity(74, String::new()).build();
    avatar
        .get_or_create_map("meta")
        .unwrap()
        .insert("avatar".into(), Any::String("avatar".into()))
        .unwrap();
    avatar
        .get_or_create_map("meta")
        .unwrap()
        .insert("cover".into(), Any::String("meta-cover".into()))
        .unwrap();
    store
        .directory
        .db_mut()
        .apply_remote_root_update(&avatar.encode_update_v1().unwrap())
        .unwrap();

    let table = DocOptions::from_identity(76, String::new()).build();
    let mut row = table.get_or_create_map("row-1").unwrap();
    row.insert("cover".into(), Any::String("in-table".into()))
        .unwrap();
    let candidates = keys(&[
        "live",
        "trash",
        "nested",
        "avatar",
        "meta-cover",
        "in-table",
        "in-sequence",
        "in-text",
        "orphan",
    ]);
    let mut sources = store.blob_reference_sources().unwrap();
    sources.push(("db$custom".into(), table.encode_update_v1().unwrap()));
    let sequence = DocOptions::from_identity(78, String::new()).build();
    sequence
        .get_or_create_array("list")
        .unwrap()
        .push(Any::String("in-sequence".into()))
        .unwrap();
    sequence
        .get_or_create_text("text")
        .unwrap()
        .insert(0, "in-text")
        .unwrap();
    // A root that keeps a sequence, not keyed values, counts with each string in it.
    sources.push(("sequence".into(), sequence.encode_update_v1().unwrap()));
    assert_eq!(
        DesktopDocStore::referenced_blob_keys(&sources, &candidates).unwrap(),
        keys(&[
            "live",
            "trash",
            "nested",
            "avatar",
            "meta-cover",
            "in-table",
            "in-sequence",
            "in-text"
        ]),
    );

    // A page without stored state fails the check.
    store.docs.get_mut(&trashed).unwrap().hydration = DocHydrationState::DocumentLoading;
    let error = store.blob_reference_sources().unwrap_err();
    assert_eq!(
        error.downcast_ref::<crate::doc_store::BlobCheckBlocked>(),
        Some(&crate::doc_store::BlobCheckBlocked::Missing(1))
    );

    let partial = {
        let doc = DocOptions::from_identity(75, String::new()).build();
        let mut blocks = doc.get_or_create_map("blocks").unwrap();
        blocks
            .insert("x".into(), Any::String("orphan".into()))
            .unwrap();
        let before = doc.get_state_vector();
        blocks
            .insert("x".into(), Any::String("orphan".into()))
            .unwrap();
        doc.encode_state_as_update_v1(&before).unwrap()
    };
    let deep = {
        let doc = DocOptions::from_identity(77, String::new()).build();
        let value = (0..80).fold(Any::String("orphan".into()), |inner, _| {
            Any::Array(vec![inner])
        });
        let mut blocks = doc.get_or_create_map("blocks").unwrap();
        blocks.insert("deep".into(), value).unwrap();
        doc.encode_update_v1().unwrap()
    };
    for (doc_id, bytes) in [
        ("garbage", vec![1, 2, 3]),
        ("partial", partial),
        ("deep", deep),
    ] {
        let sources = [(doc_id.to_owned(), bytes)];
        assert!(
            DesktopDocStore::referenced_blob_keys(&sources, &candidates).is_err(),
            "{doc_id} must fail the check"
        );
    }
}

#[test]
fn full_and_quick_backups_reopen_every_document_and_differ_only_in_blobs() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    let extra = BTreeMap::from([("blob-a".to_owned(), vec![7; 64 * 1024])]);
    let full = store
        .export_workspace_backup_with_blobs(&extra, NOW)
        .unwrap();
    let quick = store.export_quick_workspace_backup(NOW).unwrap();
    assert_eq!(full.filename, quick.filename);
    assert!(quick.bytes.len() < full.bytes.len());
    let titles: BTreeMap<String, String> = store
        .docs
        .iter()
        .map(|(id, entry)| (id.clone(), entry.meta.title.clone()))
        .collect();
    for (backup, blobs) in [(full, vec!["blob-a"]), (quick, vec![])] {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let path = std::env::temp_dir().join(format!("affine-storage-backup-{nonce:x}.affine"));
        std::fs::write(&path, &backup.bytes).unwrap();
        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&path).unwrap();
        let backing = reopened.sqlite_backing.clone().unwrap();
        let stored: Vec<String> = backing
            .load_all_blobs()
            .unwrap()
            .into_iter()
            .map(|(key, _, _)| key)
            .collect();
        assert_eq!(stored, blobs);
        let ids: Vec<String> = reopened.docs.keys().cloned().collect();
        assert_eq!(ids, titles.keys().cloned().collect::<Vec<_>>());
        for id in ids {
            assert_eq!(reopened.ensure_doc_hydrated(&id), Ok(true), "{id}");
            assert_eq!(reopened.docs[&id].meta.title, titles[&id], "{id}");
        }
        drop(reopened);
        for suffix in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let _ = std::fs::remove_file(std::path::Path::new(&name));
        }
    }
}

#[derive(Default)]
struct BlobStore {
    blobs: RefCell<BTreeMap<String, StoredBlobs>>,
    deleted: RefCell<Vec<String>>,
    /// Calls that read blob bytes.
    byte_reads: std::cell::Cell<usize>,
    /// Blobs that a [`LocalDocStore::blob_reader`] gave.
    reader_blobs: Arc<std::sync::atomic::AtomicUsize>,
}

impl LocalDocStore for BlobStore {
    fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
    fn delete_doc(&self, _: &str, _: &str) {}
    fn set_route(&self, _: &str, _: Option<&str>) {}
    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        self.byte_reads.set(self.byte_reads.get() + 1);
        self.blobs
            .borrow()
            .get(workspace_id)
            .cloned()
            .unwrap_or_default()
    }
    fn blob_reader(&self, workspace_id: &str) -> Option<StoredBlobReader> {
        let blobs = self.blobs.borrow().get(workspace_id)?.clone();
        let given = self.reader_blobs.clone();
        Some(Box::new(move |give| {
            blobs.into_iter().try_for_each(|(id, bytes)| {
                given.fetch_add(1, Ordering::SeqCst);
                give(id, bytes.to_vec())
            })
        }))
    }
    fn list_blob_metadata(&self, workspace_id: &str) -> anyhow::Result<Vec<(String, u64)>> {
        let blobs = self.blobs.borrow();
        let blobs = blobs.get(workspace_id).into_iter().flatten();
        Ok(blobs
            .map(|(id, bytes)| (id.clone(), bytes.len() as u64))
            .collect())
    }
    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> anyhow::Result<()> {
        if let Some(blobs) = self.blobs.borrow_mut().get_mut(workspace_id) {
            blobs.remove(blob_id);
        }
        self.deleted.borrow_mut().push(blob_id.to_owned());
        Ok(())
    }
}

pub(super) fn open_session(state: DesktopAppState) -> Session {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("desktop fonts");
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
        )
        .expect("desktop window")
    });
    let window = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    window.request_frame();
    Session {
        platform,
        app,
        window,
        handle,
    }
}

pub(super) fn scroll_to_end(session: &Session) {
    let position = session.bounds("desktop.settings.scroll").center();
    session
        .window
        .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
    session.window.request_frame();
    session.run_until_parked();
}

pub(super) fn listed_rows(session: &Session) -> Vec<String> {
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        (0..PAGE_SIZE)
            .filter_map(|index| elements.get(format!("{ROWS}.{index}").as_str()))
            .filter_map(|row| row.text.clone())
            .map(|text| text.lines().next().unwrap_or_default().to_owned())
            .collect()
    })
}

/// The blob count and size that the Storage use section shows.
fn usage(session: &Session) -> Option<String> {
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        elements
            .get("desktop.settings.storage.blobs")
            .and_then(|usage| usage.text.clone())
    })
}

pub(super) fn has_element(session: &Session, id: &str) -> bool {
    session.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
}

pub(super) fn notice(session: &Session) -> Option<String> {
    session.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get(NOTICE)
            .and_then(|notice| notice.text.clone())
    })
}

/// A local workspace with three stored blobs, one of them used by a trashed page, and the
/// Storage settings page open.
fn local_storage_session(theme: ThemeMode) -> (Session, Rc<BlobStore>, String, String) {
    local_storage_session_with_files(theme, &["orphan-a", "orphan-b", "trash"])
}

fn local_storage_session_with_files(
    theme: ThemeMode,
    files: &[&str],
) -> (Session, Rc<BlobStore>, String, String) {
    let (mut state, sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), theme, "2026-12-02", NOW).unwrap();
    state.open_settings();
    let workspace_id = state.store.active_workspace().id.clone();
    let store = Rc::new(BlobStore::default());
    store.blobs.borrow_mut().insert(
        workspace_id.clone(),
        files
            .iter()
            .map(|&key| (key.to_owned(), Arc::new(b"\x89PNG".to_vec())))
            .collect(),
    );
    let session = open_session(state);
    let live = session.shell(|view, _, cx| {
        view.bind_local_workspaces(sessions, store.clone(), NOW, cx);
        // The bind reads the stored media once to give it to the editors.
        store.byte_reads.set(0);
        let store = &mut view.state_mut().store;
        let live = store.create_doc("Live", DocMode::Page, None, NOW);
        let trashed = store.create_doc("Trashed", DocMode::Page, None, NOW);
        let update = reference_update(
            81,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("trash".into()),
        );
        assert!(store.apply_remote_doc_update(&trashed, &update));
        assert!(store.trash_doc(&trashed, NOW + 1));
        live
    });
    session.run_until_parked();
    session.click(Page::Storage.id());
    session.run_until_parked();
    (session, store, workspace_id, live)
}

#[test]
fn an_export_reads_the_local_files_only_in_its_background_step() {
    let files = ["stored-a", "stored-b", "stored-c"];
    for (kind, expected) in [(BackupKind::Full, &files[..]), (BackupKind::Quick, &[])] {
        let (session, store, _, _) = local_storage_session_with_files(ThemeMode::Light, &files);
        let export = session.shell(|view, _, cx| view.export_active_workspace(kind, cx).unwrap());
        assert_eq!(store.byte_reads.get(), 0, "{kind:?}");
        assert_eq!(store.reader_blobs.load(Ordering::SeqCst), 0, "{kind:?}");
        let backup = std::thread::spawn(move || export().unwrap())
            .join()
            .unwrap();
        assert_eq!(store.byte_reads.get(), 0, "{kind:?}");
        assert_eq!(
            store.reader_blobs.load(Ordering::SeqCst),
            expected.len(),
            "{kind:?}"
        );
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let path = std::env::temp_dir().join(format!("affine-files-{nonce:x}.affine"));
        std::fs::write(&path, &backup.bytes).unwrap();
        let (reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&path).unwrap();
        let blobs = reopened
            .sqlite_backing
            .as_ref()
            .unwrap()
            .load_all_blobs()
            .unwrap();
        let keys: Vec<_> = blobs.iter().map(|(key, _, _)| key.as_str()).collect();
        assert_eq!(keys, expected, "{kind:?}");
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn storage_grid_and_delete_confirmation_follow_settings_focus() {
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (session, store, _, _) =
            local_storage_session_with_files(theme, &["orphan-a", "orphan-b", "orphan-c", "trash"]);
        scroll_to_end(&session);
        let left = session.bounds(&format!("{ROWS}.0"));
        let middle = session.bounds(&format!("{ROWS}.1"));
        assert_eq!(left.top(), middle.top());
        assert!(middle.left() >= left.right());
        let right = session.bounds(&format!("{ROWS}.2"));
        assert!((left.size.width - middle.size.width).abs() <= px(1.0));
        assert!((middle.size.width - right.size.width).abs() <= px(1.0));
        assert_eq!(middle.top(), right.top());
        assert!(right.left() >= middle.right());
        if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
            session.capture(&std::path::Path::new(&dir).join(format!("storage-{name}.png")));
        }
        session.click(&format!("{ROWS}.0"));
        session.click("desktop.settings.storage.unused_blobs.delete");
        session.run_until_parked();
        assert!(session.press_key("tab"));
        assert!(session.press_key("escape"));
        session.run_until_parked();
        session.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.storage.unused_blobs.confirm")
            );
        });
        assert!(store.deleted.borrow().is_empty());
    }
}

#[test]
fn local_unused_blob_list_reads_no_bytes_and_delete_keeps_a_blob_taken_up_meanwhile() {
    let (session, store, workspace_id, live) = local_storage_session(ThemeMode::Light);
    scroll_to_end(&session);
    assert_eq!(listed_rows(&session), ["orphan-a", "orphan-b"]);
    // Listing the blobs read no blob bytes.
    assert_eq!(store.byte_reads.get(), 0);
    assert_eq!(usage(&session).as_deref(), Some("3 blobs, 12 B"));

    session.click(&format!("{ROWS}.0"));
    session.click(&format!("{ROWS}.1"));
    session.run_until_parked();
    // Another view refers to `orphan-a` while the confirmation is open.
    session.click("desktop.settings.storage.unused_blobs.delete");
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        let t = |id: &str| elements.get(id).and_then(|n| n.text.as_deref());
        let base = "desktop.settings.storage.unused_blobs.confirm";
        assert_eq!(t(&format!("{base}.title")), Some("Delete blob files"));
        let expected = "Are you sure you want to delete these blob files? This action cannot be undone. Make sure you no longer need them before proceeding.";
        assert_eq!(t(&format!("{base}.description")), Some(expected));
    });
    session.shell(|view, _, _| {
        let update = reference_update(
            82,
            "late",
            "affine:attachment",
            "prop:sourceId",
            Any::String("orphan-a".into()),
        );
        assert!(
            view.state_mut()
                .store
                .apply_remote_doc_update(&live, &update)
        );
    });
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();

    assert_eq!(*store.deleted.borrow(), ["orphan-b"]);
    assert_eq!(usage(&session).as_deref(), Some("2 blobs, 8 B"));
    assert!(store.blobs.borrow()[&workspace_id].contains_key("orphan-a"));
    assert!(store.blobs.borrow()[&workspace_id].contains_key("trash"));
    assert_eq!(
        notice(&session).as_deref(),
        Some("Deleted 1 blob. 1 blob is in use again and stays.")
    );
    assert!(listed_rows(&session).is_empty());
}

#[test]
fn a_delete_that_ends_after_the_list_of_its_workspace_was_read_again_leaves_the_new_list_alone() {
    let (session, store, workspace_id, _) = local_storage_session(ThemeMode::Light);
    scroll_to_end(&session);
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    // Before the delete runs, the page shows another workspace and then this one again, so it
    // reads the list of this workspace again.
    let (first, second) = session.shell(|view, window, _| {
        let first = view.state().store.active_workspace_idx;
        let second = view
            .state_mut()
            .store
            .append_local_workspace("Second".into());
        view.state_mut().switch_workspace(second);
        window.refresh();
        (first, second)
    });
    session.window.request_frame();
    assert_ne!(first, second);
    session.shell(|view, window, _| {
        view.state_mut().switch_workspace(first);
        window.refresh();
    });
    session.window.request_frame();
    session.run_until_parked();
    scroll_to_end(&session);
    // The delete ran, and its answer changed neither the new list nor the notice.
    assert_eq!(*store.deleted.borrow(), ["orphan-a"]);
    assert!(!store.blobs.borrow()[&workspace_id].contains_key("orphan-a"));
    assert_eq!(notice(&session), None);
    assert_eq!(listed_rows(&session), ["orphan-b"]);
}

#[test]
fn local_storage_unused_blobs_header_is_not_duplicated() {
    let locale = Locale::En;
    assert_eq!(
        super::blob_list::unused_blobs_section_title(locale, false),
        None
    );
    assert_eq!(
        super::blob_list::unused_blobs_section_title(locale, true),
        Some(Key::SettingsStorageUnusedBlobs.t(locale))
    );
}

#[test]
fn storage_count_copy_respects_cldr_plurals_and_independent_deleted_kept_counts() {
    // English: 1 uses singular, 0 and 2 use plural.
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::En, 0),
        "0 documents"
    );
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::En, 1),
        "1 document"
    );
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::En, 2),
        "2 documents"
    );

    assert_eq!(
        affine_i18n::settings_storage_blob_usage(Locale::En, 0, &"0 B"),
        "0 blobs, 0 B"
    );
    assert_eq!(
        affine_i18n::settings_storage_blob_usage(Locale::En, 1, &"4 B"),
        "1 blob, 4 B"
    );
    assert_eq!(
        affine_i18n::settings_storage_blob_usage(Locale::En, 2, &"8 B"),
        "2 blobs, 8 B"
    );

    assert_eq!(
        affine_i18n::settings_storage_deleted(Locale::En, 0),
        "Deleted 0 blobs."
    );
    assert_eq!(
        affine_i18n::settings_storage_deleted(Locale::En, 1),
        "Deleted 1 blob."
    );
    assert_eq!(
        affine_i18n::settings_storage_deleted(Locale::En, 2),
        "Deleted 2 blobs."
    );

    assert_eq!(
        affine_i18n::settings_storage_delete_failed(Locale::En, 1, &"disk full"),
        "Could not delete 1 blob. disk full"
    );
    assert_eq!(
        affine_i18n::settings_storage_delete_failed(Locale::En, 2, &"disk full"),
        "Could not delete 2 blobs. disk full"
    );

    assert_eq!(
        affine_i18n::settings_storage_docs_loading(Locale::En, 1),
        "1 document is still loading. Wait until it loads, and then try again."
    );
    assert_eq!(
        affine_i18n::settings_storage_docs_loading(Locale::En, 2),
        "2 documents are still loading. Wait until they load, and then try again."
    );

    assert_eq!(
        affine_i18n::settings_storage_docs_missing(Locale::En, 1),
        "1 document has not finished loading. Open it, and then try again."
    );
    assert_eq!(
        affine_i18n::settings_storage_docs_missing(Locale::En, 2),
        "2 documents have not finished loading. Open them, and then try again."
    );

    // Independent (deleted, kept) plural combinations.
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::En, 0, 1),
        "Deleted 0 blobs. 1 blob is in use again and stays."
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::En, 1, 1),
        "Deleted 1 blob. 1 blob is in use again and stays."
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::En, 1, 2),
        "Deleted 1 blob. 2 blobs are in use again and stay."
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::En, 2, 1),
        "Deleted 2 blobs. 1 blob is in use again and stays."
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::En, 2, 2),
        "Deleted 2 blobs. 2 blobs are in use again and stay."
    );

    // French CLDR: 0 and 1 both use singular, 2 uses plural.
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::Fr, 0),
        "0 document"
    );
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::Fr, 1),
        "1 document"
    );
    assert_eq!(
        affine_i18n::settings_storage_documents(Locale::Fr, 2),
        "2 documents"
    );
    assert_eq!(
        affine_i18n::settings_storage_blob_usage(Locale::Fr, 0, &"0 o"),
        "0 blob, 0 o"
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::Fr, 1, 2),
        "1 blob supprimé. 2 blobs sont de nouveau utilisés et sont conservés."
    );

    // German singular/plural and CJK no-space sentence join.
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::De, 1, 2),
        "1 Blob gelöscht. 2 Blobs werden wieder verwendet und bleiben erhalten."
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::Ja, 1, 2),
        "1 個の Blob を削除しました。2 個の Blob は再び使用されているため残しました。"
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::ZhHans, 1, 2),
        "已删除 1 个 blob。2 个 blob 重新被使用，已保留。"
    );
    assert_eq!(
        super::blobs::format_deleted_kept(Locale::ZhTw, 1, 2),
        "已刪除 1 個 blob。2 個 blob 重新被使用，已保留。"
    );

    // Community locales with existing translations stay monolingual (no English fallback mix).
    for locale in [Locale::Es, Locale::EsAr, Locale::EsCl] {
        let msg = super::blobs::format_deleted_kept(locale, 0, 1);
        assert_eq!(
            msg, "Se eliminaron 0 blobs. 1 blobs vuelven a estar en uso y se conservan.",
            "{locale:?}"
        );
        assert!(!msg.contains("in use again"), "{locale:?}: {msg}");
    }
    let ko_msg = super::blobs::format_deleted_kept(Locale::Ko, 0, 1);
    assert_eq!(
        ko_msg,
        "블롭 0개를 삭제했습니다. 블롭 1개는 다시 사용 중이어서 남겨 두었습니다."
    );
    assert!(!ko_msg.contains("in use again"), "{ko_msg}");
    let pt_msg = super::blobs::format_deleted_kept(Locale::PtBr, 0, 1);
    assert_eq!(
        pt_msg,
        "0 blobs excluídos. 1 blobs voltaram a ser usados e foram mantidos."
    );
    assert!(!pt_msg.contains("in use again"), "{pt_msg}");
}

/// Writes the Storage page in both themes to the directory of `STORAGE_GALLERY_DIR`:
/// `cargo test -p affine-desktop --lib storage_page_gallery -- --ignored`.
#[test]
#[ignore = "writes evidence images"]
fn storage_page_gallery() {
    let out = std::path::PathBuf::from(std::env::var("STORAGE_GALLERY_DIR").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (session, _, _, _) = local_storage_session(theme);
        let capture = |file: &str| {
            session.shell(|_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(out.join(format!("storage-{file}-{name}.png")))
                    .unwrap();
            });
        };
        capture("export");
        scroll_to_end(&session);
        session.click(&format!("{ROWS}.0"));
        session.click("desktop.settings.storage.unused_blobs.delete");
        scroll_to_end(&session);
        capture("unused");
    }
}
