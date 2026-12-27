//! Document peer binding for a workspace session.

use affine_store::{
    DocAddress, PeerSyncEvent, PeerSyncState,
    workspace_db::{TableDocId, USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES},
};

use crate::{
    ClientError, ClientResult, HostBridge, WsHandle,
    blob_ingest::BlobUploadState,
    doc_sync::WsEvent,
    remote::{DocumentPeer, PeerInput, PeerTransportAction},
    session::{WorkspaceSession, WorkspaceSyncStatus},
    space_sync::AwarenessWorkspace,
};

impl WorkspaceSession {
    pub fn document_peer(&self) -> Option<&dyn DocumentPeer> {
        self.sync.as_deref()
    }

    /// Get the presence attachment point of this workspace connection.
    pub fn awareness_workspace(&self) -> Option<AwarenessWorkspace> {
        self.sync.as_ref()?;
        Some(
            self.awareness
                .workspace(self.sync_scope.clone()?, self.space_id.clone()),
        )
    }

    pub fn doc_address(&self, local_id: &str) -> Option<DocAddress> {
        DocAddress::from_workspace_storage_key(self.sync_scope.clone()?, &self.space_id, local_id)
    }

    pub(crate) fn local_peer_id(&self, address: &DocAddress) -> Option<String> {
        address.workspace_storage_key(self.sync_scope.as_ref()?, &self.space_id)
    }

    pub(crate) fn is_sync_ready(&self) -> bool {
        self.sync
            .as_ref()
            .is_some_and(|peer| peer.state() == PeerSyncState::Ready)
    }

    /// Record a load that the host peer started for this workspace.
    pub fn record_peer_load_started(&mut self, address: &DocAddress) {
        if self.is_sync_ready()
            && let Some(id) = self.local_peer_id(address)
            && !self.doc_sync.is_permanently_deleted(&id)
        {
            self.doc_sync.mark_load_in_flight(&id);
        }
    }

    /// Return `true` when `doc_id` is settled on the remote server for this session.
    ///
    /// Requires a `Ready` peer and completed initial sync for both the workspace root (`space_id`)
    /// and `db$docProperties`. Open documents must have a `Synced` `DocSyncCoordinator` entry
    /// without remote work. Unopened documents must have no local unpushed or unhydrated state
    /// and either no entry (a remote document that this session has not opened), a `Synced` entry
    /// without remote work, or an `Idle` entry without remote work that came from a confirmed
    /// server state (acknowledged pushes that a reopened session restored from SQLite, or a
    /// completed load that `reset_sync` or a disconnect returned to `Idle`).
    pub fn is_doc_settled_on_server(&self, doc_id: &str) -> bool {
        const DOC_PROPERTIES_DOC_ID: &str = "db$docProperties";

        if doc_id.is_empty() || !self.is_sync_ready() {
            return false;
        }
        let root_ready = self.doc_sync.is_synced(&self.space_id)
            && !self.doc_sync.is_load_in_flight(&self.space_id);
        let doc_props_ready = (self.doc_sync.is_synced(DOC_PROPERTIES_DOC_ID)
            || self.doc_sync.is_missing_on_server(DOC_PROPERTIES_DOC_ID))
            && !self.doc_sync.is_load_in_flight(DOC_PROPERTIES_DOC_ID);
        if !root_ready || !doc_props_ready {
            return false;
        }
        if self.unopened_unpushed_docs.contains_key(doc_id)
            || self
                .unhydrated_pending_deltas
                .get(doc_id)
                .is_some_and(|deltas| !deltas.is_empty())
        {
            return false;
        }
        let is_open = self.open_docs.contains_key(doc_id);
        self.doc_sync
            .is_entry_settled_on_server(doc_id, is_open)
            .unwrap_or(!is_open)
    }

    /// Return local document IDs for every managed workspace table (5 `db$` + 3 `userdata$`).
    pub(crate) fn managed_workspace_table_ids(&self) -> Vec<String> {
        WORKSPACE_DB_TABLE_NAMES
            .iter()
            .map(|&table| TableDocId::Db(table))
            .chain(
                USERDATA_TABLE_NAMES
                    .iter()
                    .map(|&table| TableDocId::Userdata(table)),
            )
            .map(|table| table.local_doc_id(&self.user_id))
            .collect()
    }

    pub fn sync_status(&self) -> WorkspaceSyncStatus {
        if self.sync_scope.is_none() {
            return WorkspaceSyncStatus::Offline;
        }
        let pending_blobs = self
            .blobs
            .values()
            .filter(|(record, _)| record.upload_state != BlobUploadState::Uploaded)
            .count();
        let pending_updates = self.sync.as_ref().map_or(0, |peer| peer.pending_pushes())
            + self.doc_sync.pending_unqueued_operation_count()
            + pending_blobs;
        match self
            .sync
            .as_ref()
            .map_or(PeerSyncState::Offline, |peer| peer.state())
        {
            PeerSyncState::Offline if pending_updates == 0 => WorkspaceSyncStatus::Offline,
            PeerSyncState::Offline => WorkspaceSyncStatus::OfflineWithPending { pending_updates },
            PeerSyncState::Ready if self.catalog_progress().is_none() && pending_updates == 0 => {
                WorkspaceSyncStatus::Synced
            }
            PeerSyncState::Ready => match self.workspace_sync_progress(&[]) {
                Some(
                    crate::WorkspaceSyncProgress::Failed | crate::WorkspaceSyncProgress::RootFailed,
                ) => WorkspaceSyncStatus::Failed { pending_updates },
                Some(crate::WorkspaceSyncProgress::Synced) if pending_updates == 0 => {
                    WorkspaceSyncStatus::Synced
                }
                _ => WorkspaceSyncStatus::Syncing { pending_updates },
            },
            PeerSyncState::Connecting => WorkspaceSyncStatus::Connecting,
            PeerSyncState::ReconnectScheduled { next_attempt_at_ms } => {
                WorkspaceSyncStatus::ReconnectScheduled {
                    next_attempt_at_ms,
                    pending_updates,
                }
            }
            PeerSyncState::AuthRequired => WorkspaceSyncStatus::AuthRequired,
            PeerSyncState::PermissionRevoked => WorkspaceSyncStatus::PermissionRevoked,
        }
    }

    pub fn connect_sync(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(scope) = &self.sync_scope else {
            return Ok(());
        };
        let peer = self.sync.as_mut().ok_or(ClientError::MissingDocumentPeer)?;
        if !scope.origin.matches_transport_endpoint(url) {
            return Err(ClientError::SyncOriginMismatch);
        }
        peer.on_input(PeerInput::Connect(self.auth.connection_auth()), now_ms)?;
        self.flush_peer(host, url, now_ms)
    }

    /// Install credentials for this account and notify its peer before it can reconnect.
    /// A browser uses its current cookie when `access_token` is `None`.
    pub fn refresh_sync_credentials(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        access_token: Option<String>,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.validate_sync_origin(url)?;
        self.auth.set_access_token(access_token);
        self.update_peer_credentials(host, url, now_ms)
    }

    /// Cancel sync for this account while retaining its pending writes.
    pub fn sign_out_sync(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.validate_sync_origin(url)?;
        self.auth.clear_session();
        self.catalog_end_connection(Some(false));
        self.doc_sync.on_disconnected();
        if let Some(peer) = self.sync.as_deref_mut() {
            self.awareness
                .on_event(peer, &PeerSyncEvent::Disconnected, now_ms);
        }
        self.update_peer_credentials(host, url, now_ms)
    }

    /// Reset per-document sync state and re-request remote inventory and incremental loads for the
    /// workspace root, userdata tables, and open documents.
    pub fn reset_sync(&mut self, doc_ids: &[String], now_ms: i64) -> ClientResult<()> {
        if self.sync_scope.is_none() {
            return Ok(());
        }
        self.doc_sync.reset_sync();
        if let Some(peer) = &mut self.sync
            && peer.state() == PeerSyncState::Ready
        {
            if peer.request_inventory(now_ms).is_ok() {
                self.doc_sync.on_invalidation_repair_started();
            } else {
                self.doc_sync.on_doc_invalidated(now_ms);
            }
        } else {
            return Ok(());
        }
        let root_id = self.space_id.clone();
        self.ensure_loaded_doc_synced(&root_id, now_ms);
        for table_id in self.managed_workspace_table_ids() {
            self.ensure_loaded_doc_synced(&table_id, now_ms);
        }
        if let Some(active) = self.active_doc_id.clone() {
            self.ensure_loaded_doc_synced(&active, now_ms);
        }
        for doc_id in doc_ids {
            self.ensure_loaded_doc_synced(doc_id, now_ms);
        }
        Ok(())
    }

    fn update_peer_credentials(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        if let Some(peer) = &mut self.sync {
            peer.on_input(
                PeerInput::CredentialsChanged(self.auth.connection_auth()),
                now_ms,
            )?;
        }
        self.flush_peer(host, url, now_ms)
    }

    fn validate_sync_origin(&self, url: &str) -> ClientResult<()> {
        if self
            .sync_scope
            .as_ref()
            .is_some_and(|scope| scope.origin.matches_transport_endpoint(url))
        {
            Ok(())
        } else {
            Err(ClientError::SyncOriginMismatch)
        }
    }

    pub fn on_ws_open(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.on_peer_input(host, url, PeerInput::Opened, now_ms)
    }

    pub fn on_ws_text(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        frame: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.on_peer_input(host, url, PeerInput::Text(frame), now_ms)
    }

    pub fn on_ws_binary(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        frame: &[u8],
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.on_peer_input(host, url, PeerInput::Binary(frame), now_ms)
    }

    /// Report the loss of the current connection. Without a current connection the report is
    /// late and changes nothing.
    pub fn on_ws_error(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        reason: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.ws_handle.take().is_none() {
            return Ok(Vec::new());
        }
        self.on_peer_input(host, url, PeerInput::TransportLost(reason), now_ms)
    }

    /// [`Self::on_ws_open`] for the connection `handle`. Events of a replaced connection are
    /// ignored, so a late event never changes the state of the current one.
    pub fn on_ws_open_for(
        &mut self,
        host: &mut dyn HostBridge,
        handle: WsHandle,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.ws_handle != Some(handle) {
            return Ok(Vec::new());
        }
        self.on_ws_open(host, url, now_ms)
    }

    /// [`Self::on_ws_text`] for the connection `handle`.
    pub fn on_ws_text_for(
        &mut self,
        host: &mut dyn HostBridge,
        handle: WsHandle,
        url: &str,
        frame: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.ws_handle != Some(handle) {
            return Ok(Vec::new());
        }
        self.on_ws_text(host, url, frame, now_ms)
    }

    /// [`Self::on_ws_binary`] for the connection `handle`.
    pub fn on_ws_binary_for(
        &mut self,
        host: &mut dyn HostBridge,
        handle: WsHandle,
        url: &str,
        frame: &[u8],
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.ws_handle != Some(handle) {
            return Ok(Vec::new());
        }
        self.on_ws_binary(host, url, frame, now_ms)
    }

    /// [`Self::on_ws_error`] for the connection `handle`.
    pub fn on_ws_error_for(
        &mut self,
        host: &mut dyn HostBridge,
        handle: WsHandle,
        url: &str,
        reason: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.ws_handle != Some(handle) {
            return Ok(Vec::new());
        }
        self.on_ws_error(host, url, reason, now_ms)
    }

    /// Give a batch of events of the connection `handle` to the session in their order. A frame
    /// that fails does not stop the batch: every later event still arrives, and the first
    /// error comes back with the sync events of the whole batch.
    pub fn on_ws_events_for(
        &mut self,
        host: &mut dyn HostBridge,
        handle: WsHandle,
        url: &str,
        events: impl IntoIterator<Item = WsEvent>,
        now_ms: i64,
    ) -> (Vec<PeerSyncEvent>, ClientResult<()>) {
        let mut synced = Vec::new();
        let mut first_error = Ok(());
        for event in events {
            let delivered = match event {
                WsEvent::Open => self.on_ws_open_for(host, handle, url, now_ms),
                WsEvent::Text(frame) => self.on_ws_text_for(host, handle, url, &frame, now_ms),
                WsEvent::Binary(frame) => self.on_ws_binary_for(host, handle, url, &frame, now_ms),
                WsEvent::Closed(reason) => self.on_ws_error_for(host, handle, url, &reason, now_ms),
            };
            match delivered {
                Ok(events) => synced.extend(events),
                Err(error) if first_error.is_ok() => first_error = Err(error),
                Err(_) => {}
            }
        }
        (synced, first_error)
    }

    pub fn on_tick(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.flush_page_edits(now_ms, false)?;
        self.on_peer_input(host, url, PeerInput::Tick, now_ms)
    }

    fn on_peer_input(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        input: PeerInput<'_>,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        if self.sync.is_none() {
            return Ok(Vec::new());
        }
        self.validate_sync_origin(url)?;
        let peer = self.sync.as_mut().ok_or(ClientError::MissingDocumentPeer)?;
        let tick = matches!(input, PeerInput::Tick);
        if tick {
            self.awareness.close_dropped(peer.as_mut(), now_ms);
        }
        peer.on_input(input, now_ms)?;
        if tick {
            self.poll_invalidation_repair(now_ms);
        }
        let events = self.process_sync_events(now_ms)?;
        self.flush_peer(host, url, now_ms)?;
        Ok(events)
    }

    fn flush_peer(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(peer) = &mut self.sync else {
            return Ok(());
        };
        while let Some(action) = peer.next_transport_action() {
            let result = match action {
                PeerTransportAction::Open { headers } => {
                    // A new connection replaces the old one, which the host must close.
                    if let Some(previous) = self.ws_handle.take() {
                        let _ = host.ws_close(previous);
                    }
                    host.ws_connect(url, &headers)
                        .map(|handle| self.ws_handle = Some(handle))
                }
                PeerTransportAction::SendText(frame) => self
                    .ws_handle
                    .map_or(Ok(()), |handle| host.ws_send(handle, &frame)),
                PeerTransportAction::SendBinary(frame) => self
                    .ws_handle
                    .map_or(Ok(()), |handle| host.ws_send_binary(handle, &frame)),
                PeerTransportAction::Close => self
                    .ws_handle
                    .take()
                    .map_or(Ok(()), |handle| host.ws_close(handle)),
            };
            if let Err(err) = result {
                let _ = peer.on_input(PeerInput::TransportLost(&err.to_string()), now_ms);
                if let Some(handle) = self.ws_handle.take() {
                    let _ = host.ws_close(handle);
                }
                let _ = self.process_sync_events(now_ms);
                return Err(err);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use affine_store::DocAddress;

    use super::*;
    use crate::{
        HostKind, MemoryHostBridge,
        remote::{PushUpdate, RemoteResult},
    };

    /// A peer that opens a connection on each connect and becomes ready when it opens.
    #[derive(Default)]
    struct ConnectingPeer {
        ready: bool,
        actions: VecDeque<PeerTransportAction>,
        events: Vec<PeerSyncEvent>,
    }

    impl DocumentPeer for ConnectingPeer {
        fn state(&self) -> PeerSyncState {
            if self.ready {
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
        fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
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
            std::mem::take(&mut self.events)
        }
        fn on_input(&mut self, input: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            match input {
                PeerInput::Connect(_) => {
                    self.ready = false;
                    self.actions.push_back(PeerTransportAction::Open {
                        headers: Vec::new(),
                    });
                }
                PeerInput::Opened => self.ready = true,
                PeerInput::TransportLost(_) => {
                    self.ready = false;
                    self.events.push(PeerSyncEvent::Disconnected);
                }
                _ => {}
            }
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            self.actions.pop_front()
        }
    }

    #[test]
    fn late_events_of_a_replaced_connection_are_ignored() {
        let url = "wss://app.affine.pro/socket";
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
        session
            .bind_document_peer(Box::new(ConnectingPeer::default()))
            .unwrap();
        session.connect_sync(&mut host, url, 1).unwrap();
        let first = WsHandle(1);
        session.on_ws_open_for(&mut host, first, url, 2).unwrap();
        // A reconnect closes the first connection and opens a second one.
        session.connect_sync(&mut host, url, 3).unwrap();
        assert_eq!(host.ws_sent(first), None);
        let second = WsHandle(2);
        session.on_ws_open_for(&mut host, second, url, 4).unwrap();
        assert!(session.is_sync_ready());

        for late in [
            session.on_ws_error_for(&mut host, first, url, "reset", 5),
            session.on_ws_open_for(&mut host, first, url, 5),
            session.on_ws_text_for(&mut host, first, url, "frame", 5),
            session.on_ws_binary_for(&mut host, first, url, &[1], 5),
        ] {
            assert_eq!(late, Ok(Vec::new()));
        }
        assert!(session.is_sync_ready());

        let lost = session.on_ws_error_for(&mut host, second, url, "reset", 6);
        assert_eq!(lost, Ok(vec![PeerSyncEvent::Disconnected]));
        assert!(!session.is_sync_ready());
        // Without a current connection, a report without a handle changes nothing.
        assert_eq!(
            session.on_ws_error(&mut host, url, "reset", 7),
            Ok(Vec::new())
        );
    }

    #[derive(Default)]
    struct RecordingPeer {
        ready: bool,
        loads: Vec<DocAddress>,
        diffs: Vec<(DocAddress, Vec<u8>)>,
        pushes: Vec<PushUpdate>,
        events: Vec<PeerSyncEvent>,
    }

    impl DocumentPeer for RecordingPeer {
        fn state(&self) -> PeerSyncState {
            if self.ready {
                PeerSyncState::Ready
            } else {
                PeerSyncState::Connecting
            }
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
            self.loads.push(address);
            Ok(())
        }
        fn diff(&mut self, address: DocAddress, sv: Vec<u8>, _: i64) -> RemoteResult<()> {
            self.diffs.push((address, sv));
            Ok(())
        }
        fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
            self.pushes.push(update);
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
            std::mem::take(&mut self.events)
        }
        fn on_input(&mut self, input: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            if matches!(input, PeerInput::Opened) {
                self.ready = true;
                self.events.push(PeerSyncEvent::Ready);
            }
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    #[test]
    fn joined_and_reset_sync_request_all_managed_userdata_tables_and_handle_missing_or_loaded() {
        use std::sync::{Arc, Mutex};

        use affine_store::{
            DocDiff,
            workspace_db::{DocIntegrationRefRow, SettingsRow, UserdataTableName, WorkspaceDb},
        };
        use serde_json::json;

        struct SharedPeer(Arc<Mutex<RecordingPeer>>);

        impl DocumentPeer for SharedPeer {
            fn state(&self) -> PeerSyncState {
                self.0.lock().unwrap().state()
            }
            fn pending_pushes(&self) -> usize {
                0
            }
            fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().load(address, now_ms)
            }
            fn diff(&mut self, address: DocAddress, sv: Vec<u8>, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().diff(address, sv, now_ms)
            }
            fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().push(update, now_ms)
            }
            fn subscribe(&mut self, addrs: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().subscribe(addrs, now_ms)
            }
            fn unsubscribe(&mut self, addrs: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().unsubscribe(addrs, now_ms)
            }
            fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().delete(address, now_ms)
            }
            fn discard(&mut self, address: &DocAddress) {
                self.0.lock().unwrap().discard(address);
            }
            fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().request_inventory(now_ms)
            }
            fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().request_awareness(address, now_ms)
            }
            fn publish_awareness(
                &mut self,
                address: DocAddress,
                payload: Vec<u8>,
                now_ms: i64,
            ) -> RemoteResult<()> {
                self.0
                    .lock()
                    .unwrap()
                    .publish_awareness(address, payload, now_ms)
            }
            fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
                self.0.lock().unwrap().drain_events()
            }
            fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
                self.0.lock().unwrap().on_input(input, now_ms)
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                self.0.lock().unwrap().next_transport_action()
            }
        }

        let url = "wss://app.affine.pro/socket";
        let mut host = MemoryHostBridge::new(HostKind::Native, "device");
        let mut session = WorkspaceSession::new(
            "ws-sync",
            "alice",
            9,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();

        // Seed Settings locally so join sends `diff` for Settings and `load` for DocIntegrationRef.
        {
            let mut dir = session.directory().lock_directory();
            dir.db_mut()
                .upsert_userdata_row(
                    UserdataTableName::Settings,
                    &SettingsRow {
                        key: "editor:template-docs".into(),
                        value: json!({"enable": true}),
                    },
                )
                .unwrap();
        }
        let settings_id = UserdataTableName::Settings.local_doc_id("alice");
        let refs_id = UserdataTableName::DocIntegrationRef.local_doc_id("alice");
        let settings_addr = session.doc_address(&settings_id).unwrap();
        let refs_addr = session.doc_address(&refs_id).unwrap();

        let shared = Arc::new(Mutex::new(RecordingPeer::default()));
        session
            .bind_document_peer(Box::new(SharedPeer(Arc::clone(&shared))))
            .unwrap();
        session.on_ws_open(&mut host, url, 10).unwrap();

        let requested: Vec<String> = {
            let guard = shared.lock().unwrap();
            assert!(
                guard.diffs.iter().any(|(addr, _)| addr == &settings_addr),
                "local Settings table must dispatch diff on join"
            );
            assert!(
                guard.loads.contains(&refs_addr),
                "absent DocIntegrationRef table must dispatch load on join"
            );
            guard
                .loads
                .iter()
                .chain(guard.diffs.iter().map(|(addr, _)| addr))
                .filter_map(|addr| session.local_peer_id(addr))
                .collect()
        };
        for expected in session.managed_workspace_table_ids() {
            assert!(
                requested.contains(&expected),
                "handle_joined must request managed table {expected}, got {requested:?}"
            );
        }

        // Remote missing empty tables return Ok without error and cache MissingOnServer.
        {
            let mut guard = shared.lock().unwrap();
            for table_id in session.managed_workspace_table_ids() {
                if table_id != settings_id
                    && let Some(address) = session.doc_address(&table_id)
                {
                    guard.events.push(PeerSyncEvent::Missing { address });
                }
            }
        }
        let mut remote_db = WorkspaceDb::new("ws-sync", "alice", 10);
        let remote_settings = remote_db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:remote".into(),
                    value: json!({"synced": true}),
                },
            )
            .unwrap();
        let remote_sv = remote_db
            .userdata_table(UserdataTableName::Settings)
            .unwrap()
            .encode_state_vector_v1()
            .unwrap();
        shared.lock().unwrap().events.push(PeerSyncEvent::Loaded {
            address: settings_addr.clone(),
            diff: DocDiff {
                update_v1: remote_settings,
                state_vector_v1: remote_sv,
            },
            timestamp_ms: 20,
        });
        session.on_tick(&mut host, url, 20).unwrap();

        assert!(session.doc_sync().is_missing_on_server(&refs_id));
        assert!(session.doc_sync().is_synced(&settings_id));
        {
            let dir = session.directory().lock_directory();
            let settings = dir
                .db()
                .userdata_table(UserdataTableName::Settings)
                .unwrap();
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("workspace:remote")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"synced": true})
            );
        }

        // reset_sync must re-request every managed table (including Settings and DocIntegrationRef).
        {
            let mut guard = shared.lock().unwrap();
            guard.loads.clear();
            guard.diffs.clear();
        }
        session.reset_sync(&[], 30).unwrap();
        let after_reset: Vec<String> = {
            let guard = shared.lock().unwrap();
            guard
                .loads
                .iter()
                .chain(guard.diffs.iter().map(|(addr, _)| addr))
                .filter_map(|addr| session.local_peer_id(addr))
                .collect()
        };
        for expected in session.managed_workspace_table_ids() {
            assert!(
                after_reset.contains(&expected),
                "reset_sync must re-request managed table {expected}, got {after_reset:?}"
            );
        }

        // Loading DocIntegrationRef remotely afterwards hydrates it cleanly.
        let remote_ref = remote_db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-cloud".into(),
                    integration_type: "readwise".into(),
                    integration_id: "i-cloud".into(),
                    ref_meta: json!({"v": 1}),
                },
            )
            .unwrap();
        let remote_ref_sv = remote_db
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .unwrap()
            .encode_state_vector_v1()
            .unwrap();
        shared.lock().unwrap().events.push(PeerSyncEvent::Loaded {
            address: refs_addr,
            diff: DocDiff {
                update_v1: remote_ref,
                state_vector_v1: remote_ref_sv,
            },
            timestamp_ms: 40,
        });
        session.on_tick(&mut host, url, 40).unwrap();
        let dir = session.directory().lock_directory();
        assert_eq!(
            dir.db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .unwrap()
                .get_row::<DocIntegrationRefRow>("ref-cloud")
                .unwrap()
                .unwrap()
                .integration_id,
            "i-cloud"
        );
    }

    struct SharedPeer(std::sync::Arc<std::sync::Mutex<RecordingPeer>>);

    impl DocumentPeer for SharedPeer {
        fn state(&self) -> PeerSyncState {
            self.0.lock().unwrap().state()
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().load(address, now_ms)
        }
        fn diff(&mut self, address: DocAddress, sv: Vec<u8>, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().diff(address, sv, now_ms)
        }
        fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().push(update, now_ms)
        }
        fn subscribe(&mut self, addrs: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().subscribe(addrs, now_ms)
        }
        fn unsubscribe(&mut self, addrs: &[DocAddress], now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().unsubscribe(addrs, now_ms)
        }
        fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().delete(address, now_ms)
        }
        fn discard(&mut self, address: &DocAddress) {
            self.0.lock().unwrap().discard(address);
        }
        fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().request_inventory(now_ms)
        }
        fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().request_awareness(address, now_ms)
        }
        fn publish_awareness(
            &mut self,
            address: DocAddress,
            payload: Vec<u8>,
            now_ms: i64,
        ) -> RemoteResult<()> {
            self.0
                .lock()
                .unwrap()
                .publish_awareness(address, payload, now_ms)
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            self.0.lock().unwrap().drain_events()
        }
        fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().on_input(input, now_ms)
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            self.0.lock().unwrap().next_transport_action()
        }
    }

    #[test]
    fn is_doc_settled_on_server_covers_unopened_open_and_dirty_states() {
        use std::sync::{Arc, Mutex};

        use affine_store::{CommitReceipt, DocDiff};
        use blocksuite_editor::EditorDocMode;
        use blocksuite_playground_doc::session::PageDocSession;

        let url = "wss://app.affine.pro/socket";
        let mut host = MemoryHostBridge::new(HostKind::Native, "device");
        let mut session = WorkspaceSession::new(
            "ws-settled",
            "alice",
            11,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1,
        )
        .unwrap();

        let unopened_remote = "remote-unopened-doc";
        assert!(!session.is_doc_settled_on_server(unopened_remote));
        assert!(!session.is_doc_settled_on_server(""));

        let shared = Arc::new(Mutex::new(RecordingPeer::default()));
        session
            .bind_document_peer(Box::new(SharedPeer(Arc::clone(&shared))))
            .unwrap();
        // Peer is Connecting, not Ready.
        assert!(!session.is_doc_settled_on_server(unopened_remote));

        // Open connection -> handle_joined dispatches root + db$docProperties loads (in flight).
        session.on_ws_open(&mut host, url, 10).unwrap();
        assert!(session.is_sync_ready());
        assert!(!session.is_doc_settled_on_server(unopened_remote));

        // Complete root load only; db$docProperties is still in flight -> still false.
        let root_addr = session.doc_address("ws-settled").unwrap();
        shared.lock().unwrap().events.push(PeerSyncEvent::Loaded {
            address: root_addr,
            diff: DocDiff {
                update_v1: vec![0, 0],
                state_vector_v1: vec![0],
            },
            timestamp_ms: 11,
        });
        session.on_tick(&mut host, url, 11).unwrap();
        assert!(!session.is_doc_settled_on_server(unopened_remote));

        // Complete db$docProperties handshake (MissingOnServer on empty table) -> unopened doc settles.
        let props_addr = session.doc_address("db$docProperties").unwrap();
        shared.lock().unwrap().events.push(PeerSyncEvent::Missing {
            address: props_addr,
        });
        session.on_tick(&mut host, url, 12).unwrap();
        assert!(session.is_doc_settled_on_server(unopened_remote));
        assert!(!session.is_doc_settled_on_server(""));

        // Open doc with unpushed create returns false until Loaded + Committed.
        let (created, _) = session
            .create_document("Local Draft", EditorDocMode::Page, Some("draft-1"), 13)
            .unwrap();
        let open_doc = created.id.0;
        assert!(!session.is_doc_settled_on_server(&open_doc));
        let open_addr = session.doc_address(&open_doc).unwrap();
        shared.lock().unwrap().events.extend([
            PeerSyncEvent::Loaded {
                address: open_addr.clone(),
                diff: DocDiff {
                    update_v1: vec![0, 0],
                    state_vector_v1: vec![0],
                },
                timestamp_ms: 14,
            },
            PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: open_addr,
                    seq: affine_store::LocalSeq(1),
                },
                timestamp_ms: 14,
            },
        ]);
        session.on_tick(&mut host, url, 14).unwrap();
        assert!(session.is_doc_settled_on_server(&open_doc));

        // Open doc registered without a doc_sync entry must not report settled.
        let bare_open = "bare-open-doc";
        session.register_loaded_doc(bare_open, PageDocSession::new(bare_open, 11).unwrap());
        assert!(!session.is_doc_settled_on_server(bare_open));

        // Unopened doc in unopened_unpushed_docs -> false.
        let unopened_dirty = "unopened-dirty-doc";
        session.unopened_unpushed_docs.insert(
            unopened_dirty.into(),
            PageDocSession::new(unopened_dirty, 11).unwrap(),
        );
        assert!(!session.is_doc_settled_on_server(unopened_dirty));

        // Unopened doc in unhydrated_pending_deltas -> false.
        let unhydrated_doc = "unhydrated-dirty-doc";
        session
            .merge_local_doc_update(unhydrated_doc, &[1, 2, 3], 15)
            .unwrap();
        assert!(!session.is_doc_settled_on_server(unhydrated_doc));

        // Unopened doc marked needs_reconcile_push (outside unopened_unpushed_docs) -> false.
        let reconcile_doc = "reconcile-pending-doc";
        session
            .doc_sync
            .seed_unpushed_docs([reconcile_doc.to_string()]);
        assert!(!session.is_doc_settled_on_server(reconcile_doc));

        // Unopened doc with load_in_flight -> false.
        let loading_doc = "loading-remote-doc";
        session.doc_sync.mark_load_in_flight(loading_doc);
        assert!(!session.is_doc_settled_on_server(loading_doc));

        // Permanently deleted doc -> false.
        let deleted_doc = "deleted-remote-doc";
        session.doc_sync.mark_permanently_deleted(deleted_doc);
        assert!(!session.is_doc_settled_on_server(deleted_doc));

        // Disconnect makes every doc report false.
        shared.lock().unwrap().ready = false;
        assert!(!session.is_doc_settled_on_server(unopened_remote));
        assert!(!session.is_doc_settled_on_server(&open_doc));
    }

    #[test]
    fn is_doc_settled_on_server_settles_unopened_idle_entries_only_from_confirmed_state() {
        use std::sync::{Arc, Mutex};

        use blocksuite_playground_doc::session::PageDocSession;

        type Setup = fn(&mut WorkspaceSession, &str);
        let mark_root_loaded = |session: &mut WorkspaceSession| {
            session.doc_sync.on_doc_loaded("ws-idle", 20);
            session.doc_sync.on_doc_loaded("db$docProperties", 20);
        };
        let cases: &[(&str, Setup, bool)] = &[
            (
                "acknowledged pushes restored from storage",
                |s, d| s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]),
                true,
            ),
            (
                "loaded document returned to idle by reset_sync",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    s.doc_sync.reset_sync();
                },
                true,
            ),
            (
                "loaded document returned to idle by disconnect",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    s.doc_sync.on_disconnected();
                },
                true,
            ),
            (
                "acknowledged local write returned to idle by disconnect",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    let seq = s.doc_sync.mark_local_write(d);
                    s.doc_sync.on_doc_update_pushed(d, seq, 6);
                    s.doc_sync.on_disconnected();
                },
                true,
            ),
            (
                "acknowledged local write returned to idle by reset_sync",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    let seq = s.doc_sync.mark_local_write(d);
                    s.doc_sync.on_doc_update_pushed(d, seq, 6);
                    s.doc_sync.reset_sync();
                },
                true,
            ),
            (
                "acknowledged create of a missing document returned to idle by reset_sync",
                |s, d| {
                    s.doc_sync.seed_unpushed_docs([d.to_string()]);
                    assert!(s.doc_sync.on_doc_not_found(d, true));
                    s.doc_sync.record_reconcile_push_dispatched(d);
                    s.doc_sync.on_doc_update_pushed(d, 1, 6);
                    s.doc_sync.reset_sync();
                },
                true,
            ),
            (
                "empty remote load after load",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    s.doc_sync.on_empty_remote_load(d);
                },
                false,
            ),
            (
                "load request failed",
                |s, d| {
                    s.doc_sync.mark_load_in_flight(d);
                    s.doc_sync.on_load_request_failed(d);
                },
                false,
            ),
            (
                "permission revoked after seeded rows",
                |s, d| {
                    s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]);
                    s.doc_sync.seed_unpushed_docs([d.to_string()]);
                    s.doc_sync.on_doc_permission_revoked(d);
                },
                false,
            ),
            (
                "permission revoked, then disconnected",
                |s, d| {
                    s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]);
                    s.doc_sync.seed_unpushed_docs([d.to_string()]);
                    s.doc_sync.on_doc_permission_revoked(d);
                    s.doc_sync.on_disconnected();
                },
                false,
            ),
            (
                "permission revoked, then reset_sync",
                |s, d| {
                    s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]);
                    s.doc_sync.seed_unpushed_docs([d.to_string()]);
                    s.doc_sync.on_doc_permission_revoked(d);
                    s.doc_sync.reset_sync();
                },
                false,
            ),
            (
                "remote apply failed after load",
                |s, d| {
                    s.doc_sync.on_doc_loaded(d, 5);
                    s.doc_sync.on_remote_apply_failed(d);
                },
                false,
            ),
            (
                "missing on server, then reset_sync",
                |s, d| {
                    s.doc_sync.on_doc_not_found(d, false);
                    s.doc_sync.reset_sync();
                },
                false,
            ),
            (
                "unacknowledged push restored from storage",
                |s, d| s.doc_sync.restore_doc_pushes(d, Some(3), &[4], &[]),
                false,
            ),
            (
                "pushes above the acknowledged prefix abandoned in storage",
                |s, d| {
                    s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]);
                    s.doc_sync.seed_doc_local_seq(d, 5);
                },
                false,
            ),
            (
                "unpushed rows seeded from storage",
                |s, d| s.doc_sync.seed_unpushed_docs([d.to_string()]),
                false,
            ),
            (
                "load in flight",
                |s, d| s.doc_sync.mark_load_in_flight(d),
                false,
            ),
            (
                "missing on server",
                |s, d| {
                    s.doc_sync.on_doc_not_found(d, false);
                },
                false,
            ),
            (
                "permanently deleted",
                |s, d| s.doc_sync.mark_permanently_deleted(d),
                false,
            ),
            (
                "open document that has not loaded on this connection",
                |s, d| {
                    s.doc_sync.restore_doc_pushes(d, Some(3), &[], &[]);
                    s.register_loaded_doc(d, PageDocSession::new(d, 11).unwrap());
                },
                false,
            ),
        ];
        for &(name, setup, expected) in cases {
            let mut session = WorkspaceSession::new(
                "ws-idle",
                "alice",
                11,
                HostKind::Native,
                "affine-cloud",
                "https://app.affine.pro",
                1,
            )
            .unwrap();
            let shared = Arc::new(Mutex::new(RecordingPeer {
                ready: true,
                ..RecordingPeer::default()
            }));
            session
                .bind_document_peer(Box::new(SharedPeer(shared)))
                .unwrap();
            let doc_id = "page-idle";
            setup(&mut session, doc_id);
            mark_root_loaded(&mut session);
            assert_eq!(session.is_doc_settled_on_server(doc_id), expected, "{name}");
        }
    }

    #[test]
    fn online_create_and_first_root_write_handshake_while_unloaded_idle_commit_stays_unsettled() {
        use std::sync::{Arc, Mutex};

        use affine_store::{CommitReceipt, DocDiff, LocalSeq, PushIntent};
        use blocksuite_editor::EditorDocMode;
        use blocksuite_playground_doc::session::PageDocSession;

        let url = "wss://app.affine.pro/socket";
        let mut host = MemoryHostBridge::new(HostKind::Native, "device");
        let mut session = WorkspaceSession::new(
            "ws-handshake",
            "alice",
            11,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1,
        )
        .unwrap();
        let shared = Arc::new(Mutex::new(RecordingPeer::default()));
        session
            .bind_document_peer(Box::new(SharedPeer(Arc::clone(&shared))))
            .unwrap();
        session.on_ws_open(&mut host, url, 10).unwrap();

        let root_addr = session.doc_address("ws-handshake").unwrap();
        let props_addr = session.doc_address("db$docProperties").unwrap();
        // Empty cloud workspace: root and db$docProperties both start MissingOnServer.
        shared.lock().unwrap().events.extend([
            PeerSyncEvent::Missing {
                address: root_addr.clone(),
            },
            PeerSyncEvent::Missing {
                address: props_addr,
            },
        ]);
        session.on_tick(&mut host, url, 12).unwrap();
        assert!(session.doc_sync.is_missing_on_server("ws-handshake"));
        shared.lock().unwrap().diffs.clear();
        shared.lock().unwrap().pushes.clear();

        // First online create_document pushes root + page and dispatches diff handshakes for both.
        let (created_a, _) = session
            .create_document("Online A", EditorDocMode::Page, Some("online-a"), 13)
            .unwrap();
        let doc_a = created_a.id.0;
        let addr_a = session.doc_address(&doc_a).unwrap();
        {
            let guard = shared.lock().unwrap();
            assert!(guard.diffs.iter().any(|(addr, _)| addr == &root_addr));
            assert!(guard.diffs.iter().any(|(addr, _)| addr == &addr_a));
        }

        // Order 1 (push handled before diff): Committed alone does not settle while diff is in flight;
        // Loaded completes the handshake.
        shared.lock().unwrap().events.extend([
            PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: root_addr.clone(),
                    seq: LocalSeq(1),
                },
                timestamp_ms: 14,
            },
            PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: addr_a.clone(),
                    seq: LocalSeq(1),
                },
                timestamp_ms: 14,
            },
        ]);
        session.on_tick(&mut host, url, 14).unwrap();
        assert!(!session.is_doc_settled_on_server(&doc_a));
        shared.lock().unwrap().events.extend([
            PeerSyncEvent::Loaded {
                address: root_addr.clone(),
                diff: DocDiff {
                    update_v1: vec![0, 0],
                    state_vector_v1: vec![0],
                },
                timestamp_ms: 15,
            },
            PeerSyncEvent::Loaded {
                address: addr_a,
                diff: DocDiff {
                    update_v1: vec![0, 0],
                    state_vector_v1: vec![0],
                },
                timestamp_ms: 15,
            },
        ]);
        session.on_tick(&mut host, url, 15).unwrap();
        assert!(session.doc_sync.is_synced("ws-handshake"));
        assert!(session.doc_sync.is_synced(&doc_a));
        assert!(session.is_doc_settled_on_server(&doc_a));

        // Order 2 (diff handled before push): Missing sees the in-flight push, transitions to Synced
        // without a duplicate create push, and Committed settles the doc.
        shared.lock().unwrap().diffs.clear();
        shared.lock().unwrap().pushes.clear();
        let (created_b, _) = session
            .create_document("Online B", EditorDocMode::Page, Some("online-b"), 16)
            .unwrap();
        let doc_b = created_b.id.0;
        let addr_b = session.doc_address(&doc_b).unwrap();
        {
            let guard = shared.lock().unwrap();
            assert!(guard.diffs.iter().any(|(addr, _)| addr == &addr_b));
            assert_eq!(
                guard
                    .pushes
                    .iter()
                    .filter(|push| push.address == addr_b)
                    .count(),
                1
            );
        }
        shared.lock().unwrap().events.push(PeerSyncEvent::Missing {
            address: addr_b.clone(),
        });
        session.on_tick(&mut host, url, 17).unwrap();
        assert!(session.doc_sync.is_synced(&doc_b));
        assert!(!session.is_doc_settled_on_server(&doc_b));
        assert_eq!(
            shared
                .lock()
                .unwrap()
                .pushes
                .iter()
                .filter(|push| push.address == addr_b)
                .count(),
            1
        );
        shared
            .lock()
            .unwrap()
            .events
            .push(PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: addr_b,
                    seq: LocalSeq(1),
                },
                timestamp_ms: 18,
            });
        session.on_tick(&mut host, url, 18).unwrap();
        assert!(session.is_doc_settled_on_server(&doc_b));

        // Counterexample: an existing Idle doc that has never been loaded in this connection must
        // stay unsettled after a local write commits, and ensure_loaded_doc_synced must still load it.
        let idle_doc = "unloaded-idle-doc";
        session.register_loaded_doc(idle_doc, PageDocSession::new(idle_doc, 11).unwrap());
        let idle_addr = session.doc_address(idle_doc).unwrap();
        session
            .push_local_doc_update(idle_doc, &[1, 2, 3], PushIntent::Update, 19)
            .unwrap();
        shared
            .lock()
            .unwrap()
            .events
            .push(PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: idle_addr.clone(),
                    seq: LocalSeq(1),
                },
                timestamp_ms: 20,
            });
        session.on_tick(&mut host, url, 20).unwrap();
        assert!(!session.doc_sync.is_synced(idle_doc));
        assert!(!session.is_doc_settled_on_server(idle_doc));

        shared.lock().unwrap().diffs.clear();
        shared.lock().unwrap().loads.clear();
        session.ensure_loaded_doc_synced(idle_doc, 21);
        let guard = shared.lock().unwrap();
        assert!(
            guard.diffs.iter().any(|(addr, _)| addr == &idle_addr)
                || guard.loads.iter().any(|addr| addr == &idle_addr)
        );
        assert!(session.doc_sync.is_load_in_flight(idle_doc));
    }
}
