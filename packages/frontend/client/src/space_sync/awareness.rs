//! Transient presence of collaborators on the open document.
//!
//! Local cursor and selection changes publish at most once per
//! [`AWARENESS_MIN_INTERVAL_MS`] (about 16.7 Hz). A change inside the interval waits, and a
//! later change replaces it, so the last state always goes out on the next due tick. Leaving the
//! document or losing the connection publishes the local removal and forgets the remote states.
//! Nothing here is written to storage.

use affine_store::{DocAddress, PeerSyncEvent, PeerSyncState};
use blocksuite_playground_doc::awareness::{AwarenessPayload, RoomAwareness};

use crate::{ClientError, ClientResult, remote::DocumentPeer};

/// The shortest time between two local awareness publications.
pub const AWARENESS_MIN_INTERVAL_MS: i64 = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Collaborator {
    pub client_id: u64,
    pub payload: AwarenessPayload,
}

struct ActiveDoc {
    address: DocAddress,
    room: RoomAwareness,
    /// The latest local payload, sent or not.
    local: Option<AwarenessPayload>,
    dirty: bool,
    /// The connection dropped. Remote states stay hidden until the peer sends new ones.
    remote_hidden: bool,
    /// The next local publication must land above the tombstone that the server wrote when the
    /// connection dropped.
    needs_reannounce: bool,
}

impl ActiveDoc {
    /// Publish the local payload. The reannouncement flag clears only after the peer took it.
    fn publish_local(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) -> ClientResult<()> {
        let Some(payload) = &self.local else {
            return Ok(());
        };
        let update = if self.needs_reannounce {
            self.room.reannounce_local_payload(payload, clock(now_ms))
        } else {
            self.room.set_local_payload(payload, clock(now_ms))
        }
        .map_err(doc_error)?;
        peer.publish_awareness(self.address.clone(), update, now_ms)?;
        self.needs_reannounce = false;
        Ok(())
    }
}

pub struct AwarenessBridge {
    client_id: u64,
    active: Option<ActiveDoc>,
    last_publish_ms: Option<i64>,
}

fn clock(now_ms: i64) -> u64 {
    u64::try_from(now_ms).unwrap_or(0)
}

fn doc_error(err: blocksuite_playground_doc::DocError) -> ClientError {
    ClientError::Store(err.to_string())
}

impl AwarenessBridge {
    pub fn new(client_id: u64) -> Self {
        Self {
            client_id,
            active: None,
            last_publish_ms: None,
        }
    }

    pub fn active_address(&self) -> Option<&DocAddress> {
        self.active.as_ref().map(|doc| &doc.address)
    }

    /// Switch presence to `address`. The previous document gets the local removal at once.
    pub fn open(
        &mut self,
        peer: &mut dyn DocumentPeer,
        address: DocAddress,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.active_address() == Some(&address) {
            return Ok(());
        }
        self.close(peer, now_ms)?;
        let room = RoomAwareness::new(self.client_id).map_err(doc_error)?;
        // Offline, the peer asks for presence itself once it is ready.
        if peer.state() == PeerSyncState::Ready {
            peer.request_awareness(address.clone(), now_ms)?;
        }
        self.active = Some(ActiveDoc {
            address,
            room,
            local: None,
            dirty: false,
            remote_hidden: false,
            needs_reannounce: false,
        });
        Ok(())
    }

    /// Leave the open document and publish the local removal. Offline, the server already
    /// dropped the local state with the connection, so nothing is sent.
    pub fn close(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) -> ClientResult<()> {
        let Some(mut doc) = self.active.take() else {
            return Ok(());
        };
        if doc.local.is_some() && peer.state() == PeerSyncState::Ready {
            let removal = doc.room.clear_local_state().map_err(doc_error)?;
            peer.publish_awareness(doc.address, removal, now_ms)?;
        }
        Ok(())
    }

    /// Record the local cursor and selection. It goes out now when the interval has passed,
    /// otherwise on the next due [`Self::tick`].
    pub fn set_local(
        &mut self,
        peer: &mut dyn DocumentPeer,
        payload: AwarenessPayload,
        now_ms: i64,
    ) -> ClientResult<()> {
        let doc = self.active.as_mut().ok_or(ClientError::DocNotFound(
            "no document is open for awareness".into(),
        ))?;
        doc.local = Some(payload);
        doc.dirty = true;
        self.tick(peer, now_ms)
    }

    fn due(&self, now_ms: i64) -> bool {
        self.last_publish_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= AWARENESS_MIN_INTERVAL_MS)
    }

    /// Publish a waiting local change when due, renew the local state, and expire silent peers.
    /// Offline, the change waits, with its reannouncement, until the peer is ready again.
    pub fn tick(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) -> ClientResult<()> {
        if peer.state() != PeerSyncState::Ready {
            return Ok(());
        }
        let due = self.due(now_ms);
        let Some(doc) = self.active.as_mut() else {
            return Ok(());
        };
        if doc.dirty && due {
            if doc.local.is_some() {
                doc.publish_local(peer, now_ms)?;
                self.last_publish_ms = Some(now_ms);
            }
            doc.dirty = false;
        }
        let renewal = doc.room.tick(clock(now_ms)).map_err(doc_error)?;
        if renewal.renewed_local {
            let update = doc
                .room
                .encode_update(Some(&[doc.room.local_client_id()]))
                .map_err(doc_error)?;
            peer.publish_awareness(doc.address.clone(), update, now_ms)?;
        }
        Ok(())
    }

    /// Apply a peer event. Returns `true` when the collaborator list may have changed.
    pub fn on_event(
        &mut self,
        peer: &mut dyn DocumentPeer,
        event: &PeerSyncEvent,
        now_ms: i64,
    ) -> ClientResult<bool> {
        match event {
            PeerSyncEvent::Awareness { address, update_v1 } => {
                let Some(doc) = self.active.as_mut().filter(|doc| &doc.address == address) else {
                    return Ok(false);
                };
                // A malformed update from one peer must not end presence for the others.
                let applied = doc.room.apply_update(update_v1, clock(now_ms)).is_ok();
                if applied {
                    doc.remote_hidden = false;
                }
                Ok(applied)
            }
            PeerSyncEvent::AwarenessRequested { address } => {
                if peer.state() == PeerSyncState::Ready
                    && let Some(doc) = self.active.as_mut().filter(|doc| &doc.address == address)
                    && doc.local.is_some()
                {
                    doc.publish_local(peer, now_ms)?;
                    self.last_publish_ms = Some(now_ms);
                    doc.dirty = false;
                }
                Ok(false)
            }
            PeerSyncEvent::Disconnected => {
                let Some(doc) = self.active.as_mut() else {
                    return Ok(false);
                };
                doc.remote_hidden = true;
                doc.needs_reannounce = doc.local.is_some();
                doc.dirty = doc.local.is_some();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The collaborators on the open document, by client ID.
    pub fn collaborators(&self) -> Vec<Collaborator> {
        let Some(doc) = self.active.as_ref().filter(|doc| !doc.remote_hidden) else {
            return Vec::new();
        };
        doc.room
            .active_remote_clients()
            .into_iter()
            .filter_map(|client_id| {
                doc.room
                    .get_payload(client_id)
                    .map(|payload| Collaborator { client_id, payload })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{DocRoute, WorkspaceResource};

    use super::*;
    use crate::test_ports::{PeerCall, RecordingPeer, scope};

    fn page(id: &str) -> DocAddress {
        DocAddress {
            scope: scope("alice"),
            route: DocRoute::Workspace {
                id: "ws-1".into(),
                resource: WorkspaceResource::Page(id.into()),
            },
        }
    }

    fn caret(block: &str) -> AwarenessPayload {
        let mut payload = AwarenessPayload::new("Alice", "#1E96EB");
        payload.set_selection(format!("{block}:native"), vec![serde_json::json!(block)]);
        payload
    }

    fn publications(peer: &RecordingPeer) -> Vec<(DocAddress, i64)> {
        peer.take_calls()
            .into_iter()
            .filter_map(|call| match call {
                PeerCall::PublishAwareness(address, at) => Some((address, at)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn local_changes_publish_at_most_once_per_interval_and_the_last_one_wins() {
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, page("p1"), 0).unwrap();
        for (at, block) in [(0, "a"), (10, "b"), (30, "c")] {
            bridge.set_local(&mut peer, caret(block), at).unwrap();
        }
        bridge
            .tick(&mut peer, AWARENESS_MIN_INTERVAL_MS - 1)
            .unwrap();
        bridge.tick(&mut peer, AWARENESS_MIN_INTERVAL_MS).unwrap();
        bridge
            .tick(&mut peer, AWARENESS_MIN_INTERVAL_MS * 2)
            .unwrap();
        assert_eq!(
            publications(&recorder),
            vec![(page("p1"), 0), (page("p1"), AWARENESS_MIN_INTERVAL_MS)]
        );
        let rate_hz = 1000 / AWARENESS_MIN_INTERVAL_MS;
        assert!((15..=20).contains(&rate_hz));

        let mut observer = RoomAwareness::new(99).unwrap();
        let last = recorder
            .awareness_updates
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        observer.apply_update(&last, 60).unwrap();
        assert_eq!(observer.get_payload(11), Some(caret("c")));
    }

    #[test]
    fn offline_changes_wait_and_reannounce_above_the_tombstone_once_ready() {
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, page("p1"), 0).unwrap();
        bridge.set_local(&mut peer, caret("a"), 0).unwrap();
        recorder.take_calls();

        *recorder.offline.lock().unwrap() = true;
        bridge
            .on_event(&mut peer, &PeerSyncEvent::Disconnected, 50)
            .unwrap();
        bridge.set_local(&mut peer, caret("b"), 100).unwrap();
        bridge.tick(&mut peer, 200).unwrap();
        assert!(recorder.take_calls().is_empty());

        *recorder.offline.lock().unwrap() = false;
        bridge.tick(&mut peer, 300).unwrap();
        assert_eq!(publications(&recorder), vec![(page("p1"), 300)]);
        let updates = recorder.awareness_updates.lock().unwrap().clone();
        let mut observer = RoomAwareness::new(99).unwrap();
        for update in &updates {
            observer.apply_update(update, 300).unwrap();
        }
        // The first state had clock 1. The reannouncement skips the tombstone at clock 2.
        assert_eq!(observer.states().get(&11).map(|s| s.clock()), Some(3));
        assert_eq!(observer.get_payload(11), Some(caret("b")));
        bridge.tick(&mut peer, 400).unwrap();
        assert!(recorder.take_calls().is_empty());

        // Leaving a document offline sends nothing and succeeds.
        *recorder.offline.lock().unwrap() = true;
        bridge.open(&mut peer, page("p2"), 500).unwrap();
        assert!(recorder.take_calls().is_empty());
        assert_eq!(bridge.active_address(), Some(&page("p2")));
    }

    #[test]
    fn leaving_a_document_publishes_the_local_removal() {
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, page("p1"), 0).unwrap();
        bridge.set_local(&mut peer, caret("a"), 0).unwrap();
        recorder.take_calls();
        bridge.open(&mut peer, page("p2"), 5).unwrap();
        assert_eq!(
            recorder.take_calls(),
            vec![
                PeerCall::PublishAwareness(page("p1"), 5),
                PeerCall::RequestAwareness(page("p2")),
            ]
        );
        let mut observer = RoomAwareness::new(99).unwrap();
        for update in recorder.awareness_updates.lock().unwrap().iter() {
            observer.apply_update(update, 5).unwrap();
        }
        assert_eq!(observer.get_payload(11), None);
    }

    #[test]
    fn remote_presence_follows_the_open_document_and_the_connection() {
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, page("p1"), 0).unwrap();
        bridge.set_local(&mut peer, caret("a"), 0).unwrap();
        let mut bob = RoomAwareness::new(22).unwrap();
        let bob_state = bob
            .set_local_payload(&AwarenessPayload::new("Bob", "#FF0000"), 0)
            .unwrap();
        let event = |address, update_v1| PeerSyncEvent::Awareness { address, update_v1 };

        let elsewhere = event(page("p2"), bob_state.clone());
        assert!(!bridge.on_event(&mut peer, &elsewhere, 1).unwrap());
        assert!(bridge.collaborators().is_empty());
        let here = event(page("p1"), bob_state.clone());
        assert!(bridge.on_event(&mut peer, &here, 2).unwrap());
        let names: Vec<_> = bridge
            .collaborators()
            .into_iter()
            .map(|c| (c.client_id, c.payload.user.name))
            .collect();
        assert_eq!(names, vec![(22, "Bob".to_string())]);
        let garbage = event(page("p1"), vec![0xff, 0xff]);
        assert!(!bridge.on_event(&mut peer, &garbage, 3).unwrap());
        assert_eq!(bridge.collaborators().len(), 1);

        assert!(
            bridge
                .on_event(&mut peer, &PeerSyncEvent::Disconnected, 4)
                .unwrap()
        );
        assert!(bridge.collaborators().is_empty());
        recorder.take_calls();
        let ask = PeerSyncEvent::AwarenessRequested {
            address: page("p1"),
        };
        bridge.on_event(&mut peer, &ask, 100).unwrap();
        assert_eq!(publications(&recorder), vec![(page("p1"), 100)]);
        let renewed = bob
            .set_local_payload(&AwarenessPayload::new("Bob", "#00FF00"), 101)
            .unwrap();
        bridge
            .on_event(&mut peer, &event(page("p1"), renewed), 101)
            .unwrap();
        assert_eq!(bridge.collaborators()[0].payload.color, "#00FF00");
    }
}
