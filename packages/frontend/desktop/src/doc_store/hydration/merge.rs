use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_client::WorkspaceSession;
use affine_store::workspace_db::{TableDocId, UserdataTableName, WorkspaceDbTableName};
use anyhow::Result;
use blocksuite_playground_doc::{
    read::BlockContent, session::PageDocSession, try_random_client_id,
};

use super::{
    DesktopDocStore, DocHydrationState, DocMap, LoadedWorkspaceMetadata, MergedWorkspace,
    load::{
        WorkspaceMetadataProjection, load_workspace_metadata, project_doc_properties_into,
        project_favorites_into, read_folder_rows, read_workspace_metadata,
        remove_deferred_session_doc, unhydrated_doc_entry, upsert_deferred_session_doc,
    },
    mutations::{MergeOutcome, apply_replica_update, merge_into_replica, sync_entry_links},
    populate_note_and_surface_ids, snapshot_summary,
};

use super::text_projection::{
    note_excerpt_may_change, plain_text_block, release_for_text_edit, text_edit_block,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocEditImpact {
    Editor,
    Excerpt,
    Shell,
}

/// Align in-memory (`!saves_active_workspace()`) mounted edits with
/// `WorkspaceSession::record_page_edit`'s 1-second leading window so rapid typing stays on the
/// zero-shell-repaint `DocEditImpact::Editor` path while every `updated_date_ms` advance still
/// bumps `meta_rev` via `touch_meta()`.
const MEMORY_UPDATED_DATE_THROTTLE_MS: i64 = 1_000;

impl DesktopDocStore {
    /// Apply a Yjs V1 update originated by a mounted `Entity<PlaygroundView>` into the shared doc
    /// and queue it for the connected session.
    pub fn apply_remote_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        self.apply_queued_doc_update(doc_id, update, None).is_some()
    }

    pub(crate) fn apply_mounted_doc_update(
        &mut self,
        doc_id: &str,
        update: &[u8],
        release: &dyn Fn(u64, u64),
    ) -> Option<DocEditImpact> {
        self.apply_queued_doc_update(doc_id, update, Some(release))
    }

    fn apply_queued_doc_update(
        &mut self,
        doc_id: &str,
        update: &[u8],
        release: Option<&dyn Fn(u64, u64)>,
    ) -> Option<DocEditImpact> {
        if update.is_empty() {
            return None;
        }
        self.ensure_local_session_doc_loaded(doc_id);
        let (outcome, mut impact) = self.merge_doc_update(doc_id, update, release);
        if !outcome.is_accepted() {
            return None;
        }
        if outcome == MergeOutcome::Changed && !self.saves_active_workspace() {
            let (fallback_ms, prev_updated) = self.docs.get(doc_id).map_or((1, None), |entry| {
                (
                    entry.meta.updated_at_ms.saturating_add(1).max(1),
                    entry.meta.updated_date_ms,
                )
            });
            let now_ms = self.doc_time_ms(fallback_ms);
            let due = prev_updated.is_none_or(|prev| {
                now_ms < prev || now_ms.saturating_sub(prev) >= MEMORY_UPDATED_DATE_THROTTLE_MS
            });
            if due {
                if let Some(entry) = self.docs.get_mut(doc_id) {
                    entry.meta.updated_date_ms = Some(now_ms);
                    entry.meta.updated_at_ms = now_ms;
                }
                if self.directory.db().root().is_meta_initialized() {
                    let _ = self
                        .directory
                        .db_mut()
                        .edit_page_meta(doc_id, None, Some(now_ms));
                }
                self.touch_meta();
                impact = DocEditImpact::Shell;
            }
        }
        self.enqueue_doc_update(doc_id, update.to_vec());
        Some(impact)
    }

    /// Merge a Yjs V1 update that another writer of the workspace already stored, such as
    /// another window of the app. The session of this store does not write the update. When
    /// the update adds to the document, the next write of the document carries its complete
    /// state, so the session never holds an edit without the update under it.
    pub fn apply_stored_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        let was_hydrated = self
            .docs
            .get(doc_id)
            .is_some_and(|entry| entry.is_hydrated());
        match self.merge_doc_update(doc_id, update, None).0 {
            MergeOutcome::Rejected => return false,
            MergeOutcome::Unchanged if was_hydrated => return true,
            MergeOutcome::Unchanged => {}
            MergeOutcome::Changed => self.forget_writer_started(doc_id),
        }
        if let Some(entry) = self.docs.get_mut(doc_id) {
            let summary = snapshot_summary(entry.snapshot());
            if entry.meta.summary != summary {
                entry.meta.summary = summary;
                self.touch_meta();
            }
        }
        true
    }

    /// Merge the committed metadata and pages into the local writer and its UI projection.
    pub(crate) fn merge_stored_workspace(
        &mut self,
        session: &mut WorkspaceSession,
        changed: BTreeMap<String, Option<Vec<u8>>>,
        deleted: &mut BTreeSet<String>,
    ) -> bool {
        let mut root_changed = false;
        let mut folders_changed = false;
        let mut doc_properties_changed = false;
        let mut favorites_changed = false;
        let mut other_table_changed = false;
        let mut pages_changed = false;
        let mut directory_synced = {
            let session_dir = session.directory().lock_directory();
            let sdb = session_dir.db();
            let ldb = self.directory.db();
            ldb.space_id() == sdb.space_id()
                && ldb.user_id() == sdb.user_id()
                && ldb.root().is_meta_initialized()
        };
        for (id, update) in changed {
            let mut directory = session.directory().lock_directory();
            let db = directory.db_mut();
            let root = id == db.space_id();
            let table = db.table_doc_id(&id);
            if let Some(update) = update {
                if root {
                    if db.apply_remote_root_update(&update).is_ok() {
                        root_changed = true;
                        if directory_synced {
                            directory_synced = self
                                .directory
                                .db_mut()
                                .apply_remote_root_update(&update)
                                .is_ok();
                        }
                    }
                } else if let Some(table) = table {
                    if db.load_table_doc(table, &update).is_ok() {
                        match table {
                            TableDocId::Db(WorkspaceDbTableName::Folders) => {
                                folders_changed = true;
                            }
                            TableDocId::Db(WorkspaceDbTableName::DocProperties) => {
                                doc_properties_changed = true;
                            }
                            TableDocId::Userdata(UserdataTableName::Favorite) => {
                                favorites_changed = true;
                            }
                            _ => {
                                other_table_changed = true;
                            }
                        }
                        if directory_synced {
                            directory_synced = self
                                .directory
                                .db_mut()
                                .load_table_doc(table, &update)
                                .is_ok();
                        }
                    }
                } else {
                    drop(directory);
                    if !session.is_doc_loaded(&id) && self.docs.contains_key(&id) {
                        if self.apply_stored_doc_update(&id, &update) {
                            pages_changed = true;
                            if let Some(entry) = self.docs.get(&id) {
                                let shared_dir = session.directory().shared_directory();
                                upsert_deferred_session_doc(
                                    session.client_id(),
                                    &shared_dir,
                                    id.clone(),
                                    entry.revision,
                                );
                            }
                        }
                    } else if let Ok(client_id) = try_random_client_id()
                        && let Ok(mut page) = PageDocSession::new(&id, client_id)
                        && merge_into_replica(&mut page, &update).is_accepted()
                        && session
                            .doc_update_v1(&id)
                            .is_none_or(|local| merge_into_replica(&mut page, &local).is_accepted())
                    {
                        session.register_loaded_doc(id.clone(), page);
                        pages_changed |= self.apply_stored_doc_update(&id, &update);
                    }
                }
            } else if !root && table.is_none() {
                drop(directory);
                let shared_dir = session.directory().shared_directory();
                remove_deferred_session_doc(session.client_id(), &shared_dir, &id);
                deleted.insert(id.clone());
                pages_changed |= self.docs.remove(&id).is_some();
                self.link_graph.remove_doc(&id);
            }
        }
        let table_changed =
            folders_changed || doc_properties_changed || favorites_changed || other_table_changed;
        let metadata_changed = root_changed || table_changed;
        if root_changed || (table_changed && !directory_synced) {
            if let Err(error) = self.project_stored_workspace(session, deleted, directory_synced) {
                eprintln!("AFFiNE could not update workspace metadata: {error:#}");
            }
        } else if table_changed {
            let result: Result<()> = (|| {
                let session_dir = session.directory().lock_directory();
                let db = session_dir.db();
                if folders_changed {
                    self.folder_rows = read_folder_rows(db)?;
                }
                if doc_properties_changed {
                    project_doc_properties_into(db, &mut self.docs)?;
                }
                if favorites_changed || doc_properties_changed {
                    project_favorites_into(db, &mut self.docs);
                }
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("AFFiNE could not update workspace metadata: {error:#}");
            } else {
                self.folder_rows
                    .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
                self.derived.properties_key.set(None);
                self.folders_changed();
            }
        } else if pages_changed {
            self.folder_rows
                .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
            self.folders_changed();
        }
        metadata_changed || pages_changed
    }

    fn project_stored_workspace(
        &mut self,
        session: &WorkspaceSession,
        deleted: &BTreeSet<String>,
        directory_synced: bool,
    ) -> Result<()> {
        let (rebuilt_directory, metas, folder_rows) = if directory_synced {
            let session_dir = session.directory().lock_directory();
            let WorkspaceMetadataProjection { docs, folder_rows } =
                read_workspace_metadata(session_dir.db())?;
            (None, docs, folder_rows)
        } else {
            let metadata =
                MergedWorkspace::encode_metadata(session.directory().lock_directory().db())?;
            let client_id = try_random_client_id()?;
            let LoadedWorkspaceMetadata {
                directory,
                docs,
                folder_rows,
            } = load_workspace_metadata(metadata.workspace_db(session.space_id(), client_id)?)?;
            (Some(directory), docs, folder_rows)
        };
        let mut existing_metas = Vec::with_capacity(metas.len());
        let mut docs = DocMap::new();
        let mut new_client_id = None;
        for (id, meta) in metas {
            if deleted.contains(&id) {
                continue;
            }
            if self.docs.contains_key(&id) {
                existing_metas.push((id, meta));
            } else {
                let client_id = match new_client_id {
                    Some(cid) => cid,
                    None => {
                        let cid = try_random_client_id()?;
                        new_client_id = Some(cid);
                        cid
                    }
                };
                docs.insert(id, unhydrated_doc_entry(meta, client_id)?);
            }
        }
        let mut moved_to_or_from_trash = Vec::new();
        for (id, mut meta) in existing_metas {
            if let Some(mut entry) = self.docs.remove(&id) {
                if entry.meta.trashed != meta.trashed {
                    moved_to_or_from_trash.push(id.clone());
                }
                meta.summary = std::mem::take(&mut entry.meta.summary);
                meta.outgoing_refs = std::mem::take(&mut entry.meta.outgoing_refs);
                entry.meta = meta;
                docs.insert(id, entry);
            }
        }
        let shared_dir = session.directory().shared_directory();
        for id in self.docs.keys() {
            remove_deferred_session_doc(session.client_id(), &shared_dir, id);
            self.link_graph.remove_doc(id);
        }
        if let Some(directory) = rebuilt_directory {
            self.directory = directory;
        }
        self.docs = docs;
        self.folder_rows = folder_rows;
        self.folder_rows
            .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
        for id in moved_to_or_from_trash {
            self.index_doc_links(&id);
        }
        let to_hydrate: Vec<_> = self
            .docs
            .iter()
            .filter(|(_, entry)| !entry.is_hydrated())
            .map(|(id, _)| id.clone())
            .collect();
        for id in to_hydrate {
            if let Some(update) = session.doc_update_v1(&id) {
                let _ = self.apply_stored_doc_update(&id, &update);
            }
        }
        self.load_navigation();
        self.sync_active_workspace_name_from_root();
        self.folders_changed();
        Ok(())
    }

    fn merge_doc_update(
        &mut self,
        doc_id: &str,
        update: &[u8],
        release: Option<&dyn Fn(u64, u64)>,
    ) -> (MergeOutcome, DocEditImpact) {
        let Some(before) = self.docs.get(doc_id).filter(|_| !update.is_empty()) else {
            return (MergeOutcome::Rejected, DocEditImpact::Shell);
        };
        let (instance, projected) = self.docs.projection_key(doc_id, before);
        let prev_rev = before.revision;
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return (MergeOutcome::Rejected, DocEditImpact::Shell);
        };
        let was_hydrated = entry.is_hydrated();
        let warm = release.is_some()
            && was_hydrated
            && entry.try_session().is_some_and(|session| {
                prev_rev == session.revision()
                    && session
                        .read_page_snapshot_arc()
                        .is_ok_and(|snap| Arc::ptr_eq(&snap, entry.snapshot()))
            });
        let Ok(session) = entry.ensure_session() else {
            return (MergeOutcome::Rejected, DocEditImpact::Shell);
        };
        let Some(result) = apply_replica_update(session, update) else {
            return (MergeOutcome::Rejected, DocEditImpact::Shell);
        };
        let outcome = if result.commits.is_empty() {
            if was_hydrated {
                return (MergeOutcome::Unchanged, DocEditImpact::Editor);
            }
            MergeOutcome::Unchanged
        } else {
            MergeOutcome::Changed
        };
        let mut impact = DocEditImpact::Shell;
        let mut excerpt_block = None;
        let text_block = release.filter(|_| warm).and_then(|release| {
            let id = text_edit_block(&result)?;
            let block = entry.snapshot().block(id)?;
            if !plain_text_block(block) {
                return None;
            }
            let excerpt_may_change = note_excerpt_may_change(entry.snapshot(), id);
            let released = release_for_text_edit(entry, release);
            if excerpt_may_change {
                excerpt_block = Some(id);
            }
            (released && !excerpt_may_change).then_some(id)
        });
        let mut title_changed = false;
        let mut refs_changed = false;
        let snap_rev = entry.try_session().and_then(|session| {
            session
                .read_page_snapshot_arc()
                .ok()
                .map(|snap| (snap, session.revision()))
        });
        let snap_edges = if let Some((snap, rev)) = snap_rev {
            if let Some(id) = text_block
                && snap.block(id).is_some_and(plain_text_block)
                && snap.title() == entry.meta.title
                && (entry.meta.trashed || self.link_graph.indexed_clock(doc_id) == Some(prev_rev))
            {
                entry.set_snapshot(snap);
                entry.revision = rev;
                let trashed = entry.meta.trashed;
                self.docs
                    .preserve_projection(doc_id, instance, rev, projected);
                let edges = self.link_graph.outbound_edges(doc_id).to_vec();
                self.update_link_graph(doc_id, edges, trashed, rev, false);
                return (outcome, DocEditImpact::Editor);
            }
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && entry.meta.title != title.plain
            {
                entry.meta.title = title.plain.clone();
                title_changed = true;
            }
            let excerpt_changed = excerpt_block
                .and_then(|id| snap.block(id))
                .is_some_and(plain_text_block);
            entry.set_snapshot(snap);
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            if excerpt_changed && !title_changed && !refs_changed {
                impact = DocEditImpact::Excerpt;
            }
            Some(edges)
        } else {
            None
        };
        if let Some(session) = entry.try_session() {
            entry.revision = session.revision();
        }
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        if title_changed || refs_changed {
            self.touch_meta();
        }
        (outcome, impact)
    }

    /// Apply a full Yjs V1 snapshot produced by a committed history restore without
    /// re-enqueueing it to the local push queue. Reuses `merge_into_replica` so the
    /// replica adopts a writable client ID and refreshes snapshot, revision, title
    /// (including empty titles), summary, note/surface IDs, and backlinks.
    pub(crate) fn apply_restored_doc_state(&mut self, doc_id: &str, full_update_v1: &[u8]) -> bool {
        if full_update_v1.is_empty() {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        let Ok(session) = entry.ensure_session() else {
            return false;
        };
        if !merge_into_replica(session, full_update_v1).is_accepted() {
            return false;
        }
        let rev = session.revision();
        let mut refs_changed = false;
        let snap_edges = if let Ok(snap) = session.read_page_snapshot_arc() {
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
            {
                entry.meta.title = title.plain.clone();
            }
            entry.meta.summary = snapshot_summary(&snap);
            entry.set_snapshot(snap);
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            Some(edges)
        } else {
            None
        };
        entry.revision = rev;
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        self.touch_meta();
        true
    }
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::client_id_from_seed;

    use super::*;
    use crate::doc_store::mutations::tests::bind_test_writer;

    #[test]
    fn stored_duplicate_preserves_writer_baseline_and_pure_delete_invalidates_it() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let doc = store.create_doc("Title", DocMode::Page, None, 1);
        let paragraph = store.append_paragraph(&doc, "Text", 2).unwrap();
        let base = store
            .get_doc(&doc)
            .unwrap()
            .try_session()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let mut peer = PageDocSession::new(&doc, client_id_from_seed(81)).unwrap();
        peer.apply_remote_update_v1(&base).unwrap();
        let vector = peer.encode_state_vector_v1().unwrap();
        let deletion = peer
            .remove_text(&paragraph, "prop:text", 0, 4, 3)
            .unwrap()
            .unwrap()
            .update;
        assert_eq!(peer.encode_state_vector_v1().unwrap(), vector);

        let (_, pending) = bind_test_writer(&mut store);
        store.mark_writer_started(&doc);
        let summary = store.get_doc(&doc).unwrap().meta.summary.clone();
        let root_id_address = |store: &DesktopDocStore| {
            store
                .get_doc(&doc)
                .unwrap()
                .snapshot()
                .root
                .as_ref()
                .unwrap()
                .id
                .as_ptr()
        };
        let before_address = root_id_address(&store);
        assert!(store.apply_stored_doc_update(&doc, &base));
        assert_eq!(root_id_address(&store), before_address);
        assert_eq!(store.get_doc(&doc).unwrap().meta.summary, summary);
        store.enqueue_doc_update(&doc, deletion.clone());
        assert_eq!(pending.lock().unwrap().pop_front().unwrap().1, deletion);

        assert!(store.apply_stored_doc_update(&doc, &deletion));
        let entry = store.get_doc(&doc).unwrap();
        assert!(entry.meta.summary.is_empty());
        assert_eq!(
            entry
                .try_session()
                .unwrap()
                .encode_state_vector_v1()
                .unwrap(),
            vector
        );
        let changed = entry.try_session().unwrap().encode_update_v1().unwrap();
        assert_ne!(changed, base);
        store.enqueue_doc_update(&doc, deletion);
        assert_eq!(pending.lock().unwrap().pop_front().unwrap().1, changed);
    }

    #[test]
    fn first_empty_stored_update_hydrates_and_refreshes_summary() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let doc = store.create_doc("Title", DocMode::Page, None, 1);
        let mut meta = store.get_doc(&doc).unwrap().meta.clone();
        meta.summary = "Stale summary".into();
        let mut cold = unhydrated_doc_entry(meta, client_id_from_seed(82)).unwrap();
        cold.hydration = DocHydrationState::DocumentLoading;
        let empty = cold.encode_update_v1().unwrap();
        store.docs.insert(doc.clone(), cold);
        assert!(store.apply_stored_doc_update(&doc, &empty));
        let entry = store.get_doc(&doc).unwrap();
        assert!(entry.is_hydrated());
        assert!(entry.is_loaded());
        assert!(entry.snapshot().root.is_none());
        assert!(entry.meta.summary.is_empty());
    }

    #[test]
    fn memory_mounted_doc_update_throttles_within_1s_and_invalidates_views_past_window() {
        use std::{cell::Cell, rc::Rc};

        use affine_store::workspace_db::CollectionFilter;

        // 2026-12-02T12:00:00Z, 2026-12-03T12:00:00Z, 2026-12-05T12:00:00Z
        const T1: i64 = 1_796_212_800_000;
        const T_OTHER: i64 = 1_796_299_200_000;
        const T2: i64 = 1_796_472_000_000;

        let clock = Rc::new(Cell::new(T1));
        let mut store = DesktopDocStore::seed_showcase("2026-12-05");
        let clock_ref = Rc::clone(&clock);
        store.wall_clock = Some(Rc::new(move || clock_ref.get()));

        let doc_a = store.create_doc("Doc A", DocMode::Page, None, T1);
        let _lead = store
            .append_paragraph(&doc_a, "Lead summary line", T1)
            .unwrap();
        let body = store.append_paragraph(&doc_a, "Body", T1).unwrap();
        store.docs.get_mut(&doc_a).unwrap().meta.updated_date_ms = None;

        clock.set(T_OTHER);
        let doc_b = store.create_doc("Doc B", DocMode::Page, None, T_OTHER);

        let col_id = store
            .save_filters_as_collection(
                "Updated After Dec 4",
                vec![CollectionFilter {
                    kind: "system".into(),
                    key: "updatedAt".into(),
                    method: "after".into(),
                    value: Some("2026-12-04".into()),
                }],
            )
            .expect("create date-filtered collection");
        let col_record = store.collection_record(&col_id).expect("collection record");

        let base = store
            .get_doc(&doc_a)
            .unwrap()
            .try_session()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let mut peer = PageDocSession::new(&doc_a, client_id_from_seed(83)).unwrap();
        peer.apply_remote_update_v1(&base).unwrap();
        let first_edit = peer
            .insert_text(&body, "prop:text", 4, " one", T1 as u64)
            .unwrap()
            .unwrap()
            .update;
        let second_edit = peer
            .insert_text(&body, "prop:text", 8, " two", (T1 + 500) as u64)
            .unwrap()
            .unwrap()
            .update;
        let third_edit = peer
            .insert_text(&body, "prop:text", 12, " three", T2 as u64)
            .unwrap()
            .unwrap()
            .update;

        // 1. None -> Some(T1): promotes to Shell and bumps meta_rev.
        clock.set(T1);
        let rev_before = store.derived.meta_rev;
        let first_impact = store.apply_mounted_doc_update(&doc_a, &first_edit, &|_, _| {});
        assert_eq!(first_impact, Some(DocEditImpact::Shell));
        assert!(store.derived.meta_rev > rev_before);
        assert_eq!(
            store.get_doc(&doc_a).unwrap().meta.updated_date_ms,
            Some(T1)
        );
        assert_eq!(store.get_doc(&doc_a).unwrap().meta.updated_at_ms, T1);
        assert_eq!(
            store
                .directory
                .db()
                .root()
                .get_page(&doc_a)
                .unwrap()
                .unwrap()
                .updated_date_ms,
            Some(T1)
        );

        // 2. Within 1_000 ms (T1 + 500): stays on Editor fast path, updated_date_ms & meta_rev unchanged.
        clock.set(T1 + 500);
        let rev_after_first = store.derived.meta_rev;
        let second_impact = store.apply_mounted_doc_update(&doc_a, &second_edit, &|_, _| {});
        assert_eq!(second_impact, Some(DocEditImpact::Editor));
        assert_eq!(store.derived.meta_rev, rev_after_first);
        assert_eq!(
            store.get_doc(&doc_a).unwrap().meta.updated_date_ms,
            Some(T1)
        );

        // 3. Warm store.views() + OnceLock collection cache: doc_a (Dec 2) is outside "after 2026-12-04".
        let warm_views_before = store.views();
        let warm_col_before = store.collection_doc_ids(&col_id);
        assert!(!warm_col_before.iter().any(|id| id == &doc_a));
        assert!(!warm_col_before.iter().any(|id| id == &doc_b));

        // Advance clock past 1_000 ms window and across filter boundary (T2 = Dec 5) and edit body only.
        clock.set(T2);
        let third_impact = store.apply_mounted_doc_update(&doc_a, &third_edit, &|_, _| {});
        assert_eq!(third_impact, Some(DocEditImpact::Shell));
        assert!(store.derived.meta_rev > rev_after_first);
        assert!(!Arc::ptr_eq(&warm_views_before, &store.views()));
        assert_eq!(
            store.get_doc(&doc_a).unwrap().meta.updated_date_ms,
            Some(T2)
        );

        // Warmed collection cache matches fresh cold evaluation (doc_a now matches "after 2026-12-04").
        let warm_col_after = store.collection_doc_ids(&col_id);
        let cold_col_after = store.filtered_doc_ids(&col_record);
        assert!(warm_col_after.iter().any(|id| id == &doc_a));
        assert_eq!(warm_col_after.as_ref(), cold_col_after.as_slice());
    }
}
