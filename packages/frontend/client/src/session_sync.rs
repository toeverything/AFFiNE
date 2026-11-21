//! Document peer binding for a workspace session.

use affine_store::{DocAddress, PeerSyncEvent, PeerSyncState};

use crate::{
    ClientError, ClientResult, HostBridge, WsHandle,
    blob_ingest::BlobUploadState,
    remote::{DocumentPeer, PeerInput, PeerTransportAction},
    session::{WorkspaceSession, WorkspaceSyncStatus},
};

impl WorkspaceSession {
    pub fn document_peer(&self) -> Option<&dyn DocumentPeer> {
        self.sync.as_deref()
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
            PeerSyncState::Ready if pending_updates == 0 => WorkspaceSyncStatus::Synced,
            PeerSyncState::Offline | PeerSyncState::Ready => {
                WorkspaceSyncStatus::Syncing { pending_updates }
            }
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
        self.doc_sync.on_disconnected();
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
        for table in affine_store::workspace_db::WORKSPACE_DB_TABLE_NAMES
            .iter()
            .map(|&t| affine_store::workspace_db::TableDocId::Db(t))
            .chain([affine_store::workspace_db::TableDocId::Userdata(
                affine_store::workspace_db::UserdataTableName::Favorite,
            )])
        {
            let table_id = table.local_doc_id(&self.user_id);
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

    pub fn on_tick(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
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
}
