//! Transient presence of collaborators on the open document.
//!
//! Local cursor and selection changes publish at most once per
//! [`AWARENESS_MIN_INTERVAL_MS`] (about 16.7 Hz). A change inside the interval waits, and a
//! later change replaces it. The next tick sends the latest state. An embedded view supplies
//! changes from its timer and Edgeless frame callback. Presence stays in memory.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use affine_store::{AccountScope, DocAddress, PeerSyncEvent, PeerSyncState};
use blocksuite_playground_doc::{
    awareness::{AwarenessPayload, RoomAwareness},
    try_random_client_id,
};

use crate::{ClientError, ClientResult, doc_sync::SyncWake, remote::DocumentPeer};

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
    subscribed: bool,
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
    min_interval_ms: i64,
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
            min_interval_ms: AWARENESS_MIN_INTERVAL_MS,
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
        self.start(address)
    }

    fn start(&mut self, address: DocAddress) -> ClientResult<()> {
        let room = RoomAwareness::new(self.client_id).map_err(doc_error)?;
        self.active = Some(ActiveDoc {
            address,
            room,
            local: None,
            dirty: false,
            subscribed: false,
            needs_reannounce: false,
        });
        Ok(())
    }

    /// Send the local removal before leaving a subscribed document.
    pub fn close(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) -> ClientResult<()> {
        let Some(mut doc) = self.active.take() else {
            return Ok(());
        };
        self.last_publish_ms = None;
        if doc.subscribed
            && peer.state() == PeerSyncState::Ready
            && doc.room.get_payload_ref(self.client_id).is_some()
        {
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
        if doc.local.as_ref() != Some(&payload) {
            doc.local = Some(payload);
            doc.dirty = true;
        }
        self.tick(peer, now_ms).map(|_| ())
    }

    /// Publish a waiting local change, renew local state, and expire silent peers.
    /// Returns `true` when the collaborator list changed (such as when silent peers expired or
    /// remote presence cleared on suspend).
    pub fn tick(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) -> ClientResult<bool> {
        let Some(doc) = self.active.as_mut() else {
            return Ok(false);
        };
        if peer.state() != PeerSyncState::Ready || !doc.subscribed {
            let had_remote = doc.room.remote_payloads().next().is_some();
            self.suspend();
            return Ok(had_remote);
        }
        let due = self
            .last_publish_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.min_interval_ms);
        if doc.dirty && due {
            doc.publish_local(peer, now_ms)?;
            self.last_publish_ms = Some(now_ms);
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
        Ok(!renewal.expired_clients.is_empty())
    }

    fn confirm_subscription(
        &mut self,
        peer: &mut dyn DocumentPeer,
        now_ms: i64,
    ) -> ClientResult<()> {
        if let Some(doc) = self.active.as_mut().filter(|doc| !doc.subscribed)
            && peer.state() == PeerSyncState::Ready
        {
            peer.request_awareness(doc.address.clone(), now_ms)?;
            doc.subscribed = true;
            let _ = self.tick(peer, now_ms)?;
        }
        Ok(())
    }

    fn suspend(&mut self) {
        let Some(doc) = self.active.as_mut().filter(|doc| doc.subscribed) else {
            return;
        };
        doc.subscribed = false;
        doc.needs_reannounce |= doc.room.get_payload_ref(self.client_id).is_some();
        doc.dirty = doc.local.is_some();
        doc.room.reset_subscription();
        self.last_publish_ms = None;
    }

    /// Apply a peer event. Returns `true` when the collaborator list may have changed.
    pub fn on_event(
        &mut self,
        peer: &mut dyn DocumentPeer,
        event: &PeerSyncEvent,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let Some(doc) = self.active.as_mut() else {
            return Ok(false);
        };
        match event {
            PeerSyncEvent::Subscribed { addresses } if addresses.contains(&doc.address) => {
                self.confirm_subscription(peer, now_ms)?;
                Ok(false)
            }
            PeerSyncEvent::Awareness { address, update_v1 }
                if address == &doc.address
                    && doc.subscribed
                    && peer.state() == PeerSyncState::Ready =>
            {
                // An invalid frame leaves the other remote states intact.
                Ok(doc
                    .room
                    .apply_update(update_v1, clock(now_ms))
                    .is_ok_and(|event| !event.is_empty()))
            }
            PeerSyncEvent::AwarenessRequested { address }
                if address == &doc.address
                    && doc.subscribed
                    && peer.state() == PeerSyncState::Ready =>
            {
                if doc.local.is_some() {
                    doc.publish_local(peer, now_ms)?;
                    self.last_publish_ms = Some(now_ms);
                    doc.dirty = false;
                }
                Ok(false)
            }
            PeerSyncEvent::PermissionRevoked { address }
                if address
                    .as_ref()
                    .is_none_or(|address| address == &doc.address) =>
            {
                self.suspend();
                Ok(true)
            }
            PeerSyncEvent::Deleted { addresses } | PeerSyncEvent::Unsubscribed { addresses }
                if addresses.contains(&doc.address) =>
            {
                self.suspend();
                Ok(true)
            }
            PeerSyncEvent::Disconnected | PeerSyncEvent::AuthRequired { .. } => {
                self.suspend();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The collaborators on the open document, by client ID.
    pub fn collaborators(&self) -> Vec<Collaborator> {
        self.remote_payloads()
            .map(|(client_id, payload)| Collaborator {
                client_id,
                payload: payload.clone(),
            })
            .collect()
    }

    fn remote_payloads(&self) -> impl Iterator<Item = (u64, &AwarenessPayload)> + Clone {
        self.active
            .as_ref()
            .filter(|doc| doc.subscribed)
            .into_iter()
            .flat_map(|doc| doc.room.remote_payloads())
    }
}

type RemotePresence = Arc<[(u64, AwarenessPayload)]>;

#[derive(Default)]
struct EditorPresence {
    pending: Option<AwarenessPayload>,
    remote: RemotePresence,
    closed: bool,
}

/// The presence channel for one editor. Dropping it leaves the document.
pub struct AwarenessEditor {
    client_id: u64,
    address: DocAddress,
    subscriptions: Arc<Mutex<BTreeSet<DocAddress>>>,
    state: Arc<Mutex<EditorPresence>>,
    sync: SyncWake,
    changed: SyncWake,
}

impl AwarenessEditor {
    pub fn publish(&self, payload: AwarenessPayload) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).pending = Some(payload);
        self.wake_if_subscribed();
    }

    fn wake_if_subscribed(&self) {
        let subscribed = self
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&self.address);
        if subscribed {
            self.sync.wake();
        }
    }

    pub fn remote(&self) -> impl Fn() -> RemotePresence + use<> {
        let state = self.state.clone();
        move || {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remote
                .clone()
        }
    }

    pub fn into_io(
        self,
    ) -> (
        u64,
        impl Fn(AwarenessPayload) + 'static,
        impl AsyncFnMut() -> RemotePresence + 'static,
    ) {
        let remote = self.remote();
        let mut changes = self.changed.waiter();
        let mut first = true;
        (
            self.client_id,
            move |payload| self.publish(payload),
            async move || {
                if !std::mem::take(&mut first) {
                    changes.wait_or(std::future::pending()).await;
                }
                remote()
            },
        )
    }
}

impl Drop for AwarenessEditor {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.wake_if_subscribed();
    }
}

struct EditorBridge {
    state: Arc<Mutex<EditorPresence>>,
    changed: SyncWake,
    bridge: AwarenessBridge,
}

impl EditorBridge {
    fn notify_remote(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut previous = state.remote.iter();
        let changed = self.bridge.remote_payloads().any(|(id, payload)| {
            previous
                .next()
                .is_none_or(|(old_id, old_payload)| *old_id != id || old_payload != payload)
        }) || previous.next().is_some();
        if changed {
            state.remote = self
                .bridge
                .remote_payloads()
                .map(|(id, payload)| (id, payload.clone()))
                .collect();
            drop(state);
            self.changed.wake();
        }
    }
}

#[derive(Default)]
pub(crate) struct WorkspaceAwareness {
    editors: Vec<EditorBridge>,
    pending: Arc<Mutex<Vec<EditorBridge>>>,
    subscriptions: Arc<Mutex<BTreeSet<DocAddress>>>,
}

/// The editor attachment point for a workspace replica, also available during sync.
#[derive(Clone)]
pub struct AwarenessWorkspace {
    pending: Arc<Mutex<Vec<EditorBridge>>>,
    subscriptions: Arc<Mutex<BTreeSet<DocAddress>>>,
    scope: AccountScope,
    workspace: String,
}

impl AwarenessWorkspace {
    pub fn account(&self) -> &AccountScope {
        &self.scope
    }

    pub fn same_replica(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pending, &other.pending)
    }

    pub fn attach(&self, doc_id: &str, sync: SyncWake) -> ClientResult<AwarenessEditor> {
        let address =
            DocAddress::from_workspace_storage_key(self.scope.clone(), &self.workspace, doc_id)
                .ok_or_else(|| ClientError::DocNotFound(doc_id.to_owned()))?;
        let client_id = try_random_client_id().map_err(doc_error)?;
        let mut bridge = AwarenessBridge::new(client_id);
        // The view groups changes within each 60 ms interval.
        bridge.min_interval_ms = 0;
        bridge.start(address.clone())?;
        let state = Arc::new(Mutex::new(EditorPresence::default()));
        let changed = SyncWake::default();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(EditorBridge {
                state: state.clone(),
                changed: changed.clone(),
                bridge,
            });
        let editor = AwarenessEditor {
            client_id,
            address,
            subscriptions: self.subscriptions.clone(),
            state,
            sync,
            changed,
        };
        editor.wake_if_subscribed();
        Ok(editor)
    }
}

impl WorkspaceAwareness {
    pub(crate) fn workspace(&self, scope: AccountScope, workspace: String) -> AwarenessWorkspace {
        AwarenessWorkspace {
            pending: self.pending.clone(),
            subscriptions: self.subscriptions.clone(),
            scope,
            workspace,
        }
    }

    pub(crate) fn on_event(
        &mut self,
        peer: &mut dyn DocumentPeer,
        event: &PeerSyncEvent,
        now_ms: i64,
    ) {
        match event {
            PeerSyncEvent::PermissionRevoked {
                address: Some(address),
            } => {
                self.unsubscribe(std::slice::from_ref(address));
                return;
            }
            PeerSyncEvent::Unsubscribed { addresses } | PeerSyncEvent::Deleted { addresses } => {
                self.unsubscribe(addresses);
                return;
            }
            PeerSyncEvent::Subscribed { addresses } => {
                self.subscriptions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend(addresses.iter().cloned());
            }
            PeerSyncEvent::Disconnected
            | PeerSyncEvent::AuthRequired { .. }
            | PeerSyncEvent::PermissionRevoked { address: None } => {
                self.subscriptions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
            }
            PeerSyncEvent::Awareness { .. } | PeerSyncEvent::AwarenessRequested { .. } => {}
            _ => return,
        }
        self.editors
            .append(&mut self.pending.lock().unwrap_or_else(|e| e.into_inner()));
        for editor in &mut self.editors {
            if editor
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .closed
            {
                continue;
            }
            if let PeerSyncEvent::Awareness { address, .. }
            | PeerSyncEvent::AwarenessRequested { address } = event
                && editor.bridge.active_address() == Some(address)
                && self
                    .subscriptions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(address)
            {
                let _ = editor.bridge.confirm_subscription(peer, now_ms);
            }
            if editor.bridge.on_event(peer, event, now_ms).unwrap_or(false) {
                editor.notify_remote();
            }
        }
    }

    pub(crate) fn unsubscribe(&mut self, addresses: &[DocAddress]) {
        {
            let mut subscriptions = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            for address in addresses {
                subscriptions.remove(address);
            }
        }
        for editor in &mut self.editors {
            if editor
                .bridge
                .active_address()
                .is_some_and(|address| addresses.contains(address))
            {
                editor.bridge.suspend();
                editor.notify_remote();
            }
        }
    }

    pub(crate) fn close_dropped(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) {
        self.editors
            .append(&mut self.pending.lock().unwrap_or_else(|e| e.into_inner()));
        self.editors.retain_mut(|editor| {
            if editor
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .closed
            {
                let _ = editor.bridge.close(peer, now_ms);
                return false;
            }
            true
        });
    }

    pub(crate) fn tick(&mut self, peer: &mut dyn DocumentPeer, now_ms: i64) {
        self.close_dropped(peer, now_ms);
        if peer.state() != PeerSyncState::Ready {
            self.subscriptions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        for editor in &mut self.editors {
            let local = {
                let mut state = editor.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.closed {
                    continue;
                }
                state.pending.take()
            };
            let subscribed = editor.bridge.active_address().is_some_and(|address| {
                self.subscriptions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(address)
            });
            if !subscribed {
                editor.bridge.suspend();
            }
            if let Some(local) = local {
                let _ = editor.bridge.set_local(peer, local, now_ms);
            } else {
                let _ = editor.bridge.tick(peer, now_ms);
            }
            if subscribed {
                let _ = editor.bridge.confirm_subscription(peer, now_ms);
            }
            editor.notify_remote();
        }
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

    fn join(
        bridge: &mut AwarenessBridge,
        peer: &mut dyn DocumentPeer,
        address: DocAddress,
        now: i64,
    ) {
        bridge
            .on_event(
                peer,
                &PeerSyncEvent::Subscribed {
                    addresses: vec![address],
                },
                now,
            )
            .unwrap();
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
        join(&mut bridge, &mut peer, page("p1"), 0);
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
        join(&mut bridge, &mut peer, page("p1"), 0);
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
        join(&mut bridge, &mut peer, page("p1"), 300);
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
        join(&mut bridge, &mut peer, page("p1"), 0);
        bridge.set_local(&mut peer, caret("a"), 0).unwrap();
        recorder.take_calls();
        bridge.open(&mut peer, page("p2"), 5).unwrap();
        join(&mut bridge, &mut peer, page("p2"), 5);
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
    fn peer_tick_sends_dropped_removal_before_leave_and_waits_for_a_new_join() {
        use crate::{HostKind, MemoryHostBridge, WorkspaceSession};

        let url = scope("alice").origin.to_string();
        let mut host = MemoryHostBridge::new(HostKind::Native, "awareness");
        let mut session =
            WorkspaceSession::new("ws-1", "alice", 7, HostKind::Native, "cloud", &url, 0).unwrap();
        let peer = RecordingPeer::default();
        session.bind_document_peer(Box::new(peer.handle())).unwrap();
        let address = session.doc_address("p1").unwrap();
        let workspace = session.awareness_workspace().unwrap();
        let wake = SyncWake::default();
        let dropped = workspace.attach("p1", wake.clone()).unwrap();
        let dropped_id = dropped.client_id;
        let remaining = workspace.attach("p1", wake.clone()).unwrap();
        let remote = remaining.remote();
        dropped.publish(caret("dropped"));
        remaining.publish(caret("remaining"));
        assert_eq!(wake.generation(), 0);
        let joined = PeerSyncEvent::Subscribed {
            addresses: vec![address.clone()],
        };
        peer.push_event(joined.clone());
        let mut other = RoomAwareness::new(99).unwrap();
        let remote_packet = PeerSyncEvent::Awareness {
            address: address.clone(),
            update_v1: other.set_local_payload(&caret("remote"), 1).unwrap(),
        };
        peer.push_event(remote_packet.clone());
        session.on_tick(&mut host, &url, 1).unwrap();
        assert_eq!(remote()[0].0, 99);
        peer.take_calls();

        drop(dropped);
        assert_eq!(wake.generation(), 1);
        *peer.unsubscribe_on_tick.lock().unwrap() = vec![address.clone()];
        session.on_tick(&mut host, &url, 2).unwrap();
        assert_eq!(
            peer.take_calls(),
            [
                PeerCall::PublishAwareness(address.clone(), 2),
                PeerCall::Unsubscribe(vec![address.clone()]),
            ]
        );
        let mut observer = RoomAwareness::new(100).unwrap();
        for update in peer.awareness_updates.lock().unwrap().iter() {
            observer.apply_update(update, 2).unwrap();
        }
        assert!(observer.get_payload(dropped_id).is_none());
        assert!(remote().is_empty());

        let reopened = workspace.attach("p1", wake.clone()).unwrap();
        reopened.publish(caret("reopened"));
        assert_eq!(wake.generation(), 1);
        peer.push_event(remote_packet);
        session.on_tick(&mut host, &url, 3).unwrap();
        assert!(peer.take_calls().is_empty());
        assert!(reopened.remote()().is_empty());
        peer.push_event(joined);
        session.on_tick(&mut host, &url, 4).unwrap();
        assert_eq!(
            publications(&peer),
            vec![(address.clone(), 4), (address, 4)]
        );
    }

    #[test]
    fn remote_presence_follows_the_open_document_and_the_connection() {
        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, page("p1"), 0).unwrap();
        join(&mut bridge, &mut peer, page("p1"), 0);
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
        join(&mut bridge, &mut peer, page("p1"), 99);
        assert_eq!(publications(&recorder), vec![(page("p1"), 99)]);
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

    #[test]
    fn awareness_starts_after_subscribe_and_clears_when_access_ends() {
        let address = page("p1");
        for stopped in [
            PeerSyncEvent::Disconnected,
            PeerSyncEvent::AuthRequired { address: None },
            PeerSyncEvent::PermissionRevoked {
                address: Some(address.clone()),
            },
        ] {
            let recorder = RecordingPeer::default();
            let mut peer = recorder.handle();
            let mut bridge = AwarenessBridge::new(11);
            bridge.open(&mut peer, address.clone(), 0).unwrap();
            bridge.set_local(&mut peer, caret("a"), 1).unwrap();

            let mut other = RoomAwareness::new(22).unwrap();
            let update = PeerSyncEvent::Awareness {
                address: address.clone(),
                update_v1: other.set_local_payload(&caret("b"), 1).unwrap(),
            };
            assert!(!bridge.on_event(&mut peer, &update, 1).unwrap());
            assert!(recorder.take_calls().is_empty());

            bridge
                .on_event(
                    &mut peer,
                    &PeerSyncEvent::Subscribed {
                        addresses: vec![address.clone()],
                    },
                    2,
                )
                .unwrap();
            assert_eq!(
                recorder.take_calls(),
                [
                    PeerCall::RequestAwareness(address.clone()),
                    PeerCall::PublishAwareness(address.clone(), 2),
                ]
            );
            assert!(bridge.on_event(&mut peer, &update, 3).unwrap());
            assert_eq!(bridge.collaborators().len(), 1);

            bridge.on_event(&mut peer, &stopped, 4).unwrap();
            bridge.set_local(&mut peer, caret("c"), 100).unwrap();
            assert!(bridge.collaborators().is_empty());
            assert!(!bridge.on_event(&mut peer, &update, 101).unwrap());
            assert!(recorder.take_calls().is_empty());
        }
    }

    #[test]
    fn tick_reports_expired_collaborators_and_notifies_workspace_editor_without_remote_packets() {
        use blocksuite_playground_doc::awareness::AWARENESS_EXPIRE_TIMEOUT_MS;

        let recorder = RecordingPeer::default();
        let mut peer = recorder.handle();
        let address = page("p-expire");

        // 1. Direct AwarenessBridge::tick returns false before timeout and true when remote expires.
        let mut bridge = AwarenessBridge::new(11);
        bridge.open(&mut peer, address.clone(), 0).unwrap();
        join(&mut bridge, &mut peer, address.clone(), 0);
        let mut remote = RoomAwareness::new(22).unwrap();
        let update = PeerSyncEvent::Awareness {
            address: address.clone(),
            update_v1: remote.set_local_payload(&caret("b1"), 10).unwrap(),
        };
        assert!(bridge.on_event(&mut peer, &update, 10).unwrap());
        assert_eq!(bridge.collaborators().len(), 1);
        assert!(
            !bridge
                .tick(&mut peer, 10 + AWARENESS_EXPIRE_TIMEOUT_MS as i64 - 1)
                .unwrap()
        );
        assert_eq!(bridge.collaborators().len(), 1);
        assert!(
            bridge
                .tick(&mut peer, 10 + AWARENESS_EXPIRE_TIMEOUT_MS as i64)
                .unwrap()
        );
        assert!(bridge.collaborators().is_empty());

        // 2. WorkspaceAwareness::tick wakes attached editor and clears remote presence with 0 remote packets.
        let mut ws = WorkspaceAwareness::default();
        let handle = ws.workspace(scope("alice"), "ws-1".into());
        let editor = handle.attach("p-expire", SyncWake::default()).unwrap();
        let read_remote = editor.remote();
        let mut waiter = editor.changed.waiter();
        ws.on_event(
            &mut peer,
            &PeerSyncEvent::Subscribed {
                addresses: vec![address.clone()],
            },
            0,
        );
        ws.on_event(&mut peer, &update, 10);
        assert_eq!(read_remote().len(), 1);
        assert!(waiter.take());

        // Tick before timeout: collaborator stays and no spurious wake.
        ws.tick(&mut peer, 10 + AWARENESS_EXPIRE_TIMEOUT_MS as i64 - 1);
        assert_eq!(read_remote().len(), 1);
        assert!(!waiter.take());

        // Tick at timeout with zero new remote packets: collaborator expires and wakes editor.
        ws.tick(&mut peer, 10 + AWARENESS_EXPIRE_TIMEOUT_MS as i64);
        assert!(read_remote().is_empty());
        assert!(
            waiter.take(),
            "expiring silent collaborator on pure tick() must wake editor"
        );
    }

    #[test]
    fn tick_clears_expired_collaborator_and_wakes_editor_even_when_publish_fails() {
        use blocksuite_playground_doc::awareness::AWARENESS_EXPIRE_TIMEOUT_MS;

        use crate::remote::{
            PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteResult,
        };

        struct FailingPublishPeer<P> {
            inner: P,
            fail_publish: bool,
        }

        impl<P: DocumentPeer> DocumentPeer for FailingPublishPeer<P> {
            fn state(&self) -> PeerSyncState {
                self.inner.state()
            }
            fn pending_pushes(&self) -> usize {
                self.inner.pending_pushes()
            }
            fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.inner.load(address, now_ms)
            }
            fn diff(
                &mut self,
                address: DocAddress,
                state_vector_v1: Vec<u8>,
                now_ms: i64,
            ) -> RemoteResult<()> {
                self.inner.diff(address, state_vector_v1, now_ms)
            }
            fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
                self.inner.push(update, now_ms)
            }
            fn subscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
                self.inner.subscribe(addresses, now_ms)
            }
            fn unsubscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
                self.inner.unsubscribe(addresses, now_ms)
            }
            fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.inner.delete(address, now_ms)
            }
            fn discard(&mut self, address: &DocAddress) {
                self.inner.discard(address);
            }
            fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()> {
                self.inner.request_inventory(now_ms)
            }
            fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.inner.request_awareness(address, now_ms)
            }
            fn publish_awareness(
                &mut self,
                address: DocAddress,
                update_v1: Vec<u8>,
                now_ms: i64,
            ) -> RemoteResult<()> {
                if self.fail_publish {
                    return Err(RemoteError::TransientNetwork);
                }
                self.inner.publish_awareness(address, update_v1, now_ms)
            }
            fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
                self.inner.drain_events()
            }
            fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
                self.inner.on_input(input, now_ms)
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                self.inner.next_transport_action()
            }
        }

        let recorder = RecordingPeer::default();
        let mut peer = FailingPublishPeer {
            inner: recorder.handle(),
            fail_publish: false,
        };
        let address = page("p-expire-err");
        let mut ws = WorkspaceAwareness::default();
        let handle = ws.workspace(scope("alice"), "ws-1".into());
        let editor = handle.attach("p-expire-err", SyncWake::default()).unwrap();
        let read_remote = editor.remote();
        let mut waiter = editor.changed.waiter();

        ws.on_event(
            &mut peer,
            &PeerSyncEvent::Subscribed {
                addresses: vec![address.clone()],
            },
            0,
        );
        // Set local payload so tick() attempts local renewal at expiry time.
        editor.publish(caret("local-b1"));
        ws.tick(&mut peer, 5);

        let mut remote = RoomAwareness::new(22).unwrap();
        let update = PeerSyncEvent::Awareness {
            address,
            update_v1: remote.set_local_payload(&caret("remote-b1"), 10).unwrap(),
        };
        ws.on_event(&mut peer, &update, 10);
        assert_eq!(read_remote().len(), 1);
        assert!(waiter.take());

        // Inject publish_awareness failure on the exact tick where remote expires and local renews.
        peer.fail_publish = true;
        ws.tick(&mut peer, 10 + AWARENESS_EXPIRE_TIMEOUT_MS as i64);
        assert!(
            read_remote().is_empty(),
            "ghost collaborator must be cleared even if local renewal publish fails"
        );
        assert!(
            waiter.take(),
            "editor must still wake when remote expires and local renewal publish fails"
        );
    }
}
