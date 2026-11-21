//! Document load, local state access, diff reconciliation, and remote update application.

#[cfg(feature = "cloud-sync")]
use affine_store::{PushIntent, workspace_db::PendingDocUpdate};
#[cfg(feature = "cloud-sync")]
use blocksuite_playground_doc::session::PageDocSession;

#[cfg(feature = "cloud-sync")]
use super::{
    LoadRepair,
    driver::{ManagedDocKind, is_non_empty_update},
    parse_table_doc_id,
};
#[cfg(feature = "cloud-sync")]
use crate::{
    ClientError, ClientResult,
    session::WorkspaceSession,
    session_ops::{RowStamp, page_apply_error},
};

#[cfg(feature = "cloud-sync")]
impl WorkspaceSession {
    pub(super) fn dispatch_incremental_load(&mut self, doc_id: &str, now_ms: i64) {
        if !self.queue_foreground_load(doc_id, now_ms) {
            let _ = self.send_foreground_load(doc_id, now_ms);
        }
    }

    pub(super) fn send_foreground_load(&mut self, doc_id: &str, now_ms: i64) -> Option<bool> {
        if self.doc_sync.is_load_blocked(doc_id, now_ms) {
            if doc_id == self.space_id {
                self.doc_sync.retry_after_limit(doc_id);
            }
            return None;
        }
        let state_vector = match self.doc_sync.entry(doc_id).map(|e| e.load_repair) {
            Some(LoadRepair::Spent | LoadRepair::DiffSpent) => return None,
            Some(LoadRepair::Due) => None,
            Some(LoadRepair::DiffOnly) => Some(self.local_state_vector_for_doc(doc_id)?),
            _ => self.local_state_vector_for_doc(doc_id),
        };
        let full = state_vector.is_none();
        if let Some(address) = self.doc_address(doc_id)
            && let Some(peer) = &mut self.sync
        {
            let request = match state_vector {
                Some(vector) => peer.diff(address, vector, now_ms),
                None => peer.load(address, now_ms),
            };
            if let Err(crate::remote::RemoteError::RateLimited { retry_after_ms }) = &request {
                self.doc_sync.limit_load(doc_id, *retry_after_ms, now_ms);
            }
            if request.is_ok() {
                self.doc_sync.mark_load_in_flight(doc_id);
                self.doc_sync.spend_due_load_repair(doc_id);
                return Some(full);
            } else if doc_id == self.space_id {
                self.doc_sync.mark_load_failed(doc_id);
            }
        }
        None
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

    pub(super) fn local_state_vector_for_doc(&self, doc_id: &str) -> Option<Vec<u8>> {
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
            // An encoded empty vector (`[0]`) says that the server holds nothing. Here the answer
            // has none. The diff below decodes the vector, so damaged bytes are an error.
            if !is_non_empty_update(remote_sv) {
                self.doc_sync.clear_reconcile_push(doc_id);
                return Ok(());
            }
            match self.local_diff_for_doc(doc_id, remote_sv)? {
                Some(diff) if is_non_empty_update(&diff) => {
                    // Updates that wait for a receipt go out before the reconciliation push.
                    self.release_held_push_of(doc_id, now_ms);
                    self.push_reconcile_doc_update(doc_id, diff, PushIntent::Update, now_ms)?;
                }
                Some(_) if self.web_replica => {
                    // A cold replica needs a receipt even if the server already has its state.
                    if let Some(full) = self.local_full_state_for_doc(doc_id)? {
                        // Updates that wait for a receipt go out before the reconciliation push.
                        self.release_held_push_of(doc_id, now_ms);
                        self.push_reconcile_doc_update(doc_id, full, PushIntent::Update, now_ms)?;
                    }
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

    pub(crate) fn handle_doc_loaded(
        &mut self,
        doc_id: &str,
        missing: &[u8],
        state: &[u8],
        timestamp: i64,
        now_ms: i64,
    ) -> ClientResult<()> {
        // A revoked permission or a delete ended the request, so its late answer asks nothing.
        let requested = self.doc_sync.is_load_in_flight(doc_id);
        let res = self.apply_doc_loaded(doc_id, missing, state, timestamp, now_ms);
        // An answer that stopped at the step budget goes on from the part that it applied. Any
        // other bad answer gets one full load.
        let unfinished = matches!(res, Err(ClientError::UpdateUnfinished(_)))
            && !self
                .doc_sync
                .entry(doc_id)
                .is_some_and(|entry| entry.load_repair == LoadRepair::DiffSpent);
        if res.is_ok() || unfinished {
            self.doc_sync.allow_load_repair(doc_id);
        }
        if res.is_err() {
            if !requested || !(unfinished || self.doc_sync.take_load_repair(doc_id)) {
                self.doc_sync.on_remote_apply_failed(doc_id);
                self.doc_sync.take_stale_reload_needed(doc_id);
                return res;
            }
            self.trigger_reconcile_after_remote_error(doc_id, now_ms);
        }
        if res.is_err() && doc_id == self.space_id {
            self.doc_sync.mark_load_failed(doc_id);
        }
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
                let (applied, first_err) = if is_non_empty_update(missing) {
                    match self.apply_remote_update_bytes(doc_id, missing, now_ms) {
                        Ok(applied) => (applied, None),
                        Err(err) => (false, Some(err)),
                    }
                } else {
                    (false, None)
                };
                if let Some(err) = first_err {
                    if should_reconcile {
                        self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                    }
                    return Err(err);
                }
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Table(_) => {
                let (applied, first_err) = if is_non_empty_update(missing) {
                    match self.apply_remote_db_table_update(doc_id, missing, now_ms) {
                        Ok(applied) => (applied, None),
                        Err(err) => (false, Some(err)),
                    }
                } else {
                    (false, None)
                };
                if let Some(err) = first_err {
                    if should_reconcile {
                        self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                    }
                    return Err(err);
                }
                return self.reconcile_loaded_doc(doc_id, state, should_reconcile, applied, now_ms);
            }
            ManagedDocKind::Page => {
                if self.doc_exists_locally(doc_id) {
                    let (mut applied, mut first_err) = if is_non_empty_update(missing) {
                        match self.apply_remote_update_bytes(doc_id, missing, now_ms) {
                            Ok(applied) => (applied, None),
                            Err(err) => (false, Some(err)),
                        }
                    } else {
                        (false, None)
                    };
                    for delta in &staged_deltas {
                        if !is_non_empty_update(delta) {
                            continue;
                        }
                        match self.apply_remote_update_bytes(doc_id, delta, now_ms) {
                            Ok(delta_applied) => applied |= delta_applied,
                            Err(err) => {
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        if should_reconcile {
                            self.reconcile_loaded_doc(doc_id, state, true, false, now_ms)?;
                        }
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
            let budget = self.remote_integration_max_steps();
            let mut page = PageDocSession::new(doc_id, self.client_id())
                .map_err(|e| ClientError::Store(e.to_string()))?;
            let mut first_err: Option<ClientError> = None;
            let mut has_committed_state = false;
            for update in std::iter::once(missing.to_vec()).chain(staged_deltas) {
                if !is_non_empty_update(&update) {
                    continue;
                }
                match page.apply_remote_update_v1_with_budget(&update, budget) {
                    Ok(applied) => {
                        if let Err(err) = crate::session::rotate_page_client_if_required(&mut page)
                        {
                            first_err.get_or_insert(err);
                            continue;
                        }
                        self.push_stamped_persist_update(
                            PendingDocUpdate {
                                doc_id: doc_id.to_string(),
                                update,
                            },
                            RowStamp::remote(Some(now_ms)),
                        );
                        for cleanup in applied.outbound_updates {
                            self.persist_and_broadcast_cleanup_update(doc_id, cleanup, now_ms);
                        }
                        has_committed_state = true;
                    }
                    Err(err) => {
                        let partial = page.drain_unclaimed_commits();
                        first_err.get_or_insert(page_apply_error(&err, &partial.commits));
                        if !partial.commits.is_empty() {
                            let _ = crate::session::rotate_page_client_if_required(&mut page);
                            self.persist_and_broadcast_commits(doc_id, &partial.commits, now_ms);
                            has_committed_state = true;
                        }
                    }
                }
            }
            if has_committed_state {
                if let Err(err) = self.install_loaded_doc(doc_id, page) {
                    first_err.get_or_insert(err);
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        } else {
            self.doc_sync.on_empty_remote_load(doc_id);
        }
        Ok(())
    }

    pub(super) fn handle_doc_not_found(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<()> {
        let exists_locally = self.doc_exists_locally(doc_id);
        let should_create = self.doc_sync.on_doc_not_found(doc_id, exists_locally);
        if should_create
            && self.doc_sync.has_pending_push(doc_id)
            && let Some(full) = self.local_full_state_for_doc(doc_id)?
            && is_non_empty_update(&full)
        {
            // Updates that wait for a receipt go out before the reconciliation push.
            self.release_held_push_of(doc_id, now_ms);
            self.push_reconcile_doc_update(doc_id, full, PushIntent::Create, now_ms)?;
        }
        Ok(())
    }

    pub(crate) fn trigger_reconcile_after_remote_error(&mut self, doc_id: &str, now_ms: i64) {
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

    pub(super) fn handle_remote_doc_updates(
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
            if self.doc_sync.is_load_repair_spent(doc_id)
                && !self.doc_sync.is_load_in_flight(doc_id)
            {
                self.doc_sync.on_remote_apply_failed(doc_id);
            } else {
                self.trigger_reconcile_after_remote_error(doc_id, now_ms);
            }
            return Err(err);
        }
        self.doc_sync.record_remote_timestamp(doc_id, timestamp);
        if applied {
            self.doc_sync.mark_synced_with_remote_if_clean(doc_id);
        }
        Ok(())
    }
}
