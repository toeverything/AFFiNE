//! Document creation, rename, trash, and workspace mutation methods for
//! [`DesktopDocStore`].
//!
//! When the active workspace has a connected session, each command writes to that session
//! first and the store projects the session result.

mod links_outline;

use affine_client::{ClientError, EditorDocMode};
use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId, DocMode},
    workspace_db::derive_page_id_for_op,
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
    session::{PageDocSession, RemoteApplyResult},
    try_random_client_id,
};

use super::template::clone_template_body;
pub(super) use super::template::{read_root_workspace_name, write_root_workspace_name};
use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, LiveDocEntry, OutlineHeading,
    WorkspaceKind, build_basic_doc_session, populate_note_and_surface_ids,
};
pub(super) use links_outline::sync_entry_links;

const NEW_DOC_SUMMARY: &str = "New document ready for collaborative Page and Edgeless editing.";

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
        let now_ms = self.doc_time_ms(now_ms);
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
            }
            let bytes = session
                .doc_update_v1(&id)
                .ok_or_else(|| ClientError::DocNotFound(id.clone()))?;
            Ok((id, Some(bytes)))
        });
        let (id, mut session, note_id, surface_id) = match created {
            Some(Ok((id, None))) => return id,
            Some(Ok((id, Some(bytes)))) => {
                let Ok(mut session) = PageDocSession::new(&id, client_id) else {
                    return String::new();
                };
                if !merge_into_replica(&mut session, &bytes).is_accepted() {
                    return String::new();
                }
                self.mark_writer_started(&id);
                (id, session, String::new(), String::new())
            }
            Some(Err(_)) => return String::new(),
            None => {
                let id = intent_doc_id.unwrap_or_else(|| {
                    self.next_seq += 1;
                    format!("doc-{}", self.next_seq)
                });
                let Some((session, note_id, surface_id)) =
                    build_basic_doc_session(&id, &title, now_ms as u64, client_id)
                else {
                    return String::new();
                };
                (id, session, note_id, surface_id)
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
        let revision = session.revision();
        let tags = if journal_date.is_some() {
            vec!["journal".into()]
        } else {
            Vec::new()
        };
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
                summary: cloned_summary.unwrap_or_else(|| NEW_DOC_SUMMARY.into()),
                default_mode: mode,
                page_width: None,
                tags,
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
        self.next_seq += 1;
        let block_id = format!("p-{}", self.next_seq);
        let entry = self.docs.get_mut(doc_id)?;
        let note_id = entry.note_id.clone();
        if note_id.is_empty() {
            return None;
        }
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
        entry.meta.updated_at_ms = now_ms;
        entry.meta.summary = text.to_string();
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
        if self.ensure_doc_hydrated(doc_id).is_err() || !self.docs.contains_key(doc_id) {
            return false;
        }
        let now_ms = self.doc_time_ms(now_ms);
        let (renamed_page, date) = match self.with_session(now_ms, |s| {
            s.rename_document(doc_id, new_title, now_ms)?;
            let date = s
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(doc_id)?
                .and_then(|meta| meta.updated_date_ms);
            Ok((s.doc_update_v1(doc_id), date))
        }) {
            Some(Ok(result)) => result,
            Some(Err(_)) => return false,
            None => {
                let changed = self
                    .docs
                    .get(doc_id)
                    .is_some_and(|doc| doc.meta.title != new_title);
                (None, changed.then_some(now_ms))
            }
        };
        if self.directory.db().root().is_meta_initialized()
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
        if let Ok(Some(page)) = self.directory.db().root().get_page(doc_id) {
            entry.meta.updated_date_ms = page.updated_date_ms;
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
        if self.docs.get(doc_id).map(|e| e.meta.trashed) != Some(!trashed) {
            return false;
        }
        let Ok(id) = DocId::new(doc_id) else {
            return false;
        };
        let written = self.with_session(now_ms, |s| {
            if trashed {
                s.trash_document(doc_id, now_ms)
            } else {
                s.restore_document(doc_id, now_ms)
            }
        });
        if let Some(Err(_)) = written {
            return false;
        }
        if self.directory.db().root().is_meta_initialized() {
            let local = if trashed {
                self.directory.trash_doc(&id, now_ms)
            } else {
                self.directory.restore_doc(&id)
            };
            if local.is_err() {
                return false;
            }
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        entry.meta.trashed = trashed;
        entry.meta.updated_at_ms = now_ms;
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
        let Ok(id) = DocId::new(doc_id) else {
            return false;
        };
        let now = self.writer_now();
        if let Some(Err(_)) = self.with_session(now, |s| s.delete_document_permanently(doc_id, now))
        {
            return false;
        }
        if self.directory.db().root().is_meta_initialized()
            && self.directory.delete_doc(&id).is_err()
        {
            return false;
        }
        self.forget_writer_started(doc_id);
        self.docs.remove(doc_id);
        self.link_graph.remove_doc(doc_id);
        self.folder_rows
            .retain(|r| !(r.folder_type == "doc" && r.data == doc_id));
        self.folders_changed();
        true
    }

    pub(crate) fn sync_active_workspace_name_from_root(&mut self) {
        let profile = super::read_root_workspace_profile(self.directory.db().root());
        self.project_workspace_avatar(profile.as_ref().and_then(|profile| profile.avatar.clone()));
        if let Some(name) = profile.and_then(|profile| profile.name) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.workspaces[self.active_workspace_idx].name = trimmed.to_owned();
                return;
            }
        }
        if self.workspaces[self.active_workspace_idx].kind == WorkspaceKind::Cloud {
            self.workspaces[self.active_workspace_idx].name = "Untitled".to_owned();
        }
    }

    fn project_workspace_avatar(&mut self, key: Option<String>) {
        if self.derived.active_workspace_avatar_key != key {
            self.derived.active_workspace_avatar_key = key;
            self.derived.workspace_avatar_generation =
                self.derived.workspace_avatar_generation.wrapping_add(1);
        }
    }

    pub(crate) fn set_workspace_avatar_key(&mut self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.is_readonly_sqlite(), "The workspace is read-only.");
        self.write_workspace_root_field("avatar", key)?;
        self.project_workspace_avatar((!key.is_empty()).then(|| key.to_owned()));
        Ok(())
    }

    fn write_workspace_root_field(&mut self, field: &str, value: &str) -> anyhow::Result<()> {
        use super::template::write_root_workspace_field;

        let now = self.writer_now();
        let diff = self.with_session(now, |session| {
            session.edit_workspace_root(now, |root| {
                write_root_workspace_field(root, field, value)
                    .map_err(|err| ClientError::Store(err.to_string()))
            })
        });
        let diff = match diff {
            Some(result) => result?,
            None => write_root_workspace_field(self.directory.db().root(), field, value)?,
        };
        if let Some(bytes) = diff {
            self.directory.db_mut().apply_remote_root_update(&bytes)?;
        }
        Ok(())
    }

    /// Rename the active workspace and write `meta.name` into `WorkspaceRootDoc`.
    pub fn rename_workspace(&mut self, new_name: &str) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        let root_name = read_root_workspace_name(self.directory.db().root());
        if self.workspaces[self.active_workspace_idx].name == trimmed
            && root_name.as_deref() == Some(trimmed)
        {
            return false;
        }
        if self.write_workspace_root_field("name", trimmed).is_err() {
            return false;
        }
        self.workspaces[self.active_workspace_idx].name = trimmed.to_owned();
        self.touch_meta();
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
}
