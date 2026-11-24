//! The document peers of the Android cloud runtime and the workspace sessions that share them.
//!
//! The worker owns the socket, the credentials, and the timers of each peer. A workspace
//! session of the shell holds the same peer through a `RuntimePeer`: it pushes, loads, and
//! subscribes through it and reads the sync events that the worker forwards to it.

use std::sync::{Arc, Mutex, MutexGuard, Weak};

use affine_client::{
    auth::{
        AccountAccess, AuthEffect, ConnectionAuth, NativeCredential, NativeRefresh, TokenStamp,
    },
    remote::{
        DocumentPeer, OpaqueEventLink, OpaqueLinkGuard, PeerInput, PeerTransportAction, PushUpdate,
        RemoteResult,
    },
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_mobile::host_sync_bridge::{CloudBinder, CloudBinding, CloudTarget, NoSocket};
use affine_mobile_cloud::{
    auth::{PeerAuth, sync_event, sync_state},
    inbox::PeerInbox,
};
use affine_store::{
    AccountScope, DocAddress, IdConverter, PeerSyncEvent, PeerSyncState, SpaceKind,
};
use serde_json::json;

use super::{
    AndroidCloudMobileHost, CloudDispatch, HostCallKind, PeerKey, Worker, WorkerMsg, WsFrame,
    active_opaque_events, current_dispatch, events,
};

impl Worker {
    pub(super) fn connect_workspace(
        &mut self,
        scope: AccountScope,
        workspace_id: String,
        now_ms: i64,
        token: Option<NativeCredential>,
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
        self.attach_peer(key, slot, now_ms, token, true);
    }

    /// Connect `slot` as the peer of `key` with the access token of its account.
    pub(super) fn attach_peer(
        &mut self,
        key: PeerKey,
        slot: SharedPeer,
        now_ms: i64,
        token: Option<NativeCredential>,
        restart: bool,
    ) {
        let access = self.auth.workspace_access(&key.scope, &key.workspace_id);
        if access == AccountAccess::Sealed {
            set_opaque_link_enabled(&slot, false);
            self.apply(vec![AuthEffect::Seal {
                scope: key.scope,
                workspace_id: Some(key.workspace_id),
            }]);
            return;
        }
        if let Some(previous) = self.peers.get(&key)
            && !Arc::ptr_eq(previous, &slot)
        {
            retire_opaque_link(previous);
            self.sockets.close(&key);
        }
        let token = token.filter(|token| !token.expires_within(now_ms, 0));
        let mut held = lock(&slot);
        if let Some(guard) = &held.opaque_guard {
            let dispatch = self.dispatch.clone();
            let key = key.clone();
            let slot = Arc::downgrade(&slot);
            guard.set_outbound_wake(move |connection| {
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send_msg(WorkerMsg::PumpPeer {
                        key: key.clone(),
                        slot: slot.clone(),
                        connection: Some(connection),
                    });
                }
            });
        }
        let ready = held.peer.state() == PeerSyncState::Ready;
        let needs_restart =
            restart && token.is_some() && held.peer.state() != PeerSyncState::Offline;
        if needs_restart || (!ready && token.is_none()) {
            held.auth.stop();
            let _ = held.peer.on_input(
                PeerInput::CredentialsChanged(ConnectionAuth::SignedOut),
                now_ms,
            );
            self.sockets.close(&key);
        }
        if let Some(token) = token {
            held.drive(Some(token.stamp), |peer| {
                let _ = peer.on_input(
                    PeerInput::Connect(ConnectionAuth::Native(Some(&token.access_token))),
                    now_ms,
                );
                self.sockets.pump(&key, peer);
            });
        }
        drop(held);
        set_opaque_link_enabled(&slot, access == AccountAccess::Active);
        self.peers.insert(key, slot);
        self.emit_peer_count();
    }

    #[cfg(test)]
    pub(super) fn connect_cached_workspace(
        &mut self,
        scope: AccountScope,
        workspace_id: String,
        now_ms: i64,
    ) {
        let token = self.auth.native_credential(&scope);
        self.connect_workspace(scope, workspace_id, now_ms, token);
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
                retire_opaque_link(&removed);
            }
            self.sockets.close(key);
            self.emit_peer_count();
        }
    }

    /// Send the frames and the events that the calls of a workspace session queued.
    pub(super) fn pump_peer(
        &mut self,
        key: &PeerKey,
        source: &WeakPeer,
        connection: Option<u64>,
    ) -> bool {
        let Some(slot) = self.peers.get(key) else {
            return false;
        };
        if !std::ptr::eq(Arc::as_ptr(slot), source.as_ptr()) {
            return false;
        }
        let mut held = lock(slot);
        if let Some(connection) = connection {
            if held.peer.connection_epoch() != connection
                || held.peer.state() != PeerSyncState::Ready
            {
                return false;
            }
            held.peer.flush_opaque(self.now_ms);
        }
        let stamp = self
            .auth
            .native_credential(&key.scope)
            .map(|token| token.stamp);
        held.drive(stamp, |peer| self.sockets.pump(key, peer));
        drop(held);
        self.drain_peer(key);
        true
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
        let stamp = self
            .auth
            .native_credential(&key.scope)
            .map(|token| token.stamp);
        let (state, pending) = {
            let mut held = lock(&slot);
            held.drive(stamp, |peer| {
                let _ = self.sockets.deliver(connection, frame, peer, now_ms);
            });
            (
                format!("{:?}", sync_state(held.peer.state())),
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
        let (events, wake) = {
            let mut held = lock(&slot);
            let events: Vec<_> = held
                .peer
                .drain_events()
                .into_iter()
                .map(sync_event)
                .collect();
            held.auth.collect_rejection();
            // The map and this call hold the slot. A third holder is the workspace session.
            let wake = if Arc::strong_count(&slot) > 2 {
                held.inbox.extend(&events)
            } else {
                None
            };
            (events, wake)
        };
        if let Some(wake) = wake {
            wake();
        }
        if lock(&slot).auth.rejected().is_some() {
            set_opaque_link_enabled(&slot, false);
        }
        for event in events {
            if !self.on_peer_event(key, &event) {
                return;
            }
        }
    }

    /// Send one peer event to the shell, and return `false` when the event closed the peer.
    ///
    /// A revoked permission for one
    /// document keeps the workspace connected. A revoked permission for the workspace seals it,
    /// stops its sync, and closes its socket.
    pub(super) fn on_peer_event(&mut self, key: &PeerKey, event: &PeerSyncEvent) -> bool {
        if !matches!(event, PeerSyncEvent::AuthRequired { .. }) {
            self.host
                .post(HostCallKind::Event(events::peer_event_json(key, event)));
        }
        match event {
            PeerSyncEvent::AuthRequired { .. } => {
                if let Some(slot) = self.peers.get(key) {
                    let mut held = lock(slot);
                    held.auth.reject();
                    drop(held);
                    set_opaque_link_enabled(slot, false);
                }
            }
            PeerSyncEvent::PermissionRevoked { address: None } => {
                let effects = self
                    .auth
                    .on_permission_revoked(&key.scope, Some(&key.workspace_id));
                self.apply(effects);
                if let Some(removed) = self.peers.remove(key) {
                    retire_opaque_link(&removed);
                    self.sockets.close(key);
                    self.emit_peer_count();
                }
                return false;
            }
            _ => {}
        }
        true
    }

    pub(super) async fn refresh_peer(&mut self, key: &PeerKey, now_ms: i64) {
        let Some(observed) = self
            .peers
            .get(key)
            .and_then(|slot| lock(slot).auth.rejected())
        else {
            return;
        };
        if let Ok(token) = self
            .renew(&key.scope, observed, now_ms, NativeRefresh::Rejected)
            .await
        {
            self.resume_scope(&key.scope, Some(&token.access_token), now_ms);
        }
    }

    pub(super) fn tick_peer(&mut self, key: &PeerKey, now_ms: i64) {
        let Some(slot) = self.peers.get(key) else {
            return;
        };
        let token = self.auth.native_credential(&key.scope);
        let mut held = lock(slot);
        let live = token
            .as_ref()
            .is_some_and(|token| !token.expires_within(now_ms, 0));
        if held.auth.rejected().is_none() && (live || held.peer.state() == PeerSyncState::Ready) {
            held.drive(token.map(|token| token.stamp), |peer| {
                let _ = self.sockets.tick(key, peer, now_ms);
            });
        }
        drop(held);
        self.drain_peer(key);
    }

    pub(super) fn resume_scope(&mut self, scope: &AccountScope, token: Option<&str>, now_ms: i64) {
        let credential = self.auth.native_credential(scope);
        for (key, slot) in &self.peers {
            if key.scope != *scope
                || self.auth.workspace_access(scope, &key.workspace_id) == AccountAccess::Sealed
            {
                continue;
            }
            let mut held = lock(slot);
            let stamp = credential.as_ref().map(|token| token.stamp);
            if held.auth.rejected().is_some() && held.auth.rejected() == stamp {
                continue;
            }
            let eligible = credential
                .as_ref()
                .is_none_or(|token| !token.expires_within(now_ms, 0));
            if !eligible && held.peer.state() != PeerSyncState::Ready {
                continue;
            }
            if let Some(guard) = held.opaque_guard.as_ref() {
                guard.set_enabled(true);
            }
            let renewed = stamp.is_some_and(|stamp| held.auth.adopt(stamp));
            let needs_connect =
                renewed || (stamp.is_some() && held.peer.state() == PeerSyncState::Offline);
            let changed_session = held
                .auth
                .connected_with()
                .zip(stamp)
                .is_some_and(|(old, new)| old.session_epoch != new.session_epoch);
            held.drive(stamp, |peer| {
                if changed_session {
                    let _ = peer.on_input(
                        PeerInput::CredentialsChanged(ConnectionAuth::SignedOut),
                        now_ms,
                    );
                }
                let auth = ConnectionAuth::Native(token);
                let _ = peer.on_input(PeerInput::CredentialsChanged(auth), now_ms);
                if needs_connect || changed_session {
                    let _ = peer.on_input(PeerInput::Connect(auth), now_ms);
                }
                self.sockets.pump(key, peer);
            });
        }
    }

    pub(super) fn stop_scope(&mut self, scope: &AccountScope) {
        self.set_scope_opaque_links_enabled(scope, None, false);
        for (key, slot) in &self.peers {
            if key.scope == *scope {
                let mut held = lock(slot);
                held.auth.stop();
                let _ = held.peer.on_input(
                    PeerInput::CredentialsChanged(ConnectionAuth::SignedOut),
                    self.now_ms,
                );
                self.sockets.close(key);
            }
        }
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
    auth: PeerAuth<TokenStamp>,
    /// Events for the workspace session that holds the slot.
    inbox: PeerInbox,
    /// Dropping this guard closes the custom event link immediately on release, seal, or sign-out.
    opaque_guard: Option<OpaqueLinkGuard>,
}

impl PeerSlot {
    fn drive(&mut self, stamp: Option<TokenStamp>, update: impl FnOnce(&mut LegacyDocumentPeer)) {
        update(&mut self.peer);
        self.auth.opened(self.peer.connection_epoch(), stamp);
    }
}

/// A peer that the worker and one workspace session of the shell share.
pub(crate) type SharedPeer = Arc<Mutex<PeerSlot>>;
pub(crate) type WeakPeer = Weak<Mutex<PeerSlot>>;

pub(super) fn lock(slot: &SharedPeer) -> MutexGuard<'_, PeerSlot> {
    slot.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn retire_opaque_link(slot: &SharedPeer) {
    let (guard, (link, replies)) = {
        let mut held = lock(slot);
        (held.opaque_guard.take(), held.peer.take_opaque_events())
    };
    if let Some(link) = link {
        link.set_ready(0);
    }
    drop(replies);
    drop(guard);
}

pub(super) fn set_opaque_link_enabled(slot: &SharedPeer, enabled: bool) {
    if let Some(guard) = lock(slot).opaque_guard.as_ref() {
        guard.set_enabled(enabled);
    }
}

#[cfg(test)]
pub(super) fn test_peer(held: &mut PeerSlot) -> &mut LegacyDocumentPeer {
    &mut held.peer
}

fn new_slot(key: &PeerKey) -> SharedPeer {
    let link = active_opaque_events().link(&key.scope, &key.workspace_id);
    new_slot_with_link(key, link)
}

pub(super) fn new_slot_with_link(key: &PeerKey, link: OpaqueEventLink) -> SharedPeer {
    let opaque_guard = Some(link.guard());
    let auth = PeerAuth::default();
    let notify = auth.signal();
    Arc::new(Mutex::new(PeerSlot {
        peer: LegacyDocumentPeer::new(
            key.scope.clone(),
            SpaceKind::Workspace(key.workspace_id.clone()),
            IdConverter::new(key.workspace_id.clone()),
        )
        .with_opaque_events(link)
        .with_auth_signal(Arc::new(move |_| notify())),
        auth,
        inbox: PeerInbox::default(),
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
            dispatch.send_msg(WorkerMsg::PumpPeer {
                key: self.key.clone(),
                slot: Arc::downgrade(&self.slot),
                connection: None,
            });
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
        sync_state(lock(&self.slot).peer.state())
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
        held.inbox.drain()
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
        let wake = target.wake.clone();
        lock(&slot).inbox.set_wake(Arc::new(move || wake.wake()));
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
            blob_ports: Some(Box::new(|| Box::new(AndroidCloudMobileHost::active()))),
            release: Some(Box::new(move || {
                if let Some(dispatch) = current_dispatch() {
                    dispatch.send_msg(WorkerMsg::ReleasePeer { key, slot });
                }
            })),
        })
    })
}
