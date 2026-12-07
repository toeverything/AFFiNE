//! The host workspace bridge mounts one workspace at a time, keyed by account and workspace ID.

#![cfg(not(target_family = "wasm"))]

use std::{
    cell::RefCell,
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{
    ClientResult, HostBridge, HostKind, MemoryHostBridge, Scope, SqliteSyncHost,
    SqliteWorkspaceStore,
};
use affine_mobile::{
    MobileAppState, MobileLocale, MobileRoute, MobileShellView, WorkspaceData, WorkspaceSummary,
    host_sync_bridge::{
        CloudBinding, CloudTarget, HostSyncBridge, LocalWorkspace, StoreRuntime, WorkspaceKey,
        parse_deep_link,
    },
    seed_showcase_state,
    state::DocMode,
};
use affine_store::{
    AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocRoute, LocalSeq, PeerSyncEvent,
    WorkspaceResource,
};
use ui::{
    Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions, prelude::*,
};
use ui_tokens::ThemeMode;

mod memory_peer {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../client/tests/support/document_peer.rs"
    ));
}
use memory_peer::MemoryDocumentPeer;

/// Alice signs in to the official server and Bob to a self-hosted one; both list `ws-1`.
const ACCOUNTS: [(&str, &str, &str); 2] = [
    ("alice", "https://app.affine.pro", "affine-cloud"),
    ("bob", "https://notes.example.com", "notes-example-com"),
];
const SPACE: &str = "ws-1";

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

fn account(user: &str) -> (&'static str, &'static str) {
    let (_, url, dir) = ACCOUNTS.iter().find(|(u, _, _)| *u == user).unwrap();
    (url, dir)
}

fn scope(user: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse(account(user).0).unwrap(),
        user_id: user.into(),
    }
}

fn cloud_workspace(user: &str) -> WorkspaceData {
    WorkspaceData::empty(
        Scope::new(user, account(user).0, SPACE),
        WorkspaceSummary {
            id: SPACE.into(),
            name: format!("{user} {SPACE}"),
            doc_count: 0,
            is_cloud: true,
        },
        MobileLocale::En,
    )
}

fn open_shell(
    state: MobileAppState,
) -> (
    ApplicationHandle,
    Rc<HeadlessPlatform>,
    WindowHandle<MobileShellView>,
) {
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

/// Unpushed pages of `user` in the database of `user`'s `ws-1`.
fn unpushed(runtime: &tokio::runtime::Runtime, base: &Path, user: &str) -> Vec<String> {
    runtime.block_on(async {
        let store = SqliteWorkspaceStore::open(base, "workspace", account(user).1, SPACE)
            .await
            .unwrap();
        let clocks = store
            .storage()
            .list_unpushed_doc_clocks_for_scope(&scope(user))
            .await
            .unwrap();
        store.close().await;
        clocks.into_iter().map(|(doc_id, _)| doc_id).collect()
    })
}

#[test]
fn same_workspace_id_accounts_links_and_ticks_in_flight_never_cross_writes() {
    let base = std::env::temp_dir().join(format!("mobile-host-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
    );
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    state.register_signed_in_account(scope("bob"), "bob@example.com", "Cloud", 0.0);
    state.register_signed_in_account(scope("alice"), "lin@example.com", "Cloud", 0.0);
    for (user, _, dir) in ACCOUNTS {
        state
            .cloud
            .accounts
            .get_mut(&scope(user))
            .unwrap()
            .server_id = dir.into();
    }
    state.cloud.active_account = Some(scope("alice"));
    let (app, platform, window) = open_shell(state);

    let peers: Rc<RefCell<Vec<(String, MemoryDocumentPeer)>>> = Rc::default();
    let released: Rc<RefCell<Vec<String>>> = Rc::default();
    let transport: Arc<Mutex<dyn HostBridge + Send>> =
        Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "test")));
    let mut bridge = HostSyncBridge::new(Box::new(TestRuntime(runtime.clone())), &base);
    {
        let (peers, released, transport) = (peers.clone(), released.clone(), transport.clone());
        bridge.set_cloud_binder(Box::new(move |target: &CloudTarget<'_>| {
            let scope = target.scope;
            assert_eq!(target.space_id, SPACE);
            assert_eq!(target.server_id, account(&scope.user_id).1);
            let peer = MemoryDocumentPeer::with_empty_server();
            peers
                .borrow_mut()
                .push((scope.user_id.clone(), peer.clone()));
            let released = released.clone();
            let user = scope.user_id.clone();
            let (url, _) = account(&user);
            Some(CloudBinding {
                peer: Box::new(peer),
                transport: transport.clone(),
                url: url.into(),
                release: Some(Box::new(move || released.borrow_mut().push(user))),
            })
        }));
    }
    let bridge = RefCell::new(bridge);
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
    let select = |idx: usize, now_ms: i64| {
        run(&mut |bridge, shell, cx| {
            shell.state.select_workspace(idx, now_ms as f64);
            assert!(bridge.reconcile(shell, now_ms, cx));
        });
    };
    let mounted = || bridge.borrow().mounted().cloned();

    // The catalog lists one `ws-1` for each account before the local workspaces mount; the
    // mount keeps them and the account of the settings.
    run(&mut |bridge, shell, cx| {
        shell.state.workspace_store.push(cloud_workspace("alice"));
        shell.state.workspace_store.push(cloud_workspace("bob"));
        let local = [LocalWorkspace {
            space_id: "ws-local".into(),
            name: "Local".into(),
        }];
        bridge.mount(shell, &local, 1_000, cx).unwrap();
        let listed: Vec<WorkspaceKey> = shell
            .state
            .workspace_store
            .iter()
            .map(WorkspaceKey::of)
            .collect();
        assert_eq!(listed.len(), 3, "{listed:?}");
        assert_eq!(listed[1].account, Some(scope("alice")));
        assert_eq!(shell.state.settings.account_email, "lin@example.com");
    });
    assert_eq!(
        mounted(),
        Some(WorkspaceKey {
            account: None,
            space_id: "ws-local".into()
        })
    );

    // The local workspace holds a page that a link opens later.
    let mut local_doc = String::new();
    run(&mut |_, shell, _| {
        local_doc = shell.create_doc_action(None, 1_100.0);
        assert!(!local_doc.is_empty());
    });

    // Offline, alice writes a page in her `ws-1`.
    select(1, 2_000);
    assert_eq!(mounted().and_then(|k| k.account), Some(scope("alice")));
    let mut alice_doc = String::new();
    run(&mut |_, shell, _| {
        alice_doc = shell.create_doc_action(None, 2_100.0);
        assert!(!alice_doc.is_empty());
    });

    // Switching to bob's `ws-1` commits alice's page under her account and releases her peer.
    select(2, 3_000);
    assert_eq!(mounted().and_then(|k| k.account), Some(scope("bob")));
    assert_eq!(*released.borrow(), vec!["alice".to_string()]);
    let (alice_peer, bob_peer) = {
        let peers = peers.borrow();
        assert_eq!(peers.len(), 2);
        (peers[0].1.clone(), peers[1].1.clone())
    };
    assert!(
        alice_peer
            .take_pushes()
            .iter()
            .all(|push| push.address.scope == scope("alice")),
        "alice's peer got only alice's pushes before the switch"
    );
    run(&mut |_, shell, _| {
        assert!(
            shell
                .state
                .active_workspace()
                .docs()
                .iter()
                .all(|d| d.id != alice_doc),
            "bob's workspace never lists alice's page"
        );
        let mut mounted = shell.workspace_bridge_mut().unwrap();
        let session = mounted.session_mut();
        session
            .on_ws_open(&mut *transport.lock().unwrap(), account("bob").0, 3_000)
            .unwrap();
    });

    // A late receipt for alice's page reaches bob's peer, and alice's released peer gets one
    // too. Neither moves alice's page or bob's workspace.
    let alice_address = DocAddress {
        scope: scope("alice"),
        route: DocRoute::Workspace {
            id: SPACE.into(),
            resource: WorkspaceResource::Page(alice_doc.clone()),
        },
    };
    for peer in [&bob_peer, &alice_peer] {
        peer.set_event(PeerSyncEvent::Committed {
            receipt: CommitReceipt {
                address: alice_address.clone(),
                seq: LocalSeq(1),
            },
            timestamp_ms: 3_100,
        });
    }
    let ticks = bridge.borrow().completed_ticks();
    platform.advance_clock(SqliteSyncHost::INTERVAL + Duration::from_millis(1));
    while bridge.borrow().completed_ticks() == ticks {
        platform.run_until_parked();
        std::thread::yield_now();
    }
    assert!(
        bob_peer
            .take_pushes()
            .iter()
            .all(|push| push.address.scope == scope("bob")),
        "bob's peer gets only bob's pushes"
    );
    assert!(
        alice_peer.take_pushes().is_empty(),
        "alice's peer is idle after the switch"
    );

    // An `affine://` link names the official server, so it never opens bob's self-hosted `ws-1`.
    run(&mut |bridge, shell, cx| {
        let link = parse_deep_link(&format!("affine://workspace/{SPACE}/doc-x")).unwrap();
        assert!(!bridge.open_deep_link(shell, link, 3_500, cx));
    });
    assert_eq!(mounted().and_then(|k| k.account), Some(scope("bob")));

    // Back on alice's `ws-1` her page is still there and still waits for its push.
    select(1, 4_000);
    run(&mut |_, shell, _| {
        assert!(
            shell
                .state
                .active_workspace()
                .docs()
                .iter()
                .any(|d| d.id == alice_doc)
        );
    });
    // One link to a local page arrives while a tick of alice is in flight. The held transport
    // keeps the tick, and the lock of alice's session, in flight, so nothing here renders or
    // loads a page: the shell shows alice again and keeps her page.
    let held = transport.lock().unwrap();
    let ticks = bridge.borrow().completed_ticks();
    platform.advance_clock(SqliteSyncHost::INTERVAL + Duration::from_millis(1));
    platform.run_until_parked();
    let url = format!("affine://workspace/ws-local/{local_doc}?mode=edgeless");
    app.update(|cx| {
        window
            .update(cx, |shell, _, cx| {
                let link = parse_deep_link(&url).unwrap();
                assert!(bridge.borrow_mut().open_deep_link(shell, link, 4_600, cx));
                let shown = shell.state.active_workspace();
                assert_eq!(WorkspaceKey::of(shown).account, Some(scope("alice")));
                assert!(shown.docs().iter().any(|d| d.id == alice_doc));
            })
            .unwrap()
    });
    assert_eq!(mounted().and_then(|k| k.account), Some(scope("alice")));
    drop(held);
    while bridge.borrow().completed_ticks() == ticks {
        platform.run_until_parked();
        std::thread::yield_now();
    }

    // Once the tick ended, the next frame completes the switch and opens the page of the link
    // in its view mode, without a second selection.
    run(&mut |bridge, shell, cx| {
        assert!(bridge.reconcile(shell, 5_000, cx));
        assert_eq!(shell.state.route, MobileRoute::Page(local_doc.clone()));
        assert_eq!(shell.state.page_view_mode(&local_doc), DocMode::Edgeless);
    });
    assert_eq!(mounted().map(|k| k.space_id), Some("ws-local".to_string()));
    drop(bridge);
    drop(app);
    assert!(unpushed(&runtime, &base, "alice").contains(&alice_doc));
    assert!(!unpushed(&runtime, &base, "bob").contains(&alice_doc));
    let bob_db = base.join("workspaces/workspace").join(account("bob").1);
    assert!(bob_db.join(format!("{SPACE}.db")).exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_store_that_failed_to_open_keeps_the_shown_workspace_until_a_new_selection_retries_it() {
    let base = std::env::temp_dir().join(format!("mobile-host-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
    );
    let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window) = open_shell(state);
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
    let mounted = || bridge.borrow().mounted().map(|k| k.space_id.clone());
    let mut page = String::new();
    run(&mut |bridge, shell, cx| {
        let entries = ["ws-a", "ws-b", "ws-c"].map(|id| LocalWorkspace {
            space_id: id.into(),
            name: id.into(),
        });
        bridge.mount(shell, &entries, 1_000, cx).unwrap();
        page = shell.create_doc_action(None, 1_100.0);
    });
    for (target_idx, target, shown, intermediate_frame) in
        [(1, "ws-b", "ws-a", true), (2, "ws-c", "ws-b", false)]
    {
        // Use a fresh target for each failure. A directory cannot serve as a database.
        let blocker = base.join(format!("workspaces/workspace/local/{target}.db"));
        std::fs::create_dir_all(&blocker).unwrap();
        run(&mut |bridge, shell, cx| {
            shell.state.select_workspace(target_idx, 2_000.0);
            bridge.reconcile(shell, 2_000, cx);
            assert_eq!(shell.state.active_workspace().summary.id, shown);
            if shown == "ws-a" {
                assert!(
                    shell
                        .state
                        .active_workspace()
                        .docs()
                        .iter()
                        .any(|d| d.id == page)
                );
            }
        });
        assert_eq!(mounted().as_deref(), Some(shown));
        std::fs::remove_dir(&blocker).unwrap();
        if intermediate_frame {
            run(&mut |bridge, shell, cx| {
                assert!(!bridge.reconcile(shell, 2_001, cx));
            });
            assert_eq!(mounted().as_deref(), Some(shown));
        }
        run(&mut |bridge, shell, cx| {
            shell.state.select_workspace(target_idx, 3_000.0);
            assert!(bridge.reconcile(shell, 3_000, cx));
        });
        assert_eq!(mounted().as_deref(), Some(target));
    }
    drop(bridge);
    drop(app);
    let _ = std::fs::remove_dir_all(&base);
}
