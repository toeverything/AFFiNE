//! Document peer binding for a workspace session.

use affine_store::{DocAddress, PeerSyncEvent, PeerSyncState};

use crate::{
    ClientError, ClientResult, HostBridge,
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

    pub fn on_ws_error(
        &mut self,
        host: &mut dyn HostBridge,
        url: &str,
        reason: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.on_peer_input(host, url, PeerInput::TransportLost(reason), now_ms)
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
                PeerTransportAction::Open { headers } => host
                    .ws_connect(url, &headers)
                    .map(|handle| self.ws_handle = Some(handle)),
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
