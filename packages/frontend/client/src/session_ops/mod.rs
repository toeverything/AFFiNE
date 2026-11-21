//! Authoritative document-lifecycle mutations on [`WorkspaceSession`] (rename, trash, restore,
//! permanent delete, and WAL flush queue management). Journal binding, favorites, and folder
//! placement live in `organize`.

mod custom_properties;
mod organize;
mod persist;
mod remote_apply;

#[cfg(not(target_family = "wasm"))]
pub(crate) use persist::RowProof;
pub(crate) use persist::RowStamp;

#[cfg(feature = "cloud-sync")]
use affine_store::sync::{EngineIoOutput, SpaceSyncOutbound, SpaceSyncState};
use affine_store::{sync::PushDocIntent, workspace_db::PendingDocUpdate};
use blocksuite_editor::EditorDocId;
use blocksuite_playground_doc::read::BlockContent;

use crate::{
    ClientError, ClientResult,
    doc_sync::is_non_empty_update,
    session::{
        UnhydratedDelta, UnhydratedDeltaOrigin, WorkspaceSession, rotate_page_client_if_required,
    },
};

#[cfg(feature = "cloud-sync")]
use crate::host::HostBridge;

impl WorkspaceSession {
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn flush_outbound_to_host(
        &mut self,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(sync) = &mut self.sync else {
            return Ok(());
        };
        while let Some(item) = sync.peek_outbound() {
            match item {
                SpaceSyncOutbound::Transport(EngineIoOutput::OpenWebsocket { .. }) => {
                    let ctx = self.auth.api_context();
                    let mut headers =
                        vec![("x-affine-version".to_string(), ctx.client_version.clone())];
                    if let Some(token) = ctx.bearer_token {
                        headers.push(("authorization".to_string(), format!("Bearer {token}")));
                    }
                    match host.ws_connect(ws_url, &headers) {
                        Ok(handle) => {
                            let _ = sync.pop_outbound();
                            self.ws_handle = Some(handle);
                        }
                        Err(err) => {
                            let _ = sync.pop_outbound();
                            self.handle_outbound_ws_error(host, &err.to_string(), now_ms);
                            return Err(err);
                        }
                    }
                }
                SpaceSyncOutbound::Transport(EngineIoOutput::SendWsText(text)) => {
                    if let Some(handle) = self.ws_handle
                        && let Err(err) = host.ws_send(handle, text)
                    {
                        self.handle_outbound_ws_error(host, &err.to_string(), now_ms);
                        return Err(err);
                    }
                    let _ = sync.pop_outbound();
                }
                SpaceSyncOutbound::Transport(EngineIoOutput::CloseTransport) => {
                    let _ = sync.pop_outbound();
                    if let Some(handle) = self.ws_handle.take() {
                        host.ws_close(handle)?;
                    }
                }
                _ => {
                    let _ = sync.pop_outbound();
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "cloud-sync")]
    fn handle_outbound_ws_error(&mut self, host: &mut dyn HostBridge, reason: &str, now_ms: i64) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        sync.on_ws_error(reason, now_ms);
        let _ = self.process_sync_events(now_ms);
        let Some(sync) = &mut self.sync else {
            return;
        };
        while let Some(post) = sync.peek_outbound() {
            match post {
                SpaceSyncOutbound::Transport(EngineIoOutput::CloseTransport) => {
                    let _ = sync.pop_outbound();
                    if let Some(handle) = self.ws_handle.take() {
                        let _ = host.ws_close(handle);
                    }
                }
                SpaceSyncOutbound::ScheduleTimerAtMs(_)
                | SpaceSyncOutbound::Transport(
                    EngineIoOutput::SendWsText(_) | EngineIoOutput::SendWsBinary(_),
                ) => {
                    let _ = sync.pop_outbound();
                }
                _ => break,
            }
        }
        if let Some(handle) = self.ws_handle.take() {
            let _ = host.ws_close(handle);
        }
    }

    /// Resend existing local state of `doc_id` for cold-start reconciliation. The push writes no
    /// new SQLite row.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn push_reconcile_doc_update(
        &mut self,
        doc_id: &str,
        update: Vec<u8>,
        intent: PushDocIntent,
        now_ms: i64,
    ) -> ClientResult<()> {
        if let Some(sync) = &mut self.sync {
            sync.push_doc_update(doc_id.to_string(), update, intent, now_ms)?;
            self.doc_sync.record_reconcile_push_dispatched(doc_id);
        }
        Ok(())
    }

    /// Merge authoritative local Yjs V1 CRDT update bytes (for example produced by an embedded
    /// `PlaygroundView`) into this session's `PageDocSession`, updating the directory snapshot,
    /// `SpaceSyncEngine`, and `pending_persist_updates` whenever the encoded CRDT state
    /// (`StructStore` or `DeleteSet`) advances.
    pub fn merge_local_doc_update(
        &mut self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if update_v1.is_empty()
            || update_v1 == [0, 0]
            || self.doc_sync.is_permanently_deleted(doc_id)
        {
            return Ok(false);
        }
        let is_open = self.open_docs.contains_key(doc_id);
        let page_opt = if is_open {
            self.open_docs.get_mut(doc_id)
        } else {
            self.unopened_unpushed_docs.get_mut(doc_id)
        };
        let Some(page) = page_opt else {
            // Document is not yet hydrated from SQLite; stage the delta without inserting an
            // empty PageDocSession into `open_docs` so later hydration merges with the disk base.
            let push =
                self.push_local_doc_update(doc_id, update_v1, PushDocIntent::Update, now_ms)?;
            self.unhydrated_pending_deltas
                .entry(doc_id.to_string())
                .or_default()
                .push(UnhydratedDelta {
                    update: update_v1.to_vec(),
                    timestamp_ms: Some(now_ms),
                    origin: UnhydratedDeltaOrigin::Local,
                });
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update: update_v1.to_vec(),
                },
                push.stamp(),
            );
            return Ok(true);
        };
        let before_sv = page
            .encode_state_vector_v1()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        let before_state = page
            .encode_update_v1()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        page.apply_remote_update_v1(update_v1)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        rotate_page_client_if_required(page)?;
        let after_state = page
            .encode_update_v1()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if before_state == after_state {
            return Ok(false);
        }
        let diff = page
            .encode_diff_v1(&before_sv)
            .ok()
            .filter(|b| !b.is_empty() && b.as_slice() != [0, 0])
            .unwrap_or(after_state);
        let page_snap = page.read_page_snapshot().ok();
        let page_rev = page.revision();
        if is_open && let Some(snap) = page_snap {
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
            {
                let root_update = {
                    let mut dir = self.directory.lock_directory();
                    let current = dir
                        .db()
                        .root()
                        .get_page(doc_id)
                        .ok()
                        .flatten()
                        .map(|p| p.title);
                    if current
                        .as_deref()
                        .is_some_and(|t| t != title.plain.as_str())
                    {
                        dir.db_mut()
                            .rename_page(doc_id, &title.plain)
                            .map_err(|e| ClientError::Store(e.to_string()))?
                    } else {
                        None
                    }
                };
                if let Some(bytes) = root_update {
                    let root_push = self.push_local_doc_update(
                        self.space_id.clone(),
                        bytes,
                        PushDocIntent::Update,
                        now_ms,
                    )?;
                    self.drain_directory_updates_stamped(root_push);
                }
            }
            self.directory.upsert_doc_snapshot(
                &EditorDocId::new(doc_id),
                std::sync::Arc::new(snap),
                page_rev,
            );
        }
        let push =
            self.push_local_doc_update(doc_id, diff.as_slice(), PushDocIntent::Update, now_ms)?;
        self.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.to_string(),
                update: diff,
            },
            push.stamp(),
        );
        Ok(true)
    }

    /// Rename `doc_id` authoritatively in both `WorkspaceRootDoc` (`meta.pages`) and its open
    /// `PageDocSession` (`affine:page` `prop:title`), queuing root and page CRDT updates for
    /// `SpaceSyncEngine` and SQLite WAL persistence.
    pub fn rename_document(
        &mut self,
        doc_id: &str,
        new_title: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let mut changed = false;
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .rename_page(doc_id, new_title)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushDocIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            changed = true;
        }
        if let Some(page) = self.open_docs.get_mut(doc_id) {
            let snap = page
                .read_page_snapshot()
                .map_err(|e| ClientError::Store(e.to_string()))?;
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && title.plain != new_title
            {
                let before_sv = page
                    .encode_state_vector_v1()
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                let before_state = page
                    .encode_update_v1()
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                let ts = now_ms.max(0) as u64;
                let old_len = title.plain.encode_utf16().count() as u64;
                if old_len > 0 {
                    page.remove_text(&root.id, "prop:title", 0, old_len, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                }
                if !new_title.is_empty() {
                    page.insert_text(&root.id, "prop:title", 0, new_title, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                }
                let after_state = page
                    .encode_update_v1()
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                if before_state != after_state {
                    let encoded_diff = page
                        .encode_diff_v1(&before_sv)
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                    let diff = if is_non_empty_update(&encoded_diff) {
                        encoded_diff
                    } else {
                        after_state
                    };
                    let updated_snap = page
                        .read_page_snapshot()
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                    let page_rev = page.revision();
                    self.directory.upsert_doc_snapshot(
                        &EditorDocId::new(doc_id),
                        std::sync::Arc::new(updated_snap),
                        page_rev,
                    );
                    let push = self.push_local_doc_update(
                        doc_id,
                        diff.as_slice(),
                        PushDocIntent::Update,
                        now_ms,
                    )?;
                    self.push_stamped_persist_update(
                        PendingDocUpdate {
                            doc_id: doc_id.to_string(),
                            update: diff,
                        },
                        push.stamp(),
                    );
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// Soft-delete (trash) `doc_id` in `WorkspaceRootDoc` and queue the root update for sync/WAL.
    pub fn trash_document(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .trash_page(doc_id, now_ms)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushDocIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    /// Restore a trashed `doc_id` in `WorkspaceRootDoc` and queue the root update for sync/WAL.
    pub fn restore_document(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .restore_page(doc_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushDocIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    /// Permanently delete `doc_id` from `WorkspaceRootDoc` (`meta.pages` and `spaces`), evict any
    /// in-memory open page session, discard queued offline pushes for `doc_id`, issue
    /// `space:delete-doc` when connected, and queue `doc_id` for SQLite WAL row deletion
    /// (`updates`, `snapshots`, `clocks`, `indexer_sync`) plus a durable tombstone in `peer_clocks`.
    pub fn delete_document_permanently(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .delete_page(doc_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        self.open_docs.remove(doc_id);
        self.unopened_unpushed_docs.remove(doc_id);
        self.disk_baseline_doc_ids.remove(doc_id);
        self.unhydrated_pending_deltas.remove(doc_id);
        self.forget_unverified_remote_doc(doc_id);
        self.evicted_remote_doc_ids.retain(|id| id != doc_id);
        #[cfg(not(target_family = "wasm"))]
        self.clock_receipts.forget(doc_id);
        #[cfg(feature = "cloud-sync")]
        if let Some(sync) = &mut self.sync {
            sync.discard_offline_writes_for_doc(doc_id);
        }
        self.doc_sync.mark_permanently_deleted(doc_id);
        if self.active_doc_id.as_deref() == Some(doc_id) {
            self.active_doc_id = None;
        }
        self.pending_persist_updates
            .retain(|(u, _)| u.doc_id != doc_id);
        if !self.pending_deleted_docs.iter().any(|d| d == doc_id) {
            self.pending_deleted_docs.push(doc_id.to_string());
        }
        #[cfg(feature = "cloud-sync")]
        if let Some(sync) = &mut self.sync
            && sync.state() == SpaceSyncState::Ready
            && sync.delete_doc(doc_id, now_ms).is_ok()
        {
            self.doc_sync.mark_delete_in_flight(doc_id);
        }
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushDocIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_persisted_delete_tombstones(&mut self, doc_ids: Vec<String>) {
        self.doc_sync.seed_persisted_delete_tombstones(doc_ids);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_acked_local_delete_tombstones(&mut self, doc_ids: Vec<String>) {
        self.doc_sync.seed_acked_local_delete_tombstones(doc_ids);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_unpushed_docs(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        self.doc_sync.seed_unpushed_docs(doc_ids);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_unpushed_subdoc_baseline(
        &mut self,
        doc_id: String,
        page: blocksuite_playground_doc::session::PageDocSession,
    ) {
        if !self.doc_sync.is_permanently_deleted(&doc_id) && !self.open_docs.contains_key(&doc_id) {
            self.unopened_unpushed_docs.insert(doc_id, page);
        }
    }

    /// Unopened subdocs with local changes that the server has not acknowledged, up to the free
    /// slots of a batch of `limit` in-memory unopened subdocs. Empty while the session is offline.
    #[cfg(all(feature = "cloud-sync", not(target_family = "wasm")))]
    pub(crate) fn unpushed_subdocs_to_hydrate(&self, limit: usize) -> Vec<String> {
        if !self.is_sync_ready() {
            return Vec::new();
        }
        self.doc_sync
            .pending_push_doc_ids()
            .into_iter()
            .filter(|id| {
                !self.has_local_state(id)
                    && self.doc_sync.needs_reconcile_push(id)
                    && !self.doc_sync.is_load_in_flight(id)
            })
            .take(limit.saturating_sub(self.unopened_unpushed_docs.len()))
            .collect()
    }

    /// Drop unopened subdocs whose local changes the server holds and SQLite records as pushed.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn release_settled_unopened_docs(&mut self) {
        let doc_sync = &self.doc_sync;
        self.unopened_unpushed_docs
            .retain(|id, _| !doc_sync.is_settled(id));
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn take_unopened_unpushed_doc(
        &mut self,
        doc_id: &str,
    ) -> Option<blocksuite_playground_doc::session::PageDocSession> {
        self.unopened_unpushed_docs.remove(doc_id)
    }

    pub fn is_permanently_deleted(&self, doc_id: &str) -> bool {
        self.doc_sync.is_permanently_deleted(doc_id)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn drain_acked_remote_deletes_for_flush(&mut self) -> Vec<String> {
        self.doc_sync.drain_acked_deletes_for_flush()
    }
}

#[cfg(test)]
mod tests {
    #![cfg(feature = "cloud-sync")]

    use std::collections::BTreeMap;

    use affine_store::sync::{
        SPACE_JOIN_BATCH, SPACE_LOAD_DOC, SPACE_PUSH_DOC_UPDATE, SpaceSyncEvent, SpaceSyncState,
    };
    use blocksuite_editor::EditorDocMode;
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::*;
    use crate::{
        doc_sync::{DocSyncPhase, MAX_LOADING_STAGED_DELTAS},
        host::{HostKind, MemoryHostBridge, WsHandle},
    };

    const TEST_WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";

    fn encode_base64_std(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
            let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
            let triple = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((triple >> 6) & 0x3F) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(triple & 0x3F) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    struct FailingWsHost {
        next_ws: u64,
        fail_on_send_call: Option<usize>,
        send_calls: usize,
        sent_by_handle: BTreeMap<WsHandle, Vec<String>>,
        closed_handles: Vec<WsHandle>,
    }

    impl FailingWsHost {
        fn new() -> Self {
            Self {
                next_ws: 1,
                fail_on_send_call: None,
                send_calls: 0,
                sent_by_handle: BTreeMap::new(),
                closed_handles: Vec::new(),
            }
        }
    }

    impl HostBridge for FailingWsHost {
        fn host_kind(&self) -> HostKind {
            HostKind::Native
        }

        fn ws_connect(
            &mut self,
            _url: &str,
            _headers: &[(String, String)],
        ) -> ClientResult<WsHandle> {
            let h = WsHandle(self.next_ws);
            self.next_ws += 1;
            self.sent_by_handle.insert(h, Vec::new());
            Ok(h)
        }

        fn ws_send(&mut self, handle: WsHandle, text: &str) -> ClientResult<()> {
            self.send_calls += 1;
            if self.fail_on_send_call == Some(self.send_calls) {
                return Err(ClientError::Host("simulated ws_send failure".into()));
            }
            self.sent_by_handle
                .entry(handle)
                .or_default()
                .push(text.to_string());
            Ok(())
        }

        fn ws_close(&mut self, handle: WsHandle) -> ClientResult<()> {
            self.closed_handles.push(handle);
            Ok(())
        }

        fn read_credential(&self, _key: &str) -> ClientResult<Option<String>> {
            Ok(None)
        }

        fn installation_id(&self) -> String {
            "inst-test".into()
        }

        fn kv_get(&self, _key: &str) -> Option<String> {
            None
        }

        fn kv_set(&mut self, _key: &str, _value: &str) {}

        fn kv_remove(&mut self, _key: &str) {}

        fn announce_accessibility(&mut self, _message: &str) {}
    }

    fn extract_ack_id(frame: &str) -> Option<u64> {
        frame.strip_prefix("42")?.split('[').next()?.parse().ok()
    }

    fn complete_handshake(
        session: &mut WorkspaceSession,
        host: &mut FailingWsHost,
        handle: WsHandle,
        t: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        session.on_ws_open(host, TEST_WS_URL, t + 10)?;
        session.on_ws_text(
            host,
            TEST_WS_URL,
            r#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            t + 20,
        )?;
        session.on_ws_text(host, TEST_WS_URL, r#"40{"sid":"sio"}"#, t + 30)?;
        let join_frame = host
            .sent_by_handle
            .get(&handle)
            .and_then(|frames| frames.iter().rev().find(|f| f.contains(SPACE_JOIN_BATCH)))
            .cloned()
            .expect("join frame sent on handle");
        let ack = extract_ack_id(&join_frame).expect("join ack id");
        session.on_ws_text(
            host,
            TEST_WS_URL,
            &format!(
                r#"43{ack}[{{"data":{{"clientId":"c","success":true,"protocolVersion":1}}}}]"#
            ),
            t + 40,
        )
    }

    #[test]
    fn outbound_ws_send_failure_first_and_mid_batch_reconnects_cleanly_without_stale_leak() {
        // Test both failing on the 1st post-join outbound frame (fail_offset = 1) and failing on
        // the 2nd post-join outbound frame (fail_offset = 2) inside a multi-frame batch.
        for fail_offset in [1usize, 2usize] {
            let mut host = FailingWsHost::new();
            let mut session = WorkspaceSession::new(
                "ws-out",
                "u-1",
                11,
                HostKind::Native,
                "affine-cloud",
                "https://app.affine.pro",
                1_000,
            )
            .unwrap();
            let (doc, _) = session
                .create_document("Sync Target", EditorDocMode::Page, None, 1_050)
                .unwrap();
            let doc_id = doc.id.as_str().to_string();

            session.connect_sync(&mut host, TEST_WS_URL, 1_100).unwrap();
            let h1 = WsHandle(1);
            // Complete EIO/SIO handshake up to join ACK, then inject ws_send failure on the
            // exact post-join frame offset where both offline pushes and load-doc frames flush.
            session.on_ws_open(&mut host, TEST_WS_URL, 1_110).unwrap();
            session
                .on_ws_text(
                    &mut host,
                    TEST_WS_URL,
                    r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                    1_120,
                )
                .unwrap();
            session
                .on_ws_text(&mut host, TEST_WS_URL, r#"40{"sid":"s1"}"#, 1_130)
                .unwrap();
            let join_ack = host.sent_by_handle[&h1]
                .iter()
                .rev()
                .find(|f| f.contains(SPACE_JOIN_BATCH))
                .and_then(|f| extract_ack_id(f))
                .unwrap();

            host.fail_on_send_call = Some(host.send_calls + fail_offset);
            let err = session
                .on_ws_text(
                    &mut host,
                    TEST_WS_URL,
                    &format!(
                        r#"43{join_ack}[{{"data":{{"clientId":"c1","success":true,"protocolVersion":1}}}}]"#
                    ),
                    1_140,
                )
                .unwrap_err();
            assert!(err.to_string().contains("simulated ws_send failure"));
            assert!(
                matches!(
                    session.sync_engine().unwrap().state(),
                    SpaceSyncState::ReconnectScheduled { .. }
                ),
                "ws_send failure at offset {fail_offset} must transition to ReconnectScheduled"
            );
            assert!(
                host.closed_handles.contains(&h1),
                "failed connection handle must be closed"
            );
            assert!(
                session.sync_engine().unwrap().peek_outbound().is_none(),
                "no stale outbound frames may remain after ws_send disconnect"
            );

            // Reconnect on connection #2 without further send errors.
            host.fail_on_send_call = None;
            let SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } =
                session.sync_engine().unwrap().state()
            else {
                panic!("expected ReconnectScheduled");
            };
            session
                .on_tick(&mut host, TEST_WS_URL, next_attempt_at_ms)
                .unwrap();
            let h2 = WsHandle(2);
            let h2_before_join = host.sent_by_handle[&h2].clone();
            assert!(
                !h2_before_join
                    .iter()
                    .any(|f| f.contains(SPACE_PUSH_DOC_UPDATE) || f.contains(SPACE_LOAD_DOC)),
                "stale frames from connection #1 must never leak onto connection #2"
            );

            complete_handshake(&mut session, &mut host, h2, next_attempt_at_ms + 10).unwrap();
            let h2_frames = host.sent_by_handle[&h2].clone();
            assert!(
                h2_frames
                    .iter()
                    .any(|f| f.contains(SPACE_PUSH_DOC_UPDATE) && f.contains(&doc_id)),
                "reconnected session must replay push for {doc_id} (offset {fail_offset})"
            );
            assert!(
                h2_frames
                    .iter()
                    .any(|f| f.contains(SPACE_LOAD_DOC) && f.contains("\"ws-out\"")),
                "reconnected session must rebuild root load-doc (offset {fail_offset})"
            );
            let subdoc_join_ack = h2_frames
                .iter()
                .rev()
                .find(|f| f.contains(SPACE_JOIN_BATCH) && f.contains(&doc_id))
                .and_then(|f| extract_ack_id(f))
                .expect("reconnected session must rebuild space:join-batch for subdoc");
            session
                .on_ws_text(
                    &mut host,
                    TEST_WS_URL,
                    &format!(
                        r#"43{subdoc_join_ack}[{{"data":{{"clientId":"c2","success":true,"protocolVersion":1}}}}]"#
                    ),
                    next_attempt_at_ms + 60,
                )
                .unwrap();
            assert!(
                host.sent_by_handle[&h2]
                    .iter()
                    .any(|f| f.contains(SPACE_LOAD_DOC) && f.contains(&doc_id)),
                "reconnected session must rebuild subdoc load-doc after join ACK for {doc_id} (offset {fail_offset})"
            );
        }
    }

    #[test]
    fn passive_unknown_broadcasts_stay_zero_resident_and_active_load_doc_does_not_drop_deltas() {
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst-passive");
        let mut session = WorkspaceSession::new(
            "ws-passive",
            "u-1",
            21,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1_000,
        )
        .unwrap();

        session.connect_sync(&mut host, TEST_WS_URL, 1_010).unwrap();
        session.on_ws_open(&mut host, TEST_WS_URL, 1_020).unwrap();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                1_030,
            )
            .unwrap();
        session
            .on_ws_text(&mut host, TEST_WS_URL, r#"40{"sid":"s1"}"#, 1_040)
            .unwrap();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                r#"430[{"data":{"clientId":"c1","success":true,"protocolVersion":1}}]"#,
                1_050,
            )
            .unwrap();

        let entries_before = session.doc_sync().entry_count();
        let payload_b64 = encode_base64_std(&vec![0xabu8; 4096]);
        for i in 0..2_000usize {
            let doc_id = format!("unknown-doc-{}", i % 200);
            let frame = format!(
                r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-passive","docId":"{doc_id}","updates":["{payload_b64}"],"timestamp":{},"editor":"peer-2"}}]"#,
                2_000 + i as i64
            );
            session
                .on_ws_text(&mut host, TEST_WS_URL, &frame, 2_000 + i as i64)
                .unwrap();
        }
        assert_eq!(
            session.unhydrated_pending_delta_doc_count(),
            0,
            "2,000 passive unknown-doc broadcasts must leave zero resident unhydrated docs"
        );
        assert_eq!(
            session.unhydrated_pending_delta_bytes(),
            0,
            "2,000 passive unknown-doc broadcasts must leave zero resident bytes"
        );
        assert_eq!(
            session.doc_sync().entry_count(),
            entries_before,
            "passive unknown-doc broadcasts must not grow DocSyncCoordinator entries"
        );

        // Active LoadingRemote load-doc with burst > MAX_LOADING_STAGED_DELTAS keeps staging
        // bounded and schedules a follow-up incremental load-doc after DocLoaded applies.
        let active_doc = "remote-burst-doc";
        assert_eq!(session.doc_sync.begin_remote_load(active_doc), Ok(true));
        session
            .sync
            .as_mut()
            .unwrap()
            .load_doc(active_doc, None, 5_000)
            .unwrap();
        session.doc_sync.mark_load_in_flight(active_doc);
        session
            .flush_outbound_to_host(&mut host, TEST_WS_URL, 5_000)
            .unwrap();

        let mut server = PageDocSession::new(active_doc, 900).unwrap();
        server
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Burst".into(),
                },
                None,
                None,
                5_001,
            )
            .unwrap();
        server
            .add_block(
                "note-1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                5_002,
            )
            .unwrap();
        let base_full = server.encode_update_v1().unwrap();
        let base_sv = server.encode_state_vector_v1().unwrap();

        let mut last_sv = base_sv.clone();
        for idx in 0..(MAX_LOADING_STAGED_DELTAS + 5) {
            server
                .add_block(
                    &format!("p-{idx}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("item-{idx}"),
                    },
                    Some("note-1"),
                    None,
                    5_100 + idx as u64,
                )
                .unwrap();
            let delta = server.encode_diff_v1(&last_sv).unwrap();
            last_sv = server.encode_state_vector_v1().unwrap();
            let bcast = format!(
                r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-passive","docId":"{active_doc}","updates":["{}"],"timestamp":{},"editor":"peer-2"}}]"#,
                encode_base64_std(&delta),
                5_100 + idx as i64
            );
            session
                .on_ws_text(&mut host, TEST_WS_URL, &bcast, 5_100 + idx as i64)
                .unwrap();
        }
        let staged_len = match &session.doc_sync().entry(active_doc).unwrap().phase {
            DocSyncPhase::LoadingRemote { staged_deltas } => staged_deltas.len(),
            other => panic!("expected LoadingRemote, got {other:?}"),
        };
        assert_eq!(
            staged_len, MAX_LOADING_STAGED_DELTAS,
            "active LoadingRemote staging must stay bounded at MAX_LOADING_STAGED_DELTAS"
        );
        assert!(
            session
                .doc_sync()
                .entry(active_doc)
                .unwrap()
                .stale_reload_needed,
            "overflowing staging cap must arm stale_reload_needed"
        );

        // Answer the initial join + load-doc with base_full (pre-burst snapshot).
        let sent = host.ws_sent(WsHandle(1)).unwrap().to_vec();
        let join_ack = sent
            .iter()
            .rev()
            .find(|f| f.contains(SPACE_JOIN_BATCH) && f.contains(active_doc))
            .and_then(|f| extract_ack_id(f))
            .unwrap();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                &format!(
                    r#"43{join_ack}[{{"data":{{"clientId":"c1","success":true,"protocolVersion":1}}}}]"#
                ),
                5_500,
            )
            .unwrap();
        let sent = host.ws_sent(WsHandle(1)).unwrap().to_vec();
        let load_ack = sent
            .iter()
            .rev()
            .find(|f| f.contains(SPACE_LOAD_DOC) && f.contains(active_doc))
            .and_then(|f| extract_ack_id(f))
            .unwrap();
        let loads_before = sent
            .iter()
            .filter(|f| f.contains(SPACE_LOAD_DOC) && f.contains(active_doc))
            .count();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                &format!(
                    r#"43{load_ack}[{{"data":{{"missing":"{}","state":"{}","timestamp":5500}}}}]"#,
                    encode_base64_std(&base_full),
                    encode_base64_std(&base_sv)
                ),
                5_510,
            )
            .unwrap();
        let sent_after = host.ws_sent(WsHandle(1)).unwrap();
        let loads_after = sent_after
            .iter()
            .filter(|f| f.contains(SPACE_LOAD_DOC) && f.contains(active_doc))
            .count();
        assert_eq!(
            loads_after,
            loads_before + 1,
            "bounded overflow during active load-doc must immediately trigger follow-up incremental load-doc"
        );
        assert!(session.doc_sync().is_load_in_flight(active_doc));

        // Verify follow-up incremental load-doc delivers the tail deltas beyond MAX_LOADING_STAGED_DELTAS.
        let followup_ack = sent_after
            .iter()
            .rev()
            .find(|f| f.contains(SPACE_LOAD_DOC) && f.contains(active_doc))
            .and_then(|f| extract_ack_id(f))
            .unwrap();
        let hydrated_sv = session
            .open_document(active_doc)
            .unwrap()
            .encode_state_vector_v1()
            .unwrap();
        let tail_diff = server.encode_diff_v1(&hydrated_sv).unwrap();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                &format!(
                    r#"43{followup_ack}[{{"data":{{"missing":"{}","state":"{}","timestamp":5600}}}}]"#,
                    encode_base64_std(&tail_diff),
                    encode_base64_std(&last_sv)
                ),
                5_600,
            )
            .unwrap();
        let final_snap = session.doc_snapshot(active_doc).unwrap();
        let last_block_id = format!("p-{}", MAX_LOADING_STAGED_DELTAS + 4);
        assert!(
            final_snap.block(&last_block_id).is_some(),
            "follow-up incremental load-doc must recover all concurrent broadcasts after cut"
        );

        // Verify lease cleanup across failed load, permission revoked, disconnect, and delete.
        for (doc_id, cleanup_kind) in [
            ("lease-fail", "fail"),
            ("lease-perm", "perm"),
            ("lease-disc", "disc"),
            ("lease-del", "del"),
        ] {
            session.doc_sync.begin_remote_load(doc_id).unwrap();
            session.doc_sync.mark_load_in_flight(doc_id);
            assert!(
                session
                    .doc_sync
                    .stage_remote_delta_if_loading(doc_id, &[1, 2, 3])
            );
            session.doc_sync.mark_stale_reload_needed(doc_id);
            match cleanup_kind {
                "fail" => session.doc_sync.on_load_request_failed(doc_id),
                "perm" => session.doc_sync.on_doc_permission_revoked(doc_id),
                "disc" => session.doc_sync.on_disconnected(),
                "del" => session.doc_sync.mark_permanently_deleted(doc_id),
                _ => unreachable!(),
            }
            let entry = session.doc_sync.entry(doc_id).unwrap();
            assert!(
                !entry.load_in_flight,
                "{cleanup_kind} must clear load_in_flight"
            );
            assert!(
                !entry.stale_reload_needed,
                "{cleanup_kind} must clear stale_reload_needed"
            );
            if let DocSyncPhase::LoadingRemote { staged_deltas } = &entry.phase {
                assert!(
                    staged_deltas.is_empty(),
                    "{cleanup_kind} must clear staged_deltas"
                );
            }
        }
    }
}
