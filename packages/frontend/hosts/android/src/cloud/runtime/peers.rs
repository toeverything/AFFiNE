//! The document peers of the Android cloud runtime and the workspace sessions that share them.
//!
//! The worker owns the socket, the credentials, and the timers of each peer. A workspace
//! session of the shell holds the same peer through a `RuntimePeer`: it pushes, loads, and
//! subscribes through it and reads the sync events that the worker forwards to it.

use std::sync::{Arc, Mutex, MutexGuard};

use affine_client::{
    auth::{AccountAccess, AuthEffect, ConnectionAuth},
    remote::{
        DocumentPeer, OpaqueEventLink, OpaqueLinkGuard, PeerInput, PeerTransportAction, PushUpdate,
        RemoteResult,
    },
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_mobile::host_sync_bridge::{CloudBinder, CloudBinding, CloudTarget, NoSocket};
use affine_store::{
    AccountScope, DocAddress, IdConverter, PeerSyncEvent, PeerSyncState, SpaceKind,
};
use serde_json::json;

use super::{
    CloudDispatch, PeerKey, Worker, WorkerMsg, WsFrame, active_opaque_events, current_dispatch,
    events,
};

impl Worker {
    pub(super) fn connect_workspace(
        &mut self,
        scope: AccountScope,
        workspace_id: String,
        now_ms: i64,
    ) {
        let key = PeerKey {
            scope,
            workspace_id,
        };
        // A workspace session that holds the peer keeps it; the connect opens its socket again.
        let slot = self
            .peers
            .get(&key)
            .cloned()
            .unwrap_or_else(|| new_slot(&key));
        self.attach_peer(key, slot, now_ms);
    }

    /// Connect `slot` as the peer of `key` with the access token of its account.
    pub(super) fn attach_peer(&mut self, key: PeerKey, slot: SharedPeer, now_ms: i64) {
        let access = self.auth.workspace_access(&key.scope, &key.workspace_id);
        if access == AccountAccess::Sealed {
            set_opaque_link_enabled(&slot, false);
            self.apply(vec![AuthEffect::Seal {
                scope: key.scope,
                workspace_id: Some(key.workspace_id),
            }]);
            return;
        }
        set_opaque_link_enabled(&slot, access == AccountAccess::Active);
        let token = self.auth.access_token(&key.scope).map(str::to_owned);
        let auth = ConnectionAuth::Native(token.as_deref());
        // A second connect of the same workspace of the same account replaces its socket.
        self.sockets.close(&key);
        {
            let mut held = lock(&slot);
            let _ = held.peer.on_input(PeerInput::Connect(auth), now_ms);
            self.sockets.pump(&key, &mut held.peer);
        }
        self.peers.insert(key, slot);
        self.emit_peer_count();
    }

    /// Drop the peer of a workspace session that left its workspace, unless another peer took
    /// its key since.
    pub(super) fn release_peer(&mut self, key: &PeerKey, slot: &SharedPeer) {
        if self
            .peers
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, slot))
        {
            if let Some(removed) = self.peers.remove(key) {
                close_opaque_link(&removed);
            }
            self.sockets.close(key);
            self.emit_peer_count();
        }
    }

    /// Send the frames and the events that the calls of a workspace session queued.
    pub(super) fn pump_peer(&mut self, key: &PeerKey) {
        let Some(slot) = self.peers.get(key).cloned() else {
            return;
        };
        self.sockets.pump(key, &mut lock(&slot).peer);
        self.drain_peer(key);
    }

    /// Tell the host how many workspaces are connected, so it ticks only while one is.
    pub(super) fn emit_peer_count(&self) {
        self.emit(json!({ "type": "syncPeers", "count": self.peers.len() }));
    }

    pub(super) fn socket(&mut self, connection: u64, frame: &WsFrame, now_ms: i64) {
        let Some(key) = self.sockets.owner(connection).cloned() else {
            return;
        };
        let Some(slot) = self.peers.get(&key).cloned() else {
            return;
        };
        let (state, pending) = {
            let mut held = lock(&slot);
            let _ = self
                .sockets
                .deliver(connection, frame, &mut held.peer, now_ms);
            (
                format!("{:?}", held.peer.state()),
                held.peer.pending_pushes(),
            )
        };
        self.emit(json!({
            "type": "workspaceSync",
            "origin": key.scope.origin.as_str(),
            "userId": key.scope.user_id,
            "workspaceId": key.workspace_id,
            "connection": connection,
            "state": state,
            "pendingPushes": pending,
        }));
        self.drain_peer(&key);
    }

    /// Send the events of a peer to the shell.
    pub(super) fn drain_peer(&mut self, key: &PeerKey) {
        let Some(slot) = self.peers.get(key).cloned() else {
            return;
        };
        let events = lock(&slot).peer.drain_events();
        // The map and this call hold the slot; a third holder is the workspace session.
        if Arc::strong_count(&slot) > 2 {
            lock(&slot).inbox.extend(events.iter().cloned());
        }
        for event in events {
            if !self.on_peer_event(key, &event) {
                return;
            }
        }
    }

    /// Send one peer event to the shell, and return `false` when the event closed the peer.
    ///
    /// An expired session asks the account to sign in again. A revoked permission for one
    /// document keeps the workspace connected. A revoked permission for the workspace seals it,
    /// stops its sync, and closes its socket.
    pub(super) fn on_peer_event(&mut self, key: &PeerKey, event: &PeerSyncEvent) -> bool {
        self.emit(events::peer_event(key, event));
        match event {
            PeerSyncEvent::AuthRequired { .. } => {
                self.auth.on_session_expired(&key.scope);
                self.set_scope_opaque_links_enabled(&key.scope, None, false);
                self.emit_account(&key.scope);
            }
            PeerSyncEvent::PermissionRevoked { address: None } => {
                let effects = self
                    .auth
                    .on_permission_revoked(&key.scope, Some(&key.workspace_id));
                self.apply(effects);
                if let Some(removed) = self.peers.remove(key) {
                    close_opaque_link(&removed);
                    self.sockets.close(key);
                    self.emit_peer_count();
                }
                return false;
            }
            _ => {}
        }
        true
    }

    pub(super) fn set_scope_opaque_links_enabled(
        &self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        enabled: bool,
    ) {
        for (key, slot) in &self.peers {
            if key.scope == *scope && workspace_id.is_none_or(|id| key.workspace_id == id) {
                set_opaque_link_enabled(slot, enabled);
            }
        }
    }
}

/// A document peer of the runtime and the sync events that it keeps for a workspace session.
pub(crate) struct PeerSlot {
    peer: LegacyDocumentPeer,
    /// Events for the workspace session that holds the slot.
    inbox: Vec<PeerSyncEvent>,
    /// Dropping this guard closes the custom event link immediately on release, seal, or sign-out.
    opaque_guard: Option<OpaqueLinkGuard>,
}

/// A peer that the worker and one workspace session of the shell share.
pub(crate) type SharedPeer = Arc<Mutex<PeerSlot>>;

pub(super) fn lock(slot: &SharedPeer) -> MutexGuard<'_, PeerSlot> {
    slot.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn close_opaque_link(slot: &SharedPeer) {
    lock(slot).opaque_guard = None;
}

pub(super) fn set_opaque_link_enabled(slot: &SharedPeer, enabled: bool) {
    if let Some(guard) = lock(slot).opaque_guard.as_ref() {
        guard.set_enabled(enabled);
    }
}

pub(super) fn peer_of<'a>(held: &'a mut MutexGuard<'_, PeerSlot>) -> &'a mut LegacyDocumentPeer {
    &mut held.peer
}

fn new_slot(key: &PeerKey) -> SharedPeer {
    let link = active_opaque_events().link(&key.scope, &key.workspace_id);
    new_slot_with_link(key, link)
}

pub(super) fn new_slot_with_link(key: &PeerKey, link: OpaqueEventLink) -> SharedPeer {
    let opaque_guard = Some(link.guard());
    Arc::new(Mutex::new(PeerSlot {
        peer: LegacyDocumentPeer::new(
            key.scope.clone(),
            SpaceKind::Workspace(key.workspace_id.clone()),
            IdConverter::new(key.workspace_id.clone()),
        )
        .with_opaque_events(link),
        inbox: Vec::new(),
        opaque_guard,
    }))
}

/// The document peer of a workspace session of the shell: the runtime's peer of the same
/// account and workspace. The session pushes, loads, and subscribes through it and reads the
/// events that the worker forwards. The worker connects, authenticates, and ticks the peer and
/// sends its frames, so the session's transport calls do nothing.
struct RuntimePeer {
    key: PeerKey,
    slot: SharedPeer,
    dispatch: Option<Arc<CloudDispatch>>,
}

impl RuntimePeer {
    /// Attach the peer to the runtime once one runs, then ask the worker to send the frames
    /// and the events that the last call queued.
    fn flush(&mut self) {
        if self.dispatch.is_none() {
            self.dispatch = current_dispatch();
            if let Some(dispatch) = &self.dispatch {
                dispatch.send_msg(WorkerMsg::AttachPeer {
                    key: self.key.clone(),
                    slot: self.slot.clone(),
                });
            }
        }
        if let Some(dispatch) = &self.dispatch {
            dispatch.send_msg(WorkerMsg::PumpPeer(self.key.clone()));
        }
    }

    fn call<R>(&mut self, f: impl FnOnce(&mut LegacyDocumentPeer) -> R) -> R {
        let out = f(&mut lock(&self.slot).peer);
        self.flush();
        out
    }
}

impl DocumentPeer for RuntimePeer {
    fn state(&self) -> PeerSyncState {
        lock(&self.slot).peer.state()
    }

    fn pending_pushes(&self) -> usize {
        lock(&self.slot).peer.pending_pushes()
    }

    fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.load(address, now_ms))
    }

    fn diff(
        &mut self,
        address: DocAddress,
        state_vector_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        self.call(|peer| peer.diff(address, state_vector_v1, now_ms))
    }

    fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.push(update, now_ms))
    }

    fn subscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.subscribe(addresses, now_ms))
    }

    fn unsubscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.unsubscribe(addresses, now_ms))
    }

    fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.delete(address, now_ms))
    }

    fn discard(&mut self, address: &DocAddress) {
        lock(&self.slot).peer.discard(address);
    }

    fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.request_inventory(now_ms))
    }

    fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
        self.call(|peer| peer.request_awareness(address, now_ms))
    }

    fn publish_awareness(
        &mut self,
        address: DocAddress,
        update_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        self.call(|peer| peer.publish_awareness(address, update_v1, now_ms))
    }

    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        let mut held = lock(&self.slot);
        if self.dispatch.is_none() {
            // Without a runtime no worker drains the peer.
            return held.peer.drain_events();
        }
        std::mem::take(&mut held.inbox)
    }

    fn on_input(&mut self, _input: PeerInput<'_>, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

/// Binds each cloud workspace that the shell mounts to a peer of the running runtime, keyed by
/// account and workspace. Without a runtime the workspace mounts offline and keeps its pushes
/// in SQLite; its peer attaches at its next call once a runtime runs.
pub fn shell_cloud_binder() -> CloudBinder {
    Box::new(|target: &CloudTarget<'_>| {
        let key = PeerKey {
            scope: target.scope.clone(),
            workspace_id: target.space_id.to_owned(),
        };
        let slot = new_slot(&key);
        let mut peer = RuntimePeer {
            key: key.clone(),
            slot: slot.clone(),
            dispatch: None,
        };
        peer.flush();
        Some(CloudBinding {
            peer: Box::new(peer),
            transport: Arc::new(Mutex::new(NoSocket)),
            url: target.scope.origin.as_str().to_owned(),
            release: Some(Box::new(move || {
                if let Some(dispatch) = current_dispatch() {
                    dispatch.send_msg(WorkerMsg::ReleasePeer { key, slot });
                }
            })),
        })
    })
}
