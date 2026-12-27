//! Real-time sync of a workspace session: one push on the wire for each document, and batches of
//! connection events that a failed frame does not cut short.

use std::sync::{Arc, Mutex};

use affine_store::{CommitReceipt, DocAddress, LocalSeq, PeerSyncEvent, PeerSyncState, PushIntent};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

use super::{HELD_PUSH_MAX_WAIT_MS, WsEvent};
use crate::{
    HostKind, MemoryHostBridge, WorkspaceSession, WsHandle,
    remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteResult},
};

const URL: &str = "wss://app.affine.pro/socket";
pub(super) const DOC: &str = "doc-a";

#[derive(Default)]
pub(super) struct Script {
    pub(super) ready: bool,
    opened: bool,
    texts: Vec<String>,
    pub(super) pushes: Vec<(u64, Vec<u8>, PushIntent)>,
    pub(super) loads: Vec<DocAddress>,
    pub(super) diffs: usize,
    pub(super) subscriptions: std::collections::BTreeSet<DocAddress>,
    pub(super) releases: Vec<DocAddress>,
    pub(super) deletes: Vec<DocAddress>,
    pub(super) events: Vec<PeerSyncEvent>,
    pub(super) next_load_error: Option<RemoteError>,
}

/// A peer that opens on connect, fails on the text frame `bad`, and records the rest.
#[derive(Clone, Default)]
pub(crate) struct ScriptedPeer(Arc<Mutex<Script>>);

impl ScriptedPeer {
    pub(super) fn with<T>(&self, f: impl FnOnce(&mut Script) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
}

impl DocumentPeer for ScriptedPeer {
    fn state(&self) -> PeerSyncState {
        if self.with(|s| s.ready) {
            PeerSyncState::Ready
        } else {
            PeerSyncState::Connecting
        }
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
        self.with(|s| {
            s.subscriptions.insert(address.clone());
            s.loads.push(address);
            s.next_load_error.take().map_or(Ok(()), Err)
        })
    }
    fn diff(&mut self, address: DocAddress, _: Vec<u8>, now_ms: i64) -> RemoteResult<()> {
        self.with(|s| s.diffs += 1);
        self.load(address, now_ms)
    }
    fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
        self.with(|s| {
            s.pushes
                .push((update.seq.0, update.update_v1, update.intent))
        });
        Ok(())
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, addresses: &[DocAddress], _: i64) -> RemoteResult<()> {
        self.with(|s| {
            for address in addresses {
                s.subscriptions.remove(address);
                s.releases.push(address.clone());
            }
        });
        Ok(())
    }
    fn delete(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
        self.with(|s| s.deletes.push(address));
        Ok(())
    }
    fn discard(&mut self, _: &DocAddress) {}
    fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        self.with(|s| std::mem::take(&mut s.events))
    }
    fn on_input(&mut self, input: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        self.with(|s| match input {
            PeerInput::Connect(_) => {
                s.ready = false;
                s.opened = false;
                Ok(())
            }
            PeerInput::Opened => {
                s.ready = true;
                Ok(())
            }
            PeerInput::Text("bad") => Err(RemoteError::TransientNetwork),
            PeerInput::Text(frame) => {
                s.texts.push(frame.to_owned());
                Ok(())
            }
            PeerInput::TransportLost(_) => {
                s.ready = false;
                s.events.push(PeerSyncEvent::Disconnected);
                Ok(())
            }
            _ => Ok(()),
        })
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        self.with(|s| {
            (!s.opened).then(|| {
                s.opened = true;
                PeerTransportAction::Open {
                    headers: Vec::new(),
                }
            })
        })
    }
}

pub(super) fn connected() -> (WorkspaceSession, MemoryHostBridge, ScriptedPeer) {
    let mut host = MemoryHostBridge::new(HostKind::Native, "device");
    let mut session = WorkspaceSession::new(
        "ws-1",
        "alice",
        7,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        0,
    )
    .unwrap();
    let peer = ScriptedPeer::default();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    session.connect_sync(&mut host, URL, 1).unwrap();
    session
        .on_ws_open_for(&mut host, WsHandle(1), URL, 2)
        .unwrap();
    assert!(session.is_sync_ready());
    (session, host, peer)
}

/// Full states of one page after each typed paragraph: every state is a valid update.
pub(crate) fn typed_states(words: &[&str]) -> Vec<Vec<u8>> {
    let mut page = PageDocSession::new(DOC, 11).unwrap();
    page.add_block("page", BlockSpec::Page { title: DOC.into() }, None, None, 1)
        .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        2,
    )
    .unwrap();
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: (*word).into(),
            };
            page.add_block(&format!("p{index}"), spec, Some("note"), None, 3)
                .unwrap();
            page.encode_update_v1().unwrap()
        })
        .collect()
}

fn commit(session: &mut WorkspaceSession, peer: &ScriptedPeer, seq: u64, now_ms: i64) {
    let address = session.doc_address(DOC).unwrap();
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Committed {
            receipt: CommitReceipt {
                address,
                seq: LocalSeq(seq),
            },
            timestamp_ms: now_ms,
        })
    });
}

pub(super) fn state_vector(update: &[u8]) -> Vec<u8> {
    y_octo::encode_state_vector_from_update_v1(update).unwrap()
}

#[test]
fn a_failed_frame_keeps_the_frames_after_it_in_its_batch() {
    let (mut session, mut host, peer) = connected();
    let batch = ["first", "bad", "after"].map(|frame| WsEvent::Text(frame.into()));
    let (_, delivered) = session.on_ws_events_for(&mut host, WsHandle(1), URL, batch, 3);
    assert_eq!(delivered, Err(RemoteError::TransientNetwork.into()));
    assert_eq!(peer.with(|s| s.texts.clone()), ["first", "after"]);

    // Frames of a replaced connection stay out, also in a batch.
    let stale = [WsEvent::Text("stale".into())];
    let (_, delivered) = session.on_ws_events_for(&mut host, WsHandle(9), URL, stale, 4);
    assert_eq!(delivered, Ok(()));
    assert_eq!(peer.with(|s| s.texts.len()), 2);
}

#[test]
fn each_document_keeps_one_push_on_the_wire_and_merges_the_updates_behind_it() {
    let (mut session, mut host, peer) = connected();
    let states = typed_states(&["a", "b", "c", "d"]);
    let pushed = |peer: &ScriptedPeer| peer.with(|s| s.pushes.clone());

    // The first key goes out at once.
    session.merge_local_doc_update(DOC, &states[0], 10).unwrap();
    assert_eq!(pushed(&peer).len(), 1);
    assert_eq!(pushed(&peer)[0].0, 1);

    // The keys typed while its receipt is out wait, each with its own number.
    for (now, state) in [(11, &states[1]), (12, &states[2])] {
        session.merge_local_doc_update(DOC, state, now).unwrap();
    }
    assert_eq!(pushed(&peer).len(), 1, "one push on the wire");
    let entry = session.doc_sync.entry(DOC).unwrap().clone();
    assert_eq!(Vec::from(entry.in_flight_pushes), [1, 2, 3]);
    assert!(session.doc_sync.has_pending_push(DOC));

    // The receipt sends one merged push with the highest number at once.
    commit(&mut session, &peer, 1, 13);
    session.on_tick(&mut host, URL, 13).unwrap();
    let pushes = pushed(&peer);
    assert_eq!(pushes.len(), 2);
    assert_eq!(pushes[1].0, 3);
    assert_eq!(pushes[1].2, PushIntent::Update);
    assert_eq!(state_vector(&pushes[1].1), state_vector(&states[2]));
    assert_eq!(session.doc_sync.entry(DOC).unwrap().acked_push_seq, Some(1));

    session.merge_local_doc_update(DOC, &states[3], 14).unwrap();
    assert_eq!(pushed(&peer).len(), 2);

    // The receipt of the merged push acknowledges every number that it carries.
    commit(&mut session, &peer, 3, 15);
    session.on_tick(&mut host, URL, 15).unwrap();
    assert_eq!(session.doc_sync.entry(DOC).unwrap().acked_push_seq, Some(3));
    let pushes = pushed(&peer);
    assert_eq!(pushes.len(), 3);
    assert_eq!(pushes[2].0, 4);
    assert_eq!(pushes[2].1, states[3]);

    commit(&mut session, &peer, 4, 16);
    session.on_tick(&mut host, URL, 16).unwrap();
    let entry = session.doc_sync.entry(DOC).unwrap();
    assert_eq!(entry.acked_push_seq, Some(4));
    assert!(entry.in_flight_pushes.is_empty());
    assert!(!session.doc_sync.has_pending_push(DOC));
}

#[test]
fn held_updates_go_out_without_a_receipt_after_the_wait_or_when_the_connection_drops() {
    for drop_connection in [false, true] {
        let (mut session, mut host, peer) = connected();
        let states = typed_states(&["a", "b"]);
        session.merge_local_doc_update(DOC, &states[0], 10).unwrap();
        session.merge_local_doc_update(DOC, &states[1], 11).unwrap();
        session.on_tick(&mut host, URL, 12).unwrap();
        assert_eq!(peer.with(|s| s.pushes.len()), 1, "{drop_connection}");

        let now = if drop_connection {
            session
                .on_ws_error_for(&mut host, WsHandle(1), URL, "reset", 13)
                .unwrap();
            session.on_tick(&mut host, URL, 14).unwrap();
            14
        } else {
            session
                .on_tick(&mut host, URL, 10 + HELD_PUSH_MAX_WAIT_MS - 1)
                .unwrap();
            assert_eq!(peer.with(|s| s.pushes.len()), 1);
            let now = 10 + HELD_PUSH_MAX_WAIT_MS;
            session.on_tick(&mut host, URL, now).unwrap();
            now
        };
        let pushes = peer.with(|s| s.pushes.clone());
        assert_eq!(pushes.len(), 2, "{drop_connection} at {now}");
        assert_eq!(pushes[1].0, 2);
    }
}

#[test]
fn the_first_key_after_a_reconnect_goes_out_at_once() {
    let (mut session, mut host, peer) = connected();
    let states = typed_states(&["a", "b"]);
    session.merge_local_doc_update(DOC, &states[0], 10).unwrap();
    // The connection drops before the receipt of the first push, and comes back.
    session
        .on_ws_error_for(&mut host, WsHandle(1), URL, "reset", 11)
        .unwrap();
    session.connect_sync(&mut host, URL, 12).unwrap();
    session
        .on_ws_open_for(&mut host, WsHandle(2), URL, 13)
        .unwrap();
    assert!(session.is_sync_ready());
    session.merge_local_doc_update(DOC, &states[1], 14).unwrap();
    let pushes = peer.with(|s| s.pushes.clone());
    assert_eq!(
        pushes.len(),
        2,
        "the key waited for a receipt of the lost connection"
    );
    assert_eq!(pushes[1].0, 2);
}

pub(super) fn catalog_root(page_count: usize, trash: Option<usize>) -> Vec<u8> {
    use y_octo::{
        Any, DocOptions, DocSession, SessionTxOrigin, SessionValue, TypeTarget, YTypeKind,
    };

    let mut root: DocSession<()> = DocSession::new(DocOptions::from_identity(11, "ws-1".into()), 0);
    let meta = root.ensure_root("meta", YTypeKind::Map).unwrap();
    let pages = (0..page_count)
        .map(|index| {
            SessionValue::Map(vec![
                (
                    "id".into(),
                    SessionValue::Any(Any::String(format!("doc-{index:05}"))),
                ),
                (
                    "trash".into(),
                    SessionValue::Any(if trash == Some(index) {
                        Any::True
                    } else {
                        Any::False
                    }),
                ),
            ])
        })
        .collect();
    root.begin_tx(SessionTxOrigin::Untracked).unwrap();
    root.map_set(
        &TypeTarget::from(meta),
        "pages".into(),
        SessionValue::Array(pages),
    )
    .unwrap();
    root.commit_tx().unwrap().unwrap().update
}

pub(crate) fn catalog_session(
    page_count: usize,
    trash: Option<usize>,
) -> (WorkspaceSession, ScriptedPeer) {
    let db = affine_store::workspace_db::WorkspaceDb::from_root_update_v1(
        "ws-1",
        "alice",
        7,
        &catalog_root(page_count, trash),
        &[],
    )
    .unwrap();
    let mut session = WorkspaceSession::from_workspace_db(
        db,
        7,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        0,
    )
    .unwrap();
    let peer = catalog_peer(&mut session);
    session.enable_catalog_sync([]);
    (session, peer)
}

pub(crate) fn catalog_peer(session: &mut WorkspaceSession) -> ScriptedPeer {
    let peer = ScriptedPeer::default();
    peer.with(|s| s.ready = true);
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    peer
}

pub(super) fn catalog_inventory(
    session: &mut WorkspaceSession,
    peer: &ScriptedPeer,
    count: usize,
    at: i64,
) {
    let timestamps = (0..count)
        .map(|index| (session.doc_address(&format!("doc-{index:05}")).unwrap(), 10))
        .collect();
    peer.with(|s| s.events.push(PeerSyncEvent::Inventory { timestamps }));
    session.process_sync_events(at).unwrap();
}

pub(crate) fn catalog_system_ready(session: &mut WorkspaceSession) {
    session.doc_sync.on_doc_loaded("ws-1", 3);
    for id in session.managed_workspace_table_ids() {
        session.doc_sync.on_doc_not_found(&id, false);
    }
}

pub(super) fn catalog_loaded(peer: &ScriptedPeer, address: DocAddress, bytes: &[u8], at: i64) {
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Loaded {
            address,
            diff: affine_store::DocDiff {
                state_vector_v1: state_vector(bytes),
                update_v1: bytes.to_vec(),
            },
            timestamp_ms: at,
        })
    });
}

#[test]
fn catalog_pulls_every_readable_page_at_the_same_timestamp_without_retaining_subscriptions() {
    const COUNT: usize = 10_000;
    let (mut session, peer) = catalog_session(COUNT + 1, Some(COUNT));
    catalog_system_ready(&mut session);
    assert_eq!(
        session.sync_status(),
        crate::WorkspaceSyncStatus::Syncing { pending_updates: 0 }
    );
    catalog_inventory(&mut session, &peer, COUNT + 1, 5);
    let root_revision = session.doc_sync.catalog.root_revision;
    let system = session.managed_workspace_table_ids().len() + 1;
    let payload = typed_states(&["hello"]).remove(0);
    let mut finished = 0;
    for now in 6.. {
        let loads = peer.with(|s| std::mem::take(&mut s.loads));
        assert!(loads.len() <= 3);
        if loads.is_empty() {
            break;
        }
        for address in loads {
            catalog_loaded(&peer, address, &payload, 10);
        }
        session.process_sync_events(now).unwrap();
        let writes = session.pending_catalog_writes();
        assert!(!writes.is_empty());
        assert_eq!(session.doc_sync.catalog.root_revision, root_revision);
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(crate::WorkspaceSyncProgress::Syncing {
                settled: system + finished,
                total: system + COUNT,
            })
        );
        assert!(peer.with(|s| s.subscriptions.is_empty()));
        for write in writes {
            session.confirm_cold_doc_persisted(&write);
            finished += 1;
        }
        session.poll_catalog(now).unwrap();
    }
    assert_eq!(finished, COUNT);
    assert_eq!(session.loaded_doc_count(), 0);
    assert!(session.unopened_unpushed_docs.is_empty());
    assert_eq!(session.doc_sync.entry_count(), system);
    assert_eq!(
        session.workspace_sync_progress(&[]),
        Some(crate::WorkspaceSyncProgress::Synced)
    );
    assert_eq!(session.sync_status(), crate::WorkspaceSyncStatus::Synced);
}

#[test]
fn catalog_foreground_reuses_a_pull_and_keeps_its_subscription() {
    let (mut session, peer) = catalog_session(4, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 4, 5);
    let address = session.doc_address("doc-00000").unwrap();
    session.set_catalog_foreground(std::slice::from_ref(&address));
    session.request_foreground_doc(&address, 6);
    assert_eq!(
        peer.with(|s| s.loads.iter().filter(|a| **a == address).count()),
        1
    );
    catalog_loaded(&peer, address.clone(), &typed_states(&["hello"])[0], 10);
    session.process_sync_events(7).unwrap();
    assert!(session.is_doc_loaded("doc-00000"));
    assert!(peer.with(|s| s.subscriptions.contains(&address)));
    assert!(session.pending_catalog_writes()[0].foreground);
}

#[test]
fn catalog_cancellation_drains_the_old_ack_before_reusing_the_document() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 1, 5);
    let address = session.doc_address("doc-00000").unwrap();
    session.set_background_paused(true);
    session.set_background_paused(false);
    session.poll_catalog(6).unwrap();
    assert_eq!(peer.with(|s| s.loads.len()), 1);
    let payload = typed_states(&["hello"]).remove(0);
    catalog_loaded(&peer, address.clone(), &payload, 10);
    session.process_sync_events(7).unwrap();
    assert!(session.pending_catalog_writes().is_empty());
    peer.with(|s| assert_eq!(s.releases.as_slice(), std::slice::from_ref(&address)));
    assert_eq!(peer.with(|s| s.loads.len()), 2);
    catalog_loaded(&peer, address, &payload, 10);
    session.process_sync_events(8).unwrap();
    assert_eq!(session.pending_catalog_writes().len(), 1);
    assert_eq!(session.loaded_doc_count(), 0);
}

#[test]
fn catalog_abort_and_permission_revocation_cannot_complete_a_stale_write() {
    let (mut session, peer) = catalog_session(2, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 2, 5);
    let doc = session.doc_address("doc-00000").unwrap();
    let revoked = session.doc_address("doc-00001").unwrap();
    let payload = typed_states(&["hello"]).remove(0);
    catalog_loaded(&peer, doc, &payload, 10);
    session.process_sync_events(6).unwrap();
    let writes = session.pending_catalog_writes();
    session.abort_cold_doc_persisted(&writes[0], 8);
    session.confirm_cold_doc_persisted(&writes[0]);
    assert_eq!(session.doc_sync.catalog.counts(), (0, 2));
    peer.with(|s| {
        s.events.push(PeerSyncEvent::PermissionRevoked {
            address: Some(revoked.clone()),
        })
    });
    catalog_loaded(&peer, revoked.clone(), &payload, 10);
    session.process_sync_events(9).unwrap();
    assert_eq!(
        session.workspace_sync_progress(&[]),
        Some(crate::WorkspaceSyncProgress::Failed)
    );
    assert_eq!(
        session
            .catalog_invalidation()
            .documents
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["doc-00001"]
    );
    assert!(session.pending_catalog_writes().is_empty());
    assert_eq!(
        session.sync_status(),
        crate::WorkspaceSyncStatus::Failed { pending_updates: 0 }
    );
    assert!(peer.with(|s| s.releases.contains(&revoked)));
    let before = peer.with(|s| s.loads.len());
    session.request_foreground_doc(&revoked, 10);
    assert_eq!(peer.with(|s| s.loads.len()), before);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn catalog_sqlite_commits_delete_sets_and_restarts_without_repulling_clean_pages() {
    use crate::SqliteWorkspaceStore;
    use affine_store::sqlite::session_mutations::CatalogDocCommit;

    let store = SqliteWorkspaceStore::open_in_memory("ws-1").await.unwrap();
    store
        .persist_doc_update("ws-1", &catalog_root(2, None), 10)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session(
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            10,
        )
        .await
        .unwrap();
    let peer = catalog_peer(&mut session);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 2, 11);

    let mut page = PageDocSession::new("doc-00000", 15).unwrap();
    page.add_block(
        "page",
        BlockSpec::Page {
            title: "abc".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    let baseline = page.encode_update_v1().unwrap();
    let state_before = page.encode_state_vector_v1().unwrap();
    page.remove_text("page", "prop:title", 0, 1, 2).unwrap();
    let deletion = page.encode_update_v1().unwrap();
    assert_eq!(state_before, page.encode_state_vector_v1().unwrap());
    assert_ne!(baseline, deletion);
    let address = session.doc_address("doc-00000").unwrap();
    catalog_loaded(&peer, address.clone(), &baseline, 10);
    session.process_sync_events(12).unwrap();
    store
        .flush_session_mutations(&mut session, None, 13)
        .await
        .unwrap();
    session.catalog_inventory(
        &std::collections::BTreeMap::from([
            ("doc-00000".to_owned(), 20),
            ("doc-00001".to_owned(), 10),
        ]),
        14,
    );
    session.poll_catalog(14).unwrap();
    catalog_loaded(&peer, address, &deletion, 20);
    session.process_sync_events(15).unwrap();
    store
        .flush_session_mutations(&mut session, None, 16)
        .await
        .unwrap();

    let scope = session.account_scope().unwrap();
    let key = affine_store::sqlite::scoped_peer_key(scope);
    let saved = store
        .storage()
        .get_doc_readonly("doc-00000")
        .await
        .unwrap()
        .unwrap();
    let mut restored = PageDocSession::new("doc-00000", 21).unwrap();
    restored.apply_remote_update_v1(&saved.bin).unwrap();
    assert_eq!(
        restored.read_page_snapshot().unwrap(),
        page.read_page_snapshot().unwrap()
    );
    assert_eq!(session.loaded_doc_count(), 0);

    store
        .persist_doc_update("doc-00001", &baseline, 17)
        .await
        .unwrap();
    let dirty_result = store
        .storage()
        .commit_catalog_doc(&key, "doc-00001", &deletion, 20, 18)
        .await
        .unwrap();
    assert_eq!(dirty_result, CatalogDocCommit::NeedsReconciliation);
    let dirty = store
        .storage()
        .get_doc_readonly("doc-00001")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dirty.bin, baseline);

    drop(session);
    let mut reopened = store
        .load_workspace_session(
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            20,
        )
        .await
        .unwrap();
    let peer = catalog_peer(&mut reopened);
    catalog_system_ready(&mut reopened);
    reopened.catalog_inventory(
        &std::collections::BTreeMap::from([
            ("doc-00000".to_owned(), 20),
            ("doc-00001".to_owned(), 10),
        ]),
        21,
    );
    reopened.poll_catalog(21).unwrap();
    assert!(peer.with(|s| s.loads.is_empty()));
    assert_eq!(reopened.doc_sync.catalog.counts(), (1, 2));
    assert!(reopened.doc_sync.has_pending_push("doc-00001"));
    store
        .flush_session_mutations(&mut reopened, None, 22)
        .await
        .unwrap();
    let dirty_address = reopened.doc_address("doc-00001").unwrap();
    peer.with(|s| assert_eq!(s.loads.as_slice(), std::slice::from_ref(&dirty_address)));
    catalog_loaded(&peer, dirty_address, &typed_states(&["remote"])[0], 10);
    reopened.process_sync_events(23).unwrap();
    assert!(peer.with(|s| !s.pushes.is_empty()));
}

#[test]
fn catalog_waits_for_system_loads_and_does_not_delay_foreground_opens() {
    let (mut session, peer) = catalog_session(5, None);
    peer.with(|s| s.events.push(PeerSyncEvent::Ready));
    session.process_sync_events(4).unwrap();
    let first = peer.with(|s| std::mem::take(&mut s.loads));
    assert_eq!(first.len(), session.managed_workspace_table_ids().len() + 1);
    assert_eq!(session.local_peer_id(&first[0]).as_deref(), Some("ws-1"));
    catalog_inventory(&mut session, &peer, 5, 5);
    assert!(peer.with(|s| s.loads.is_empty()));

    let foreground = session.doc_address("doc-00004").unwrap();
    session.request_foreground_doc(&foreground, 6);
    assert_eq!(
        peer.with(|s| std::mem::take(&mut s.loads)),
        std::slice::from_ref(&foreground)
    );
    for address in first {
        if session.local_peer_id(&address).as_deref() == Some("ws-1") {
            catalog_loaded(&peer, address, &[0, 0], 3);
        } else {
            peer.with(|s| s.events.push(PeerSyncEvent::Missing { address }));
        }
    }
    session.process_sync_events(7).unwrap();
    let cold = peer.with(|s| std::mem::take(&mut s.loads));
    assert_eq!(cold.len(), 3);
    assert!(!cold.contains(&foreground));
    assert_eq!(session.doc_sync.catalog.loads.len(), 4);
}

#[test]
fn catalog_rate_limit_releases_the_room_and_honors_the_retry_deadline() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 1, 5);
    let address = session.doc_address("doc-00000").unwrap();
    peer.with(|s| {
        s.events.push(PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Load,
            address: Some(address.clone()),
            reason: affine_store::PeerFailureReason::RateLimited {
                retry_after_ms: Some(5_000),
            },
        })
    });
    session.process_sync_events(10).unwrap();
    assert!(peer.with(|s| s.subscriptions.is_empty()));
    assert_eq!(peer.with(|s| s.releases.clone()), [address]);
    session.poll_catalog(5_009).unwrap();
    assert_eq!(peer.with(|s| s.loads.len()), 1);
    session.poll_catalog(5_010).unwrap();
    assert_eq!(peer.with(|s| s.loads.len()), 2);
}

#[test]
fn catalog_store_callbacks_respect_the_session_and_only_accept_committed_writes() {
    let open = || {
        let (mut session, peer) = catalog_session(1, None);
        catalog_system_ready(&mut session);
        catalog_inventory(&mut session, &peer, 1, 5);
        let address = session.doc_address("doc-00000").unwrap();
        catalog_loaded(&peer, address, &typed_states(&["hello"])[0], 10);
        session.process_sync_events(6).unwrap();
        session
    };
    let mut before_restart = open();
    let aborted = before_restart.pending_catalog_writes().remove(0);
    before_restart.abort_cold_doc_persisted(&aborted, 7);
    assert_eq!(before_restart.doc_sync.catalog.counts(), (0, 1));

    let mut reopened = open();
    reopened.confirm_cold_doc_persisted(&aborted);
    let committed = reopened.pending_catalog_writes().remove(0);
    assert_eq!(reopened.doc_sync.catalog.counts(), (0, 1));

    let mut store = std::collections::BTreeMap::new();
    store.insert(
        committed.doc_id.clone(),
        (committed.update_v1.clone(), committed.timestamp_ms),
    );
    reopened.confirm_cold_doc_persisted(&committed);
    assert_eq!(reopened.doc_sync.catalog.counts(), (1, 1));

    let (mut restart_after_commit, peer) = catalog_session(1, None);
    // Install the persisted receipt before the first inventory, as the host would on a new mount.
    restart_after_commit.doc_sync.catalog = Default::default();
    restart_after_commit.enable_catalog_sync(
        store
            .into_iter()
            .map(|(id, (_, timestamp))| (id, timestamp)),
    );
    catalog_system_ready(&mut restart_after_commit);
    catalog_inventory(&mut restart_after_commit, &peer, 1, 8);
    assert!(peer.with(|s| s.loads.is_empty()));
    assert_eq!(
        restart_after_commit.sync_status(),
        crate::WorkspaceSyncStatus::Synced
    );
}
