//! Document creation, rename, trash, and workspace mutation methods for
//! [`DesktopDocStore`].
//!
//! When the active workspace has a connected session, each command writes to that session
//! first and the store projects the session result.

mod links_outline;
mod workspace_profile;

use affine_client::{ClientError, EditorDocMode, WorkspaceSession};
use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId, DocMode},
    workspace_db::{WorkspaceDb, WorkspaceDbTableName, derive_page_id_for_op},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
    session::{PageDocSession, RemoteApplyResult},
    try_random_client_id,
};

use super::properties::encode_property_mirror_update;
use super::template::{
    clone_template_body, journal_create_date_ms_with_offset, read_root_workspace_profile,
    write_root_workspace_field,
};
pub(super) use super::template::{read_root_workspace_name, write_root_workspace_name};
use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, LiveDocEntry, OutlineHeading,
    WorkspaceKind, build_basic_doc_session, populate_note_and_surface_ids,
};
pub(super) use links_outline::sync_entry_links;

pub(crate) struct DirectoryMirrors {
    root: Option<Vec<u8>>,
    doc_properties: Option<Vec<u8>>,
}

pub(super) fn local_directory_state_vectors(
    db: &WorkspaceDb,
) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let root_sv = db.root().encode_state_vector_v1().ok();
    let props_sv = db
        .db_table(WorkspaceDbTableName::DocProperties)
        .and_then(|table| table.encode_state_vector_v1().ok());
    (root_sv, props_sv)
}

pub(super) fn encode_directory_mirrors(
    db: &WorkspaceDb,
    root_sv: Option<&[u8]>,
    props_sv: Option<&[u8]>,
) -> DirectoryMirrors {
    let root = root_sv
        .and_then(|sv| db.root().encode_diff_v1(sv).ok())
        .or_else(|| db.root().encode_update_v1().ok())
        .filter(|bytes| !bytes.is_empty() && bytes != &[0, 0]);
    let doc_properties = db
        .db_table(WorkspaceDbTableName::DocProperties)
        .and_then(|table| encode_property_mirror_update(table, props_sv));
    DirectoryMirrors {
        root,
        doc_properties,
    }
}

/// Give a store replica a fresh client ID when merged history reuses its current one.
pub(crate) fn adopt_client_if_required(page: &mut PageDocSession) {
    let _ = page.rotate_client_id_if_required();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergeOutcome {
    Rejected,
    Unchanged,
    Changed,
}

impl MergeOutcome {
    pub(crate) fn is_accepted(self) -> bool {
        !matches!(self, Self::Rejected)
    }
}

/// Merge an update into a store replica and report whether it changed the document.
pub(crate) fn merge_into_replica(page: &mut PageDocSession, update: &[u8]) -> MergeOutcome {
    apply_replica_update(page, update).map_or(MergeOutcome::Rejected, |result| {
        if result.commits.is_empty() {
            MergeOutcome::Unchanged
        } else {
            MergeOutcome::Changed
        }
    })
}

pub(super) fn apply_replica_update(
    page: &mut PageDocSession,
    update: &[u8],
) -> Option<RemoteApplyResult> {
    let result = page.apply_remote_update_v1(update).ok()?;
    adopt_client_if_required(page);
    Some(result)
}

fn rename_page_title(entry: &mut LiveDocEntry, new_title: &str, now_ms: u64) -> Option<Vec<u8>> {
    let root_id = {
        let root = entry.snapshot().root.as_ref()?;
        if matches!(&root.content, BlockContent::Page { title } if title.plain == new_title) {
            return None;
        }
        root.id.clone()
    };
    entry
        .try_session_mut()?
        .set_block_title_text(&root_id, new_title, now_ms)
        .ok()?
        .map(|commit| commit.update)
}

impl DesktopDocStore {
    /// Create a new live document backed by both `WorkspaceDirectory` and `PageDocSession`.
    pub fn create_doc(
        &mut self,
        title: impl Into<String>,
        mode: DocMode,
        journal_date: Option<String>,
        now_ms: i64,
    ) -> String {
        self.create_doc_with_intent(title.into(), mode, journal_date, now_ms, None)
    }

    pub(crate) fn create_linked_doc(
        &mut self,
        title: String,
        mode: DocMode,
        now_ms: i64,
        intent_id: &str,
    ) -> String {
        self.create_doc_with_intent(title, mode, None, now_ms, Some(intent_id))
    }

    pub(crate) fn create_linked_journal_doc(
        &mut self,
        title: String,
        journal_date: String,
        now_ms: i64,
        intent_id: &str,
    ) -> String {
        self.create_doc_with_intent(
            title,
            DocMode::Page,
            Some(journal_date),
            now_ms,
            Some(intent_id),
        )
    }

    fn create_doc_with_intent(
        &mut self,
        title: String,
        mode: DocMode,
        journal_date: Option<String>,
        now_ms: i64,
        intent_id: Option<&str>,
    ) -> String {
        if self.is_readonly_sqlite() {
            return String::new();
        }
        let now_ms = self.doc_time_ms(now_ms);
        let create_date_ms = journal_date
            .as_deref()
            .and_then(|date| {
                journal_create_date_ms_with_offset(date, now_ms, &|ms| {
                    self.derived.calendar.offset_minutes(ms)
                })
            })
            .unwrap_or(now_ms);
        let intent_doc_id =
            intent_id.map(|intent| derive_page_id_for_op(&self.active_workspace().id, intent));
        if let Some(id) = &intent_doc_id
            && self.docs.contains_key(id)
        {
            return id.clone();
        }
        let template_id = if intent_id.is_none() || journal_date.is_some() {
            self.resolve_default_template_id(journal_date.is_some())
        } else {
            None
        };
        if let Some(ref tpl_id) = template_id {
            let _ = self.ensure_doc_hydrated(tpl_id);
        }
        let Ok(client_id) = try_random_client_id() else {
            return String::new();
        };
        let editor_mode = match mode {
            DocMode::Page => EditorDocMode::Page,
            DocMode::Edgeless => EditorDocMode::Edgeless,
        };
        let (local_root_sv, local_props_sv) = local_directory_state_vectors(self.directory.db());
        let created = self.with_session(now_ms, |session| {
            if let Some(id) = &intent_doc_id {
                let doc_id =
                    DocId::new(id.clone()).map_err(|err| ClientError::Store(err.to_string()))?;
                let exists = session.is_doc_loaded(id)
                    || session
                        .directory()
                        .lock_directory()
                        .get_doc(&doc_id)
                        .map_err(|err| ClientError::Store(err.to_string()))?
                        .is_some();
                if exists {
                    return Ok((id.clone(), None));
                }
            }
            let (summary, pending) =
                session.create_document(&title, editor_mode, intent_id, now_ms)?;
            session.enqueue_pending_persist_updates(pending);
            let id = summary.id.as_str().to_owned();
            if let Some(date) = journal_date.as_deref() {
                session.set_doc_journal_date(&id, date, now_ms)?;
                if create_date_ms != now_ms {
                    session.set_document_create_date(&id, create_date_ms, now_ms)?;
                }
            }
            let bytes = session
                .doc_update_v1(&id)
                .ok_or_else(|| ClientError::DocNotFound(id.clone()))?;
            let mirrors = {
                let dir = session.directory().lock_directory();
                encode_directory_mirrors(
                    dir.db(),
                    local_root_sv.as_deref(),
                    local_props_sv.as_deref(),
                )
            };
            Ok((id, Some((bytes, mirrors))))
        });
        let (id, mut session, note_id, surface_id, connected_mirrors) = match created {
            Some(Ok((id, None))) => return id,
            Some(Ok((id, Some((bytes, mirrors))))) => {
                let Ok(mut session) = PageDocSession::new(&id, client_id) else {
                    return String::new();
                };
                if !merge_into_replica(&mut session, &bytes).is_accepted() {
                    return String::new();
                }
                self.mark_writer_started(&id);
                (id, session, String::new(), String::new(), Some(mirrors))
            }
            Some(Err(_)) => return String::new(),
            None => {
                let id = intent_doc_id.unwrap_or_else(|| {
                    self.next_seq += 1;
                    format!("doc-{}", self.next_seq)
                });
                let Some((session, note_id, surface_id)) =
                    build_basic_doc_session(&id, &title, now_ms.max(0) as u64, client_id)
                else {
                    return String::new();
                };
                (id, session, note_id, surface_id, None)
            }
        };
        let (template_delta, cloned_summary) = if let Some(ref tpl_id) = template_id
            && let Some(tpl_entry) = self.docs.get(tpl_id)
        {
            clone_template_body(tpl_entry, &mut session, &mut self.next_seq, now_ms as u64)
                .map_or((None, None), |(diff, summary)| (Some(diff), summary))
        } else {
            (None, None)
        };
        let Ok(typed_id) = DocId::new(id.clone()) else {
            return String::new();
        };
        let Ok(snapshot) = session.read_page_snapshot_arc() else {
            return String::new();
        };
        let mirrored_page = connected_mirrors.is_some_and(|mirrors| {
            self.apply_directory_mirrors_for_created_page(&id, mirrors, now_ms)
        });
        if !mirrored_page {
            if self
                .directory
                .create_live_doc(CreateDocRequest {
                    id: CreateDocId::explicit(typed_id),
                    title: title.clone(),
                    mode,
                    now_ms,
                })
                .is_err()
            {
                return String::new();
            }
            if journal_date.is_some() && create_date_ms != now_ms {
                let _ = self
                    .directory
                    .db_mut()
                    .set_page_create_date(&id, create_date_ms);
            }
        }
        let revision = session.revision();
        let updated_date_ms = self
            .directory
            .db()
            .root()
            .get_page(&id)
            .ok()
            .flatten()
            .and_then(|page| page.updated_date_ms);
        let mut entry = LiveDocEntry::loaded(
            DesktopDocMeta {
                id: id.clone(),
                title,
                summary: cloned_summary.unwrap_or_default(),
                default_mode: mode,
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date,
                updated_date_ms,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            },
            session,
            snapshot,
            DocHydrationState::Hydrated,
        );
        entry.note_id = note_id;
        entry.surface_id = surface_id;
        entry.revision = revision;
        let snap = entry.snapshot().clone();
        populate_note_and_surface_ids(&mut entry, &snap);
        let _ = sync_entry_links(&mut entry);
        self.docs.insert(id.clone(), entry);
        if let Some(ref tpl_id) = template_id {
            self.apply_copied_template_properties(tpl_id, &id, now_ms);
        }
        if let Some(delta) = template_delta {
            self.enqueue_doc_update(&id, delta);
            let _ = self.with_session(now_ms, |_| Ok(()));
        }
        self.index_doc_links(&id);
        self.touch_meta();
        id
    }

    pub(crate) fn with_session_mirroring<R>(
        &mut self,
        now_ms: i64,
        f: impl FnOnce(&mut WorkspaceSession) -> Result<R, ClientError>,
    ) -> Option<Result<(R, DirectoryMirrors), ClientError>> {
        let (root_sv, props_sv) = local_directory_state_vectors(self.directory.db());
        self.with_session(now_ms, |session| {
            let value = f(session)?;
            let dir = session.directory().lock_directory();
            let mirrors =
                encode_directory_mirrors(dir.db(), root_sv.as_deref(), props_sv.as_deref());
            drop(dir);
            Ok((value, mirrors))
        })
    }

    pub(crate) fn apply_directory_mirrors_for_created_page(
        &mut self,
        id: &str,
        mirrors: DirectoryMirrors,
        now_ms: i64,
    ) -> bool {
        self.apply_directory_mirrors_for_created_pages(&[id], mirrors, now_ms)
    }

    pub(crate) fn apply_directory_mirrors_for_created_pages(
        &mut self,
        ids: &[&str],
        mirrors: DirectoryMirrors,
        now_ms: i64,
    ) -> bool {
        let has_all = |store: &DesktopDocStore| {
            ids.iter().all(|id| {
                store
                    .directory
                    .db()
                    .root()
                    .get_page(id)
                    .ok()
                    .flatten()
                    .is_some()
            })
        };
        if self.apply_directory_mirrors(mirrors) && has_all(self) {
            return true;
        }
        if let Some(Ok(Some(bytes))) = self.with_session(now_ms, |session| {
            Ok(session
                .directory()
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .ok())
        }) && self
            .directory
            .db_mut()
            .apply_remote_root_update(&bytes)
            .is_ok()
        {
            return has_all(self);
        }
        false
    }

    pub(super) fn apply_directory_mirrors(&mut self, mirrors: DirectoryMirrors) -> bool {
        let root_ok = match mirrors.root {
            Some(bytes) => self
                .directory
                .db_mut()
                .apply_remote_root_update(&bytes)
                .is_ok(),
            None => true,
        };
        if let Some(bytes) = mirrors.doc_properties {
            let _ = self
                .directory
                .db_mut()
                .load_db_table(WorkspaceDbTableName::DocProperties, &bytes);
        }
        root_ok
    }

    pub(crate) fn apply_directory_mirrors_with_full_fallback(
        &mut self,
        mirrors: DirectoryMirrors,
        now_ms: i64,
    ) {
        if self.apply_directory_mirrors(mirrors) {
            return;
        }
        if let Some(Ok(Some(bytes))) = self.with_session(now_ms, |session| {
            Ok(session
                .directory()
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .ok())
        }) {
            let _ = self.directory.db_mut().apply_remote_root_update(&bytes);
        }
    }

    /// Open or create the daily journal document for `date` (`YYYY-MM-DD`).
    pub fn open_or_create_journal(&mut self, date: &str, now_ms: i64) -> String {
        if let Some(existing) = self
            .docs
            .values()
            .find(|e| !e.meta.trashed && e.meta.journal_date.as_deref() == Some(date))
            .map(|e| e.meta.id.clone())
        {
            return existing;
        }
        self.create_doc(
            format!("Journal {date}"),
            DocMode::Page,
            Some(date.to_string()),
            now_ms,
        )
    }

    /// Append a live paragraph block to the shared `PageDocSession` (visible immediately in both
    /// Page and Edgeless panes viewing this `doc_id`!).
    pub fn append_paragraph(&mut self, doc_id: &str, text: &str, now_ms: i64) -> Option<String> {
        if self.is_readonly_sqlite()
            || self
                .docs
                .get(doc_id)
                .is_none_or(|e| e.meta.trashed || e.note_id.is_empty())
        {
            return None;
        }
        self.next_seq += 1;
        let block_id = format!("p-{}", self.next_seq);
        let entry = self.docs.get_mut(doc_id)?;
        let note_id = entry.note_id.clone();
        let session = entry.ensure_session().ok()?;
        let commit = session
            .add_block(
                &block_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.to_string(),
                },
                Some(&note_id),
                None,
                now_ms as u64,
            )
            .ok()?;
        let snap = session.read_page_snapshot_arc().ok()?;
        let revision = session.revision();
        entry.set_snapshot(snap);
        entry.revision = revision;
        entry.meta.updated_date_ms = Some(now_ms);
        entry.meta.updated_at_ms = now_ms;
        entry.meta.summary = text.to_string();
        if !self.saves_active_workspace() && self.directory.db().root().is_meta_initialized() {
            let _ = self
                .directory
                .db_mut()
                .edit_page_meta(doc_id, None, Some(now_ms));
        }
        self.index_doc_links(doc_id);
        if let Some(commit) = commit {
            self.enqueue_doc_update(doc_id, commit.update);
        }
        self.touch_meta();
        Some(block_id)
    }

    /// Rename a document across both `WorkspaceDirectory` and its live `PageDocSession`.
    ///
    /// Mutates the real root block's `prop:title` `Y.Text` in place via `set_block_title_text`
    /// so concurrent character-level CRDT edits are preserved and non-`"root"` NanoIDs work.
    /// With a connected session, the session renames the document and its page, and the store
    /// merges the renamed page.
    pub fn rename_doc(&mut self, doc_id: &str, new_title: &str, now_ms: i64) -> bool {
        if self.is_readonly_sqlite()
            || self.ensure_doc_hydrated(doc_id).is_err()
            || self.docs.get(doc_id).is_none_or(|e| e.meta.trashed)
        {
            return false;
        }
        let now_ms = self.doc_time_ms(now_ms);
        let (root_sv, props_sv) = local_directory_state_vectors(self.directory.db());
        let (renamed_page, date, connected_mirrors) = match self.with_session(now_ms, |s| {
            s.rename_document(doc_id, new_title, now_ms)?;
            let dir = s.directory().lock_directory();
            let date = dir
                .db()
                .root()
                .get_page(doc_id)?
                .and_then(|meta| meta.updated_date_ms);
            let mirrors =
                encode_directory_mirrors(dir.db(), root_sv.as_deref(), props_sv.as_deref());
            drop(dir);
            Ok((s.doc_update_v1(doc_id), date, Some(mirrors)))
        }) {
            Some(Ok(result)) => result,
            Some(Err(_)) => return false,
            None => {
                let changed = self
                    .docs
                    .get(doc_id)
                    .is_some_and(|doc| doc.meta.title != new_title);
                (None, changed.then_some(now_ms), None)
            }
        };
        let connected = connected_mirrors.is_some();
        if let Some(mirrors) = connected_mirrors {
            self.apply_directory_mirrors_with_full_fallback(mirrors, now_ms);
        } else if self.directory.db().root().is_meta_initialized()
            && self
                .directory
                .db_mut()
                .edit_page_meta(doc_id, Some(new_title), date)
                .is_err()
        {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        entry.meta.title = new_title.to_string();
        entry.meta.updated_at_ms = now_ms;
        if connected {
            entry.meta.updated_date_ms = date;
        } else if let Ok(Some(page)) = self.directory.db().root().get_page(doc_id) {
            entry.meta.updated_date_ms = page.updated_date_ms;
        } else if let Some(updated) = date {
            entry.meta.updated_date_ms = Some(updated);
        }
        let delta = if let Some(bytes) = renamed_page {
            if let Ok(session) = entry.ensure_session() {
                let _ = merge_into_replica(session, &bytes);
            }
            None
        } else {
            rename_page_title(entry, new_title, now_ms as u64)
        };
        if let Some(session) = entry.try_session()
            && let Ok(snap) = session.read_page_snapshot_arc()
        {
            let revision = session.revision();
            populate_note_and_surface_ids(entry, &snap);
            entry.set_snapshot(snap);
            entry.revision = revision;
        }
        self.index_doc_links(doc_id);
        if let Some(delta) = delta {
            self.enqueue_doc_update(doc_id, delta);
        }
        self.touch_meta();
        true
    }

    /// Soft-delete a document into Trash.
    pub fn trash_doc(&mut self, doc_id: &str, now_ms: i64) -> bool {
        self.set_trashed(doc_id, true, now_ms)
    }

    /// Restore a soft-deleted document from Trash.
    pub fn restore_doc(&mut self, doc_id: &str, now_ms: i64) -> bool {
        self.set_trashed(doc_id, false, now_ms)
    }

    fn set_trashed(&mut self, doc_id: &str, trashed: bool, now_ms: i64) -> bool {
        if self.is_readonly_sqlite()
            || self.docs.get(doc_id).map(|e| e.meta.trashed) != Some(!trashed)
        {
            return false;
        }
        let Ok(id) = DocId::new(doc_id) else {
            return false;
        };
        let (root_sv, props_sv) = local_directory_state_vectors(self.directory.db());
        let written = self.with_session(now_ms, |s| {
            if trashed {
                s.trash_document(doc_id, now_ms)?;
            } else {
                s.restore_document(doc_id, now_ms)?;
            }
            let dir = s.directory().lock_directory();
            Ok(encode_directory_mirrors(
                dir.db(),
                root_sv.as_deref(),
                props_sv.as_deref(),
            ))
        });
        match written {
            Some(Ok(mirrors)) => self.apply_directory_mirrors_with_full_fallback(mirrors, now_ms),
            Some(Err(_)) => return false,
            None if self.directory.db().root().is_meta_initialized() => {
                let local = if trashed {
                    self.directory.trash_doc(&id, now_ms)
                } else {
                    self.directory.restore_doc(&id)
                };
                if local.is_err() {
                    return false;
                }
            }
            None => {}
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        entry.meta.trashed = trashed;
        if trashed {
            self.link_graph.mark_trashed(doc_id);
            self.derived.count_link_update();
        } else {
            self.index_doc_links(doc_id);
        }
        self.touch_meta();
        true
    }

    /// Permanently delete a trashed document from the workspace.
    pub fn permanently_delete_doc(&mut self, doc_id: &str) -> bool {
        self.docs
            .get(doc_id)
            .is_some_and(|entry| entry.meta.trashed)
            && self.delete_doc(doc_id)
    }

    /// Discard a page created for a collection whose membership write failed.
    pub(crate) fn discard_new_doc(&mut self, doc_id: &str) -> bool {
        self.docs.contains_key(doc_id) && self.delete_doc(doc_id)
    }

    fn delete_doc(&mut self, doc_id: &str) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let Ok(id) = DocId::new(doc_id) else {
            return false;
        };
        let now = self.writer_now();
        let (root_sv, props_sv) = local_directory_state_vectors(self.directory.db());
        match self.with_session(now, |s| {
            s.delete_document_permanently(doc_id, now)?;
            let link_ids: Vec<String> = {
                let dir = s.directory().lock_directory();
                super::load::read_folder_rows(dir.db())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| r.folder_type == "doc" && r.data == doc_id)
                    .map(|r| r.id)
                    .collect()
            };
            for link_id in &link_ids {
                s.soft_delete_folder_row(link_id, now)?;
            }
            let dir = s.directory().lock_directory();
            let folders = (!link_ids.is_empty())
                .then(|| {
                    dir.db()
                        .db_table(WorkspaceDbTableName::Folders)
                        .and_then(|table| table.encode_update_v1().ok())
                })
                .flatten();
            Ok((
                encode_directory_mirrors(dir.db(), root_sv.as_deref(), props_sv.as_deref()),
                folders,
            ))
        }) {
            Some(Ok((mirrors, folders))) => {
                self.apply_directory_mirrors_with_full_fallback(mirrors, now);
                if let Some(bytes) = folders {
                    let _ = self
                        .directory
                        .db_mut()
                        .load_db_table(WorkspaceDbTableName::Folders, &bytes);
                }
            }
            Some(Err(_)) => return false,
            None => {
                if self.directory.db().root().is_meta_initialized()
                    && self.directory.delete_doc(&id).is_err()
                {
                    return false;
                }
                let link_ids: Vec<String> = super::load::read_folder_rows(self.directory.db())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| r.folder_type == "doc" && r.data == doc_id)
                    .map(|r| r.id)
                    .collect();
                for link_id in &link_ids {
                    let _ = self
                        .directory
                        .db_mut()
                        .soft_delete_db_row(WorkspaceDbTableName::Folders, link_id);
                }
            }
        }
        self.forget_writer_started(doc_id);
        self.docs.remove(doc_id);
        self.link_graph.remove_doc(doc_id);
        self.folder_rows
            .retain(|r| !(r.folder_type == "doc" && r.data == doc_id));
        self.folders_changed();
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};
    use affine_store::{LOCAL_USER_ID, directory::DocMode, workspace_db::WorkspaceDb};
    use blocksuite_playground_doc::client_id_from_seed;
    use y_octo::{StateVector, Update};

    use super::*;
    use crate::doc_store::{PendingUpdates, SessionWriter};

    #[test]
    fn rename_doc_preserves_seeded_outgoing_refs_and_backlinks() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        assert_eq!(
            store
                .get_doc("doc-sync")
                .expect("doc-sync")
                .meta
                .outgoing_refs,
            vec!["doc-arch".to_string()]
        );
        assert!(
            store
                .backlinks_for("doc-arch")
                .iter()
                .any(|m| m.id == "doc-sync")
        );
        assert!(store.rename_doc("doc-sync", "Sync Renamed", 5_000));
        assert_eq!(
            store.get_doc("doc-sync").expect("doc-sync").meta.title,
            "Sync Renamed"
        );
        assert_eq!(
            store
                .get_doc("doc-sync")
                .expect("doc-sync")
                .meta
                .outgoing_refs,
            vec!["doc-arch".to_string()]
        );
        assert!(
            store
                .backlinks_for("doc-arch")
                .iter()
                .any(|m| m.id == "doc-sync")
        );
        assert_eq!(store.link_graph.outbound_edges("doc-sync").len(), 1);
    }

    #[test]
    fn workspace_rename_writes_root_meta_and_delete_switches_or_rebuilds_clean_workspace() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let initial_id = store.active_workspace().id.clone();
        assert!(!store.rename_workspace("   "));
        assert!(store.rename_workspace("Design Handbook"));
        assert_eq!(store.active_workspace().name, "Design Handbook");
        assert_eq!(
            read_root_workspace_name(store.directory.db().root()).as_deref(),
            Some("Design Handbook")
        );

        let second_bucket =
            crate::doc_store::WorkspaceBucket::empty_for_workspace("ws-second").expect("bucket");
        store.workspaces.push(crate::doc_store::DesktopWorkspace {
            id: "ws-second".into(),
            name: "Second Space".into(),
            kind: crate::doc_store::WorkspaceKind::Local,
        });
        let second_idx = store.workspaces.len() - 1;
        store.workspace_buckets.insert(second_idx, second_bucket);
        store.switch_workspace(second_idx);
        assert_eq!(store.active_workspace().id, "ws-second");

        assert_eq!(
            store.delete_active_workspace().as_deref(),
            Some("ws-second")
        );
        assert_eq!(store.workspaces.len(), 2);
        assert_eq!(store.active_workspace().id, initial_id);
        assert_eq!(store.active_workspace().name, "Design Handbook");

        let next_rem = store.workspaces[1].id.clone();
        assert_eq!(
            store.delete_active_workspace().as_deref(),
            Some(initial_id.as_str())
        );
        assert_eq!(store.workspaces.len(), 1);
        assert_eq!(store.active_workspace().id, next_rem);

        assert_eq!(
            store.delete_active_workspace().as_deref(),
            Some(next_rem.as_str())
        );
        assert_eq!(store.workspaces.len(), 1);
        assert_ne!(store.active_workspace().id, next_rem);
        assert_eq!(store.active_workspace().name, "Local Workspace");
    }

    #[test]
    fn page_and_journal_templates_clone_body_and_survive_cold_reopen() {
        use blocksuite_playground_doc::read::BlockContent;
        use ui_tokens::ThemeMode;

        const NOW: i64 = 1_764_400_000;
        let storage = std::rc::Rc::new(crate::doc_store::LocalUpdates::default());
        let (state, sessions) = crate::DesktopAppState::open_local(
            &storage.0.borrow(),
            ThemeMode::Light,
            "2026-12-02",
            NOW,
        )
        .expect("open showcase");
        let (platform, app, handle, _) =
            crate::editor_host::tests::open_test_shell(state, 1280, 800);

        let body_texts_and_ids = |doc: &DesktopDocStore, id: &str| -> (Vec<String>, Vec<String>) {
            let entry = doc.get_doc(id).expect("doc exists");
            let root = entry.snapshot().root.as_ref().expect("root snapshot");
            let mut ids = Vec::new();
            let mut texts = Vec::new();
            for child in &root.children {
                if !child.is_page_visible_note() {
                    continue;
                }
                for node in child.walk() {
                    ids.push(node.id.clone());
                    let text = match &node.content {
                        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                            text.plain.clone()
                        }
                        _ => String::new(),
                    };
                    if !text.trim().is_empty() {
                        texts.push(text);
                    }
                }
            }
            (ids, texts)
        };

        let assert_cloned_frame_ref = |doc: &DesktopDocStore, id: &str| {
            let entry = doc.get_doc(id).expect("doc exists");
            let root = entry.snapshot().root.as_ref().expect("root snapshot");
            let frame_id = root
                .children
                .iter()
                .flat_map(|c| c.walk())
                .find_map(|n| matches!(n.content, BlockContent::Frame { .. }).then(|| n.id.clone()))
                .expect("cloned frame");
            assert_ne!(frame_id, "tpl-frame-1");
            let ref_target = root
                .children
                .iter()
                .flat_map(|c| c.walk())
                .find_map(|n| match &n.content {
                    BlockContent::SurfaceRef { reference, .. } => Some(reference.clone()),
                    _ => None,
                })
                .expect("cloned surface ref");
            assert_eq!(ref_target, frame_id);
        };

        let (tpl_id, page_id, journal_id, linked_id, plain_id, tpl_body_ids) = app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    let local_ws = shell.bind_local_workspaces(sessions, storage.clone(), NOW, cx);
                    let store = &mut shell.state.store;
                    let tpl_id =
                        store.create_doc("Meeting Template", DocMode::Page, None, NOW + 10);
                    assert!(!tpl_id.is_empty());
                    assert!(
                        store
                            .append_paragraph(&tpl_id, "Template Intro", NOW + 11)
                            .is_some()
                    );
                    assert!(
                        store
                            .append_paragraph(&tpl_id, "Verify exports", NOW + 12)
                            .is_some()
                    );
                    let tpl_delta = {
                        let tpl_entry = store.docs.get_mut(&tpl_id).expect("tpl entry");
                        let root_id = tpl_entry
                            .snapshot()
                            .root
                            .as_ref()
                            .expect("tpl root")
                            .id
                            .clone();
                        let note_id = tpl_entry
                            .snapshot()
                            .root
                            .as_ref()
                            .unwrap()
                            .children
                            .iter()
                            .find(|c| c.is_page_visible_note())
                            .expect("tpl note")
                            .id
                            .clone();
                        let tpl_session = tpl_entry.try_session_mut().expect("tpl session");
                        let before = tpl_session.encode_state_vector_v1().expect("tpl sv");
                        tpl_session
                            .add_block(
                                "tpl-surface-1",
                                blocksuite_playground_doc::schema::BlockSpec::Surface,
                                Some(&root_id),
                                Some(0),
                                (NOW + 13) as u64,
                            )
                            .expect("tpl surface");
                        tpl_session
                            .add_block(
                                "tpl-frame-1",
                                blocksuite_playground_doc::schema::BlockSpec::Frame {
                                    title: "Tpl Frame".into(),
                                    xywh: Some("[0,0,320,200]".into()),
                                    presentation_index: Some("a0".into()),
                                },
                                Some("tpl-surface-1"),
                                None,
                                (NOW + 14) as u64,
                            )
                            .expect("tpl frame");
                        tpl_session
                            .add_block(
                                "tpl-sref-1",
                                blocksuite_playground_doc::schema::BlockSpec::SurfaceRef {
                                    reference: "tpl-frame-1".into(),
                                    ref_flavour: "affine:frame".into(),
                                    caption: "Frame Ref".into(),
                                },
                                Some(&note_id),
                                None,
                                (NOW + 15) as u64,
                            )
                            .expect("tpl surface ref");
                        let tpl_snap = tpl_session.read_page_snapshot_arc().expect("tpl snap");
                        let tpl_rev = tpl_session.revision();
                        let tpl_delta = tpl_session.encode_diff_v1(&before).expect("tpl delta");
                        tpl_entry.set_snapshot(tpl_snap);
                        tpl_entry.revision = tpl_rev;
                        tpl_delta
                    };
                    store.enqueue_doc_update(&tpl_id, tpl_delta);
                    assert!(store.set_doc_is_template(&tpl_id, true));
                    assert!(
                        store.set_template_settings(crate::doc_store::TemplateDocSettings {
                            enable_page_template: true,
                            page_template_id: Some(tpl_id.clone()),
                            journal_template_id: Some(tpl_id.clone()),
                        })
                    );

                    let (tpl_ids, tpl_texts) = body_texts_and_ids(store, &tpl_id);
                    assert_eq!(tpl_texts, vec!["Template Intro", "Verify exports"]);

                    let page_id = store.create_doc("Project Plan", DocMode::Page, None, NOW + 100);
                    let (page_ids, page_texts) = body_texts_and_ids(store, &page_id);
                    assert_eq!(page_texts, vec!["Template Intro", "Verify exports"]);
                    assert!(page_ids.iter().all(|id| !tpl_ids.contains(id)));
                    assert!(!store.doc_is_template(&page_id));
                    assert_cloned_frame_ref(store, &page_id);

                    let journal_id = store.create_doc(
                        "2026-12-03",
                        DocMode::Page,
                        Some("2026-12-03".into()),
                        NOW + 200,
                    );
                    let (_, journal_texts) = body_texts_and_ids(store, &journal_id);
                    assert_eq!(journal_texts, vec!["Template Intro", "Verify exports"]);
                    assert!(!store.doc_is_template(&journal_id));
                    assert_cloned_frame_ref(store, &journal_id);
                    assert_eq!(
                        store
                            .get_doc(&journal_id)
                            .unwrap()
                            .meta
                            .journal_date
                            .as_deref(),
                        Some("2026-12-03")
                    );

                    let linked_id = store.create_linked_doc(
                        "Inline Ref".into(),
                        DocMode::Page,
                        NOW + 300,
                        "inline-intent-1",
                    );
                    let (_, linked_texts) = body_texts_and_ids(store, &linked_id);
                    assert!(linked_texts.is_empty());

                    assert!(
                        store.set_template_settings(crate::doc_store::TemplateDocSettings {
                            enable_page_template: false,
                            page_template_id: Some(tpl_id.clone()),
                            journal_template_id: Some(tpl_id.clone()),
                        })
                    );
                    let plain_id = store.create_doc("Plain Note", DocMode::Page, None, NOW + 400);
                    let (_, plain_texts) = body_texts_and_ids(store, &plain_id);
                    assert!(plain_texts.is_empty());

                    shell.flush_persistence();
                    local_ws.save();
                    (tpl_id, page_id, journal_id, linked_id, plain_id, tpl_ids)
                })
                .unwrap()
        });
        platform.run_until_parked();

        let (mut reopened, _) = crate::DesktopAppState::open_local(
            &storage.0.borrow(),
            ThemeMode::Light,
            "2026-12-02",
            NOW + 500,
        )
        .expect("reopen local");
        reopened
            .store
            .ensure_doc_hydrated(&page_id)
            .expect("hydrate page");
        reopened
            .store
            .ensure_doc_hydrated(&journal_id)
            .expect("hydrate journal");
        let (re_page_ids, re_page_texts) = body_texts_and_ids(&reopened.store, &page_id);
        assert_eq!(re_page_texts, vec!["Template Intro", "Verify exports"]);
        assert!(re_page_ids.iter().all(|id| !tpl_body_ids.contains(id)));
        assert_cloned_frame_ref(&reopened.store, &page_id);
        let (_, re_journal_texts) = body_texts_and_ids(&reopened.store, &journal_id);
        assert_eq!(re_journal_texts, vec!["Template Intro", "Verify exports"]);
        assert_cloned_frame_ref(&reopened.store, &journal_id);
        assert!(reopened.store.doc_is_template(&tpl_id));
        assert!(!reopened.store.doc_is_template(&page_id));
        assert!(reopened.store.get_doc(&linked_id).is_some());
        assert!(reopened.store.get_doc(&plain_id).is_some());
    }

    pub(crate) fn bind_test_writer(
        store: &mut DesktopDocStore,
    ) -> (Arc<Mutex<WorkspaceSession>>, PendingUpdates) {
        let space = store.active_workspace().id.clone();
        let client = client_id_from_seed(77);
        let mut db = WorkspaceDb::new(&space, LOCAL_USER_ID, client);
        db.initialize_meta().unwrap();
        let session = Arc::new(Mutex::new(
            WorkspaceSession::from_local_workspace_db(db, client, HostKind::Native, 1).unwrap(),
        ));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            &space,
            session.clone(),
            pending.clone(),
            1,
        ));
        (session, pending)
    }

    fn doc_with_deletions(count: usize) -> (DesktopDocStore, String) {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let doc = store.create_doc("Original title", DocMode::Page, None, 1);
        let block = store
            .append_paragraph(&doc, &"ab".repeat(count), 2)
            .unwrap();
        let entry = store.docs.get_mut(&doc).unwrap();
        let session = entry.try_session_mut().unwrap();
        session
            .untracked_edit(|page| {
                for i in (0..count as u64).rev() {
                    page.remove_text(&block, "prop:text", 2 * i + 1, 1, 3)?;
                }
                Ok(())
            })
            .unwrap();
        let snap = session.read_page_snapshot_arc().unwrap();
        let rev = session.revision();
        entry.set_snapshot(snap);
        entry.revision = rev;
        (store, doc)
    }

    #[test]
    fn paragraph_and_title_commits_replay_without_historical_deletions() {
        for append in [true, false] {
            let (mut store, doc) = doc_with_deletions(3000);
            let source = store.get_doc(&doc).unwrap().try_session().unwrap();
            let before = source.encode_state_vector_v1().unwrap();
            let mut replay = PageDocSession::new(&doc, client_id_from_seed(78)).unwrap();
            replay
                .apply_remote_update_v1(&source.encode_update_v1().unwrap())
                .unwrap();

            let delta = if append {
                let (_, pending) = bind_test_writer(&mut store);
                store.mark_writer_started(&doc);
                store
                    .append_paragraph(&doc, "Appended paragraph", 4)
                    .unwrap();
                pending.lock().unwrap().pop_front().unwrap().1
            } else {
                let revision = store.get_doc(&doc).unwrap().revision;
                assert!(store.rename_doc(&doc, "Original title", 4));
                assert_eq!(store.get_doc(&doc).unwrap().revision, revision);
                let entry = store.docs.get_mut(&doc).unwrap();
                assert!(rename_page_title(entry, "Original title", 4).is_none());
                rename_page_title(entry, "Changed title", 4).unwrap()
            };
            let source = store.get_doc(&doc).unwrap().try_session().unwrap();
            let legacy = source.encode_diff_v1(&before).unwrap();
            assert!(
                delta.len() < legacy.len() / 4,
                "{} vs {}",
                delta.len(),
                legacy.len()
            );
            let state = source.encode_state_vector_v1().unwrap();
            let vector = StateVector::decode_v1(&state).unwrap();
            let deletes = Update::decode_v1(&delta)
                .unwrap()
                .delete_set_iter(vector.clone())
                .count();
            assert_eq!(deletes, usize::from(!append));
            assert_eq!(
                Update::decode_v1(&legacy)
                    .unwrap()
                    .delete_set_iter(vector)
                    .count(),
                3000 + deletes
            );
            replay.apply_remote_update_v1(&delta).unwrap();
            assert_eq!(
                replay.read_page_snapshot().unwrap(),
                source.read_page_snapshot().unwrap()
            );
            assert_eq!(replay.encode_state_vector_v1().unwrap(), state);
            assert_eq!(
                replay.encode_diff_v1(&state).unwrap(),
                source.encode_diff_v1(&state).unwrap()
            );
        }
    }

    fn count_root_page_rows(
        root: &affine_store::workspace_db::WorkspaceRootDoc,
        doc_id: &str,
    ) -> usize {
        use blocksuite_playground_doc::crdt_v1::new_doc_session;
        use y_octo::{
            Any, DocOptions, SessionConfig, SessionReadValue, SessionUndoConfig, TypePath,
            TypeTarget,
        };

        let bytes = root.encode_update_v1().expect("encode root");
        let mut doc: y_octo::DocSession<()> = new_doc_session(
            DocOptions::from_identity(999, root.space_id().to_owned()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        doc.apply_update_v1(&bytes).expect("apply root");
        let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
        doc.read_array(&pages_target)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| {
                let SessionReadValue::Map(map_id) = item else {
                    return false;
                };
                matches!(
                    doc.get_map_value(&TypeTarget::Identity(map_id.clone()), "id"),
                    Ok(Some(SessionReadValue::Any(Any::String(ref id)))) if id == doc_id
                )
            })
            .count()
    }

    #[test]
    fn connected_create_doc_and_template_apply_deduplicate_root_page_rows_for_both_client_id_orders()
     {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::{directory::WorkspaceDirectory, workspace_db::WorkspaceDb};

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        const T_CREATE: i64 = 1_796_472_000_000;
        const T_RENAME: i64 = T_CREATE + 5_000;
        const T_APPLY: i64 = T_RENAME + 5_000;
        const T_TRASH: i64 = T_APPLY + 5_000;
        const T_RESTORE: i64 = T_TRASH + 5_000;

        for (local_client_id, auth_client_id) in [(10_u64, 20_u64), (20_u64, 10_u64)] {
            let mut store = DesktopDocStore::seed_showcase("2026-12-09");
            let space_id = store.active_workspace().id.clone();

            let tpl = store.create_doc("Body Template", DocMode::Page, None, T_INIT);
            store
                .append_paragraph(&tpl, "Template body line", T_INIT)
                .expect("tpl body");

            let mut local_db = WorkspaceDb::new(&space_id, "local", local_client_id);
            local_db.initialize_meta().expect("init local_db");
            let init_root = local_db.root().encode_update_v1().expect("init root");
            let mut ws_db = WorkspaceDb::new(&space_id, "local", auth_client_id);
            ws_db
                .apply_remote_root_update(&init_root)
                .expect("seed ws_db root");
            ws_db
                .create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(&tpl),
                    "Body Template",
                    T_INIT,
                )
                .expect("ws_db tpl page");
            let tpl_root = ws_db.root().encode_update_v1().expect("tpl root");
            local_db
                .apply_remote_root_update(&tpl_root)
                .expect("mirror tpl root");
            ws_db.drain_pending_updates();
            local_db.drain_pending_updates();

            store.directory = WorkspaceDirectory::new(local_db);
            let ws_session = WorkspaceSession::from_local_workspace_db(
                ws_db,
                auth_client_id,
                HostKind::Native,
                T_INIT,
            )
            .expect("workspace session");
            let shared = Arc::new(Mutex::new(ws_session));
            let pending = PendingUpdates::default();
            store.bind_writer(SessionWriter::new(
                space_id.clone(),
                Arc::clone(&shared),
                Arc::clone(&pending),
                T_INIT,
            ));

            // 1. Connected create_doc -> rename_doc -> apply_template_to_empty_doc (+5000ms each)
            let target = store.create_doc("Original", DocMode::Page, None, T_CREATE);
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &target),
                1,
                "local mirror must have 1 Y.Map row after connected create_doc ({local_client_id} vs {auth_client_id})"
            );
            assert!(store.rename_doc(&target, "Kept", T_RENAME));
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &target),
                1,
                "local mirror must keep 1 Y.Map row after rename_doc ({local_client_id} vs {auth_client_id})"
            );
            assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &target),
                1,
                "local mirror must still have 1 Y.Map row after template apply ({local_client_id} vs {auth_client_id})"
            );
            let local_page = store
                .directory
                .db()
                .root()
                .get_page(&target)
                .expect("local get_page")
                .expect("local page");
            assert_eq!(local_page.title, "Kept");
            assert_eq!(
                local_page.updated_date_ms,
                Some(T_APPLY),
                "local mirror must read updated T_APPLY without LWW clash ({local_client_id} vs {auth_client_id})"
            );
            assert_eq!(
                store
                    .get_doc(&target)
                    .expect("target entry")
                    .meta
                    .updated_date_ms,
                Some(T_APPLY)
            );
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(
                    count_root_page_rows(auth_root.db().root(), &target),
                    1,
                    "authoritative root must have 1 Y.Map row ({local_client_id} vs {auth_client_id})"
                );
                let auth_page = auth_root
                    .db()
                    .root()
                    .get_page(&target)
                    .expect("auth get_page")
                    .expect("auth page");
                assert_eq!(auth_page.title, "Kept");
                assert_eq!(auth_page.updated_date_ms, Some(T_APPLY));
            }

            // 1b. Connected trash_doc -> restore_doc keeps single row without local LWW fork.
            assert!(store.trash_doc(&target, T_TRASH));
            assert!(
                store
                    .directory
                    .db()
                    .root()
                    .get_page(&target)
                    .expect("local trashed get_page")
                    .expect("local trashed page")
                    .trashed
            );
            assert!(store.restore_doc(&target, T_RESTORE));
            let restored_local = store
                .directory
                .db()
                .root()
                .get_page(&target)
                .expect("local restored get_page")
                .expect("local restored page");
            assert!(!restored_local.trashed);
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &target),
                1,
                "local mirror must keep 1 Y.Map row after trash/restore ({local_client_id} vs {auth_client_id})"
            );

            // 2. Connected create_doc_from_template -> rename (+5000ms)
            let cloned = store
                .create_doc_from_template(&tpl, T_CREATE)
                .expect("create_doc_from_template");
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &cloned),
                1,
                "local mirror must have 1 Y.Map row after create_doc_from_template ({local_client_id} vs {auth_client_id})"
            );
            assert!(store.rename_doc(&cloned, "Cloned Renamed", T_APPLY));
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &cloned),
                1,
                "local mirror must keep 1 Y.Map row after rename ({local_client_id} vs {auth_client_id})"
            );
            assert_eq!(
                store
                    .directory
                    .db()
                    .root()
                    .get_page(&cloned)
                    .expect("local cloned get_page")
                    .expect("local cloned page")
                    .updated_date_ms,
                Some(T_APPLY)
            );

            // 3. Connected create_doc -> append_paragraph (unflushed) -> rename_doc must not
            //    introduce a local LWW clash on the shared root Y.Map row.
            let body_doc = store.create_doc("Original", DocMode::Page, None, T_CREATE);
            assert!(store.append_paragraph(&body_doc, "x", T_RENAME).is_some());
            assert!(store.rename_doc(&body_doc, "Kept", T_APPLY));
            assert_eq!(
                count_root_page_rows(store.directory.db().root(), &body_doc),
                1,
                "local mirror must keep 1 Y.Map row after append_paragraph + rename ({local_client_id} vs {auth_client_id})"
            );
            let body_local = store
                .directory
                .db()
                .root()
                .get_page(&body_doc)
                .expect("body local get_page")
                .expect("body local page");
            assert_eq!(body_local.title, "Kept");
            assert_eq!(
                body_local.updated_date_ms,
                Some(T_APPLY),
                "local root must agree with T_APPLY after unflushed append_paragraph + rename ({local_client_id} vs {auth_client_id})"
            );
            assert_eq!(
                store
                    .get_doc(&body_doc)
                    .expect("body entry")
                    .meta
                    .updated_date_ms,
                Some(T_APPLY)
            );
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(count_root_page_rows(auth_root.db().root(), &body_doc), 1);
                let body_auth = auth_root
                    .db()
                    .root()
                    .get_page(&body_doc)
                    .expect("body auth get_page")
                    .expect("body auth page");
                assert_eq!(body_auth.title, "Kept");
                assert_eq!(body_auth.updated_date_ms, Some(T_APPLY));
            }
        }
    }

    #[test]
    fn connected_duplicate_import_and_update_tag_keep_single_root_row_without_lww_clash() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::{directory::WorkspaceDirectory, workspace_db::WorkspaceDb};
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState,
            doc_store::{PendingUpdates, SessionWriter},
            import_export::{ImportFormat, ImportedDoc, SourceFile},
        };

        const T_INIT: i64 = 1_796_212_800_000;
        const T_CREATE: i64 = 1_796_472_000_000;
        const T_NEXT: i64 = T_CREATE + 5_000;
        const T_AFTER: i64 = T_NEXT + 5_000;

        for (local_client_id, auth_client_id) in [(10_u64, 20_u64), (20_u64, 10_u64)] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
            let space_id = state.store.active_workspace().id.clone();

            let mut local_db = WorkspaceDb::new(&space_id, "local", local_client_id);
            local_db.initialize_meta().expect("init local_db");
            let init_root = local_db.root().encode_update_v1().expect("init root");
            let mut ws_db = WorkspaceDb::new(&space_id, "local", auth_client_id);
            ws_db
                .apply_remote_root_update(&init_root)
                .expect("seed ws_db root");
            ws_db.drain_pending_updates();
            local_db.drain_pending_updates();

            state.store.directory = WorkspaceDirectory::new(local_db);
            let ws_session = WorkspaceSession::from_local_workspace_db(
                ws_db,
                auth_client_id,
                HostKind::Native,
                T_INIT,
            )
            .expect("workspace session");
            let shared = Arc::new(Mutex::new(ws_session));
            let pending = PendingUpdates::default();
            state.store.bind_writer(SessionWriter::new(
                space_id.clone(),
                Arc::clone(&shared),
                Arc::clone(&pending),
                T_INIT,
            ));

            // 1. Connected update_tag + subsequent authoritative tag update must not LWW-clash.
            let src = state
                .store
                .create_doc("Source", DocMode::Page, None, T_CREATE);
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "alpha", true
            ));
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "beta", true
            ));
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "alpha", false
            ));
            // Authoritative tag update after connected update_tag must win cleanly in both orders.
            let auth_tag_diff = {
                let mut guard = shared.lock().unwrap();
                guard
                    .set_document_tags(&src, &["beta".to_string(), "gamma".to_string()], T_NEXT)
                    .expect("auth set_document_tags");
                guard
                    .directory()
                    .lock_directory()
                    .db()
                    .root()
                    .encode_update_v1()
                    .expect("auth root update")
            };
            state
                .store
                .directory
                .db_mut()
                .apply_remote_root_update(&auth_tag_diff)
                .expect("mirror auth tag update");
            assert_eq!(
                count_root_page_rows(state.store.directory.db().root(), &src),
                1,
                "update_tag must keep 1 Y.Map row ({local_client_id} vs {auth_client_id})"
            );
            let local_src = state
                .store
                .directory
                .db()
                .root()
                .get_page(&src)
                .expect("local src")
                .expect("local src page");
            assert_eq!(
                local_src.tags,
                vec!["beta".to_string(), "gamma".to_string()],
                "local root tags must agree without LWW clash ({local_client_id} vs {auth_client_id})"
            );
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(count_root_page_rows(auth_root.db().root(), &src), 1);
                let auth_src = auth_root
                    .db()
                    .root()
                    .get_page(&src)
                    .expect("auth src")
                    .expect("auth src page");
                assert_eq!(auth_src.tags, vec!["beta".to_string(), "gamma".to_string()]);
            }

            // 2. Connected duplicate_doc -> rename_doc must keep 1 Y.Map row & consistent meta.
            let dup = state.duplicate_header_doc(&src).expect("duplicate_doc");
            assert_eq!(
                count_root_page_rows(state.store.directory.db().root(), &dup),
                1,
                "duplicate_doc must produce 1 local Y.Map row ({local_client_id} vs {auth_client_id})"
            );
            assert!(state.store.rename_doc(&dup, "Dup Renamed", T_AFTER));
            assert_eq!(
                count_root_page_rows(state.store.directory.db().root(), &dup),
                1,
                "duplicate_doc + rename_doc must keep 1 Y.Map row ({local_client_id} vs {auth_client_id})"
            );
            let local_dup = state
                .store
                .directory
                .db()
                .root()
                .get_page(&dup)
                .expect("local dup")
                .expect("local dup page");
            assert_eq!(local_dup.title, "Dup Renamed");
            assert_eq!(local_dup.tags, vec!["beta".to_string()]);
            assert_eq!(local_dup.updated_date_ms, Some(T_AFTER));
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(count_root_page_rows(auth_root.db().root(), &dup), 1);
                let auth_dup = auth_root
                    .db()
                    .root()
                    .get_page(&dup)
                    .expect("auth dup")
                    .expect("auth dup page");
                assert_eq!(auth_dup.title, "Dup Renamed");
                assert_eq!(auth_dup.tags, vec!["beta".to_string()]);
                assert_eq!(auth_dup.updated_date_ms, Some(T_AFTER));
            }

            // 3. Connected PreparedDoc::publish (via ImportedDoc::install) -> rename_doc must keep
            //    1 Y.Map row & consistent title/updated_date_ms.
            let imported = ImportedDoc::read(
                ImportFormat::Markdown,
                SourceFile {
                    name: "note.md".into(),
                    bytes: b"# Imported Note\n\nBody paragraph.\n".to_vec(),
                },
                T_NEXT,
            )
            .expect("parse markdown")
            .install(&mut state.store, T_NEXT)
            .expect("install markdown");
            assert_eq!(
                count_root_page_rows(state.store.directory.db().root(), &imported),
                1,
                "PreparedDoc::publish must produce 1 local Y.Map row ({local_client_id} vs {auth_client_id})"
            );
            assert!(
                state
                    .store
                    .rename_doc(&imported, "Imported Renamed", T_AFTER)
            );
            assert_eq!(
                count_root_page_rows(state.store.directory.db().root(), &imported),
                1,
                "PreparedDoc::publish + rename_doc must keep 1 Y.Map row ({local_client_id} vs {auth_client_id})"
            );
            let local_imp = state
                .store
                .directory
                .db()
                .root()
                .get_page(&imported)
                .expect("local imp")
                .expect("local imp page");
            assert_eq!(local_imp.title, "Imported Renamed");
            assert_eq!(local_imp.updated_date_ms, Some(T_AFTER));
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(count_root_page_rows(auth_root.db().root(), &imported), 1);
                let auth_imp = auth_root
                    .db()
                    .root()
                    .get_page(&imported)
                    .expect("auth imp")
                    .expect("auth imp page");
                assert_eq!(auth_imp.title, "Imported Renamed");
                assert_eq!(auth_imp.updated_date_ms, Some(T_AFTER));
            }

            // 4. Stale entry.meta.tags must not clobber authoritative tags on update_tag
            //    (Astra P1-2): auth & local root have ["beta", "gamma"], stale entry has ["beta"].
            assert_eq!(
                state.store.get_doc(&src).expect("src").meta.tags,
                vec!["beta".to_string()]
            );
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "delta", true
            ));
            let expected_added = vec!["beta".to_string(), "gamma".to_string(), "delta".to_string()];
            assert_eq!(
                state.store.get_doc(&src).expect("src").meta.tags,
                expected_added
            );
            assert_eq!(
                state
                    .store
                    .directory
                    .db()
                    .root()
                    .get_page(&src)
                    .expect("local src")
                    .expect("local src page")
                    .tags,
                expected_added
            );
            // Idempotent add of existing authoritative tag keeps all tags intact.
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "gamma", true
            ));
            // Remove "beta" leaves ["gamma", "delta"] on both authoritative and local roots.
            assert!(crate::views_extra::update_tag(
                &mut state, &src, "beta", false
            ));
            let expected_after_rm = vec!["gamma".to_string(), "delta".to_string()];
            assert_eq!(
                state.store.get_doc(&src).expect("src").meta.tags,
                expected_after_rm
            );
            assert_eq!(
                state
                    .store
                    .directory
                    .db()
                    .root()
                    .get_page(&src)
                    .expect("local src")
                    .expect("local src page")
                    .tags,
                expected_after_rm
            );
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(
                    auth_root
                        .db()
                        .root()
                        .get_page(&src)
                        .expect("auth src")
                        .expect("auth src page")
                        .tags,
                    expected_after_rm
                );
            }

            // 5. Connected drop_folder_row(FolderDrop::Tag) preserves authoritative tags even
            //    when entry.meta.tags is stale, and DeleteTag (edit_navigation) mirrors tag
            //    definition & page tag removal into local directory.db().root() (Guard P1-3).
            assert!(state.store.create_tag("delta"));
            let delta_id = state
                .store
                .views()
                .tags
                .iter()
                .find(|t| t.definition.name == "delta")
                .map(|t| t.definition.id.clone())
                .expect("delta tag def");
            state.store.docs.get_mut(&src).expect("src").meta.tags = vec!["delta".to_string()];
            assert!(state.store.drop_folder_row(
                affine_client::organize::DropSource::Doc(&src),
                affine_client::organize::FolderDrop::Tag(&delta_id),
            ));
            let expected_after_drop =
                vec!["gamma".to_string(), "delta".to_string(), delta_id.clone()];
            assert_eq!(
                state.store.get_doc(&src).expect("src").meta.tags,
                expected_after_drop
            );
            assert_eq!(
                state
                    .store
                    .directory
                    .db()
                    .root()
                    .get_page(&src)
                    .expect("local src after drop")
                    .expect("local src page")
                    .tags,
                expected_after_drop
            );
            assert!(state.store.delete_tag(&delta_id));
            assert!(
                !state
                    .store
                    .directory
                    .db()
                    .root()
                    .get_page(&src)
                    .expect("local src after delete_tag")
                    .expect("local src page")
                    .tags
                    .iter()
                    .any(|tag| tag == &delta_id),
                "local root must mirror DeleteTag page removal ({local_client_id} vs {auth_client_id})"
            );
            assert!(
                !state
                    .store
                    .directory
                    .db()
                    .root()
                    .navigation_tags()
                    .expect("local tag options")
                    .unwrap_or_default()
                    .iter()
                    .any(|opt| opt.id == delta_id),
                "local root must mirror DeleteTag definition removal ({local_client_id} vs {auth_client_id})"
            );
        }
    }

    #[test]
    fn rename_doc_rejects_readonly_sqlite() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let doc_id = store.visible_docs()[0].id.clone();
        let before = store.get_doc(&doc_id).unwrap().meta.title.clone();
        store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            "readonly-rename.affine",
            "preview",
            0,
        ));
        assert!(!store.rename_doc(&doc_id, "Blocked Title", 1_765_000_000_000));
        assert_eq!(store.get_doc(&doc_id).unwrap().meta.title, before);
    }

    #[test]
    fn readonly_sqlite_blocks_doc_and_folder_mutations_and_trashed_append() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let active_doc = store.create_doc("Active", DocMode::Page, None, 1_765_000_000_000);
        let trashed_doc = store.create_doc("Trashed", DocMode::Page, None, 1_765_000_000_001);
        assert!(store.trash_doc(&trashed_doc, 1_765_000_000_002));
        // Appending a paragraph or renaming a trashed doc must be rejected even when writable.
        assert!(
            store
                .append_paragraph(&trashed_doc, "should not append", 1_765_000_000_003)
                .is_none()
        );
        assert!(!store.rename_doc(&trashed_doc, "Blocked Rename", 1_765_000_000_004));

        let folder_id = store.create_folder("Work", None);
        store.move_doc_to_folder(&active_doc, Some(&folder_id));
        let docs_before = store.docs.len();
        let folders_before = store.folder_rows.clone();

        store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            "readonly-mutations.affine",
            "preview",
            0,
        ));

        assert!(
            store
                .create_doc("Blocked", DocMode::Page, None, 1_765_000_000_010)
                .is_empty()
        );
        assert!(
            store
                .append_paragraph(&active_doc, "blocked", 1_765_000_000_011)
                .is_none()
        );
        assert!(!store.trash_doc(&active_doc, 1_765_000_000_012));
        assert!(!store.restore_doc(&trashed_doc, 1_765_000_000_013));
        assert!(!store.permanently_delete_doc(&trashed_doc));
        assert!(
            store
                .mutate_doc_tags(&active_doc, 1_765_000_000_014, &[], |tags| {
                    tags.push("blocked".into());
                })
                .is_none()
        );
        assert!(!store.apply_copied_template_properties(
            &active_doc,
            &active_doc,
            1_765_000_000_015
        ));
        store.move_doc_to_folder(&active_doc, None);
        assert!(!store.remove_doc_from_folder(&active_doc, &folder_id));
        assert!(store.delete_folder_subtree(&folder_id).is_empty());

        assert_eq!(store.docs.len(), docs_before);
        assert!(!store.get_doc(&active_doc).unwrap().meta.trashed);
        assert!(store.get_doc(&trashed_doc).unwrap().meta.trashed);
        assert_eq!(store.folder_rows, folders_before);
    }

    #[test]
    fn new_doc_has_empty_summary_and_journal_has_no_ghost_tag_with_journal_create_date() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        // 2026-12-09 14:30:45.123 UTC
        let now_ms = 1_796_826_645_123_i64;
        let plain_id = store.create_doc("Blank", DocMode::Page, None, now_ms);
        let plain = store.get_doc(&plain_id).expect("plain doc");
        assert!(
            plain.meta.summary.is_empty(),
            "new empty doc must have empty summary, got {:?}",
            plain.meta.summary
        );

        // Fixed-timestamp timezone + DST oracle tests (no self-referential expectation):
        // 1. UTC: 2026-12-09 14:30:45.123 UTC -> 2026-12-01 14:30:45.123 UTC
        assert_eq!(
            journal_create_date_ms_with_offset("2026-12-01", 1_796_826_645_123, &|_| 0),
            Some(1_796_135_445_123)
        );
        // 2. Asia/Tokyo (+540m): 2026-01-12 00:30:00 JST (2026-01-11 15:30:00 UTC) -> same instant
        assert_eq!(
            journal_create_date_ms_with_offset("2026-01-12", 1_768_145_400_000, &|_| 540),
            Some(1_768_145_400_000)
        );
        // 3. America/Los_Angeles (-480m): 2026-01-12 23:30:00 PST (2026-01-13 07:30:00 UTC) -> same instant
        assert_eq!(
            journal_create_date_ms_with_offset("2026-01-12", 1_768_289_400_000, &|_| -480),
            Some(1_768_289_400_000)
        );
        // 4. America/New_York across DST: 2026-01-15 12:00:00 EST (17:00 UTC) -> 2026-07-15 12:00:00 EDT (16:00 UTC)
        let ny_dst_offset = |utc_ms: i64| -> i32 {
            // 2026-03-08 07:00 UTC .. 2026-11-01 06:00 UTC is EDT (-240m), else EST (-300m).
            if (1_772_953_200_000..1_793_512_800_000).contains(&utc_ms) {
                -240
            } else {
                -300
            }
        };
        assert_eq!(
            journal_create_date_ms_with_offset("2026-07-15", 1_768_496_400_000, &ny_dst_offset),
            Some(1_784_131_200_000)
        );

        let journal_id = store.open_or_create_journal("2026-12-01", now_ms);
        let journal = store.get_doc(&journal_id).expect("journal doc");
        assert!(
            journal.meta.summary.is_empty(),
            "new empty journal must have empty summary"
        );
        assert!(
            journal.meta.tags.is_empty(),
            "new journal must not inject ghost 'journal' tag, got {:?}",
            journal.meta.tags
        );
        assert_eq!(journal.meta.updated_at_ms, now_ms);
        let root_page = store
            .directory
            .db()
            .root()
            .get_page(&journal_id)
            .expect("get_page")
            .expect("journal root page");
        // Default store calendar is UTC: 2026-12-01 14:30:45.123 UTC.
        assert_eq!(root_page.create_date_ms, 1_796_135_445_123);
        assert_eq!(root_page.updated_date_ms, Some(now_ms));
        assert!(root_page.tags.is_empty());

        // End-to-end injected calendar tests through `open_or_create_journal` (including
        // `date == today` in UTC+9 00:30, UTC-8 23:30, and America/New_York DST):
        store.set_calendar(
            "2026-01-12",
            affine_client::domain::LocalCalendar::new(|_| 540),
        );
        let jst_id = store.open_or_create_journal("2026-01-12", 1_768_145_400_000);
        let jst_page = store
            .directory
            .db()
            .root()
            .get_page(&jst_id)
            .expect("jst get_page")
            .expect("jst root page");
        assert_eq!(jst_page.create_date_ms, 1_768_145_400_000);
        assert_eq!(jst_page.updated_date_ms, Some(1_768_145_400_000));

        store.set_calendar(
            "2026-01-15",
            affine_client::domain::LocalCalendar::new(ny_dst_offset),
        );
        let ny_id = store.open_or_create_journal("2026-07-15", 1_768_496_400_000);
        let ny_page = store
            .directory
            .db()
            .root()
            .get_page(&ny_id)
            .expect("ny get_page")
            .expect("ny root page");
        assert_eq!(ny_page.create_date_ms, 1_784_131_200_000);
        assert_eq!(ny_page.updated_date_ms, Some(1_768_496_400_000));

        // Connected session journal creation must use ONLY the session's single authoritative
        // `client_id` in the workspace root (zero extra random client_id) and keep `updatedDate == now_ms`.
        let space_id = store.active_workspace().id.clone();
        let mut ws_db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, 83);
        ws_db.initialize_meta().expect("init meta");
        ws_db.drain_pending_updates();
        let ws_session = WorkspaceSession::from_workspace_db(
            ws_db,
            83,
            HostKind::Native,
            "https://app.affine.pro",
            "https://app.affine.pro",
            now_ms,
        )
        .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = crate::doc_store::PendingUpdates::default();
        store.bind_writer(crate::doc_store::SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            now_ms,
        ));
        store.set_calendar(
            "2026-12-09",
            affine_client::domain::LocalCalendar::default(),
        );
        let conn_journal = store.open_or_create_journal("2026-12-02", now_ms);
        let guard = shared.lock().unwrap();
        let auth_dir = guard.directory().lock_directory();
        let auth_page = auth_dir
            .db()
            .root()
            .get_page(&conn_journal)
            .expect("auth get_page")
            .expect("auth journal page");
        assert_eq!(auth_page.create_date_ms, 1_796_221_845_123);
        assert_eq!(auth_page.updated_date_ms, Some(now_ms));
        let sv_bytes = auth_dir
            .db()
            .root()
            .encode_state_vector_v1()
            .expect("root sv");
        let sv = StateVector::decode_v1(&sv_bytes).expect("decode root sv");
        assert_eq!(
            sv.len(),
            1,
            "connected journal creation must write root createDate with session's single client_id"
        );
        assert!(sv.contains_key(&83));
    }

    #[test]
    fn delete_doc_soft_deletes_db_folder_links_and_queues_sync() {
        const T_INIT: i64 = 1_796_212_800_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let space_id = store.active_workspace().id.clone();

        let mut ws_db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, 61);
        ws_db.initialize_meta().expect("init meta");
        ws_db.drain_pending_updates();
        let ws_session = WorkspaceSession::from_workspace_db(
            ws_db,
            61,
            HostKind::Native,
            "https://app.affine.pro",
            "https://app.affine.pro",
            T_INIT,
        )
        .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = crate::doc_store::PendingUpdates::default();
        store.bind_writer(crate::doc_store::SessionWriter::new(
            space_id.clone(),
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));

        let doc_id = store.create_doc("Linked Page", DocMode::Page, None, T_INIT + 1_000);
        let sibling_id = store.create_doc("Sibling Page", DocMode::Page, None, T_INIT + 1_100);
        let folder_id = store.create_folder("Folder A", None);
        store.move_doc_to_folder(&doc_id, Some(&folder_id));
        store.move_doc_to_folder(&sibling_id, Some(&folder_id));
        let link_id = store
            .folder_rows
            .iter()
            .find(|r| r.folder_type == "doc" && r.data == doc_id)
            .map(|r| r.id.clone())
            .expect("doc folder link");
        let sibling_row_before = store
            .folder_rows
            .iter()
            .find(|r| r.folder_type == "doc" && r.data == sibling_id)
            .cloned()
            .expect("sibling link");
        // Add a second link in authoritative db$folders not present in in-memory `folder_rows`
        // to prove `delete_doc` scans live `db$folders` under lock ([P2-2]).
        let extra_link_id = "link-extra-unprojected";
        {
            let mut guard = shared.lock().unwrap();
            guard
                .upsert_folder_row(
                    &affine_store::workspace_db::FolderRow {
                        id: extra_link_id.into(),
                        index: "a9".into(),
                        parent_id: Some(folder_id.clone()),
                        data: doc_id.clone(),
                        folder_type: "doc".into(),
                    },
                    T_INIT + 1_200,
                )
                .expect("extra folder link");
            guard.drain_persist_updates();
        }

        assert!(store.trash_doc(&doc_id, T_INIT + 2_000));
        assert!(store.permanently_delete_doc(&doc_id));
        assert!(
            !store
                .folder_rows
                .iter()
                .any(|r| r.folder_type == "doc" && r.data == doc_id),
            "in-memory folder_rows must drop deleted doc link"
        );

        let folders_doc_id = WorkspaceDbTableName::Folders.local_doc_id();
        let mut guard = shared.lock().unwrap();
        assert!(
            guard.has_pending_push(&folders_doc_id),
            "deleting a doc must queue db$folders remote sync"
        );
        let persisted = guard.drain_persist_updates();
        assert!(
            persisted.iter().any(|u| u.doc_id == folders_doc_id),
            "deleting a doc must persist db$folders tombstone"
        );
        let auth_folders_bytes = guard
            .directory()
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::Folders)
            .expect("auth folders table")
            .encode_update_v1()
            .expect("encode auth folders");
        // Simulate cold reopen of db$folders from persisted bytes: zero deleted links resurrect,
        // and sibling row's parent_id/index remain intact.
        let mut reopened_db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, 62);
        reopened_db
            .load_db_table(WorkspaceDbTableName::Folders, &auth_folders_bytes)
            .expect("reopen folders table");
        let reopened_rows =
            crate::doc_store::load::read_folder_rows(&reopened_db).expect("read reopened folders");
        assert!(
            !reopened_rows
                .iter()
                .any(|r| r.id == link_id || r.id == extra_link_id),
            "cold reopen must not resurrect either deleted doc link"
        );
        let reopened_sibling = reopened_rows
            .iter()
            .find(|r| r.id == sibling_row_before.id)
            .expect("sibling link preserved");
        assert_eq!(reopened_sibling.parent_id, sibling_row_before.parent_id);
        assert_eq!(reopened_sibling.index, sibling_row_before.index);

        let local_rows = crate::doc_store::load::read_folder_rows(store.directory.db())
            .expect("read local folders");
        assert!(
            !local_rows
                .iter()
                .any(|r| r.id == link_id || r.id == extra_link_id),
            "local mirror db$folders must not resurrect deleted doc links"
        );
    }
}
