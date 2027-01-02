//! Host sync tick integration tests: the periodic tick of the bridge pushes unopened offline
//! documents to the server, and a host wake or a local edit with a ready peer starts a tick
//! without the timer, while an edit with an offline peer waits for it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
use ui::{
    Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions, prelude::*,
};

use affine_client::{
    ClientError, HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
};
use affine_mobile::{
    Locale, MobileAppState, MobileShellView, MobileWorkspaceBridge, seed_showcase_state,
};
use affine_store::{AccountScope, CanonicalOrigin, DocRoute, PeerSyncState, WorkspaceResource};
use ui_tokens::ThemeMode;

mod memory_peer {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../client/tests/support/document_peer.rs"
    ));
}

const WS_URL: &str = "https://app.affine.pro";
const SERVER: &str = "affine-cloud";
const WS_ID: &str = "ws-mobile-rust";

fn mount_connected_shell(
    mut state: MobileAppState,
    bridge: MobileWorkspaceBridge,
    unbound: Option<MobileWorkspaceBridge>,
    host: SqliteSyncHost,
) -> (
    ApplicationHandle,
    Rc<HeadlessPlatform>,
    WindowHandle<MobileShellView>,
    Rc<Cell<i64>>,
) {
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let completed = Rc::new(Cell::new(0));
    let counter = completed.clone();
    let window = Rc::new(RefCell::new(None::<WindowHandle<MobileShellView>>));
    let slot = window.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        affine_mobile::register_mobile_fonts(cx).unwrap();
        let wh = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    if let Some(unbound) = unbound {
                        assert_eq!(
                            shell.connect_workspace(unbound, host.clone(), 2_000, |_| {}, cx),
                            Err(ClientError::MissingDocumentPeer)
                        );
                        assert!(shell.workspace_bridge().is_none());
                    }
                    shell
                        .connect_workspace(
                            bridge,
                            host,
                            2_000,
                            move |result| {
                                result.unwrap();
                                counter.set(counter.get() + 1);
                            },
                            cx,
                        )
                        .unwrap();
                    shell
                })
            })
            .unwrap();
        *slot.borrow_mut() = Some(wh);
    });
    let window = window.borrow_mut().take().unwrap();
    platform.run_until_parked();
    (app, platform, window, completed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mobile_cloud_connect_requires_peer_and_ticks_advance_unopened_docs() {
    const DOCS: usize = 20;
    let base_dir =
        std::env::temp_dir().join(format!("affine-mobile-sync-tick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);

    // Offline: create documents through the shell and flush them to SQLite.
    let doc_ids = {
        let store = SqliteWorkspaceStore::open(&base_dir, "workspace", SERVER, WS_ID)
            .await
            .unwrap();
        let session = store
            .load_workspace_session(
                "u-tick",
                9901,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        affine_mobile::show_session_workspace(&mut state, bridge.session());
        bridge.sync_into_state(&mut state, 1_000);
        let mut ids = Vec::new();
        for i in 0..DOCS {
            let summary = bridge
                .create_and_open_document_in_folder(
                    &mut state,
                    &format!("Offline {i}"),
                    None,
                    None,
                    1_100 + i as i64,
                )
                .unwrap();
            assert!(
                bridge
                    .rename_document(
                        &mut state,
                        summary.id.as_str(),
                        &format!("Edited {i}"),
                        1_150 + i as i64
                    )
                    .unwrap()
            );
            ids.push(summary.id.as_str().to_string());
        }
        assert!(
            bridge
                .flush_session_mutations(&state, &store, 1_200)
                .await
                .unwrap()
                > 0
        );
        store.close().await;
        ids
    };

    // Restart. The documents stay on disk, and the shell never opens them.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", SERVER, WS_ID)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session(
            "u-tick",
            9902,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            2_000,
        )
        .await
        .unwrap();
    let unbound = store
        .load_workspace_session("u-tick", 9903, HostKind::Native, SERVER, WS_URL, 2_000)
        .await
        .unwrap();
    let peer = memory_peer::MemoryDocumentPeer::with_empty_server();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    let pending = session.pending_push_doc_ids();
    assert!(doc_ids.iter().all(|id| pending.contains(id)));
    let store = Arc::new(store);
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
        HostKind::Native,
        "inst-sync-tick",
    )));
    let host = SqliteSyncHost::new(
        store.clone(),
        transport.clone(),
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window, completed) = mount_connected_shell(
        state,
        MobileWorkspaceBridge::new(session),
        Some(MobileWorkspaceBridge::new(unbound)),
        host,
    );
    app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let mut mounted = view.workspace_bridge_mut().unwrap();
                mounted
                    .session_mut()
                    .on_ws_open(&mut *transport.lock().unwrap(), WS_URL, 2_000)
                    .unwrap();
            })
            .unwrap();
    });
    platform.advance_clock(Duration::from_millis(999));
    platform.run_until_parked();
    assert_eq!(completed.get(), 0);
    let mut high_water = 0;
    for tick in 1..=12 {
        let delta = if tick == 1 { 1 } else { 1_000 };
        platform.advance_clock(Duration::from_millis(delta));
        // SQLite completes on its own executor. Pump ready UI work at the same scheduler time.
        while completed.get() < tick {
            platform.run_until_parked();
            tokio::task::yield_now().await;
        }
        let (unopened, loaded) = app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    let bridge = view.workspace_bridge().unwrap();
                    (
                        bridge.session().unopened_loaded_doc_count(),
                        bridge.session().loaded_doc_count(),
                    )
                })
                .unwrap()
        });
        high_water = high_water.max(unopened);
        assert!(unopened <= 16);
        assert_eq!(loaded, 0);
        let tick_scope = AccountScope {
            origin: CanonicalOrigin::parse(WS_URL).unwrap(),
            user_id: "u-tick".into(),
        };
        if unopened == 0
            && store
                .storage()
                .list_unpushed_doc_clocks_for_scope(&tick_scope)
                .await
                .unwrap()
                .is_empty()
        {
            break;
        }
    }
    assert_eq!(high_water, 16);
    app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let bridge = view.workspace_bridge().unwrap();
                assert_eq!(bridge.session().unopened_loaded_doc_count(), 0);
                assert!(bridge.session().pending_push_doc_ids().is_empty());
            })
            .unwrap()
    });
    let tick_scope = AccountScope {
        origin: CanonicalOrigin::parse(WS_URL).unwrap(),
        user_id: "u-tick".into(),
    };
    let pushes = peer.take_pushes();
    for id in &doc_ids {
        assert_eq!(pushes.iter().filter(|push| matches!(&push.address.route,
            DocRoute::Workspace { resource: WorkspaceResource::Page(page), .. } if page == id
        )).count(), 1, "{id}");
        let pushed = store
            .storage()
            .get_scoped_pushed_clock(&tick_scope, id)
            .await
            .unwrap()
            .unwrap();
        let local = store.storage().get_doc_clock(id).await.unwrap().unwrap();
        assert_eq!(pushed.timestamp, local.timestamp, "{id}");
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tick_projects_interleaved_peer_and_shell_edits_to_the_same_page() {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use tokio::runtime::Builder;

    let dir = std::env::temp_dir().join(format!("mobile-peer-projection-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(
        SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
            .await
            .unwrap(),
    );
    let session = store
        .load_workspace_session(
            "mobile",
            21,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            1_000,
        )
        .await
        .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    bridge.sync_into_state(&mut state, 1_000);
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Shared", None, 1_010)
        .unwrap();
    let id = doc.id.as_str();
    let base = &state.active_workspace().doc_crdt_updates()[id];
    let edit = |client, name: &str| {
        let mut page = PageDocSession::new(id, client).unwrap();
        page.apply_remote_update_v1(base).unwrap();
        let snapshot = page.read_page_snapshot().unwrap();
        let note = snapshot
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|node| node.is_page_visible_note())
            .unwrap();
        page.add_block(
            name,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: name.into(),
            },
            Some(&note.id),
            None,
            2_001,
        )
        .unwrap();
        page.encode_update_v1().unwrap()
    };
    let local = edit(22, "local-A");
    let peer = edit(23, "peer-B");
    bridge
        .session_mut()
        .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
        .unwrap();

    // Keep the shell's first tick awaiting its worker while the two replicas receive edits.
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (release, resume) = std::sync::mpsc::channel();
    let worker = runtime.spawn_blocking(move || resume.recv().unwrap());
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "mobile",
        ))),
        WS_URL.into(),
        runtime.handle().clone(),
    );
    let (app, platform, window, completed) = mount_connected_shell(state, bridge, None, host);
    platform.advance_clock(Duration::from_secs(1));
    platform.run_until_parked();
    assert_eq!(completed.get(), 0);
    app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let mut mounted = view.workspace_bridge_mut().unwrap();
                mounted
                    .session_mut()
                    .active_doc_mut()
                    .unwrap()
                    .apply_remote_update_v1(&peer)
                    .unwrap();
                assert!(
                    mounted
                        .session()
                        .doc_snapshot(id)
                        .unwrap()
                        .block("peer-B")
                        .is_some()
                );
                drop(mounted);
                view.state
                    .active_workspace_mut()
                    .set_doc_crdt_update(id, local);
            })
            .unwrap();
    });
    release.send(()).unwrap();
    worker.await.unwrap();
    while completed.get() == 0 {
        platform.run_until_parked();
        tokio::task::yield_now().await;
    }
    app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let session = view
                    .workspace_bridge()
                    .unwrap()
                    .session()
                    .doc_snapshot(id)
                    .unwrap();
                let projected = &view.state.doc_by_id(id).unwrap().blocks;
                let mut editor_page = PageDocSession::new(id, 24).unwrap();
                editor_page
                    .apply_remote_update_v1(&view.state.active_workspace().doc_crdt_updates()[id])
                    .unwrap();
                let editor = editor_page.read_page_snapshot().unwrap();
                for block in ["local-A", "peer-B"] {
                    assert!(session.block(block).is_some(), "session lost {block}");
                    assert!(projected.iter().any(|b| b.id() == block), "UI lost {block}");
                    assert!(editor.block(block).is_some(), "editor state lost {block}");
                }
            })
            .unwrap();
    });
    runtime.shutdown_background();
    store.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_before_the_first_tick_saves_the_new_page_and_title() {
    let dir = std::env::temp_dir().join(format!("mobile-switch-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(
        SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
            .await
            .unwrap(),
    );
    let mut session = store
        .load_workspace_session(
            "mobile",
            31,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            2_000,
        )
        .await
        .unwrap();
    let peer = memory_peer::MemoryDocumentPeer::default();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
        HostKind::Native,
        "mobile",
    )));
    let host = SqliteSyncHost::new(
        store.clone(),
        transport.clone(),
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window, ticks) =
        mount_connected_shell(state, MobileWorkspaceBridge::new(session), None, host);
    let id = app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                let id = view.create_doc_action(None, 2_010.0);
                assert!(!id.is_empty());
                assert!(view.rename_doc_action(&id, "New title", 2_020));
                view.state.select_workspace(1, 2_030.0);
                cx.notify();
                id
            })
            .unwrap()
    });
    platform.windows()[0].request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.state.active_workspace_id(), "ws-personal");
                assert!(view.workspace_bridge().is_none());
            })
            .unwrap()
    });
    assert_eq!(ticks.get(), 0);
    assert!(!peer.take_pushes().is_empty());
    assert!((0..16).all(|handle| {
        transport
            .lock()
            .unwrap()
            .ws_sent(affine_client::WsHandle(handle))
            .is_none()
    }));
    store.close().await;
    let reopened = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
        .await
        .unwrap();
    let restored = reopened
        .load_workspace_session(
            "mobile",
            32,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            3_000,
        )
        .await
        .unwrap();
    let meta = restored
        .directory()
        .lock_directory()
        .db()
        .root()
        .get_page(&id)
        .unwrap()
        .unwrap();
    assert_eq!(meta.title, "New title");
    let page = reopened
        .load_doc_session(&id, 33)
        .await
        .unwrap()
        .unwrap()
        .read_page_snapshot()
        .unwrap();
    assert!(
        matches!(page.root.unwrap().content, blocksuite_playground_doc::read::BlockContent::Page { title } if title.plain == "New title")
    );
    reopened.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_wake_and_an_edit_with_a_ready_peer_tick_at_once_and_an_offline_edit_waits_for_the_timer()
 {
    let base_dir =
        std::env::temp_dir().join(format!("affine-mobile-sync-wake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", SERVER, WS_ID)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session("u-wake", 9911, HostKind::Native, SERVER, WS_URL, 2_000)
        .await
        .unwrap();
    let peer = memory_peer::MemoryDocumentPeer::with_empty_server();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
        HostKind::Native,
        "inst-sync-wake",
    )));
    let host = SqliteSyncHost::new(
        Arc::new(store),
        transport,
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window, completed) =
        mount_connected_shell(state, MobileWorkspaceBridge::new(session), None, host);

    let host_wake: &dyn Fn(&mut MobileShellView) = &|view| view.wake_workspace_sync();
    let edit: &dyn Fn(&mut MobileShellView) = &|view| {
        let workspace = view.state_mut().active_workspace_mut();
        let next = workspace.doc_crdt_updates().len() as u8;
        workspace.set_doc_crdt_update(&format!("doc-wake-{next}"), vec![0, 0]);
    };
    // (case, peer state, wake, whether it ticks within one frame)
    let cases = [
        (
            "host wake, offline peer",
            PeerSyncState::Offline,
            host_wake,
            true,
        ),
        ("edit, offline peer", PeerSyncState::Offline, edit, false),
        ("edit, ready peer", PeerSyncState::Ready, edit, true),
    ];
    let mut ticks: i64 = 0;
    for (case, peer_state, wake, at_once) in cases {
        peer.set_state(peer_state);
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    wake(view);
                    cx.notify();
                })
                .unwrap()
        });
        // One frame of spacing, far below the one-second timer.
        platform.advance_clock(Duration::from_millis(16));
        if !at_once {
            for _ in 0..32 {
                platform.run_until_parked();
                tokio::task::yield_now().await;
            }
            assert_eq!(completed.get(), ticks, "{case}: ticked before the timer");
            platform.advance_clock(SqliteSyncHost::INTERVAL + Duration::from_millis(100));
        }
        // SQLite completes on its own executor. Pump ready UI work at the same scheduler time.
        while completed.get() <= ticks {
            platform.run_until_parked();
            tokio::task::yield_now().await;
        }
        ticks += 1;
        assert_eq!(completed.get(), ticks, "{case}");
    }
    drop((app, window));
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_wake_delivers_awareness_to_the_embedded_editor_and_disconnect_clears_it() {
    use affine_client::auth::AccountAccess;
    use affine_mobile::state::MobileAccountInfo;
    use affine_store::PeerSyncEvent;
    use blocksuite_playground_doc::awareness::{
        AwarenessPayload, RoomAwareness, TextSelectionState,
    };
    use playground::overlays::{ActiveSelection, OverlayEvent};

    let dir = std::env::temp_dir().join(format!("affine-mobile-awareness-{}", std::process::id()));
    let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, WS_ID)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session("u-awareness", 102, HostKind::Native, SERVER, WS_URL, 2_000)
        .await
        .unwrap();
    let peer = memory_peer::MemoryDocumentPeer::default();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
    let scope = AccountScope {
        origin: WS_URL.parse().unwrap(),
        user_id: "u-awareness".to_owned(),
    };
    {
        let workspace = state.active_workspace_mut();
        workspace.scope.account_id = scope.user_id.clone();
        workspace.scope.server_endpoint = WS_URL.to_owned();
        workspace.summary.is_cloud = true;
    }
    state.cloud.accounts.insert(
        scope.clone(),
        MobileAccountInfo {
            scope,
            display_name: "Lin".to_owned(),
            email: "lin@example.com".to_owned(),
            server_id: SERVER.to_owned(),
            plan_label: String::new(),
            access: AccountAccess::Active,
        },
    );
    bridge.sync_into_state(&mut state, 2_000);
    let (summary, _) = bridge
        .create_and_open_document(
            &mut state,
            "Awareness page",
            Some("awareness-fixture"),
            2_001,
        )
        .unwrap();
    let doc_id = summary.id.as_str().to_owned();
    let address = bridge.session().doc_address(&doc_id).unwrap();
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(
        HostKind::Native,
        "awareness",
    )));
    let host = SqliteSyncHost::new(
        Arc::new(store),
        transport,
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    let (app, platform, window, completed) = mount_connected_shell(state, bridge, None, host);
    platform.windows()[0].request_frame();
    let root = app.update(|app| {
        window
            .update(app, |view, _, cx| {
                view.page_editor()
                    .unwrap()
                    .read(cx)
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap()
    });
    // A tick that runs when an event arrives ends without it, and the wake starts the next one.
    // The clock never reaches the timed tick, so only wakes start ticks.
    let wait_until = async |what: &str, check: &mut dyn FnMut() -> bool| {
        platform.advance_clock(Duration::from_millis(16));
        let mut seen = completed.get();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                platform.run_until_parked();
                if check() {
                    break;
                }
                if completed.get() != seen {
                    seen = completed.get();
                    platform.advance_clock(Duration::from_millis(16));
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(what);
    };
    let wake = || {
        app.update(|app| {
            window
                .update(app, |view, _, _| view.wake_workspace_sync())
                .unwrap();
        })
    };
    let frame_has_caret = || {
        platform.run_until_parked();
        platform.windows()[0].request_frame();
        app.update(|app| {
            window
                .update(app, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("page.presence.92.caret")
                })
                .unwrap()
        })
    };
    // Start the first host tick before injecting peer events.
    wake();
    wait_until("the first tick", &mut || completed.get() > 0).await;
    let mut remote = RoomAwareness::new(92).unwrap();
    let mut payload = AwarenessPayload::new("Sam", "#18A0FB");
    payload
        .set_text_selection(&doc_id, TextSelectionState::caret(&root, 2))
        .unwrap();
    let update_v1 = remote.set_local_payload(&payload, 0).unwrap();
    peer.set_state(PeerSyncState::Ready);
    peer.set_event(PeerSyncEvent::Subscribed {
        addresses: vec![address.clone()],
    });
    peer.set_event(PeerSyncEvent::Awareness { address, update_v1 });
    wake();
    wait_until(
        "the subscription ACK publishes the initial editor presence",
        &mut || !peer.take_awareness().is_empty(),
    )
    .await;
    let mut caret_shows = frame_has_caret;
    wait_until("the remote caret shows", &mut caret_shows).await;

    app.update(|app| {
        window
            .update(app, |view, window, cx| {
                let editor = view.page_editor().unwrap().clone();
                editor.update(cx, |editor, cx| {
                    editor.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection::caret(&root, 3))),
                        window,
                        cx,
                    );
                });
            })
            .unwrap()
    });
    platform.advance_clock(Duration::from_millis(60));
    let mut observer = RoomAwareness::new(93).unwrap();
    wait_until("the peer gets the moved caret", &mut || {
        for update in peer.take_awareness() {
            observer.apply_update(&update, 0).unwrap();
        }
        observer.remote_payloads().any(|(_, payload)| {
            payload.user.name == "Lin"
                && payload
                    .page_selections(&doc_id)
                    .any(|selection| selection["from"]["index"] == 3)
        })
    })
    .await;

    peer.set_state(PeerSyncState::Offline);
    peer.set_event(PeerSyncEvent::Disconnected);
    wake();
    wait_until("the disconnect clears the caret", &mut || {
        !frame_has_caret()
    })
    .await;
    drop((app, window));
    std::fs::remove_dir_all(dir).unwrap();
}
