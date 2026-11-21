//! Bidirectional per-document sync event driver for [`WorkspaceSession`].

#[cfg(feature = "cloud-sync")]
use std::collections::BTreeMap;

#[cfg(feature = "cloud-sync")]
use affine_store::{
    sync::{
        DocLifecycleAction, PushDocIntent, SPACE_DELETE_DOC, SPACE_DOC_LIFECYCLE, SPACE_JOIN_BATCH,
        SPACE_LOAD_DOC, SPACE_LOAD_DOC_TIMESTAMPS, SpaceSyncEvent, SpaceSyncState,
    },
    workspace_db::{PendingDocUpdate, TableDocId, UserdataTableName, WORKSPACE_DB_TABLE_NAMES},
};
#[cfg(feature = "cloud-sync")]
use blocksuite_playground_doc::session::PageDocSession;

#[cfg(feature = "cloud-sync")]
use super::parse_table_doc_id;
#[cfg(feature = "cloud-sync")]
use crate::{ClientError, ClientResult, session::WorkspaceSession, session_ops::RowStamp};

pub(crate) fn is_non_empty_update(bin: &[u8]) -> bool {
    !bin.is_empty() && bin != [0, 0]
}

#[cfg(feature = "cloud-sync")]
fn is_usable_state_vector(sv: &[u8]) -> bool {
    !sv.is_empty() && sv != [0, 0]
}

#[cfg(feature = "cloud-sync")]
enum ManagedDocKind {
    Root,
    Table(TableDocId),
    Page,
}

#[cfg(feature = "cloud-sync")]
impl WorkspaceSession {
    /// Ensure an already-hydrated local document has initiated its incremental `space:load-doc`
    /// handshake when connected (`Ready`). Marks `load_in_flight` only after dispatch succeeds.
    pub(crate) fn ensure_loaded_doc_synced(&mut self, doc_id: &str, now_ms: i64) {
        if !self.is_sync_ready()
            || self.doc_sync.is_permanently_deleted(doc_id)
            || self.doc_sync.is_synced(doc_id)
            || self.doc_sync.is_load_in_flight(doc_id)
            || (self.doc_sync.is_missing_on_server(doc_id)
                && !self.doc_sync.has_pending_push(doc_id))
        {
            return;
        }
        self.dispatch_incremental_load(doc_id, now_ms);
    }

    /// Request a remote full-document load for an absent local document, deduplicating in-flight
    /// requests while `LoadingRemote` and returning `DocNotFound` when confirmed absent on server.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn request_remote_doc_load<T>(
        &mut self,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<T> {
        let Some(sync) = &mut self.sync else {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        };
        let Ok(can_dispatch) = self.doc_sync.begin_remote_load(doc_id) else {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        };
        if can_dispatch
            && sync.state() == SpaceSyncState::Ready
            && sync.load_doc(doc_id, None, now_ms).is_ok()
        {
            self.doc_sync.mark_load_in_flight(doc_id);
        }
        Err(ClientError::DocumentLoading(doc_id.to_string()))
    }

    pub(crate) fn poll_invalidation_repair(&mut self, now_ms: i64) {
        if let Some(sync) = &mut self.sync
            && sync.state() == SpaceSyncState::Ready
            && self.doc_sync.take_due_invalidation_repair(now_ms)
        {
            if sync.load_doc_timestamps(None, now_ms).is_ok() {
                self.doc_sync.on_invalidation_repair_started();
            } else {
                self.doc_sync.on_doc_invalidated(now_ms);
            }
        }
    }

    pub(crate) fn process_sync_events(&mut self, now_ms: i64) -> ClientResult<Vec<SpaceSyncEvent>> {
        let Some(sync) = &mut self.sync else {
            return Ok(Vec::new());
        };
        let events = sync.drain_events();
        let mut first_err: Option<ClientError> = None;
        for ev in &events {
            let res: ClientResult<()> = match ev {
                SpaceSyncEvent::Joined { .. } => {
                    self.handle_joined(now_ms);
                    Ok(())
                }
                SpaceSyncEvent::DocLoaded {
                    doc_id,
                    missing,
                    state,
                    timestamp,
                } => self.handle_doc_loaded(doc_id, missing, state, *timestamp, now_ms),
                SpaceSyncEvent::DocNotFound { doc_id } => self.handle_doc_not_found(doc_id, now_ms),
                SpaceSyncEvent::DocUpdatePushed {
                    doc_id, timestamp, ..
                } => {
                    self.doc_sync.on_doc_update_pushed(doc_id, *timestamp);
                    Ok(())
                }
                SpaceSyncEvent::DocTimestampsLoaded { timestamps } => {
                    self.handle_doc_timestamps_loaded(timestamps, now_ms);
                    Ok(())
                }
                SpaceSyncEvent::DocDeleted { doc_id } => {
                    self.doc_sync.mark_delete_acked(doc_id);
                    Ok(())
                }
                SpaceSyncEvent::DocLifecycleApplied {
                    doc_id,
                    lifecycle,
                    deleted_doc_ids,
                    ..
                } => {
                    if *lifecycle == DocLifecycleAction::Delete {
                        self.doc_sync.mark_delete_acked(doc_id);
                        if let Some(ids) = deleted_doc_ids {
                            for id in ids {
                                self.doc_sync.mark_delete_acked(id);
                            }
                        }
                    }
                    Ok(())
                }
                SpaceSyncEvent::RemoteDocUpdates {
                    doc_id,
                    updates,
                    timestamp,
                    ..
                } => self.handle_remote_doc_updates(doc_id, updates, *timestamp, now_ms),
                SpaceSyncEvent::DocInvalidated {
                    inventory_changed, ..
                } => {
                    if !*inventory_changed {
                        self.doc_sync.on_doc_invalidated(now_ms);
                    }
                    Ok(())
                }
                SpaceSyncEvent::RequestFailed { op, doc_id, .. } => {
                    self.handle_request_failed(op, doc_id.as_deref(), now_ms);
                    Ok(())
                }
                SpaceSyncEvent::PermissionRevoked { doc_id, .. } => {
                    if self.is_sync_ready() {
                        if let Some(id) = doc_id {
                            self.doc_sync.on_doc_permission_revoked(id);
                            self.unopened_unpushed_docs.remove(id);
                        }
                    } else {
                        self.doc_sync.on_disconnected();
                    }
                    Ok(())
                }
                SpaceSyncEvent::Disconnected { .. } | SpaceSyncEvent::AuthRequired { .. } => {
                    self.doc_sync.on_disconnected();
                    Ok(())
                }
                SpaceSyncEvent::DocsJoined { .. } => Ok(()),
            };
            if let Err(err) = res
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(events)
    }

    fn handle_joined(&mut self, now_ms: i64) {
        if let Some(sync) = &mut self.sync {
            for doc_id in self.doc_sync.pending_delete_doc_ids_to_dispatch() {
                if sync.delete_doc(&doc_id, now_ms).is_ok() {
                    self.doc_sync.mark_delete_in_flight(&doc_id);
                }
            }
        }
        let root_id = self.space_id.clone();
        if !self.doc_sync.is_load_in_flight(&root_id) {
            self.dispatch_incremental_load(&root_id, now_ms);
        }
        let tables = WORKSPACE_DB_TABLE_NAMES
            .iter()
            .map(|&table| TableDocId::Db(table))
            .chain([TableDocId::Userdata(UserdataTableName::Favorite)]);
        for table in tables {
            let table_doc_id = table.local_doc_id(&self.user_id);
            if !self.doc_sync.is_load_in_flight(&table_doc_id)
                && !self.doc_sync.is_synced(&table_doc_id)
            {
                self.dispatch_incremental_load(&table_doc_id, now_ms);
            }
        }
        if let Some(sync) = &mut self.sync {
            for doc_id in self.doc_sync.loading_doc_ids_to_dispatch() {
                if sync.load_doc(&doc_id, None, now_ms).is_ok() {
                    self.doc_sync.mark_load_in_flight(&doc_id);
                }
            }
        }
        let open_ids: Vec<String> = self.open_docs.keys().cloned().collect();
        for doc_id in open_ids {
            self.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        // An unopened subdoc reconciles once `SqliteWorkspaceStore::flush_session_mutations`
        // loads it.
        for doc_id in self.doc_sync.pending_push_doc_ids() {
            if self.has_local_state(&doc_id) {
                self.ensure_loaded_doc_synced(&doc_id, now_ms);
            }
        }
    }

    fn dispatch_incremental_load(&mut self, doc_id: &str, now_ms: i64) {
        let state_vector = self.local_state_vector_for_doc(doc_id);
        if let Some(sync) = &mut self.sync
            && sync
                .load_doc(doc_id, state_vector.as_deref(), now_ms)
                .is_ok()
        {
            self.doc_sync.mark_load_in_flight(doc_id);
        }
    }

    fn classify_doc(&self, doc_id: &str) -> ManagedDocKind {
        if doc_id == self.space_id {
            ManagedDocKind::Root
        } else if let Some(table) = parse_table_doc_id(doc_id, &self.user_id) {
            ManagedDocKind::Table(table)
        } else {
            ManagedDocKind::Page
        }
    }

    fn doc_exists_locally(&self, doc_id: &str) -> bool {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => true,
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .is_some(),
            ManagedDocKind::Page => {
                self.open_docs.contains_key(doc_id)
                    || self.unopened_unpushed_docs.contains_key(doc_id)
            }
        }
    }

    fn local_state_vector_for_doc(&self, doc_id: &str) -> Option<Vec<u8>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_state_vector_v1()
                .ok(),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .and_then(|t| t.encode_state_vector_v1().ok()),
            ManagedDocKind::Page => self
                .open_docs
                .get(doc_id)
                .or_else(|| self.unopened_unpushed_docs.get(doc_id))
                .and_then(|p| p.encode_state_vector_v1().ok()),
        }
    }

    fn local_diff_for_doc(&self, doc_id: &str, remote_sv: &[u8]) -> ClientResult<Option<Vec<u8>>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_diff_v1(remote_sv)
                .map(Some)
                .map_err(|e| ClientError::Store(e.to_string())),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .map(|t| {
                    t.encode_diff_v1(remote_sv)
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
            ManagedDocKind::Page => self
                .open_docs
                .get(doc_id)
                .or_else(|| self.unopened_unpushed_docs.get(doc_id))
                .map(|p| {
                    p.encode_diff_v1(remote_sv)
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
        }
    }

    fn local_full_state_for_doc(&self, doc_id: &str) -> ClientResult<Option<Vec<u8>>> {
        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .map(Some)
                .map_err(|e| ClientError::Store(e.to_string())),
            ManagedDocKind::Table(table) => self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .map(|t| {
                    t.encode_update_v1()
                        .map_err(|e| ClientError::Store(e.to_string()))
                })
                .transpose(),
            ManagedDocKind::Page => Ok(self.local_doc_update_v1(doc_id)),
        }
    }

    fn reconcile_loaded_doc(
        &mut self,
        doc_id: &str,
        remote_sv: &[u8],
        should_reconcile: bool,
        applied_remote: bool,
        now_ms: i64,
    ) -> ClientResult<()> {
        if should_reconcile {
            if !is_usable_state_vector(remote_sv) {
                self.doc_sync.clear_reconcile_push(doc_id);
                return Ok(());
            }
            match self.local_diff_for_doc(doc_id, remote_sv)? {
                Some(diff) if is_non_empty_update(&diff) => {
                    self.push_reconcile_doc_update(doc_id, diff, PushDocIntent::Update, now_ms)?;
                }
                Some(_) => {
                    self.doc_sync.mark_push_clean_after_load(doc_id);
                }
                None => {
                    self.doc_sync.clear_reconcile_push(doc_id);
                }
            }
        } else if applied_remote {
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        }
        Ok(())
    }

    fn handle_doc_loaded(
        &mut self,
        doc_id: &str,
        missing: &[u8],
        state: &[u8],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        let res = self.apply_doc_loaded(doc_id, missing, state, timestamp, now_ms);
        if self.doc_sync.take_stale_reload_needed(doc_id)
            && self.is_sync_ready()
            && !self.doc_sync.is_permanently_deleted(doc_id)
            && !self.doc_sync.is_load_in_flight(doc_id)
        {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
        res
    }

    fn apply_doc_loaded(
        &mut self,
        doc_id: &str,
        missing: &[u8],
        state: &[u8],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(());
        }
        let needs_reconcile_push = self.doc_sync.needs_reconcile_push(doc_id);
        let staged_deltas = self.doc_sync.on_doc_loaded(doc_id, timestamp);
        let unacked_pushes = self
            .doc_sync
            .entry(doc_id)
            .map_or(0, |e| e.unacked_pushes());
        let needs_push = self.doc_sync.has_pending_push(doc_id);
        let should_reconcile = needs_push && (needs_reconcile_push || unacked_pushes == 0);

        match self.classify_doc(doc_id) {
            ManagedDocKind::Root => {
                let applied = is_non_empty_update(missing)
                    && self.apply_remote_update_bytes(doc_id, missing, now_ms)?;
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Table(_) => {
                let applied = is_non_empty_update(missing)
                    && self.apply_remote_db_table_update(doc_id, missing, now_ms)?;
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Page => {
                if self.doc_exists_locally(doc_id) {
                    let mut applied = is_non_empty_update(missing)
                        && self.apply_remote_update_bytes(doc_id, missing, now_ms)?;
                    let mut first_staged_err: Option<ClientError> = None;
                    for delta in &staged_deltas {
                        if !is_non_empty_update(delta) {
                            continue;
                        }
                        match self.apply_remote_update_bytes(doc_id, delta, now_ms) {
                            Ok(delta_applied) => applied |= delta_applied,
                            Err(err) => {
                                if first_staged_err.is_none() {
                                    first_staged_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_staged_err {
                        if should_reconcile {
                            self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                        }
                        self.trigger_reconcile_after_remote_error(doc_id, now_ms);
                        return Err(err);
                    }
                    return self.reconcile_loaded_doc(
                        doc_id,
                        state,
                        should_reconcile,
                        applied,
                        now_ms,
                    );
                }
            }
        }

        if is_non_empty_update(missing) {
            let mut page = PageDocSession::new(doc_id, self.client_id())
                .map_err(|e| ClientError::Store(e.to_string()))?;
            page.apply_remote_update_v1(missing)
                .map_err(|e| ClientError::Store(e.to_string()))?;
            crate::session::rotate_page_client_if_required(&mut page)?;
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update: missing.to_vec(),
                },
                RowStamp::remote(Some(now_ms)),
            );
            let mut first_staged_err: Option<ClientError> = None;
            for delta in staged_deltas {
                if !is_non_empty_update(&delta) {
                    continue;
                }
                match page
                    .apply_remote_update_v1(&delta)
                    .map_err(|e| ClientError::Store(e.to_string()))
                    .and_then(|_| crate::session::rotate_page_client_if_required(&mut page))
                {
                    Ok(()) => {
                        self.push_stamped_persist_update(
                            PendingDocUpdate {
                                doc_id: doc_id.to_string(),
                                update: delta,
                            },
                            RowStamp::remote(Some(now_ms)),
                        );
                    }
                    Err(err) => {
                        if first_staged_err.is_none() {
                            first_staged_err = Some(err);
                        }
                    }
                }
            }
            self.register_loaded_doc(doc_id, page);
            if let Some(err) = first_staged_err {
                self.trigger_reconcile_after_remote_error(doc_id, now_ms);
                return Err(err);
            }
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        } else {
            self.doc_sync.on_empty_remote_load(doc_id);
        }
        Ok(())
    }

    fn handle_doc_not_found(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<()> {
        let exists_locally = self.doc_exists_locally(doc_id);
        let should_create = self.doc_sync.on_doc_not_found(doc_id, exists_locally);
        if should_create
            && self.doc_sync.has_pending_push(doc_id)
            && let Some(full) = self.local_full_state_for_doc(doc_id)?
            && is_non_empty_update(&full)
        {
            self.push_reconcile_doc_update(doc_id, full, PushDocIntent::Create, now_ms)?;
        }
        Ok(())
    }

    fn trigger_reconcile_after_remote_error(&mut self, doc_id: &str, now_ms: i64) {
        self.doc_sync.on_remote_apply_failed(doc_id);
        if !self.is_sync_ready() || self.doc_sync.is_permanently_deleted(doc_id) {
            return;
        }
        if self.doc_sync.is_load_in_flight(doc_id) {
            self.doc_sync.mark_stale_reload_needed(doc_id);
        } else {
            self.dispatch_incremental_load(doc_id, now_ms);
        }
    }

    fn handle_remote_doc_updates(
        &mut self,
        doc_id: &str,
        updates: &[Vec<u8>],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(());
        }
        let mut applied = false;
        let mut first_err: Option<ClientError> = None;
        for bin in updates {
            if !is_non_empty_update(bin) {
                continue;
            }
            if self.doc_sync.stage_remote_delta_if_loading(doc_id, bin) {
                continue;
            }
            match self.apply_remote_update_bytes(doc_id, bin, now_ms) {
                Ok(update_applied) => {
                    applied |= update_applied;
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            self.trigger_reconcile_after_remote_error(doc_id, now_ms);
            return Err(err);
        }
        self.doc_sync.record_remote_timestamp(doc_id, timestamp);
        if applied {
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        }
        Ok(())
    }

    fn handle_doc_timestamps_loaded(&mut self, timestamps: &BTreeMap<String, i64>, now_ms: i64) {
        let space_id = &self.space_id;
        let user_id = &self.user_id;
        let open_docs = &self.open_docs;
        let unopened_unpushed_docs = &self.unopened_unpushed_docs;
        let advanced = self
            .doc_sync
            .on_doc_timestamps_loaded(timestamps, now_ms, |id| {
                id == space_id
                    || parse_table_doc_id(id, user_id).is_some()
                    || open_docs.contains_key(id)
                    || unopened_unpushed_docs.contains_key(id)
            });
        if !self.is_sync_ready() {
            return;
        }
        for doc_id in advanced {
            let is_managed = doc_id == self.space_id
                || parse_table_doc_id(&doc_id, &self.user_id).is_some()
                || self.open_docs.contains_key(&doc_id);
            if !is_managed || self.doc_sync.is_permanently_deleted(&doc_id) {
                continue;
            }
            if self.doc_sync.is_load_in_flight(&doc_id) {
                self.doc_sync.mark_stale_reload_needed(&doc_id);
                continue;
            }
            self.dispatch_incremental_load(&doc_id, now_ms);
        }
    }

    fn handle_request_failed(&mut self, op: &str, doc_id: Option<&str>, now_ms: i64) {
        match op {
            SPACE_LOAD_DOC | SPACE_JOIN_BATCH => {
                if let Some(id) = doc_id {
                    self.doc_sync.on_load_request_failed(id);
                }
            }
            SPACE_LOAD_DOC_TIMESTAMPS => {
                self.doc_sync.on_load_timestamps_failed(now_ms);
            }
            SPACE_DELETE_DOC | SPACE_DOC_LIFECYCLE => {
                if let Some(id) = doc_id {
                    self.doc_sync.mark_delete_failed(id);
                }
            }
            _ => {}
        }
    }
}
