//! Queue of CRDT updates waiting for the next SQLite flush, with the event time and the sync
//! proof of each row.

use std::borrow::Cow;

#[cfg(feature = "cloud-sync")]
use std::hash::{DefaultHasher, Hash, Hasher};

use affine_store::{
    PushIntent,
    workspace_db::{PendingDocUpdate, root_doc::WorkspaceRootDoc},
};

use crate::{ClientResult, session::WorkspaceSession};

/// How the server can come to hold the content of a queued row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RowProof {
    /// Nothing ties the row to a push. Only a content check or a reconciliation settles it.
    Unproven,
    /// The content came from the server.
    Remote,
    /// The content went out in the local push with this sequence number.
    #[cfg(feature = "cloud-sync")]
    Pushed(u64),
}

/// Event time and sync proof of one queued row. SQLite gives the row its clock slot: the event
/// time or 1 ms after the document clock, whichever is later.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RowStamp {
    pub(crate) event_ms: Option<i64>,
    pub(crate) proof: RowProof,
}

impl RowStamp {
    pub(crate) const UNPROVEN: Self = Self {
        event_ms: None,
        proof: RowProof::Unproven,
    };

    pub(crate) const fn remote(event_ms: Option<i64>) -> Self {
        Self {
            event_ms,
            proof: RowProof::Remote,
        }
    }
}

#[cfg(feature = "cloud-sync")]
fn update_digest(doc_id: &str, update: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    doc_id.hash(&mut hasher);
    update.hash(&mut hasher);
    hasher.finish()
}

/// Stamp for a local update and its digest when the sync engine queued it.
#[derive(Clone, Debug)]
pub(crate) struct LocalPush {
    stamp: RowStamp,
    #[cfg(feature = "cloud-sync")]
    digest: Option<u64>,
}

impl LocalPush {
    /// Stamp for a row that holds exactly the pushed update.
    pub(crate) fn stamp(&self) -> RowStamp {
        self.stamp
    }

    /// Stamp for `update`: proven by this push only when it is the pushed update.
    fn stamp_for(
        &self,
        #[cfg_attr(not(feature = "cloud-sync"), allow(unused_variables))] update: &PendingDocUpdate,
    ) -> RowStamp {
        #[cfg(feature = "cloud-sync")]
        let proof = match self.digest {
            Some(digest) if update_digest(&update.doc_id, &update.update) == digest => {
                self.stamp.proof
            }
            _ => RowProof::Unproven,
        };
        #[cfg(not(feature = "cloud-sync"))]
        let proof = RowProof::Unproven;
        RowStamp {
            proof,
            ..self.stamp
        }
    }
}

impl WorkspaceSession {
    /// Apply a local workspace-root change and return its delta for the shell to project.
    pub fn edit_workspace_root(
        &mut self,
        now_ms: i64,
        edit: impl FnOnce(&WorkspaceRootDoc) -> ClientResult<Option<Vec<u8>>>,
    ) -> ClientResult<Option<Vec<u8>>> {
        let delta = {
            let mut dir = self.directory.lock_directory();
            let Some(delta) = edit(dir.db().root())? else {
                return Ok(None);
            };
            let db = dir.db_mut();
            db.apply_remote_root_update(&delta)?;
            db.enqueue_pending_update(PendingDocUpdate {
                doc_id: self.space_id.clone(),
                update: delta.clone(),
            });
            delta
        };
        // The local edit is accepted. If the peer refuses it, leave the row in the
        // directory queue and let reconciliation send the local root.
        if self.publish_root_update(&delta, now_ms).is_err() {
            self.doc_sync.seed_unpushed_docs([self.space_id.clone()]);
        }
        Ok(Some(delta))
    }

    pub(crate) fn publish_root_update(&mut self, update: &[u8], now_ms: i64) -> ClientResult<()> {
        let push =
            self.push_local_doc_update(self.space_id.clone(), update, PushIntent::Update, now_ms)?;
        self.drain_directory_updates_stamped(push);
        Ok(())
    }

    pub(crate) fn push_local_doc_update<'a>(
        &mut self,
        doc_id: impl Into<String>,
        update: impl Into<Cow<'a, [u8]>>,
        intent: PushIntent,
        now_ms: i64,
    ) -> ClientResult<LocalPush> {
        let doc_id = doc_id.into();
        let written_id = doc_id.clone();
        #[cfg(feature = "cloud-sync")]
        let (proof, digest) = {
            let ready = self
                .sync
                .as_ref()
                .is_some_and(|peer| peer.state() == affine_store::PeerSyncState::Ready);
            if ready && intent == PushIntent::Update && self.doc_sync.holds_next_push(&doc_id) {
                // The push before it has no receipt yet: this update goes out merged with the
                // next ones when that receipt comes.
                let update = update.into();
                let digest = update_digest(&doc_id, &update);
                let seq = self.doc_sync.mark_local_write(&doc_id);
                self.doc_sync.hold_push(&doc_id, seq, update.into_owned());
                (RowProof::Pushed(seq), Some(digest))
            } else if let Some(address) = self.doc_address(&doc_id) {
                // A push that cannot wait goes out after the updates that wait.
                self.release_held_push_of(&doc_id, now_ms);
                if let Some(peer) = &mut self.sync {
                    let update = update.into();
                    let digest = update_digest(&doc_id, &update);
                    let seq = self.doc_sync.next_push_sequence(&doc_id);
                    let was_missing_on_server = self.doc_sync.is_missing_on_server(&doc_id);
                    peer.push(
                        crate::remote::PushUpdate {
                            address,
                            seq: affine_store::LocalSeq(seq),
                            update_v1: update.into_owned(),
                            intent,
                        },
                        now_ms,
                    )?;
                    // The push succeeded, so the document takes the number it was sent with.
                    self.doc_sync.mark_local_write(&doc_id);
                    if ready {
                        self.doc_sync
                            .note_live_push(&doc_id, seq, Vec::new(), now_ms);
                        if was_missing_on_server {
                            self.ensure_loaded_doc_synced(&doc_id, now_ms);
                        }
                    }
                    (RowProof::Pushed(seq), Some(digest))
                } else {
                    self.doc_sync.seed_unpushed_docs([doc_id]);
                    (RowProof::Unproven, None)
                }
            } else {
                (RowProof::Unproven, None)
            }
        };
        #[cfg(not(feature = "cloud-sync"))]
        let proof = {
            let _ = (doc_id, update, intent);
            RowProof::Unproven
        };
        self.open_marks.note_local_write(&written_id);
        Ok(LocalPush {
            stamp: RowStamp {
                event_ms: Some(now_ms),
                proof,
            },
            #[cfg(feature = "cloud-sync")]
            digest,
        })
    }

    /// Register a page that the shell created. Send its root and mode before its content.
    pub fn register_shell_page(
        &mut self,
        id: affine_store::directory::DocId,
        title: &str,
        mode: affine_store::directory::DocMode,
        now_ms: i64,
    ) -> ClientResult<()> {
        use affine_store::directory::{CreateDocId, CreateDocRequest};

        let (previous, updates) = {
            let mut dir = self.directory.lock_directory();
            if dir.get_doc(&id)?.is_some() {
                return Ok(());
            }
            let previous = dir.db().pending_updates().len();
            dir.create_live_doc(CreateDocRequest {
                id: CreateDocId::explicit(id),
                title: title.to_owned(),
                mode,
                now_ms,
            })?;
            (previous, dir.drain_pending_updates())
        };
        let mut updates = updates.into_iter();
        for row in updates.by_ref().take(previous) {
            self.push_stamped_persist_update(row, RowStamp::UNPROVEN);
        }
        while let Some(row) = updates.next() {
            let result = self.push_local_doc_update(
                &row.doc_id,
                row.update.as_slice(),
                PushIntent::Update,
                now_ms,
            );
            match result {
                Ok(push) => self.push_stamped_persist_update(row, push.stamp()),
                Err(error) => {
                    self.push_stamped_persist_update(row, RowStamp::UNPROVEN);
                    self.enqueue_pending_persist_updates(updates.collect());
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Queue the pending directory updates for SQLite. An update that `push` sent is proven by
    /// it, and any other one stays unproven.
    pub(crate) fn drain_directory_updates_stamped(&mut self, push: LocalPush) {
        let updates = self
            .directory
            .lock_directory()
            .db_mut()
            .drain_pending_updates();
        for u in updates {
            let stamp = push.stamp_for(&u);
            self.pending_persist_updates.push((u, stamp));
        }
    }

    pub(crate) fn push_stamped_persist_update(
        &mut self,
        update: PendingDocUpdate,
        stamp: RowStamp,
    ) {
        self.pending_persist_updates.push((update, stamp));
    }

    /// Number of queued document updates waiting to be flushed to SQLite WAL.
    pub fn pending_persist_count(&self) -> usize {
        self.directory.lock_directory().db().pending_updates().len()
            + self.pending_persist_updates.len()
    }

    pub(crate) fn drain_stamped_persist_updates(&mut self) -> Vec<(PendingDocUpdate, RowStamp)> {
        let mut out: Vec<(PendingDocUpdate, RowStamp)> = self
            .directory
            .lock_directory()
            .db_mut()
            .drain_pending_updates()
            .into_iter()
            .map(|u| (u, RowStamp::UNPROVEN))
            .collect();
        out.append(&mut self.pending_persist_updates);
        out
    }

    /// Drain every queued document update for a host store that keeps no SQLite row stamps,
    /// such as the IndexedDB store of Web Desktop.
    pub fn drain_persist_updates(&mut self) -> Vec<PendingDocUpdate> {
        self.drain_stamped_persist_updates()
            .into_iter()
            .map(|(update, _)| update)
            .collect()
    }

    /// Drain Web replica frames and the first receipt that can confirm each local frame.
    #[cfg(feature = "cloud-sync")]
    pub fn drain_web_replica_updates(&mut self) -> Vec<(PendingDocUpdate, Option<u64>)> {
        self.drain_stamped_persist_updates()
            .into_iter()
            .map(|(update, stamp)| {
                let receipt = match stamp.proof {
                    RowProof::Remote => None,
                    RowProof::Pushed(seq) => Some(seq),
                    RowProof::Unproven => {
                        let seq = self.doc_sync.next_push_sequence(&update.doc_id);
                        self.doc_sync.seed_unpushed_docs([update.doc_id.clone()]);
                        Some(seq)
                    }
                };
                (update, receipt)
            })
            .collect()
    }

    /// Enqueue externally returned `PendingDocUpdate`s so the next
    /// `SqliteWorkspaceStore::flush_session_mutations` persists them atomically to SQLite WAL.
    pub fn enqueue_pending_persist_updates(&mut self, updates: Vec<PendingDocUpdate>) {
        for u in updates {
            self.pending_persist_updates.push((u, RowStamp::UNPROVEN));
        }
    }

    /// Restore drained deletion, tombstone-clear, server-held, and update queues after a failed
    /// or cancelled atomic SQLite flush so a subsequent retry commits the exact same mutations
    /// without loss.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn restore_failed_flush(
        &mut self,
        mut deleted_docs: Vec<String>,
        acked_remote_deletes: Vec<String>,
        server_held_docs: Vec<String>,
        mut updates: Vec<(PendingDocUpdate, RowStamp)>,
    ) {
        for existing in std::mem::take(&mut self.pending_deleted_docs) {
            if !deleted_docs.iter().any(|d| d == &existing) {
                deleted_docs.push(existing);
            }
        }
        self.pending_deleted_docs = deleted_docs;
        self.doc_sync
            .restore_acked_deletes_after_failed_flush(acked_remote_deletes);
        self.doc_sync.restore_server_held_docs(server_held_docs);
        let mut tail = std::mem::take(&mut self.pending_persist_updates);
        updates.append(&mut tail);
        self.pending_persist_updates = updates;
    }

    /// Drain document IDs permanently deleted since the last SQLite flush.
    pub fn drain_pending_deleted_docs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_deleted_docs)
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::WorkspaceDb;
    use blocksuite_playground_doc::{read::BlockContent, session::PageDocSession};

    use super::*;
    #[cfg(feature = "cloud-sync")]
    use crate::MemoryHostBridge;
    use crate::{EditorDocMode, HostKind, WorkspaceSyncStatus};

    const SPACE: &str = "local-workspace";
    const USER: &str = "local-user";

    #[test]
    fn local_session_persists_seed_metadata_and_100_body_edits_without_sync() {
        let mut db = WorkspaceDb::new(SPACE, USER, 1);
        db.initialize_meta().unwrap();
        let seed = db.root().encode_update_v1().unwrap();
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Web, 1_000).unwrap();
        let (doc, created) = session
            .create_document("Seed", EditorDocMode::Page, Some("seed"), 1_010)
            .unwrap();
        let id = doc.id.as_str();
        session.enqueue_pending_persist_updates(created);
        let mut writes = session.drain_persist_updates();

        assert!(session.rename_document(id, "Renamed", 1_020).unwrap());
        let tags = ["design".to_owned()];
        assert!(session.set_document_tags(id, &tags, 1_030).unwrap());
        let metadata = session.drain_stamped_persist_updates();
        assert_eq!(metadata.len(), 3);
        for ((update, stamp), event_ms) in metadata.into_iter().zip([1_020, 1_020, 1_030]) {
            assert_eq!(stamp.event_ms, Some(event_ms));
            assert_eq!(stamp.proof, RowProof::Unproven);
            writes.push(update);
        }

        let mut editor = PageDocSession::new(id, 2).unwrap();
        editor
            .apply_remote_update_v1(&session.doc_update_v1(id).unwrap())
            .unwrap();
        for index in 0..100 {
            let now_ms = 1_100 + index;
            let edit = editor
                .insert_text("p-1", "prop:text", index as u64, "x", now_ms as u64)
                .unwrap()
                .unwrap();
            assert!(
                session
                    .merge_local_doc_update(id, &edit.update, now_ms)
                    .unwrap()
            );
        }
        let body_writes = session.drain_persist_updates();
        assert_eq!(body_writes.len(), 100);
        assert!(body_writes.iter().all(|update| update.doc_id == id));
        writes.extend(body_writes);
        session.flush_page_edits(2_020, false).unwrap();
        let tail = session.drain_persist_updates();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].doc_id, SPACE);
        writes.extend(tail);
        assert_eq!(session.pending_persist_count(), 0);
        #[cfg(feature = "cloud-sync")]
        assert!(session.document_peer().is_none());
        assert!(session.pending_push_doc_ids().is_empty());
        assert_eq!(session.sync_status(), WorkspaceSyncStatus::Offline);
        assert_eq!(session.sync_status().pending_count(), 0);

        let mut db = WorkspaceDb::from_root_update_v1(SPACE, USER, 3, &seed, &[]).unwrap();
        let mut page = PageDocSession::new(id, 3).unwrap();
        for update in writes {
            if update.doc_id == SPACE {
                db.apply_remote_root_update(&update.update).unwrap();
            } else {
                assert_eq!(update.doc_id, id);
                page.apply_remote_update_v1(&update.update).unwrap();
            }
        }
        let meta = db.root().get_page(id).unwrap().unwrap();
        assert_eq!(meta.title, "Renamed");
        assert_eq!(meta.updated_date_ms, Some(2_020));
        assert_eq!(meta.tags, tags);

        let mut reopened =
            WorkspaceSession::from_local_workspace_db(db, 3, HostKind::Web, 2_000).unwrap();
        reopened.register_loaded_doc(id, page);
        let root = reopened
            .open_document(id)
            .unwrap()
            .read_page_snapshot()
            .unwrap()
            .root
            .unwrap();
        assert!(matches!(&root.content, BlockContent::Page { title } if title.plain == "Renamed"));
        assert!(root.walk().any(|block| {
            matches!(&block.content, BlockContent::Paragraph { text, .. } if text.plain == "x".repeat(100))
        }));
    }

    #[test]
    fn local_session_persists_deletes_and_rejects_late_deltas() {
        let mut db = WorkspaceDb::new(SPACE, USER, 1);
        db.initialize_meta().unwrap();
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Web, 1_000).unwrap();
        let (doc, created) = session
            .create_document("Delete", EditorDocMode::Page, Some("delete"), 1_010)
            .unwrap();
        let id = doc.id.as_str();
        session.enqueue_pending_persist_updates(created);
        let bytes = session.doc_update_v1(id).unwrap();
        let mut editor = PageDocSession::new(id, 2).unwrap();
        editor.apply_remote_update_v1(&bytes).unwrap();
        let late = editor
            .insert_text("p-1", "prop:text", 0, "late", 1_011)
            .unwrap()
            .unwrap();
        assert!(session.delete_document_permanently(id, 1_020).unwrap());
        assert!(session.is_permanently_deleted(id));
        assert_eq!(session.drain_pending_deleted_docs(), [id]);
        assert!(
            !session
                .merge_local_doc_update(id, &late.update, 1_030)
                .unwrap()
        );
        assert!(
            !session
                .apply_remote_update_bytes(id, &late.update, 1_030)
                .unwrap()
        );
        session.register_loaded_doc(id, editor);
        assert!(session.open_document(id).is_err());
        assert!(
            session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(id)
                .unwrap()
                .is_none()
        );
        let writes = session.drain_persist_updates();
        assert!(!writes.is_empty());
        assert!(writes.iter().all(|update| update.doc_id != id));
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn local_session_ignores_websocket_events_and_ticks() {
        let db = WorkspaceDb::new(SPACE, USER, 1);
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Web, 1_000).unwrap();
        let mut host = MemoryHostBridge::new(HostKind::Web, "local");
        let url = "wss://example.com";
        session.connect_sync(&mut host, url, 1_010).unwrap();
        assert!(session.document_peer().is_none());
        assert!(
            session
                .on_ws_open(&mut host, url, 1_020)
                .unwrap()
                .is_empty()
        );
        assert!(
            session
                .on_ws_text(&mut host, url, "invalid", 1_030)
                .unwrap()
                .is_empty()
        );
        assert!(
            session
                .on_ws_error(&mut host, url, "closed", 1_040)
                .unwrap()
                .is_empty()
        );
        assert!(session.on_tick(&mut host, url, 1_050).unwrap().is_empty());
        assert_eq!(session.sync_status(), WorkspaceSyncStatus::Offline);
    }
}
