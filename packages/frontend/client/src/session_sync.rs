//! Cloud transport and sync status for a workspace session.

use affine_store::sync::{SpaceSyncEngine, SpaceSyncEvent, SpaceSyncState};

use crate::{
    ClientResult, HostBridge,
    blob_ingest::BlobUploadState,
    session::{WorkspaceSession, WorkspaceSyncStatus},
};

impl WorkspaceSession {
    pub fn sync_engine(&self) -> Option<&SpaceSyncEngine> {
        self.sync.as_ref()
    }

    pub(crate) fn is_sync_ready(&self) -> bool {
        self.sync
            .as_ref()
            .is_some_and(|sync| sync.state() == SpaceSyncState::Ready)
    }

    /// Derive the current UI-ready [`WorkspaceSyncStatus`].
    pub fn sync_status(&self) -> WorkspaceSyncStatus {
        let Some(sync) = &self.sync else {
            return WorkspaceSyncStatus::Offline;
        };
        let pending_blobs = self
            .blobs
            .values()
            .filter(|(rec, _)| rec.upload_state != BlobUploadState::Uploaded)
            .count();
        let pending_updates = sync.offline_queue().len()
            + self.doc_sync.unqueued_pending_push_count()
            + pending_blobs;
        match sync.state() {
            SpaceSyncState::Offline => {
                if pending_updates > 0 {
                    WorkspaceSyncStatus::Syncing { pending_updates }
                } else {
                    WorkspaceSyncStatus::Offline
                }
            }
            SpaceSyncState::Connecting | SpaceSyncState::Joining => WorkspaceSyncStatus::Connecting,
            SpaceSyncState::Ready => {
                if pending_updates > 0 {
                    WorkspaceSyncStatus::Syncing { pending_updates }
                } else {
                    WorkspaceSyncStatus::Synced
                }
            }
            SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } => {
                WorkspaceSyncStatus::ReconnectScheduled {
                    next_attempt_at_ms,
                    pending_updates,
                }
            }
            SpaceSyncState::AuthRequired => WorkspaceSyncStatus::AuthRequired,
            SpaceSyncState::PermissionRevoked => WorkspaceSyncStatus::PermissionRevoked,
        }
    }

    /// Connect the `SpaceSync` room over `HostBridge` and flush initial outbound frames.
    pub fn connect_sync(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(sync) = &mut self.sync else {
            return Ok(());
        };
        sync.set_auth_mode(self.auth.socket_auth_mode());
        sync.connect(now_ms);
        self.flush_outbound_to_host(host, ws_url, now_ms)
    }

    /// Notify that the WebSocket connection opened and flush Engine.IO/Socket.IO handshakes.
    pub fn on_ws_open(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        sync.on_ws_open(now_ms);
        self.flush_outbound_to_host(host, ws_url, now_ms)?;
        self.process_sync_events(now_ms)
    }

    /// Feed an inbound WebSocket text frame into `SpaceSyncEngine`, apply remote CRDT updates,
    /// and flush any automatic responses back to `HostBridge`.
    pub fn on_ws_text(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        frame: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        sync.on_ws_text(frame, now_ms)?;
        let events = self.process_sync_events(now_ms)?;
        self.flush_outbound_to_host(host, ws_url, now_ms)?;
        Ok(events)
    }

    /// Notify that the WebSocket transport errored/dropped at `now_ms`.
    pub fn on_ws_error(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        reason: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        sync.on_ws_error(reason, now_ms);
        let events = self.process_sync_events(now_ms)?;
        self.flush_outbound_to_host(host, ws_url, now_ms)?;
        Ok(events)
    }

    /// Advance deterministic reconnect / ACK / retry / invalidation timers at `now_ms`.
    pub fn on_tick(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        sync.on_tick(now_ms)?;
        self.poll_invalidation_repair(now_ms);
        let events = self.process_sync_events(now_ms)?;
        self.flush_outbound_to_host(host, ws_url, now_ms)?;
        Ok(events)
    }
}
