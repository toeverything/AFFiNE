//! Remote CRDT updates on [`WorkspaceSession`], and the deltas that the session stages for
//! documents it has not loaded.

#[cfg(any(feature = "cloud-sync", not(target_family = "wasm"), test))]
use affine_store::workspace_db::PendingDocUpdate;
#[cfg(any(feature = "cloud-sync", test))]
use affine_store::workspace_db::{TableDocId, UserdataTableName};
#[cfg(any(feature = "cloud-sync", test))]
use blocksuite_editor::EditorDocId;

use crate::session::WorkspaceSession;
#[cfg(any(feature = "cloud-sync", test))]
use crate::{
    ClientError, ClientResult,
    session::{
        MAX_EVICTED_REMOTE_DOCS, MAX_UNVERIFIED_REMOTE_BYTES, MAX_UNVERIFIED_REMOTE_DOCS,
        UnhydratedDelta,
    },
};
#[cfg(any(feature = "cloud-sync", not(target_family = "wasm"), test))]
use crate::{
    doc_sync::{is_non_empty_update, parse_table_doc_id},
    session::{UnhydratedDeltaOrigin, rotate_page_client_if_required},
    session_ops::RowStamp,
};

impl WorkspaceSession {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn has_unhydrated_pending_deltas(&self, doc_id: &str) -> bool {
        self.unhydrated_pending_deltas
            .get(doc_id)
            .is_some_and(|deltas| !deltas.is_empty())
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_disk_baseline_docs(&mut self, doc_ids: impl IntoIterator<Item = String>) {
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

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn replay_unhydrated_deltas_into(
        &self,
        doc_id: &str,
        page: &mut blocksuite_playground_doc::session::PageDocSession,
    ) {
        if let Some(deltas) = self.unhydrated_pending_deltas.get(doc_id) {
            for delta in deltas {
                if is_non_empty_update(&delta.update)
                    && page.apply_remote_update_v1(&delta.update).is_ok()
                {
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
        if doc_id == self.space_id {
            self.directory
                .lock_directory()
                .db_mut()
                .apply_remote_root_update(update_v1)?;
            self.push_remote_persist_update(doc_id, update_v1, now_ms);
            return Ok(true);
        }
        if parse_table_doc_id(doc_id, &self.user_id).is_some() {
            return self.apply_remote_db_table_update(doc_id, update_v1, now_ms);
        }
        if self.doc_sync.is_permanently_deleted(doc_id) {
            return Ok(false);
        }
        if let Some(page) = self.open_docs.get_mut(doc_id) {
            page.apply_remote_update_v1(update_v1)
                .map_err(|e| ClientError::Store(e.to_string()))?;
            rotate_page_client_if_required(page)?;
            if let Ok(snap) = page.read_page_snapshot() {
                self.directory.upsert_doc_snapshot(
                    &EditorDocId::new(doc_id),
                    std::sync::Arc::new(snap),
                    page.revision(),
                );
            }
            self.push_remote_persist_update(doc_id, update_v1, now_ms);
            Ok(true)
        } else if let Some(page) = self.unopened_unpushed_docs.get_mut(doc_id) {
            page.apply_remote_update_v1(update_v1)
                .map_err(|e| ClientError::Store(e.to_string()))?;
            rotate_page_client_if_required(page)?;
            self.push_remote_persist_update(doc_id, update_v1, now_ms);
            Ok(true)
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
        let snapshot = match parse_table_doc_id(doc_id, &self.user_id) {
            Some(TableDocId::Userdata(UserdataTableName::Favorite)) => self
                .directory
                .lock_directory()
                .db_mut()
                .merge_remote_favorites(update_v1)?,
            Some(table) => {
                self.directory
                    .lock_directory()
                    .db_mut()
                    .load_table_doc(table, update_v1)?;
                None
            }
            None => None,
        };
        self.push_remote_persist_update(doc_id, snapshot.as_deref().unwrap_or(update_v1), now_ms);
        Ok(true)
    }
}
