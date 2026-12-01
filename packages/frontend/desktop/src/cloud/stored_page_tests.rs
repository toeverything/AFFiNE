//! Pages of a bound cloud replica that the shell opens from the workspace database.
#![cfg(not(target_family = "wasm"))]

use std::{
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, Weak, mpsc},
    time::Duration,
};

use affine_client::{
    AccountAccess, DEFAULT_MAX_OPEN_DOCS, HostKind, LiveDocReader, SqliteWorkspaceStore,
    WorkspaceSession, doc_sync::SyncWake,
};
use affine_store::{
    AccountScope, CanonicalOrigin,
    sqlite::SetBlob,
    workspace_db::{
        PendingDocUpdate,
        root_doc::{PageIdSource, WorkspaceRootDoc},
    },
};
use blocksuite_playground_doc::{
    client_id_from_seed,
    read::{BlockContent, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::PlaygroundView;
use ui::{ApplicationHandle, Entity, HeadlessPlatform, HeadlessWindow, WindowHandle};
use ui_tokens::ThemeMode;

use crate::{
    DesktopAppState, DesktopShellView, WorkspaceKind,
    cloud::{
        CloudBinding,
        account_ops::tests::{Fake, Ports},
    },
    doc_store::{PendingUpdates, SessionWriter, WorkspaceBackup},
    editor_host::tests::open_test_shell,
};

const WS: &str = "ws-stored-pages";
const URL: &str = "https://app.affine.pro";
const NOW: i64 = 5_000;

fn page_id(index: usize) -> String {
    format!("page-{index}")
}

/// Content of a page with one paragraph.
fn page_update(id: &str, text: &str) -> Vec<u8> {
    let mut page = PageDocSession::new(id, client_id_from_seed(7)).unwrap();
    for (block, spec, parent) in [
        ("root", BlockSpec::Page { title: id.into() }, None),
        ("note", BlockSpec::Note { xywh: None }, Some("root")),
        (
            "p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some("note"),
        ),
    ] {
        page.add_block(block, spec, parent, None, 1).unwrap();
    }
    page.encode_update_v1().unwrap()
}

fn paragraph(snapshot: &PageSnapshot) -> Option<String> {
    match &snapshot.block("p")?.content {
        BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
        _ => None,
    }
}

/// A stored replica session that one or more shells show.
struct Replica {
    dir: PathBuf,
    session: Arc<Mutex<WorkspaceSession>>,
    editor_updates: PendingUpdates,
    reader: LiveDocReader,
    store: SqliteWorkspaceStore,
    runtime: tokio::runtime::Runtime,
}

/// A shell whose active workspace is bound to `replica`.
struct Shell {
    replica: Rc<Replica>,
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl std::ops::Deref for Shell {
    type Target = Replica;

    fn deref(&self) -> &Replica {
        &self.replica
    }
}

impl Shell {
    /// Store the root with every page of `pages` and the content of those that have one.
    fn open(name: &str, pages: &[(String, Option<Vec<u8>>)]) -> Self {
        Self::open_with(name, pages, |store, runtime| {
            LiveDocReader::new(store.storage().path(), 2_000, runtime)
        })
    }

    fn open_with(
        name: &str,
        pages: &[(String, Option<Vec<u8>>)],
        make_reader: fn(&SqliteWorkspaceStore, tokio::runtime::Handle) -> LiveDocReader,
    ) -> Self {
        let dir = std::env::temp_dir().join(format!("desktop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let mut root = WorkspaceRootDoc::new(WS, 5);
        root.initialize_meta().unwrap();
        for (id, _) in pages {
            root.create_page(PageIdSource::Explicit(id), id, 1_000)
                .unwrap();
        }
        let mut updates = vec![PendingDocUpdate {
            doc_id: WS.to_owned(),
            update: root.encode_update_v1().unwrap(),
        }];
        updates.extend(pages.iter().filter_map(|(id, update)| {
            Some(PendingDocUpdate {
                doc_id: id.clone(),
                update: update.clone()?,
            })
        }));
        // No server confirms the stored pages, so the session loads without an account scope.
        let (store, mut session) = runtime.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", WS)
                .await
                .unwrap();
            store
                .storage()
                .push_updates_batch(&updates, None, 1_000)
                .await
                .unwrap();
            let session = store
                .load_workspace_session("lin", 21, HostKind::Native, "", URL, NOW)
                .await
                .unwrap();
            (store, session)
        });
        let reader = make_reader(&store, runtime.handle().clone());
        session.set_live_doc_reader(reader.clone());
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        Self::show_replica(Rc::new(Replica {
            dir,
            session,
            editor_updates,
            reader,
            store,
            runtime,
        }))
    }

    /// Open another window over `replica`.
    fn show_replica(replica: Rc<Replica>) -> Self {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-20");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let shell = Self {
            replica,
            platform,
            app,
            handle,
            window,
        };
        shell.bind();
        shell.wait_for("the shell lists the pages of the replica", |shell| {
            shell.update(|view, _| view.state.store.docs.contains_key("page-0"))
        });
        shell
    }

    fn bind(&self) {
        self.update(|view, cx| {
            let scope = AccountScope {
                origin: CanonicalOrigin::parse(URL).unwrap(),
                user_id: "lin".into(),
            };
            let index = view.state.store.active_workspace_idx;
            view.state.store.workspaces[index].kind = WorkspaceKind::Cloud;
            let shell_id = view.state.store.active_workspace().id.clone();
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud.session_epochs.insert(scope.clone(), 1);
            view.cloud.binding = Some(CloudBinding {
                scope,
                remote_id: WS.into(),
                shell_id: shell_id.clone(),
                session: self.session.clone(),
                editor_updates: self.editor_updates.clone(),
                doc_id: None,
                collaborators: Vec::new(),
            });
            view.state.store.bind_writer(SessionWriter::new(
                shell_id,
                self.session.clone(),
                self.editor_updates.clone(),
                NOW,
            ));
            let pump = Box::new(Ports(Rc::new(Fake::default())));
            view.start_cloud_replica_clock(pump, SyncWake::default(), || NOW, cx);
        });
    }

    fn update<T>(
        &self,
        run: impl FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, |view, _, cx| run(view, cx)))
            .unwrap()
    }

    fn frame(&self) {
        self.platform.run_until_parked();
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn show(&self, id: &str) {
        self.update(|view, cx| {
            view.state.open_doc_in_active_pane_with_mode(id, None);
            cx.notify();
        });
        self.frame();
    }

    /// Run the store runtime and the shell until `check` holds. The bound only ends a test that
    /// fails.
    fn wait_for(&self, what: &str, check: impl Fn(&Self) -> bool) {
        let done = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !check(self) {
                    self.platform.advance_clock(Duration::from_millis(1));
                    self.frame();
                    tokio::task::yield_now().await;
                }
            })
            .await
        });
        assert!(done.is_ok(), "{what}");
    }

    fn editor(&self) -> Option<Entity<PlaygroundView>> {
        self.update(|view, _| {
            let pane = view.state.split.active().id;
            view.editor_host().pane_entity(pane)
        })
    }

    fn mounts(&self, id: &str) -> bool {
        self.editor().is_some_and(|editor| {
            self.app
                .update(|cx| editor.read(cx).active_doc_id() == Some(id))
        })
    }

    fn shows(&self, id: &str, text: &str) -> bool {
        let Some(editor) = self.editor() else {
            return false;
        };
        self.app.update(|cx| {
            let editor = editor.read(cx);
            editor.active_doc_id() == Some(id)
                && editor.page_snapshot().and_then(paragraph).as_deref() == Some(text)
        })
    }

    fn visit(&self, index: usize) {
        let id = page_id(index);
        self.show(&id);
        self.wait_for(&format!("{id} shows"), |shell| {
            shell.shows(&id, &format!("Body {index}"))
        });
    }

    fn type_text(&self, id: &str, text: &str) {
        let editor = self.editor().unwrap();
        self.app.update(|cx| {
            editor.update(cx, |editor, cx| {
                editor.edit_document(cx, |document| {
                    let page = document.workspace.page_mut(id).unwrap();
                    page.insert_text("p", "prop:text", 0, text, 2_000).unwrap();
                });
            });
        });
        self.frame();
    }

    /// The store content of `id`, held only as long as something else holds it.
    fn content(&self, id: &str) -> Weak<PageSnapshot> {
        self.update(|view, _| Arc::downgrade(view.state.store.docs[id].snapshot()))
    }

    fn is_loaded(&self, id: &str) -> bool {
        self.update(|view, _| view.state.store.docs[id].is_loaded())
    }

    fn loaded(&self) -> usize {
        self.update(|view, _| view.state.store.loaded_session_count())
    }

    /// The IDs of the documents in a local copy and in each export of the workspace.
    fn copies(&self) -> [(&'static str, anyhow::Result<Vec<String>>); 4] {
        let ids = |docs: Vec<(String, Vec<u8>)>| docs.into_iter().map(|(id, _)| id).collect();
        let held = |backup: anyhow::Result<WorkspaceBackup>| {
            let path = self.dir.join("held.affine");
            std::fs::write(&path, backup?.bytes)?;
            let (store, _) = crate::sqlite_loader::open_sqlite_workspace(&path)?;
            store.sqlite_backing.as_ref().unwrap().list_doc_ids()
        };
        self.update(|view, _| {
            let store = &mut view.state.store;
            let id = store.active_workspace().id.clone();
            let session = self.session.lock().unwrap();
            let copy =
                store.snapshot_workspace_for_local_copy(&id, "copy", &session, Default::default());
            drop(session);
            [
                ("copy", copy.map(|copy| ids(copy.docs))),
                (
                    "updates",
                    store.export_workspace_updates().map(|export| ids(export.2)),
                ),
                ("quick", held(store.export_quick_workspace_backup(NOW))),
                ("full", held(store.export_workspace_backup(NOW))),
            ]
        })
    }

    fn push(&self, id: &str, update: &[u8]) {
        self.runtime
            .block_on(self.store.storage().push_update(id, update, 2_000))
            .unwrap();
    }
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.runtime.block_on(self.reader.close());
        self.runtime.block_on(self.store.close());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stored_pages(count: usize) -> Vec<(String, Option<Vec<u8>>)> {
    (0..count)
        .map(|index| {
            let id = page_id(index);
            let update = page_update(&id, &format!("Body {index}"));
            (id, Some(update))
        })
        .collect()
}

#[test]
fn pages_show_their_stored_content_while_a_sync_tick_holds_the_session() {
    let shell = Shell::open("held-session", &stored_pages(3));
    let (locked, is_locked) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let session = shell.session.clone();
    let tick = std::thread::spawn(move || {
        let _held = session.lock().unwrap();
        locked.send(()).unwrap();
        // The bound only ends a test whose shell waits for the lock.
        released.recv_timeout(Duration::from_secs(20)).is_ok()
    });
    is_locked.recv().unwrap();
    for index in [0, 1, 2, 0] {
        shell.visit(index);
    }
    shell.type_text("page-0", "Typed ");
    assert!(shell.shows("page-0", "Typed Body 0"));
    let _ = release.send(());
    assert!(tick.join().unwrap(), "a page waited for the session lock");
    let session = shell.session.lock().unwrap();
    assert!((0..3).all(|index| !session.is_doc_loaded(&page_id(index))));
}

/// A page whose only block is a note without a parent, so the page has no root.
fn rootless_update(id: &str) -> Vec<u8> {
    let mut page = PageDocSession::new(id, client_id_from_seed(9)).unwrap();
    page.add_block("note", BlockSpec::Note { xywh: None }, None, None, 1)
        .unwrap();
    page.encode_update_v1().unwrap()
}

#[test]
fn a_page_without_valid_stored_content_mounts_no_editor_until_the_store_has_it() {
    let pages = [
        ("page-0", Some(page_update("page-0", "Body 0"))),
        ("missing", None),
        ("empty", Some(vec![0, 0])),
        ("rootless", Some(rootless_update("rootless"))),
    ]
    .map(|(id, update)| (id.to_owned(), update));
    let shell = Shell::open("invalid-content", &pages);
    for id in ["missing", "empty", "rootless"] {
        shell.visit(0);
        shell.show(id);
        shell.wait_for(&format!("{id} loads"), |shell| {
            shell.update(|view, _| {
                let store = &view.state.store;
                store.docs[id].is_loading() && !store.is_reading_stored_doc(id)
            })
        });
        shell.frame();
        // The pane shows a placeholder and keeps the editor of the last page out of the frame.
        assert!(!shell.mounts(id), "{id}");
        assert!(shell.editor_updates.lock().unwrap().is_empty(), "{id}");
        assert_eq!(shell.session.lock().unwrap().pending_persist_count(), 0);

        shell.push(id, &page_update(id, "Arrived"));
        shell.visit(0);
        shell.show(id);
        shell.wait_for(&format!("{id} shows"), |shell| shell.shows(id, "Arrived"));
    }
}

#[test]
fn released_pages_free_their_content_and_show_the_newer_stored_content_again() {
    let count = DEFAULT_MAX_OPEN_DOCS + 4;
    let shell = Shell::open("released-pages", &stored_pages(count));
    shell.visit(0);
    let content = shell.content("page-0");
    assert!(content.upgrade().is_some());
    shell.visit(1);
    shell.type_text("page-1", "Typed ");
    for index in 2..count {
        shell.visit(index);
        // The queued edit keeps `page-1`. The session opened no page, so it keeps no other one.
        shell.wait_for("the hidden pages leave the memory", |shell| {
            shell.loaded() <= 2
        });
    }
    shell.wait_for("the first page leaves the memory", |shell| {
        !shell.is_loaded("page-0")
    });
    assert!(content.upgrade().is_none());
    assert!(shell.is_loaded("page-1"), "a queued edit keeps its page");
    assert!(shell.is_loaded(&page_id(count - 1)), "the shown page stays");

    let mut peer = PageDocSession::new("page-0", client_id_from_seed(8)).unwrap();
    peer.apply_remote_update_v1(&page_update("page-0", "Body 0"))
        .unwrap();
    peer.insert_text("p", "prop:text", 0, "Newer ", 2_000)
        .unwrap();
    shell.push("page-0", &peer.encode_update_v1().unwrap());
    shell.show("page-0");
    shell.wait_for("the released page shows again", |shell| {
        shell.shows("page-0", "Newer Body 0")
    });
    shell.show("page-1");
    shell.wait_for("the edited page shows", |shell| {
        shell.shows("page-1", "Typed Body 1")
    });
}

#[test]
fn a_local_copy_and_an_export_hold_the_pages_that_are_not_in_memory() {
    let count = 2 * DEFAULT_MAX_OPEN_DOCS + 5;
    let shell = Shell::open("cold-copy", &stored_pages(count));
    shell.visit(0);
    shell.type_text("page-0", "Typed ");
    assert_eq!(shell.loaded(), 1);
    let (copy, export) = shell.update(|view, _| {
        let store = &mut view.state.store;
        let id = store.active_workspace().id.clone();
        let export = store.export_workspace_updates().unwrap().2;
        let session = shell.session.lock().unwrap();
        let copy = store
            .snapshot_workspace_for_local_copy(&id, "copy", &session, Default::default())
            .unwrap();
        (copy.docs, export)
    });
    for (name, docs) in [("copy", copy), ("export", export)] {
        for index in 0..count {
            let id = page_id(index);
            let (_, bytes) = docs.iter().find(|(doc, _)| *doc == id).unwrap();
            let mut page = PageDocSession::new(&id, client_id_from_seed(30)).unwrap();
            page.apply_remote_update_v1(bytes).unwrap();
            let expected = match index {
                0 => "Typed Body 0".to_owned(),
                index => format!("Body {index}"),
            };
            let snapshot = page.read_page_snapshot_arc().unwrap();
            assert_eq!(paragraph(&snapshot), Some(expected), "{name} {id}");
        }
    }
    assert_eq!(shell.loaded(), 1, "a copy loads no page into the shell");
}

#[test]
fn a_tick_that_only_releases_pages_frees_their_content_without_another_page_switch() {
    let count = DEFAULT_MAX_OPEN_DOCS + 2;
    let shell = Shell::open("released-by-tick", &stored_pages(count));
    let session = shell.session.clone();
    // No tick projects the replica while the session is held, so every page stays.
    let held = session.lock().unwrap();
    for index in 0..count {
        shell.visit(index);
    }
    assert_eq!(shell.loaded(), count);
    let contents: Vec<_> = (0..count - 1)
        .map(|index| shell.content(&page_id(index)))
        .collect();
    assert!(contents.iter().all(|content| content.upgrade().is_some()));
    drop(held);
    shell.wait_for("the hidden pages leave the memory", |shell| {
        shell.loaded() == 1
    });
    assert!(contents.iter().all(|content| content.upgrade().is_none()));
    assert!(shell.shows(&page_id(count - 1), &format!("Body {}", count - 1)));
}

#[test]
fn two_windows_release_the_pages_that_their_shared_session_closed() {
    let first = Shell::open("two-windows", &stored_pages(3));
    let second = Shell::show_replica(first.replica.clone());
    let windows = [&first, &second];
    let open = |ids: &[&str]| {
        let mut session = first.session.lock().unwrap();
        session.set_pinned_open_docs(ids.iter().map(|id| (*id).to_owned()));
        for id in ids {
            first
                .runtime
                .block_on(first.store.open_or_hydrate_document(&mut session, id, NOW))
                .unwrap();
        }
    };
    open(&["page-0", "page-1"]);
    for shell in windows {
        shell.visit(0);
        shell.visit(1);
        shell.frame();
        assert!(shell.is_loaded("page-0"), "the session keeps it open");
    }
    let contents = windows.map(|shell| shell.content("page-0"));
    let version = {
        let mut session = first.session.lock().unwrap();
        let version = session.doc_instance_version("page-0").unwrap();
        session.set_pinned_open_docs(["page-1".to_owned()]);
        session.set_max_open_docs(1);
        assert_eq!(session.evict_idle_open_docs().doc_ids, ["page-0"]);
        version
    };
    for shell in windows {
        shell.wait_for("the closed page leaves the memory", |shell| {
            !shell.is_loaded("page-0")
        });
        assert!(shell.is_loaded("page-1"), "the shown page stays");
    }
    assert!(contents.iter().all(|content| content.upgrade().is_none()));

    // Another page instance can repeat the revision of the one before it.
    open(&["page-0", "page-1"]);
    {
        let session = first.session.lock().unwrap();
        let again = session.doc_instance_version("page-0").unwrap();
        assert_eq!(again.1, version.1);
        assert_ne!(again.0, version.0);
    }
    for shell in windows {
        shell.visit(0);
    }
}

/// The content of `page-17` after a peer removed every block.
fn removed_root_update() -> Vec<u8> {
    let mut doc = y_octo::DocOptions::from_identity(8, String::new()).build();
    let full = page_update("page-17", "Body 17");
    doc.apply_update_from_binary_v1(&full).unwrap();
    doc.get_or_create_map("blocks").unwrap().remove("root");
    doc.encode_update_v1().unwrap()
}

#[test]
fn a_backup_and_a_copy_refuse_a_page_without_valid_content() {
    let empty = "page-17 has no local content";
    let rootless = "page-17 has no page root";
    let full = Some(page_update("page-17", "Body 17"));
    let without_root = Some(rootless_update("page-17"));
    // What the session holds: nothing, the stored content, or the page after a peer took its root.
    for (name, content, open, expected) in [
        ("missing", None, None, empty),
        ("empty", Some(vec![0, 0]), None, empty),
        ("rootless", without_root.clone(), None, rootless),
        ("open", without_root.clone(), without_root, rootless),
        ("lost-root", full, Some(removed_root_update()), rootless),
    ] {
        let mut pages = stored_pages(DEFAULT_MAX_OPEN_DOCS + 2);
        pages.last_mut().unwrap().1 = content;
        let shell = Shell::open(&format!("backup-{name}"), &pages);
        if name == "lost-root" {
            // The shell keeps the page that it showed.
            shell.visit(17);
        }
        shell.visit(0);
        if let Some(open) = open {
            // The store opens no page without a root. The server can still send one.
            let mut page = PageDocSession::new("page-17", client_id_from_seed(9)).unwrap();
            page.apply_remote_update_v1(&open).unwrap();
            let mut session = shell.session.lock().unwrap();
            session.register_loaded_doc("page-17", page);
        }
        for (kind, held) in shell.copies() {
            let error = format!("{:#}", held.expect_err(name));
            assert!(error.contains(expected), "{name} {kind}: {error}");
        }
    }
}

/// A peer added the page. The replica stored it, and no tick gave it to the shell yet.
#[test]
fn an_export_holds_a_page_that_the_shell_does_not_list_yet() {
    let id = "new-page";
    for (name, content, expected) in [
        ("stored", Some(page_update(id, "New")), Ok(())),
        ("missing", None, Err("new-page has no local content")),
        (
            "rootless",
            Some(rootless_update(id)),
            Err("new-page has no page root"),
        ),
    ] {
        let shell = Shell::open(&format!("unlisted-{name}"), &stored_pages(2));
        shell.visit(0);
        {
            let session = shell.session.lock().unwrap();
            let mut dir = session.directory().lock_directory();
            let root = dir.db().root().encode_update_v1().unwrap();
            let mut peer = WorkspaceRootDoc::from_update_v1(WS, 42, &root).unwrap();
            peer.create_page(PageIdSource::Explicit(id), id, 2_000)
                .unwrap();
            let root = peer.encode_update_v1().unwrap();
            dir.db_mut().apply_remote_root_update(&root).unwrap();
            shell.push(WS, &root);
        }
        if let Some(content) = &content {
            shell.push(id, content);
        }
        let lists = |shell: &Shell| shell.update(|view, _| view.state.store.docs.contains_key(id));
        for listed in [false, true] {
            if listed {
                shell.wait_for("the shell lists the new page", lists);
            }
            assert_eq!(lists(&shell), listed);
            let [_, exports @ ..] = shell.copies();
            for (kind, held) in exports {
                match expected {
                    Ok(()) => assert!(held.unwrap().iter().any(|held| held == id), "{kind}"),
                    Err(expected) => {
                        let error = format!("{:#}", held.expect_err(kind));
                        assert!(error.contains(expected), "{name} {kind}: {error}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_full_backup_and_a_copy_hold_the_files_that_only_the_store_has() {
    let mut pages = stored_pages(DEFAULT_MAX_OPEN_DOCS + 2);
    let (id, content) = pages.last_mut().unwrap();
    let mut page = PageDocSession::new(&*id, client_id_from_seed(9)).unwrap();
    page.apply_remote_update_v1(content.as_deref().unwrap())
        .unwrap();
    let image = BlockSpec::Image {
        source_id: "cold-file".into(),
        width: 10.0,
        height: 10.0,
        caption: String::new(),
        xywh: None,
    };
    page.add_block("image", image, Some("note"), None, 2)
        .unwrap();
    *content = Some(page.encode_update_v1().unwrap());
    let id = id.clone();
    let shell = Shell::open("cold-files", &pages);
    let file = ("cold-file".to_owned(), "image/png".to_owned(), vec![7, 8]);
    shell
        .runtime
        .block_on(shell.store.storage().set_blob(SetBlob {
            key: file.0.clone(),
            mime: file.1.clone(),
            data: file.2.clone(),
        }))
        .unwrap();
    shell.visit(0);
    let (full, quick, copy) = shell.update(|view, cx| {
        let full = view.export_active_workspace_backup(cx).unwrap();
        let store = &mut view.state.store;
        let quick = store.export_quick_workspace_backup(NOW).unwrap();
        let id = store.active_workspace().id.clone();
        let session = shell.session.lock().unwrap();
        let copy = store
            .snapshot_workspace_for_local_copy(&id, "copy", &session, Default::default())
            .unwrap();
        (full, quick, copy)
    });
    assert_eq!(copy.blobs, std::slice::from_ref(&file));
    for (name, backup, files) in [("full", full, vec![file]), ("quick", quick, vec![])] {
        let path = shell.dir.join(format!("{name}.affine"));
        std::fs::write(&path, &backup.bytes).unwrap();
        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&path).unwrap();
        for (page, _) in &pages {
            assert_eq!(reopened.ensure_doc_hydrated(page), Ok(true), "{name}");
        }
        assert!(reopened.docs[&id].snapshot().block("image").is_some());
        let backing = reopened.sqlite_backing.as_ref().unwrap();
        assert_eq!(backing.load_all_blobs().unwrap(), files, "{name}");
    }
}

/// A host without file IDs gives the shell a reader over the writer.
#[test]
fn a_reader_over_the_writer_serves_a_copy_and_an_export_until_another_file_takes_the_path() {
    let pages = stored_pages(DEFAULT_MAX_OPEN_DOCS + 2);
    let shell = Shell::open_with("writer-copy", &pages, LiveDocReader::over_writer);
    assert!(shell.session.lock().unwrap().live_doc_reader().is_none());
    for (name, held) in shell.copies() {
        let held = held.unwrap();
        assert!(pages.iter().all(|(id, _)| held.contains(id)), "{name}");
    }
    assert_eq!(shell.loaded(), 0);

    let path = PathBuf::from(shell.store.storage().path());
    let other = shell.dir.join("other.db");
    std::fs::copy(&path, &other).unwrap();
    std::fs::rename(&other, &path).unwrap();
    for (name, held) in shell.copies() {
        let error = format!("{:#}", held.expect_err(name));
        assert!(
            error.contains("The stored workspace moved"),
            "{name}: {error}"
        );
    }
}
