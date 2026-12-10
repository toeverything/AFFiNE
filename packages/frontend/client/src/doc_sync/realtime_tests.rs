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
const DOC: &str = "doc-a";

#[derive(Default)]
struct Script {
    ready: bool,
    opened: bool,
    texts: Vec<String>,
    pushes: Vec<(u64, Vec<u8>, PushIntent)>,
    events: Vec<PeerSyncEvent>,
}

/// A peer that opens on connect, fails on the text frame `bad`, and records the rest.
#[derive(Clone, Default)]
struct ScriptedPeer(Arc<Mutex<Script>>);

impl ScriptedPeer {
    fn with<T>(&self, f: impl FnOnce(&mut Script) -> T) -> T {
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
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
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
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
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

fn connected() -> (WorkspaceSession, MemoryHostBridge, ScriptedPeer) {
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
fn typed_states(words: &[&str]) -> Vec<Vec<u8>> {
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

fn state_vector(update: &[u8]) -> Vec<u8> {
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
