//! Block search of the workspace that the host bridge mounts: nothing loads before the first
//! search, each search reads the pages that changed and writes the index file, and a memory
//! warning and a switch free the index.

#![cfg(all(not(target_family = "wasm"), feature = "block-search"))]

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{ClientError, ClientResult, HostBridge, SqliteSyncHost, SqliteWorkspaceStore};
use affine_mobile::{
    MobileA11yAction, MobileLocale, MobileRoute, MobileShellView, MobileTab,
    build_accessibility_tree,
    host_sync_bridge::{HostSyncBridge, LocalWorkspace, StoreRuntime},
    perform_a11y_action, seed_showcase_state,
    state::{BlockSearch, BlockSearchFuture, DocMode},
};
use affine_store::{
    sqlite::{SqliteDocStorage, resolve_workspace_db_path},
    workspace_db::{
        PendingDocUpdate,
        root_doc::{PageIdSource, WorkspaceRootDoc},
    },
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::PlaygroundMode;
use ui::{
    Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions, prelude::*,
};
use ui_tokens::ThemeMode;

struct TestRuntime(Arc<tokio::runtime::Runtime>);

impl StoreRuntime for TestRuntime {
    fn open_store(
        &self,
        base_dir: &Path,
        peer: &str,
        space_id: &str,
    ) -> ClientResult<SqliteWorkspaceStore> {
        self.0.block_on(SqliteWorkspaceStore::open(
            base_dir,
            "workspace",
            peer,
            space_id,
        ))
    }

    fn sync_host(
        &self,
        store: Arc<SqliteWorkspaceStore>,
        transport: Arc<Mutex<dyn HostBridge + Send>>,
        url: String,
    ) -> SqliteSyncHost {
        SqliteSyncHost::new(store, transport, url, self.0.handle().clone())
    }
}

/// A local workspace database that a second connection writes, as the sync tick of the bridge
/// does.
struct Workspace {
    id: &'static str,
    storage: SqliteDocStorage,
    root: WorkspaceRootDoc,
    pages: Vec<(String, PageDocSession)>,
    now_ms: i64,
}

impl Workspace {
    async fn create(base: &Path, id: &'static str) -> Self {
        let db = local_db(base, id);
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let storage = SqliteDocStorage::new(db.to_string_lossy());
        storage.connect().await.unwrap();
        let mut root = WorkspaceRootDoc::new(id, 2);
        root.initialize_meta().unwrap();
        let mut workspace = Self {
            id,
            storage,
            root,
            pages: Vec::new(),
            now_ms: 1_000,
        };
        let update = workspace.root.encode_update_v1().unwrap();
        workspace.write(id.to_owned(), update).await;
        workspace
    }

    async fn write(&mut self, doc_id: String, update: Vec<u8>) {
        self.now_ms += 10;
        self.storage
            .push_updates_batch(&[PendingDocUpdate { doc_id, update }], None, self.now_ms)
            .await
            .unwrap();
    }

    async fn add_page(&mut self, id: &str, text: &str) {
        self.root
            .create_page(PageIdSource::Explicit(id), id, self.now_ms)
            .unwrap();
        let update = self.root.encode_update_v1().unwrap();
        self.write(self.id.to_owned(), update).await;
        let mut page = PageDocSession::new(id, 3).unwrap();
        page.add_block("page", BlockSpec::Page { title: id.into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        let paragraph = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        page.add_block("p", paragraph, Some("note"), None, 3)
            .unwrap();
        let update = page.encode_update_v1().unwrap();
        self.pages.push((id.to_owned(), page));
        self.write(id.to_owned(), update).await;
    }

    async fn append_text(&mut self, id: &str, text: &str) {
        let page = &mut self
            .pages
            .iter_mut()
            .find(|(page, _)| page == id)
            .unwrap()
            .1;
        page.insert_text("p", "prop:text", 0, text, 4).unwrap();
        let update = page.encode_update_v1().unwrap();
        self.write(id.to_owned(), update).await;
    }

    async fn trash(&mut self, id: &str) {
        self.root.trash_page(id, self.now_ms).unwrap();
        let update = self.root.encode_update_v1().unwrap();
        self.write(self.id.to_owned(), update).await;
    }
}

fn local_db(base: &Path, id: &str) -> PathBuf {
    resolve_workspace_db_path(base, "workspace", "local", id).unwrap()
}

fn open_shell() -> (
    ApplicationHandle,
    Rc<HeadlessPlatform>,
    WindowHandle<MobileShellView>,
) {
    let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let window = Rc::new(RefCell::new(None::<WindowHandle<MobileShellView>>));
    let slot = window.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        affine_mobile::register_mobile_fonts(cx).unwrap();
        let wh = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap();
        *slot.borrow_mut() = Some(wh);
    });
    let window = window.borrow_mut().take().unwrap();
    platform.run_until_parked();
    (app, platform, window)
}

#[test]
fn block_search_loads_at_first_search_follows_the_database_writes_its_file_and_unloads() {
    let base = std::env::temp_dir().join(format!("mobile-block-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
    );
    let (mut alpha, beta) = runtime.block_on(async {
        let mut alpha = Workspace::create(&base, "ws-alpha").await;
        alpha.add_page("doc-a", "violet quasar telescope").await;
        let mut beta = Workspace::create(&base, "ws-beta").await;
        beta.add_page("doc-b", "nebula quasar survey").await;
        (alpha, beta)
    });
    let sidecar = |id: &str| local_db(&base, id).with_extension("memidx");

    let (app, platform, window) = open_shell();
    let bridge = RefCell::new(HostSyncBridge::new(
        Box::new(TestRuntime(runtime.clone())),
        &base,
    ));
    let run = |f: &mut dyn FnMut(
        &mut HostSyncBridge,
        &mut MobileShellView,
        &mut ui::Context<MobileShellView>,
    )| {
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| f(&mut bridge.borrow_mut(), shell, cx))
                .unwrap()
        });
        platform.run_until_parked();
    };
    // Search for `query` until the accessibility tree of the `Search` route lists the block rows
    // `expect` (node ID, name). The rows of the last answer stay until the next one arrives, so
    // each step expects other rows than the step before it.
    let search = |query: &str, expect: &[(&str, &str)]| {
        run(&mut |_, shell, cx| {
            shell.state.search_query = query.into();
            cx.notify();
        });
        // The frame of the new query sends it after the pause.
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(200));
        let mut rows: Vec<(String, String)> = Vec::new();
        for _ in 0..100_000 {
            platform.run_until_parked();
            run(&mut |_, shell, _| {
                let tree = build_accessibility_tree(&mut shell.state, 390.0, 844.0);
                rows = tree
                    .nodes
                    .values()
                    .filter(|node| node.id.starts_with("mobile.search.block."))
                    .map(|node| (node.id.clone(), node.name.clone()))
                    .collect();
            });
            if rows
                .iter()
                .map(|(id, name)| (id.as_str(), name.as_str()))
                .eq(expect.iter().copied())
            {
                return;
            }
            std::thread::yield_now();
        }
        panic!("`{query}` shows {rows:?} instead of {expect:?}");
    };
    let wait_for_file = |id: &str| {
        for _ in 0..100_000 {
            if sidecar(id).exists() {
                return;
            }
            std::thread::yield_now();
        }
        panic!("no index file of {id}");
    };
    const ROW_A: &str = "mobile.search.block.doc-a.p";
    const ROW_B: &str = "mobile.search.block.doc-b.p";

    // A mount reads nothing for search.
    run(&mut |bridge, shell, cx| {
        let entries = ["ws-alpha", "ws-beta"].map(|id| LocalWorkspace {
            space_id: id.into(),
            name: id.into(),
        });
        bridge.mount(shell, &entries, 1_000, cx).unwrap();
        shell.state.switch_tab(MobileTab::Search, 1_000.0);
    });
    assert!(!bridge.borrow().block_search_loaded());
    assert!(!sidecar("ws-alpha").exists());

    // The first search builds the index and writes its file; a hit names its document.
    search("quasar", &[(ROW_A, "doc-a: violet quasar telescope")]);
    assert!(bridge.borrow().block_search_loaded());
    wait_for_file("ws-alpha");

    // A page that changed in the database is read again before the next search.
    runtime.block_on(alpha.append_text("doc-a", "comet "));
    search("comet", &[(ROW_A, "doc-a: comet violet quasar telescope")]);

    // The same query after an empty field, and after a return to `Search`, shows the new text.
    search("", &[]);
    runtime.block_on(alpha.append_text("doc-a", "amber "));
    search(
        "comet",
        &[(ROW_A, "doc-a: amber comet violet quasar telescope")],
    );
    run(&mut |_, shell, _| shell.state.switch_tab(MobileTab::Home, 1_100.0));
    runtime.block_on(alpha.append_text("doc-a", "dusty "));
    run(&mut |_, shell, _| shell.state.switch_tab(MobileTab::Search, 1_200.0));
    search(
        "comet",
        &[(ROW_A, "doc-a: dusty amber comet violet quasar telescope")],
    );

    // A memory warning frees the index. The next search loads it again and reads the page that
    // changed meanwhile.
    bridge.borrow().release_block_search_memory();
    assert!(!bridge.borrow().block_search_loaded());
    runtime.block_on(alpha.append_text("doc-a", "early "));
    search(
        "telescope",
        &[(
            ROW_A,
            "doc-a: early dusty amber comet violet quasar telescope",
        )],
    );
    assert!(bridge.borrow().block_search_loaded());

    // A page that left for the trash leaves the hits.
    runtime.block_on(alpha.trash("doc-a"));
    search("violet", &[]);

    // A switch frees the index of the old workspace. The new mount searches its own database
    // only, and a hit opens its document.
    run(&mut |bridge, shell, cx| {
        shell.state.select_workspace(1, 2_000.0);
        assert!(bridge.reconcile(shell, 2_000, cx));
        shell.state.switch_tab(MobileTab::Search, 2_000.0);
    });
    assert!(!bridge.borrow().block_search_loaded());
    assert!(!sidecar("ws-beta").exists());
    search("quasar", &[(ROW_B, "doc-b: nebula quasar survey")]);
    run(&mut |_, shell, _| {
        let edgeless = DocMode::Edgeless;
        assert!(
            shell
                .state
                .set_doc_primary_mode_scoped("ws-beta", "doc-b", edgeless)
        );
        assert!(perform_a11y_action(
            &mut shell.state,
            ROW_B,
            MobileA11yAction::Activate,
            2_100.0,
        ));
        assert_eq!(shell.state.route, MobileRoute::Page("doc-b".into()));
    });
    // The editor stays in Page mode and selects the block.
    for _ in 0..8 {
        run(&mut |bridge, shell, cx| {
            bridge.hydrate_shown_page(shell, 2_200);
            cx.notify();
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();
    }
    run(&mut |_, shell, cx| {
        let editor = shell.page_editor().expect("the page shows").read(cx);
        assert_eq!(editor.mode(), PlaygroundMode::Page);
        assert_eq!(editor.block_selection(), ["p"]);
    });

    drop(bridge);
    drop(app);
    runtime.block_on(async {
        alpha.storage.close().await;
        beta.storage.close().await;
    });
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn block_search_sends_once_per_query_or_visit_also_after_an_error_and_skips_a_cleared_query() {
    let (app, platform, window) = open_shell();
    let sent = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = sent.clone();
    let source: BlockSearch = Rc::new(move |query| -> BlockSearchFuture {
        log.borrow_mut().push(query);
        Box::pin(async { Err(ClientError::Store("ended".into())) })
    });
    let run = |f: &mut dyn FnMut(&mut MobileShellView)| {
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    f(shell);
                    cx.notify();
                })
                .unwrap()
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();
    };
    // Frames over a longer time than the pause before a query goes out.
    let frames = || {
        for _ in 0..5 {
            platform.advance_clock(Duration::from_millis(200));
            run(&mut |_| ());
        }
    };
    run(&mut |shell| {
        shell.state.block_search.set_source(Some(source.clone()));
        shell.state.switch_tab(MobileTab::Search, 0.0);
    });

    // A query that the user clears within the pause does not reach the source.
    run(&mut |shell| shell.state.search_query = "quasar".into());
    platform.advance_clock(Duration::from_millis(50));
    run(&mut |shell| shell.state.search_query.clear());
    frames();
    assert!(sent.borrow().is_empty());

    // A failed search does not go out again from later frames.
    run(&mut |shell| shell.state.search_query = "quasar".into());
    frames();
    assert_eq!(*sent.borrow(), ["quasar"]);

    // A new query and a return to `Search` send.
    run(&mut |shell| shell.state.search_query = "comet".into());
    frames();
    run(&mut |shell| shell.state.switch_tab(MobileTab::Home, 1.0));
    frames();
    assert_eq!(*sent.borrow(), ["quasar", "comet"]);
    run(&mut |shell| shell.state.switch_tab(MobileTab::Search, 2.0));
    frames();
    assert_eq!(*sent.borrow(), ["quasar", "comet", "comet"]);
}
