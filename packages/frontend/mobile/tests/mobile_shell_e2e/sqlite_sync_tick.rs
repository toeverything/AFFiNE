//! Host sync tick integration test: the periodic tick of the bridge pushes unopened offline
//! documents to the server.

#![cfg(not(target_family = "wasm"))]

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
use ui::{
    Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions, prelude::*,
};

use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore, WsHandle};
use affine_mobile::{
    MobileAppState, MobileLocale, MobileShellView, MobileWorkspaceBridge, seed_showcase_state,
};
use ui_tokens::ThemeMode;

const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";
const SERVER: &str = "affine-cloud";
const WS_ID: &str = "ws-mobile-rust";

fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
    (0..16u64)
        .filter_map(|h| host.ws_sent(WsHandle(h)))
        .flat_map(|frames| frames.iter().cloned())
        .collect()
}

fn ack_id(frame: &str) -> Option<u64> {
    let rest = frame.strip_prefix("42")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Server reply to the request `frame` with ack ID `id`: every document is new to the server,
/// and the server accepts every push.
fn server_reply(frame: &str, id: u64) -> Option<String> {
    if frame.contains("space:join-batch") {
        Some(format!(
            r#"43{id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#
        ))
    } else if frame.contains("space:load-doc-timestamps") {
        Some(format!(r#"43{id}[{{"data":{{}}}}]"#))
    } else if frame.contains("\"space:load-doc\"") {
        Some(format!(
            r#"43{id}[{{"error":{{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"doc not found"}}}}]"#
        ))
    } else if frame.contains("space:push-doc-update") {
        Some(format!(
            r#"43{id}[{{"data":{{"accepted":true,"timestamp":20000}}}}]"#
        ))
    } else {
        None
    }
}

fn push_count(frames: &[String], doc_id: &str) -> usize {
    let doc = format!("\"docId\":\"{doc_id}\"");
    frames
        .iter()
        .filter(|f| f.contains("\"space:push-doc-update\"") && f.contains(&doc))
        .count()
}

fn mount_connected_shell(
    state: MobileAppState,
    bridge: MobileWorkspaceBridge,
    host: SqliteSyncHost,
) -> (
    ApplicationHandle,
    Rc<HeadlessPlatform>,
    WindowHandle<MobileShellView>,
    Rc<Cell<i64>>,
) {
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

#[tokio::test]
async fn host_sync_tick_pushes_unopened_offline_docs_and_releases_them() {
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
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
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
    let session = store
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
    let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window, completed) =
        mount_connected_shell(state, MobileWorkspaceBridge::new(session), host);
    let deliver = |frame: Option<&str>, time| {
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    let mut mounted = view.workspace_bridge_mut().unwrap();
                    let session = mounted.session_mut();
                    let mut host = transport.lock().unwrap();
                    match frame {
                        None => session.on_ws_open(&mut *host, WS_URL, time),
                        Some(text) => session.on_ws_text(&mut *host, WS_URL, text, time),
                    }
                    .unwrap();
                })
                .unwrap()
        })
    };
    deliver(None, 2_000);
    deliver(
        Some(r#"0{"sid":"eio-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#),
        2_000,
    );
    deliver(Some(r#"40{"sid":"sio-1"}"#), 2_000);
    platform.advance_clock(Duration::from_millis(999));
    platform.run_until_parked();
    assert_eq!(completed.get(), 0);
    let mut answered = BTreeSet::new();
    let mut high_water = 0;
    for tick in 1..=12 {
        let delta = if tick == 1 { 1 } else { 1_000 };
        platform.advance_clock(Duration::from_millis(delta));
        // SQLite completes on its own executor. Pump ready UI work at the same scheduler time.
        while completed.get() < tick {
            platform.run_until_parked();
            tokio::task::yield_now().await;
        }
        let frames = sent_frames(&transport.lock().unwrap());
        for frame in frames {
            if let Some(id) = ack_id(&frame)
                && answered.insert(id)
                && let Some(reply) = server_reply(&frame, id)
            {
                deliver(Some(&reply), 2_000 + tick * 1_000);
            }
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
        if unopened == 0
            && store
                .storage()
                .list_unpushed_doc_clocks(SERVER)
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
    let frames = sent_frames(&transport.lock().unwrap());
    for id in &doc_ids {
        assert_eq!(push_count(&frames, id), 1, "{id}");
        let pushed = store
            .storage()
            .get_peer_pushed_clock(SERVER, id)
            .await
            .unwrap()
            .unwrap();
        let local = store.storage().get_doc_clock(id).await.unwrap().unwrap();
        assert_eq!(pushed.timestamp, local.timestamp, "{id}");
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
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
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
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
    let (app, platform, window, completed) = mount_connected_shell(state, bridge, host);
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
    let session = store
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
    let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    let (app, platform, window, ticks) =
        mount_connected_shell(state, MobileWorkspaceBridge::new(session), host);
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
    assert_eq!(push_count(&sent_frames(&transport.lock().unwrap()), &id), 0);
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
