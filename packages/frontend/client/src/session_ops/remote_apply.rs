//! Remote CRDT updates on [`WorkspaceSession`], and the deltas that the session stages for
//! documents it has not loaded.

use affine_store::workspace_db::PendingDocUpdate;
#[cfg(any(feature = "cloud-sync", test))]
use affine_store::workspace_db::TableDocId;
#[cfg(any(feature = "cloud-sync", test))]
use blocksuite_editor::EditorDocId;
#[cfg(any(feature = "cloud-sync", test))]
use blocksuite_playground_doc::DocError;

#[cfg(any(feature = "cloud-sync", not(target_family = "wasm"), test))]
use crate::doc_sync::is_non_empty_update;
use crate::doc_sync::parse_table_doc_id;
use crate::session::WorkspaceSession;
#[cfg(any(feature = "cloud-sync", test))]
use crate::{
    ClientError, ClientResult,
    session::{MAX_EVICTED_REMOTE_DOCS, MAX_UNVERIFIED_REMOTE_BYTES, MAX_UNVERIFIED_REMOTE_DOCS},
};
use crate::{
    session::{UnhydratedDelta, UnhydratedDeltaOrigin, rotate_page_client_if_required},
    session_ops::RowStamp,
};

/// The text of `y_octo::JwstCodecError` for which `is_integration_step_budget` is true.
#[cfg(any(feature = "cloud-sync", test))]
const STEP_BUDGET_TEXT: &str = "exceeds integration step budget";

/// The error of a remote page update that applied `commits` before it failed.
#[cfg(any(feature = "cloud-sync", test))]
pub(crate) fn page_apply_error<M>(
    error: &DocError,
    commits: &[blocksuite_playground_doc::crdt_v1::SessionCommit<M>],
) -> ClientError {
    match error {
        DocError::Codec(codec) if codec.is_integration_step_budget() && !commits.is_empty() => {
            ClientError::UpdateUnfinished(error.to_string())
        }
        _ => ClientError::Store(error.to_string()),
    }
}

impl WorkspaceSession {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn has_unhydrated_pending_deltas(&self, doc_id: &str) -> bool {
        self.unhydrated_pending_deltas
            .get(doc_id)
            .is_some_and(|deltas| !deltas.is_empty())
    }

    /// Record pages that the durable store of the host holds. Root and table documents stay out.
    pub fn seed_disk_baseline_docs(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        for doc_id in doc_ids {
            if !self.doc_sync.is_permanently_deleted(&doc_id)
                && doc_id != self.space_id
                && parse_table_doc_id(&doc_id, &self.user_id).is_none()
            {
                self.disk_baseline_doc_ids.insert(doc_id);
            }
        }
    }

    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn has_disk_baseline(&self, doc_id: &str) -> bool {
        self.disk_baseline_doc_ids.contains(doc_id)
    }

    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn has_local_unhydrated_deltas(&self, doc_id: &str) -> bool {
        self.unhydrated_pending_deltas
            .get(doc_id)
            .is_some_and(|deltas| {
                deltas
                    .iter()
                    .any(|delta| delta.origin == UnhydratedDeltaOrigin::Local)
            })
    }

    /// Apply the staged changes of `doc_id` to `page` in order. A local change that does not
    /// apply stays staged, and the time of the first failure tells the caller to reconcile.
    pub(crate) fn replay_and_drain_unhydrated_deltas(
        &mut self,
        doc_id: &str,
        page: &mut blocksuite_playground_doc::session::PageDocSession,
    ) -> Option<i64> {
        let deltas = self.unhydrated_pending_deltas.remove(doc_id)?;
        let remote_budget = self.remote_integration_max_steps();
        let mut first_err_ts: Option<i64> = None;
        let mut failed_local: Vec<UnhydratedDelta> = Vec::new();
        for delta in deltas {
            if delta.update.is_empty() || delta.update == [0, 0] {
                continue;
            }
            if delta.origin == UnhydratedDeltaOrigin::Remote {
                match page.apply_remote_update_v1_with_budget(&delta.update, remote_budget) {
                    Ok(applied) => {
                        let _ = rotate_page_client_if_required(page);
                        self.push_stamped_persist_update(
                            PendingDocUpdate {
                                doc_id: doc_id.to_string(),
                                update: delta.update,
                            },
                            RowStamp::remote(delta.timestamp_ms),
                        );
                        for cleanup in applied.outbound_updates {
                            #[cfg(any(feature = "cloud-sync", test))]
                            self.persist_and_broadcast_cleanup_update(
                                doc_id,
                                cleanup,
                                delta.timestamp_ms.unwrap_or(0),
                            );
                            #[cfg(not(any(feature = "cloud-sync", test)))]
                            self.push_stamped_persist_update(
                                PendingDocUpdate {
                                    doc_id: doc_id.to_string(),
                                    update: cleanup,
                                },
                                RowStamp::UNPROVEN,
                            );
                        }
                    }
                    Err(_) => {
                        first_err_ts.get_or_insert(delta.timestamp_ms.unwrap_or(0));
                        let partial = page.drain_unclaimed_commits();
                        if !partial.commits.is_empty() {
                            let _ = rotate_page_client_if_required(page);
                            for commit in partial.commits {
                                if commit.update.is_empty() || commit.update == [0, 0] {
                                    continue;
                                }
                                if commit.origin_kind
                                    == blocksuite_playground_doc::crdt_v1::SessionOriginKind::FormattingCleanup
                                {
                                    #[cfg(any(feature = "cloud-sync", test))]
                                    self.persist_and_broadcast_cleanup_update(
                                        doc_id,
                                        commit.update,
                                        delta.timestamp_ms.unwrap_or(0),
                                    );
                                    #[cfg(not(any(feature = "cloud-sync", test)))]
                                    self.push_stamped_persist_update(
                                        PendingDocUpdate {
                                            doc_id: doc_id.to_string(),
                                            update: commit.update,
                                        },
                                        RowStamp::UNPROVEN,
                                    );
                                } else {
                                    self.push_stamped_persist_update(
                                        PendingDocUpdate {
                                            doc_id: doc_id.to_string(),
                                            update: commit.update,
                                        },
                                        RowStamp::remote(delta.timestamp_ms),
                                    );
                                }
                            }
                        }
                    }
                }
            } else if page.apply_remote_update_v1(&delta.update).is_ok() {
                let _ = rotate_page_client_if_required(page);
            } else {
                first_err_ts.get_or_insert(delta.timestamp_ms.unwrap_or(0));
                failed_local.push(delta);
            }
        }
        if !failed_local.is_empty() {
            self.unhydrated_pending_deltas
                .insert(doc_id.to_owned(), failed_local);
        }
        first_err_ts
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn unhydrated_deltas_provide_root(
        &self,
        doc_id: &str,
        base: &blocksuite_playground_doc::session::PageDocSession,
    ) -> bool {
        let Some(deltas) = self.unhydrated_pending_deltas.get(doc_id) else {
            return false;
        };
        if deltas.is_empty() {
            return false;
        }
        let Ok(mut probe) =
            blocksuite_playground_doc::session::PageDocSession::new(doc_id, base.client_id())
        else {
            return false;
        };
        if let Ok(base_bytes) = base.encode_update_v1()
            && is_non_empty_update(&base_bytes)
        {
            let _ = probe.apply_remote_update_v1(&base_bytes);
        }
        self.replay_unhydrated_deltas_into(doc_id, &mut probe);
        probe
            .read_page_snapshot()
            .ok()
            .and_then(|snap| snap.root)
            .is_some()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn replay_unhydrated_deltas_into(
        &self,
        doc_id: &str,
        page: &mut blocksuite_playground_doc::session::PageDocSession,
    ) {
        if let Some(deltas) = self.unhydrated_pending_deltas.get(doc_id) {
            let remote_budget = self.remote_integration_max_steps();
            for delta in deltas {
                if !is_non_empty_update(&delta.update) {
                    continue;
                }
                if delta.origin == UnhydratedDeltaOrigin::Remote {
                    if page
                        .apply_remote_update_v1_with_budget(&delta.update, remote_budget)
                        .is_err()
                    {
                        let _ = page.drain_unclaimed_commits();
                    }
                    let _ = rotate_page_client_if_required(page);
                } else if page.apply_remote_update_v1(&delta.update).is_ok() {
                    let _ = rotate_page_client_if_required(page);
                }
            }
        }
    }

    pub(crate) fn forget_unverified_remote_doc(&mut self, doc_id: &str) {
        self.unverified_remote_docs.retain(|(id, _)| id != doc_id);
    }

    /// Drop the staged remote deltas of `doc_id` and keep its staged local deltas.
    #[cfg(any(feature = "cloud-sync", not(target_family = "wasm"), test))]
    pub(crate) fn drop_remote_unhydrated_deltas(&mut self, doc_id: &str) {
        self.forget_unverified_remote_doc(doc_id);
        if let Some(deltas) = self.unhydrated_pending_deltas.get_mut(doc_id) {
            deltas.retain(|delta| delta.origin == UnhydratedDeltaOrigin::Local);
            if deltas.is_empty() {
                self.unhydrated_pending_deltas.remove(doc_id);
            }
        }
    }

    /// Number of unhydrated documents currently holding staged deltas in memory.
    pub fn unhydrated_pending_delta_doc_count(&self) -> usize {
        self.unhydrated_pending_deltas.len()
    }

    /// Total staged delta bytes currently resident for unhydrated documents.
    pub fn unhydrated_pending_delta_bytes(&self) -> usize {
        self.unhydrated_pending_deltas
            .values()
            .flat_map(|deltas| deltas.iter())
            .map(|d| d.update.len())
            .sum()
    }

    /// Stage a passive remote delta of a document unknown to this SQLite-backed session: another
    /// writer can have added it, so the next flush keeps it only if SQLite has the document.
    /// Above the limits, the oldest document loses its staged remote deltas, and the next flush
    /// looks it up in SQLite by ID to load it again from the server.
    #[cfg(any(feature = "cloud-sync", test))]
    fn stage_unverified_remote_delta(&mut self, doc_id: &str, update: &[u8]) {
        let docs = &mut self.unverified_remote_docs;
        match docs.iter_mut().find(|(id, _)| id == doc_id) {
            Some((_, bytes)) => *bytes += update.len(),
            None => docs.push_back((doc_id.to_string(), update.len())),
        }
        self.unhydrated_pending_deltas
            .entry(doc_id.to_string())
            .or_default()
            .push(UnhydratedDelta {
                update: update.to_vec(),
                timestamp_ms: None,
                origin: UnhydratedDeltaOrigin::Remote,
            });
        while self.unverified_remote_docs.len() > MAX_UNVERIFIED_REMOTE_DOCS
            || self
                .unverified_remote_docs
                .iter()
                .map(|(_, b)| b)
                .sum::<usize>()
                > MAX_UNVERIFIED_REMOTE_BYTES
        {
            let Some((evicted, _)) = self.unverified_remote_docs.pop_front() else {
                break;
            };
            self.drop_remote_unhydrated_deltas(&evicted);
            if !self.evicted_remote_doc_ids.contains(&evicted) {
                if self.evicted_remote_doc_ids.len() == MAX_EVICTED_REMOTE_DOCS {
                    self.evicted_remote_doc_ids.pop_front();
                }
                self.evicted_remote_doc_ids.push_back(evicted);
            }
        }
    }

    /// Number of document IDs whose staged remote deltas were dropped before a flush could look
    /// them up in SQLite.
    pub fn evicted_remote_doc_count(&self) -> usize {
        self.evicted_remote_doc_ids.len()
    }

    /// Apply or stage remote `update_v1` of `doc_id`. Returns `true` when the update is applied
    /// or staged for SQLite.
    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn apply_remote_update_bytes(
        &mut self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if !is_non_empty_update(update_v1) {
            return Ok(false);
        }
        let budget = self.remote_integration_max_steps();
        if doc_id == self.space_id {
            let apply_res = self
                .directory
                .lock_directory()
                .db_mut()
                .apply_remote_root_update_with_budget(update_v1, budget);
            return match apply_res {
                Ok(_) => {
                    self.push_remote_persist_update(doc_id, update_v1, now_ms);
                    Ok(true)
                }
                Err(err) => {
                    let partial = self
                        .directory
                        .lock_directory()
                        .db_mut()
                        .drain_unclaimed_root_commits()?;
                    self.persist_and_broadcast_commits(doc_id, &partial, now_ms);
                    // The store keeps only the text of the codec error.
                    let text = err.to_string();
                    Err(if text.contains(STEP_BUDGET_TEXT) && !partial.is_empty() {
                        ClientError::UpdateUnfinished(text)
                    } else {
                        err.into()
                    })
                }
            };
        }
        if parse_table_doc_id(doc_id, &self.user_id).is_some() {
            return self.apply_remote_db_table_update(doc_id, update_v1, now_ms);
        }
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(false);
        }
        if let Some(page) = self.open_docs.get_mut(doc_id) {
            match page.apply_remote_update_v1_with_budget(update_v1, budget) {
                Ok(applied) => {
                    rotate_page_client_if_required(page)?;
                    if let Ok(snap) = page.read_page_snapshot_arc() {
                        self.directory.upsert_doc_snapshot(
                            &EditorDocId::new(doc_id),
                            snap,
                            page.revision(),
                        );
                    }
                    let cleanup = applied.outbound_updates;
                    self.push_remote_persist_update(doc_id, update_v1, now_ms);
                    for update in cleanup {
                        self.persist_and_broadcast_cleanup_update(doc_id, update, now_ms);
                    }
                    Ok(true)
                }
                Err(err) => {
                    let partial = page.drain_unclaimed_commits();
                    if !partial.commits.is_empty() {
                        let _ = rotate_page_client_if_required(page);
                        if let Ok(snap) = page.read_page_snapshot_arc() {
                            self.directory.upsert_doc_snapshot(
                                &EditorDocId::new(doc_id),
                                snap,
                                page.revision(),
                            );
                        }
                    }
                    self.persist_and_broadcast_commits(doc_id, &partial.commits, now_ms);
                    Err(page_apply_error(&err, &partial.commits))
                }
            }
        } else if let Some(page) = self.unopened_unpushed_docs.get_mut(doc_id) {
            match page.apply_remote_update_v1_with_budget(update_v1, budget) {
                Ok(applied) => {
                    rotate_page_client_if_required(page)?;
                    let cleanup = applied.outbound_updates;
                    self.push_remote_persist_update(doc_id, update_v1, now_ms);
                    for update in cleanup {
                        self.persist_and_broadcast_cleanup_update(doc_id, update, now_ms);
                    }
                    Ok(true)
                }
                Err(err) => {
                    let partial = page.drain_unclaimed_commits();
                    if !partial.commits.is_empty() {
                        let _ = rotate_page_client_if_required(page);
                    }
                    self.persist_and_broadcast_commits(doc_id, &partial.commits, now_ms);
                    Err(page_apply_error(&err, &partial.commits))
                }
            }
        } else if self.has_disk_baseline(doc_id) || self.has_local_unhydrated_deltas(doc_id) {
            self.unhydrated_pending_deltas
                .entry(doc_id.to_string())
                .or_default()
                .push(UnhydratedDelta {
                    update: update_v1.to_vec(),
                    timestamp_ms: Some(now_ms),
                    origin: UnhydratedDeltaOrigin::Remote,
                });
            Ok(true)
        } else if self.doc_sync.is_load_in_flight(doc_id) {
            self.doc_sync.mark_stale_reload_needed(doc_id);
            Ok(false)
        } else {
            // A SQLite-backed session cannot read SQLite here, so the next flush checks whether
            // another writer added the document. A session in memory has no other writer.
            if self.has_sqlite_backing {
                self.stage_unverified_remote_delta(doc_id, update_v1);
            }
            Ok(false)
        }
    }

    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn persist_and_broadcast_commits<M>(
        &mut self,
        doc_id: &str,
        commits: &[blocksuite_playground_doc::crdt_v1::SessionCommit<M>],
        now_ms: i64,
    ) {
        for commit in commits {
            if !is_non_empty_update(&commit.update) {
                continue;
            }
            if commit.origin_kind
                == blocksuite_playground_doc::crdt_v1::SessionOriginKind::FormattingCleanup
            {
                self.persist_and_broadcast_cleanup_update(doc_id, commit.update.clone(), now_ms);
            } else {
                self.push_remote_persist_update(doc_id, &commit.update, now_ms);
            }
        }
    }

    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn persist_and_broadcast_cleanup_update(
        &mut self,
        doc_id: &str,
        update: Vec<u8>,
        now_ms: i64,
    ) {
        if !is_non_empty_update(&update) {
            return;
        }
        if let Ok(push) = self.push_local_doc_update(
            doc_id,
            update.as_slice(),
            affine_store::PushIntent::Update,
            now_ms,
        ) {
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update,
                },
                push.stamp(),
            );
        } else {
            self.doc_sync.seed_unpushed_docs([doc_id.to_string()]);
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update,
                },
                RowStamp {
                    event_ms: Some(now_ms),
                    ..RowStamp::UNPROVEN
                },
            );
        }
    }

    #[cfg(any(feature = "cloud-sync", test))]
    fn push_remote_persist_update(&mut self, doc_id: &str, update_v1: &[u8], now_ms: i64) {
        self.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.to_string(),
                update: update_v1.to_vec(),
            },
            RowStamp::remote(Some(now_ms)),
        );
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn unhydrated_delta_doc_ids(&self) -> Vec<String> {
        self.unhydrated_pending_deltas
            .iter()
            .filter(|(_, deltas)| {
                deltas
                    .iter()
                    .any(|delta| delta.origin == UnhydratedDeltaOrigin::Remote)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn drain_unhydrated_deltas_for_docs(
        &mut self,
        doc_ids: &[String],
    ) -> Vec<(PendingDocUpdate, RowStamp)> {
        let mut out = Vec::new();
        for id in doc_ids {
            self.forget_unverified_remote_doc(id);
            if let Some(deltas) = self.unhydrated_pending_deltas.get_mut(id) {
                let mut local_only = Vec::new();
                for delta in std::mem::take(deltas) {
                    match delta.origin {
                        UnhydratedDeltaOrigin::Remote => out.push((
                            PendingDocUpdate {
                                doc_id: id.clone(),
                                update: delta.update,
                            },
                            RowStamp::remote(delta.timestamp_ms),
                        )),
                        UnhydratedDeltaOrigin::Local => local_only.push(delta),
                    }
                }
                if local_only.is_empty() {
                    self.unhydrated_pending_deltas.remove(id);
                } else {
                    *deltas = local_only;
                }
            }
        }
        out
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn discard_remote_unhydrated_deltas_without_baseline(
        &mut self,
        missing_doc_ids: &[String],
    ) {
        for id in missing_doc_ids {
            self.disk_baseline_doc_ids.remove(id);
            self.drop_remote_unhydrated_deltas(id);
        }
    }

    /// Settle the evicted document IDs after a flush looked them all up in SQLite. A document
    /// that SQLite has (another writer added it) becomes a disk document that the session loads
    /// and reconciles with the server, so the dropped remote changes come back with that load.
    /// The other IDs are dropped.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn settle_evicted_remote_docs(
        &mut self,
        in_sqlite: &std::collections::HashSet<String>,
    ) {
        let found: Vec<String> = std::mem::take(&mut self.evicted_remote_doc_ids)
            .into_iter()
            .filter(|id| in_sqlite.contains(id) && !self.doc_sync.is_permanently_deleted(id))
            .collect();
        self.seed_disk_baseline_docs(found.iter().cloned());
        self.doc_sync.seed_unpushed_docs(found);
    }

    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) fn apply_remote_db_table_update(
        &mut self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        let budget = self.remote_integration_max_steps();
        match parse_table_doc_id(doc_id, &self.user_id) {
            Some(TableDocId::Userdata(table)) => {
                let res = self
                    .directory
                    .lock_directory()
                    .db_mut()
                    .merge_remote_userdata_table_with_budget(table, update_v1, budget);
                match res {
                    Ok(snapshot) => {
                        self.push_remote_persist_update(
                            doc_id,
                            snapshot.as_deref().unwrap_or(update_v1),
                            now_ms,
                        );
                        Ok(true)
                    }
                    Err((err, None)) => Err(err.into()),
                    // The store returns an applied part only when the step budget ended.
                    Err((err, Some(applied))) => {
                        self.push_remote_persist_update(doc_id, &applied, now_ms);
                        Err(ClientError::UpdateUnfinished(err.to_string()))
                    }
                }
            }
            Some(table) => {
                let res = self
                    .directory
                    .lock_directory()
                    .db_mut()
                    .load_table_doc_with_budget(table, update_v1, budget);
                match res {
                    Ok(()) => {
                        self.push_remote_persist_update(doc_id, update_v1, now_ms);
                        Ok(true)
                    }
                    Err((err, None)) => Err(err.into()),
                    // The store returns an applied part only when the step budget ended.
                    Err((err, Some(applied))) => {
                        self.push_remote_persist_update(doc_id, &applied, now_ms);
                        Err(ClientError::UpdateUnfinished(err.to_string()))
                    }
                }
            }
            None => {
                self.push_remote_persist_update(doc_id, update_v1, now_ms);
                Ok(true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{FolderRow, WorkspaceDbTableName};
    use blocksuite_editor::{EditorDocId, WorkspaceDocDirectory};
    use blocksuite_playground_doc::{
        crdt_v1::{
            DEFAULT_REMOTE_INTEGRATION_MAX_STEPS, TRUSTED_INTEGRATION_MAX_STEPS,
            revert_crdt_update_v1,
        },
        schema::BlockSpec,
        session::PageDocSession,
    };
    use y_octo::StateVector;

    use crate::{ClientError, EditorDocMode, HostKind, WorkspaceSession};

    fn make_session() -> (WorkspaceSession, String) {
        let mut session = WorkspaceSession::new(
            "ws-budget",
            "user-1",
            1,
            HostKind::Native,
            "s1",
            "https://example.com",
            1_000,
        )
        .expect("session");
        let (created, _) = session
            .create_document("Base", EditorDocMode::Page, Some("doc-1"), 1_000)
            .expect("create doc");
        let _ = session.drain_persist_updates();
        (session, created.id.as_str().to_string())
    }

    #[test]
    fn remote_step_budget_truncation_drains_persists_projects_and_replays_idempotently() {
        let (mut session, doc_id) = make_session();
        assert_eq!(
            session.remote_integration_max_steps(),
            DEFAULT_REMOTE_INTEGRATION_MAX_STEPS
        );
        let base = session.doc_update_v1(&doc_id).expect("base");

        let mut source = PageDocSession::new(&doc_id, 77).expect("source");
        source.apply_remote_update_v1(&base).expect("apply base");
        let sv_base = source.encode_state_vector_v1().expect("sv");
        for i in 0..10 {
            source
                .add_block(
                    format!("blk-{i}"),
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    10 + i as u64,
                )
                .expect("add block");
        }
        let remote_update = source.encode_diff_v1(&sv_base).expect("diff");

        let rev_before = session.open_docs[&doc_id].revision();
        session.set_remote_integration_max_steps(5);
        let err = session
            .apply_remote_update_bytes(&doc_id, &remote_update, 2_000)
            .expect_err("tight budget must fail");
        assert!(
            err.to_string().contains("integration"),
            "unexpected error: {err}"
        );

        // Drained prefix must already be in the persist queue and projected into directory.
        let persisted = session.drain_persist_updates();
        assert!(
            !persisted.is_empty(),
            "committed prefix must be drained and queued for persistence before peer.diff"
        );
        assert!(session.open_docs[&doc_id].revision() > rev_before);
        let live_sv = session.open_docs[&doc_id]
            .encode_state_vector_v1()
            .expect("live sv");
        assert_ne!(live_sv, sv_base);
        let dir_snap = session
            .directory()
            .doc_snapshot(&EditorDocId::new(&doc_id))
            .expect("projected snapshot");
        assert!(dir_snap.root.is_some());

        // Simulating restart from persisted prefix + diff from live SV converges identically.
        let mut restarted = PageDocSession::new(&doc_id, 88).expect("restarted");
        restarted.apply_remote_update_v1(&base).expect("base");
        for item in &persisted {
            restarted
                .apply_remote_update_v1(&item.update)
                .expect("persisted prefix");
        }
        assert_eq!(
            restarted.encode_state_vector_v1().expect("restarted sv"),
            live_sv
        );
        let remainder = source.encode_diff_v1(&live_sv).expect("remainder");
        restarted
            .apply_remote_update_v1(&remainder)
            .expect("remainder");
        assert_eq!(
            restarted.encode_state_vector_v1().expect("final sv"),
            source.encode_state_vector_v1().expect("source sv")
        );

        // Replaying the full update on the live session with default budget is idempotent.
        session.set_remote_integration_max_steps(DEFAULT_REMOTE_INTEGRATION_MAX_STEPS);
        session
            .apply_remote_update_bytes(&doc_id, &remote_update, 3_000)
            .expect("idempotent replay");
        assert_eq!(
            session.open_docs[&doc_id]
                .encode_state_vector_v1()
                .expect("live final sv"),
            source.encode_state_vector_v1().expect("source sv")
        );
    }

    #[test]
    fn remote_step_budget_2027z_unlocked_pending_prefix_survives_restart() {
        // 20:27Z counterexample: a previously pending out-of-order update unlocked during a
        // budget-exhausted remote apply must be persisted via drain_unclaimed_commits() so that
        // restarting from storage + peer.diff(live_sv) does not lose the unlocked prefix.
        let (mut session, doc_id) = make_session();
        let base = session.doc_update_v1(&doc_id).expect("base");

        let mut author_a = PageDocSession::new(&doc_id, 11).expect("author_a");
        author_a.apply_remote_update_v1(&base).expect("base");
        let sv_base = author_a.encode_state_vector_v1().expect("sv_base");
        author_a
            .add_block("gap", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
            .expect("gap");
        let u_gap = author_a.encode_diff_v1(&sv_base).expect("u_gap");

        let sv_after_gap = author_a.encode_state_vector_v1().expect("sv_after_gap");
        author_a
            .add_block(
                "unlocked-block",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                3,
            )
            .expect("unlocked");
        let sv_with_unlocked = author_a.encode_state_vector_v1().expect("sv_with_unlocked");
        for i in 0..12 {
            author_a
                .add_block(
                    format!("tail-{i}"),
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    10 + i as u64,
                )
                .expect("tail");
        }
        let u_pending = author_a.encode_diff_v1(&sv_after_gap).expect("u_pending");

        // Authoritative server has everything.
        let mut server = PageDocSession::new(&doc_id, 99).expect("server");
        server.apply_remote_update_v1(&base).expect("base");
        server.apply_remote_update_v1(&u_gap).expect("gap");
        server.apply_remote_update_v1(&u_pending).expect("pending");

        // Find a budget where applying u_gap unlocks & integrates `unlocked-block`, then
        // exhausts the step budget partway through `tail-0..12`.
        let target_clock = StateVector::decode_v1(&sv_with_unlocked).unwrap().get(&11);
        let mut chosen_budget = None;
        for step in 1..400 {
            let mut probe = PageDocSession::new(&doc_id, 55).expect("probe");
            probe.apply_remote_update_v1(&base).expect("base");
            probe.apply_remote_update_v1(&u_pending).expect("pending");
            if probe
                .apply_remote_update_v1_with_budget(&u_gap, step)
                .is_err()
            {
                let sv_now =
                    StateVector::decode_v1(&probe.encode_state_vector_v1().expect("sv_now"))
                        .unwrap();
                if sv_now.get(&11) >= target_clock {
                    chosen_budget = Some(step);
                    break;
                }
            }
        }
        let budget = chosen_budget.expect("must find budget unlocking pending before truncation");

        // 1. Out-of-order u_pending arrives (waits in session pending_updates).
        session
            .apply_remote_update_bytes(&doc_id, &u_pending, 2_000)
            .expect("stage pending");
        let _ = session.drain_persist_updates();

        // 2. u_gap arrives under tight budget -> unlocks u_pending, then errs. Note u_gap itself
        //    does NOT contain `unlocked-block`.
        session.set_remote_integration_max_steps(budget);
        assert!(
            session
                .apply_remote_update_bytes(&doc_id, &u_gap, 2_001)
                .is_err()
        );

        let live_sv = session.open_docs[&doc_id]
            .encode_state_vector_v1()
            .expect("live_sv");
        assert!(
            StateVector::decode_v1(&live_sv).unwrap().get(&11) >= target_clock,
            "live SV must include unlocked pending structs"
        );
        let drained_persisted = session.drain_persist_updates();
        assert!(!drained_persisted.is_empty());

        // 3. Restart from ONLY base + drained_persisted + server.diff(live_sv) (server.diff
        //    omits `unlocked-block` because live_sv already covers it!).
        let mut restarted = PageDocSession::new(&doc_id, 66).expect("restarted");
        restarted.apply_remote_update_v1(&base).expect("base");
        for item in &drained_persisted {
            restarted
                .apply_remote_update_v1(&item.update)
                .expect("drained commit");
        }
        let server_diff = server.encode_diff_v1(&live_sv).expect("server_diff");
        restarted
            .apply_remote_update_v1(&server_diff)
            .expect("server_diff");

        let snap = restarted.read_page_snapshot().expect("snap");
        assert!(
            snap.root
                .unwrap()
                .children
                .iter()
                .any(|c| c.id == "unlocked-block"),
            "unlocked pending block must survive restart when drained commits are persisted"
        );
        assert_eq!(
            restarted.encode_state_vector_v1().expect("final sv"),
            server.encode_state_vector_v1().expect("server sv")
        );
    }

    #[test]
    fn remote_step_budget_pure_delete_set_truncation_persists_without_sv_change() {
        let (mut session, doc_id) = make_session();
        let base = session.doc_update_v1(&doc_id).expect("base");

        let mut source = PageDocSession::new(&doc_id, 77).expect("source");
        source.apply_remote_update_v1(&base).expect("base");
        let sv_0 = source.encode_state_vector_v1().expect("sv_0");
        for i in 0..16 {
            source
                .add_block(
                    format!("del-{i}"),
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    10 + i as u64,
                )
                .expect("add");
        }
        let add_all = source.encode_diff_v1(&sv_0).expect("add_all");
        session
            .apply_remote_update_bytes(&doc_id, &add_all, 2_000)
            .expect("apply adds");
        let _ = session.drain_persist_updates();

        // Produce a pure DeleteSet update (SV stays identical!).
        let sv_before_del = source.encode_state_vector_v1().expect("sv_before_del");
        for i in 0..16 {
            source
                .delete_block_subtree("root", &format!("del-{i}"), 100 + i as u64)
                .expect("delete");
        }
        let delete_only = source.encode_diff_v1(&sv_before_del).expect("delete_only");
        assert_eq!(
            source.encode_state_vector_v1().expect("sv_after_del"),
            sv_before_del
        );

        // Find a budget that commits at least one deletion before exhausting mid-DeleteSet.
        let mut chosen_budget = None;
        for step in (10..500).step_by(5) {
            let mut probe = PageDocSession::new(&doc_id, 55).expect("probe");
            probe.apply_remote_update_v1(&base).expect("base");
            probe.apply_remote_update_v1(&add_all).expect("add_all");
            if probe
                .apply_remote_update_v1_with_budget(&delete_only, step)
                .is_err()
                && !probe.drain_unclaimed_commits().commits.is_empty()
            {
                chosen_budget = Some(step);
                break;
            }
        }
        let budget = chosen_budget.expect("must find budget that truncates DeleteSet mid-way");

        let rev_before = session.open_docs[&doc_id].revision();
        session.set_remote_integration_max_steps(budget);
        assert!(
            session
                .apply_remote_update_bytes(&doc_id, &delete_only, 2_100)
                .is_err()
        );

        // SV is unchanged, yet partial deletion commit must be drained, persisted, and projected.
        let sv_after = session.open_docs[&doc_id]
            .encode_state_vector_v1()
            .expect("sv_after");
        assert_eq!(sv_after, sv_before_del);
        assert!(session.open_docs[&doc_id].revision() > rev_before);
        let persisted = session.drain_persist_updates();
        assert!(
            !persisted.is_empty(),
            "pure DeleteSet truncation must still drain and persist committed deletions"
        );

        // Asking source for diff at unchanged sv_after brings back the remaining deletions.
        let diff_from_same_sv = source.encode_diff_v1(&sv_after).expect("diff");
        session.set_remote_integration_max_steps(DEFAULT_REMOTE_INTEGRATION_MAX_STEPS);
        session
            .apply_remote_update_bytes(&doc_id, &diff_from_same_sv, 2_200)
            .expect("apply remaining deletions");
        let final_children = session.open_docs[&doc_id]
            .read_page_snapshot()
            .expect("snap")
            .root
            .unwrap()
            .children;
        assert!(
            final_children.iter().all(|c| !c.id.starts_with("del-")),
            "all deletions must converge after follow-up diff"
        );
    }

    #[test]
    fn remote_step_budget_root_and_table_docs_drain_and_persist_while_local_stays_unbounded() {
        let (mut session, doc_id) = make_session();
        let root_id = session.space_id().to_string();

        // Build a remote root update with multiple pages.
        let mut remote_root = WorkspaceSession::new(
            &root_id,
            "user-1",
            42,
            HostKind::Native,
            "s1",
            "https://example.com",
            1_000,
        )
        .expect("remote_root");
        for i in 0..8 {
            remote_root
                .create_document(
                    &format!("Page {i}"),
                    EditorDocMode::Page,
                    Some(&format!("p-{i}")),
                    1_010 + i,
                )
                .expect("create");
        }
        let remote_root_v1 = remote_root
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .expect("encode root");

        session.set_remote_integration_max_steps(15);
        assert!(matches!(
            session.apply_remote_update_bytes(&root_id, &remote_root_v1, 2_000),
            Err(ClientError::UpdateUnfinished(_))
        ));
        assert!(
            !session.drain_persist_updates().is_empty(),
            "truncated remote root update must persist drained commits"
        );

        // Build a remote db$folders table update with multiple rows.
        let folders_doc_id = WorkspaceDbTableName::Folders.local_doc_id();
        for i in 0..8 {
            remote_root
                .upsert_folder_row(
                    &FolderRow {
                        id: format!("f-{i}"),
                        parent_id: None,
                        folder_type: "folder".into(),
                        data: format!("Folder {i}"),
                        index: format!("a{i}"),
                    },
                    1_020 + i,
                )
                .expect("upsert folder");
        }
        let remote_folders_v1 = remote_root
            .directory()
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::Folders)
            .expect("folders table")
            .encode_update_v1()
            .expect("encode folders");

        assert!(matches!(
            session.apply_remote_update_bytes(&folders_doc_id, &remote_folders_v1, 2_001),
            Err(ClientError::UpdateUnfinished(_))
        ));
        assert!(
            !session.drain_persist_updates().is_empty(),
            "truncated remote table update must persist its committed prefix"
        );

        // Local PageDocSession and history revert remain unbounded (TRUSTED_INTEGRATION_MAX_STEPS).
        let local_page = PageDocSession::new(&doc_id, 5).expect("local_page");
        assert_eq!(
            local_page.inner().max_remote_integration_steps(),
            TRUSTED_INTEGRATION_MAX_STEPS
        );
        let base = session.doc_update_v1(&doc_id).expect("base");
        let revert = revert_crdt_update_v1(&base, &base).expect("revert");
        assert!(!revert.is_empty());
    }

    #[test]
    fn remote_step_budget_fixed_small_budget_converges_over_multiple_rounds() {
        let (mut session, doc_id) = make_session();
        let base = session.doc_update_v1(&doc_id).expect("base");

        let mut server = PageDocSession::new(&doc_id, 77).expect("server");
        server.apply_remote_update_v1(&base).expect("base");
        for i in 0..16 {
            server
                .add_block(
                    format!("chunk-{i}"),
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    10 + i as u64,
                )
                .expect("add");
        }
        let target_sv = server.encode_state_vector_v1().expect("target_sv");

        // Keep the remote step budget fixed at a small value across every round.
        session.set_remote_integration_max_steps(25);
        let mut persisted_all = Vec::new();
        let mut rounds = 0usize;
        loop {
            rounds += 1;
            assert!(rounds <= 32, "must converge in bounded rounds");
            let live_sv = session.open_docs[&doc_id]
                .encode_state_vector_v1()
                .expect("live_sv");
            let diff = server.encode_diff_v1(&live_sv).expect("diff");
            let res = session.apply_remote_update_bytes(&doc_id, &diff, 2_000 + rounds as i64);
            persisted_all.extend(session.drain_persist_updates());
            if res.is_ok() {
                break;
            }
            let next_sv = session.open_docs[&doc_id]
                .encode_state_vector_v1()
                .expect("next_sv");
            assert_ne!(next_sv, live_sv, "each truncated round must make progress");
        }
        assert!(rounds > 1, "expected multi-round convergence, got {rounds}");
        assert_eq!(
            session.open_docs[&doc_id]
                .encode_state_vector_v1()
                .expect("final_sv"),
            target_sv
        );

        // Replaying persisted prefixes into a fresh session converges identically.
        let mut restarted = PageDocSession::new(&doc_id, 88).expect("restarted");
        restarted.apply_remote_update_v1(&base).expect("base");
        for item in &persisted_all {
            restarted
                .apply_remote_update_v1(&item.update)
                .expect("persisted");
        }
        assert_eq!(
            restarted.encode_state_vector_v1().expect("restarted_sv"),
            target_sv
        );
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn apply_doc_loaded_replays_staged_deltas_and_triggers_reconcile_on_budget_errors() {
        use affine_store::{DocAddress, PeerSyncEvent, PeerSyncState};

        use crate::remote::{
            DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult,
        };

        #[derive(Default)]
        struct ReadyPeer;

        impl DocumentPeer for ReadyPeer {
            fn state(&self) -> PeerSyncState {
                PeerSyncState::Ready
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
                Vec::new()
            }
            fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                None
            }
        }

        let (mut session, doc_id) = make_session();
        let root_id = session.space_id().to_string();
        let folders_id = WorkspaceDbTableName::Folders.local_doc_id();
        session.sync = Some(Box::new(ReadyPeer));

        let base = session.doc_update_v1(&doc_id).expect("base");
        let mut src = PageDocSession::new(&doc_id, 77).expect("src");
        src.apply_remote_update_v1(&base).expect("base");
        let sv0 = src.encode_state_vector_v1().expect("sv0");
        for i in 0..8 {
            src.add_block(
                format!("m-{i}"),
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                10 + i as u64,
            )
            .expect("add");
        }
        let missing_big = src.encode_diff_v1(&sv0).expect("missing_big");

        let mut staged_src = PageDocSession::new(&doc_id, 88).expect("staged_src");
        staged_src.apply_remote_update_v1(&base).expect("base");
        let sv_s0 = staged_src.encode_state_vector_v1().expect("sv_s0");
        staged_src
            .add_block(
                "staged-note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                99,
            )
            .expect("staged");
        let staged_delta = staged_src.encode_diff_v1(&sv_s0).expect("staged_delta");

        // 1. Existing page: missing fails budget -> staged_deltas still replay AND reconcile triggers.
        session
            .doc_sync
            .begin_remote_load(&doc_id)
            .expect("begin_remote_load");
        session.doc_sync.mark_load_in_flight(&doc_id);
        assert!(
            session
                .doc_sync
                .stage_remote_delta_if_loading(&doc_id, &staged_delta)
        );
        session.set_remote_integration_max_steps(40);
        assert!(
            session
                .handle_doc_loaded(&doc_id, &missing_big, &sv0, 2_000, 2_000)
                .is_err()
        );
        assert!(
            session.doc_sync.is_load_in_flight(&doc_id),
            "existing page must trigger reconcile instead of staying stuck in Synced"
        );
        assert!(
            session.open_docs[&doc_id]
                .read_page_snapshot()
                .expect("snap")
                .root
                .unwrap()
                .children
                .iter()
                .any(|c| c.id == "staged-note"),
            "staged delta must not be dropped when missing hits step budget"
        );

        // 2. New page with 0-prefix truncation (budget=1): must still trigger reconcile.
        let new_doc_id = "new-zero-prefix".to_string();
        session.doc_sync.mark_load_in_flight(&new_doc_id);
        session.set_remote_integration_max_steps(1);
        assert!(
            session
                .handle_doc_loaded(
                    &new_doc_id,
                    &src.encode_update_v1().expect("full"),
                    &[0],
                    2_010,
                    2_010,
                )
                .is_err()
        );
        assert!(
            session.doc_sync.is_load_in_flight(&new_doc_id),
            "new page with 0-prefix truncation must still trigger reconcile"
        );

        // 3. Root & Table DocLoaded budget errors must trigger reconcile.
        let mut remote_root = WorkspaceSession::new(
            &root_id,
            "user-1",
            42,
            HostKind::Native,
            "s1",
            "https://example.com",
            1_000,
        )
        .expect("remote_root");
        for i in 0..6 {
            remote_root
                .create_document(
                    &format!("R{i}"),
                    EditorDocMode::Page,
                    Some(&format!("r-{i}")),
                    1_010 + i,
                )
                .expect("create");
            remote_root
                .upsert_folder_row(
                    &FolderRow {
                        id: format!("rf-{i}"),
                        parent_id: None,
                        folder_type: "folder".into(),
                        data: format!("RF {i}"),
                        index: format!("a{i}"),
                    },
                    1_020 + i,
                )
                .expect("folder");
        }
        let root_v1 = remote_root
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .expect("root_v1");
        let folders_v1 = remote_root
            .directory()
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::Folders)
            .expect("folders")
            .encode_update_v1()
            .expect("folders_v1");

        session.set_remote_integration_max_steps(15);
        session.doc_sync.mark_load_in_flight(&root_id);
        assert!(
            session
                .handle_doc_loaded(&root_id, &root_v1, &[0], 2_020, 2_020)
                .is_err()
        );
        assert!(
            session.doc_sync.is_load_in_flight(&root_id),
            "Root DocLoaded budget error must trigger reconcile"
        );

        session.doc_sync.mark_load_in_flight(&folders_id);
        assert!(
            session
                .handle_doc_loaded(&folders_id, &folders_v1, &[0], 2_030, 2_030)
                .is_err()
        );
        assert!(
            session.doc_sync.is_load_in_flight(&folders_id),
            "Table DocLoaded budget error must trigger reconcile"
        );
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn cleanup_update_push_error_persists_as_unproven_and_marks_doc_unpushed() {
        use affine_store::{DocAddress, PeerSyncEvent, PeerSyncState};

        use super::super::RowProof;
        use crate::remote::{
            DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteResult,
        };

        #[derive(Default)]
        struct FailingPushPeer;

        impl DocumentPeer for FailingPushPeer {
            fn state(&self) -> PeerSyncState {
                PeerSyncState::Ready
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
                Err(RemoteError::TransientNetwork)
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
                Vec::new()
            }
            fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                None
            }
        }

        let (mut session, doc_id) = make_session();
        let cleanup_bytes = session.doc_update_v1(&doc_id).expect("cleanup bytes");
        let _ = session.drain_stamped_persist_updates();
        session.doc_sync.mark_push_clean_after_load(&doc_id);
        assert!(!session.doc_sync.has_pending_push(&doc_id));

        session.sync = Some(Box::new(FailingPushPeer));
        session.persist_and_broadcast_cleanup_update(&doc_id, cleanup_bytes.clone(), 3_000);

        let pending = session.drain_stamped_persist_updates();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0.doc_id, doc_id);
        assert_eq!(pending[0].0.update, cleanup_bytes);
        assert_eq!(pending[0].1.event_ms, Some(3_000));
        assert_eq!(
            pending[0].1.proof,
            RowProof::Unproven,
            "failed cleanup push must enqueue as RowProof::Unproven, never RowProof::Remote"
        );
        assert!(
            session.doc_sync.has_pending_push(&doc_id),
            "doc_id must be marked unpushed when cleanup push fails"
        );
        assert!(session.doc_sync.needs_reconcile_push(&doc_id));
    }
}
