//! Document creation, rename, trash, outline, and link index methods for
//! [`DesktopDocStore`].
//!
//! When the active workspace has a connected session, each command writes to that session
//! first and the store projects the session result.

use std::rc::Rc;

use affine_client::{ClientError, EditorDocMode, LinkGraph};
use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId, DocMode},
    workspace_db::{PendingDocUpdate, derive_page_id_for_op},
};
use blocksuite_playground_doc::{
    refs::{DocRefEdge, OutboundRefKind, extract_outbound_doc_refs},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    try_random_client_id,
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::template::clone_template_body;
pub(super) use super::template::{read_root_workspace_name, write_root_workspace_name};
use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, LiveDocEntry, OutlineHeading,
    WorkspaceKind, build_basic_doc_session, populate_note_and_surface_ids,
};

const NEW_DOC_SUMMARY: &str = "New document ready for collaborative Page and Edgeless editing.";

pub(super) fn sync_entry_links(entry: &mut LiveDocEntry) -> (bool, Vec<DocRefEdge>) {
    let edges = extract_outbound_doc_refs(&entry.snapshot);
    let mut next_refs = Vec::with_capacity(edges.len());
    for edge in &edges {
        if !next_refs
            .iter()
            .any(|existing| existing == &edge.target_doc_id)
        {
            next_refs.push(edge.target_doc_id.clone());
        }
    }
    let changed = entry.meta.outgoing_refs != next_refs;
    entry.meta.outgoing_refs = next_refs;
    (changed, edges)
}

fn doc_edges(entry: &LiveDocEntry) -> Vec<DocRefEdge> {
    let extracted = extract_outbound_doc_refs(&entry.snapshot);
    if !extracted.is_empty() {
        return extracted;
    }
    entry
        .meta
        .outgoing_refs
        .iter()
        .map(|target| DocRefEdge {
            source_doc_id: entry.meta.id.clone(),
            target_doc_id: target.clone(),
            source_block_id: entry.note_id.clone(),
            kind: OutboundRefKind::InlineMention,
        })
        .collect()
}

/// Give a store replica a fresh client ID when merged history reuses its current one.
pub(crate) fn adopt_client_if_required(page: &mut PageDocSession) {
    if page.inner().client_required()
        && let Ok(cid) = try_random_client_id()
    {
        page.inner_mut().set_client(cid);
    }
}

/// Merge `update` into a store replica. Returns `false` when the update does not apply.
pub(crate) fn merge_into_replica(page: &mut PageDocSession, update: &[u8]) -> bool {
    if page.apply_remote_update_v1(update).is_err() {
        return false;
    }
    adopt_client_if_required(page);
    true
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

    fn create_doc_with_intent(
        &mut self,
        title: String,
        mode: DocMode,
        journal_date: Option<String>,
        now_ms: i64,
        intent_id: Option<&str>,
    ) -> String {
        let intent_doc_id =
            intent_id.map(|intent| derive_page_id_for_op(&self.active_workspace().id, intent));
        if let Some(id) = &intent_doc_id
            && self.docs.contains_key(id)
        {
            return id.clone();
        }
        let template_id = if intent_id.is_none() {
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
                if !merge_into_replica(&mut session, &bytes) {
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
        let Ok(snapshot) = session.read_page_snapshot() else {
            return String::new();
        };
        if self
            .directory
            .create_doc(CreateDocRequest {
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
        let mut entry = LiveDocEntry {
            meta: DesktopDocMeta {
                id: id.clone(),
                title,
                summary: cloned_summary.unwrap_or_else(|| NEW_DOC_SUMMARY.into()),
                default_mode: mode,
                page_width: None,
                tags,
                is_favorite: false,
                trashed: false,
                journal_date,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            },
            session,
            note_id,
            surface_id,
            snapshot,
            revision,
            hydration: DocHydrationState::Hydrated,
        };
        let snap = entry.snapshot.clone();
        populate_note_and_surface_ids(&mut entry, &snap);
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
        let before = entry.session.encode_state_vector_v1().ok()?;
        entry
            .session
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
        entry.snapshot = entry.session.read_page_snapshot().ok()?;
        entry.revision = entry.session.revision();
        entry.meta.updated_at_ms = now_ms;
        entry.meta.summary = text.to_string();
        let delta = entry.session.encode_diff_v1(&before).ok()?;
        self.index_doc_links(doc_id);
        self.enqueue_doc_update(doc_id, delta);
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
        let Ok(id) = DocId::new(doc_id) else {
            return false;
        };
        let renamed_page = match self.with_session(now_ms, |s| {
            s.rename_document(doc_id, new_title, now_ms)?;
            Ok(s.doc_update_v1(doc_id))
        }) {
            Some(Ok(page)) => page,
            Some(Err(_)) => return false,
            None => None,
        };
        if self.directory.db().root().is_meta_initialized()
            && self.directory.rename_doc(&id, new_title).is_err()
        {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        entry.meta.title = new_title.to_string();
        entry.meta.updated_at_ms = now_ms;
        let mut delta = None;
        if let Some(bytes) = renamed_page {
            merge_into_replica(&mut entry.session, &bytes);
        } else if let Some(root_id) = entry.snapshot.root.as_ref().map(|r| r.id.clone())
            && let Ok(before) = entry.session.encode_state_vector_v1()
            && entry
                .session
                .set_block_title_text(&root_id, new_title, now_ms as u64)
                .is_ok()
        {
            delta = entry.session.encode_diff_v1(&before).ok();
        }
        if let Ok(snap) = entry.session.read_page_snapshot() {
            populate_note_and_surface_ids(entry, &snap);
            entry.snapshot = snap;
            entry.revision = entry.session.revision();
        }
        self.index_doc_links(doc_id);
        if let Some(delta) = delta {
            self.enqueue_doc_update(doc_id, delta);
        }
        self.touch_meta();
        true
    }

    /// Add a `LinkedPage` reference to `child` in a new paragraph at the end of the note of
    /// `parent`, like `0.27.5` `DocsService.addLinkedDoc`. Returns whether `parent` changed.
    pub(crate) fn link_child_doc(&mut self, parent: &str, child: &str, now_ms: i64) -> bool {
        if parent == child
            || self.is_readonly_sqlite()
            || !self.get_doc(child).is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(parent).unwrap_or(false)
        {
            return false;
        }
        let Some(entry) = self.get_doc(parent).filter(|entry| !entry.meta.trashed) else {
            return false;
        };
        let note = entry.note_id.clone();
        let (Ok(client_id), Ok(state)) = (try_random_client_id(), entry.session.encode_update_v1())
        else {
            return false;
        };
        if note.is_empty() || entry.meta.outgoing_refs.iter().any(|id| id == child) {
            return false;
        }
        let Ok(mut page) = PageDocSession::new(parent, client_id) else {
            return false;
        };
        if page.apply_remote_update_v1(&state).is_err() {
            return false;
        }
        let now = now_ms.max(0) as u64;
        let block = format!("p-{client_id:x}");
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String(child.to_owned())),
            ]
            .into_iter()
            .collect(),
        ));
        let commit = page.structural_edit(now, |page| {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            };
            page.add_block(&block, spec, Some(&note), None, now)?;
            let insert = TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([("reference".into(), reference)])),
            };
            page.apply_text_delta(&block, "prop:text", &[insert], now)?;
            Ok(())
        });
        match commit {
            Ok(Some(commit)) => self.apply_remote_doc_update(parent, &commit.update),
            _ => false,
        }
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

    /// Extract H1-H6 outline headings from a live document snapshot.
    pub fn outline_headings(&self, doc_id: &str) -> Vec<OutlineHeading> {
        let Some(root) = self.docs.get(doc_id).and_then(|e| e.snapshot.root.as_ref()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for node in root.walk() {
            if let Some((block_id, level, text)) = heading_from_node(node) {
                out.push(OutlineHeading {
                    block_id: block_id.to_owned(),
                    level,
                    text: text.to_owned(),
                });
            }
        }
        out
    }

    /// Refresh a cached heading projection when `(workspace, doc_id, revision)` changes,
    /// keeping the shared slice intact when an edit left all headings identical.
    pub(crate) fn sync_outline_headings(
        &self,
        doc_id: &str,
        cached_workspace: &mut String,
        cached_doc: &mut String,
        cached_rev: &mut Option<u64>,
        headings: &mut Rc<[OutlineHeading]>,
    ) -> bool {
        let workspace = &self.active_workspace().id;
        let Some(entry) = self.docs.get(doc_id) else {
            let changed = !headings.is_empty();
            cached_workspace.clear();
            cached_doc.clear();
            *cached_rev = None;
            if changed {
                *headings = Rc::from([]);
            }
            return changed;
        };
        if cached_workspace == workspace
            && cached_doc == doc_id
            && *cached_rev == Some(entry.revision)
        {
            return false;
        }
        if cached_workspace != workspace {
            *cached_workspace = workspace.clone();
        }
        if cached_doc != doc_id {
            *cached_doc = doc_id.to_owned();
        }
        *cached_rev = Some(entry.revision);

        let Some(root) = &entry.snapshot.root else {
            if headings.is_empty() {
                return false;
            }
            *headings = Rc::from([]);
            return true;
        };

        let mut matched = 0usize;
        let mut rebuilt: Option<Vec<OutlineHeading>> = None;
        for node in root.walk() {
            let Some((block_id, level, text)) = heading_from_node(node) else {
                continue;
            };
            if let Some(out) = &mut rebuilt {
                out.push(OutlineHeading {
                    block_id: block_id.to_owned(),
                    level,
                    text: text.to_owned(),
                });
                continue;
            }
            if let Some(existing) = headings.get(matched)
                && existing.block_id == block_id
                && existing.level == level
                && existing.text == text
            {
                matched += 1;
                continue;
            }
            let mut out = headings[..matched].to_vec();
            out.push(OutlineHeading {
                block_id: block_id.to_owned(),
                level,
                text: text.to_owned(),
            });
            rebuilt = Some(out);
        }

        if let Some(out) = rebuilt {
            *headings = out.into();
            return true;
        }
        if matched != headings.len() {
            *headings = Rc::from(&headings[..matched]);
            return true;
        }
        false
    }

    /// Return backlinks pointing to `doc_id`.
    pub fn backlinks_for(&self, doc_id: &str) -> Vec<&DesktopDocMeta> {
        self.docs
            .values()
            .filter(|e| !e.meta.trashed && e.meta.outgoing_refs.iter().any(|r| r == doc_id))
            .map(|e| &e.meta)
            .collect()
    }

    pub(super) fn update_link_graph(
        &mut self,
        doc_id: &str,
        edges: Vec<DocRefEdge>,
        trashed: bool,
        rev: u64,
        count_update: bool,
    ) {
        if trashed {
            self.link_graph.mark_trashed(doc_id);
        } else {
            self.link_graph.replace_edges(doc_id, edges, rev);
        }
        if count_update {
            self.derived.count_link_update();
        }
    }

    /// Replace the outbound link edges of one document.
    pub(crate) fn index_doc_links(&mut self, doc_id: &str) {
        match self.docs.get(doc_id) {
            Some(entry) if entry.meta.trashed => self.link_graph.mark_trashed(doc_id),
            Some(entry) => self
                .link_graph
                .replace_edges(doc_id, doc_edges(entry), entry.revision),
            None => self.link_graph.remove_doc(doc_id),
        }
        self.derived.count_link_update();
    }

    /// Index every document link and resolve the folder forest after a bulk load.
    pub(crate) fn reindex_all(&mut self) {
        self.load_navigation();
        self.sync_active_workspace_name_from_root();
        self.link_graph = LinkGraph::default();
        for entry in self.docs.values() {
            if entry.meta.trashed {
                continue;
            }
            self.link_graph
                .replace_edges(&entry.meta.id, doc_edges(entry), entry.revision);
            self.derived.count_link_update();
        }
        self.folders_changed();
    }

    pub(crate) fn sync_active_workspace_name_from_root(&mut self) {
        if let Some(name) = read_root_workspace_name(self.directory.db().root()) {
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
        let now = self.writer_now();
        let session_diff = self.with_session(now, |session| {
            let diff = {
                let mut dir = session.directory().lock_directory();
                let diff = write_root_workspace_name(dir.db().root(), trimmed);
                if let Some(bytes) = &diff {
                    dir.db_mut()
                        .apply_remote_root_update(bytes)
                        .map_err(|err| ClientError::Store(err.to_string()))?;
                }
                diff
            };
            if let Some(bytes) = &diff {
                let root_doc_id = session.space_id().to_owned();
                session.queue_doc_update(&root_doc_id, bytes.clone(), now)?;
                session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                    doc_id: root_doc_id,
                    update: bytes.clone(),
                }]);
            }
            Ok(diff)
        });
        match session_diff {
            Some(Ok(Some(bytes))) => {
                let _ = self.directory.db_mut().apply_remote_root_update(&bytes);
            }
            Some(Ok(None)) => {}
            Some(Err(_)) => return false,
            None => {
                if let Some(bytes) = write_root_workspace_name(self.directory.db().root(), trimmed)
                    && self
                        .directory
                        .db_mut()
                        .apply_remote_root_update(&bytes)
                        .is_err()
                {
                    return false;
                }
            }
        }
        self.workspaces[self.active_workspace_idx].name = trimmed.to_owned();
        self.touch_meta();
        true
    }

    pub(crate) fn register_seeded(
        &mut self,
        meta: DesktopDocMeta,
        session: PageDocSession,
        note_id: String,
        surface_id: String,
    ) {
        let Ok(doc_id) = DocId::new(meta.id.clone()) else {
            return;
        };
        let Ok(snapshot) = session.read_page_snapshot() else {
            return;
        };
        let _ = self.directory.create_doc(CreateDocRequest {
            id: CreateDocId::explicit(doc_id.clone()),
            title: meta.title.clone(),
            mode: meta.default_mode,
            now_ms: meta.updated_at_ms,
        });
        if meta.trashed {
            let _ = self.directory.trash_doc(&doc_id, meta.updated_at_ms);
        }
        let revision = session.revision();
        let doc_id_str = meta.id.clone();
        let mut entry = LiveDocEntry {
            meta,
            session,
            note_id,
            surface_id,
            snapshot,
            revision,
            hydration: DocHydrationState::Hydrated,
        };
        if entry.meta.outgoing_refs.is_empty() {
            let _ = sync_entry_links(&mut entry);
        }
        self.docs.insert(doc_id_str.clone(), entry);
        self.index_doc_links(&doc_id_str);
        self.touch_meta();
    }
}

fn heading_from_node(
    node: &blocksuite_playground_doc::read::BlockNode,
) -> Option<(&str, u8, &str)> {
    let blocksuite_playground_doc::read::BlockContent::Paragraph { kind, text, .. } = &node.content
    else {
        return None;
    };
    let level = match kind {
        ParagraphType::H1 => 1,
        ParagraphType::H2 => 2,
        ParagraphType::H3 => 3,
        ParagraphType::H4 => 4,
        ParagraphType::H5 => 5,
        ParagraphType::H6 => 6,
        _ => return None,
    };
    Some((node.id.as_str(), level, text.plain.as_str()))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::{
        client_id_from_seed,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{TextDeltaOp, TextInsert};

    use super::*;

    #[test]
    fn sync_outline_headings_hits_on_unchanged_rev_and_preserves_slice_on_body_edits() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let doc_id = store.create_doc("Outline Doc", DocMode::Page, None, 1_000);
        let note_id = store.get_doc(&doc_id).expect("doc").note_id.clone();

        let mut peer = PageDocSession::new(&doc_id, client_id_from_seed(55)).expect("peer");
        let init = store
            .get_doc(&doc_id)
            .expect("doc")
            .session
            .encode_update_v1()
            .expect("encode");
        peer.apply_remote_update_v1(&init).expect("apply");
        let mut sv = peer.encode_state_vector_v1().expect("sv");

        peer.add_block(
            "h-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "First Section".into(),
            },
            Some(&note_id),
            None,
            1_010,
        )
        .expect("h1");
        peer.add_block(
            "body-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Initial paragraph".into(),
            },
            Some(&note_id),
            None,
            1_020,
        )
        .expect("body");
        let diff = peer.encode_diff_v1(&sv).expect("diff");
        sv = peer.encode_state_vector_v1().expect("sv");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));

        let mut cached_ws = String::new();
        let mut cached_doc = String::new();
        let mut cached_rev = None;
        let mut headings: Rc<[OutlineHeading]> = Rc::from([]);

        // Cold fill.
        assert!(store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0].text, "First Section");
        let ptr_cold = Rc::clone(&headings);

        // Same revision (scroll/hover): cache hit, zero recompute.
        assert!(!store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(Rc::ptr_eq(&headings, &ptr_cold));

        // Pure body edit (revision bumps, headings unchanged): projection stays identical with zero reallocation.
        peer.apply_text_delta(
            "body-1",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 17,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" edited".into()),
                    format: None,
                },
            ],
            1_030,
        )
        .expect("edit body");
        let diff = peer.encode_diff_v1(&sv).expect("diff body");
        sv = peer.encode_state_vector_v1().expect("sv body");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));
        assert!(!store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(Rc::ptr_eq(&headings, &ptr_cold));

        // Heading edit: immediately invalidates and updates projection.
        peer.add_block(
            "h-2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Second Section".into(),
            },
            Some(&note_id),
            None,
            1_040,
        )
        .expect("h2");
        let diff = peer.encode_diff_v1(&sv).expect("diff h2");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));
        assert!(store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(!Rc::ptr_eq(&headings, &ptr_cold));
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[1].block_id, "h-2");
        assert_eq!(headings[1].level, 2);
        assert_eq!(headings[1].text, "Second Section");
    }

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
            let root = entry.snapshot.root.as_ref().expect("root snapshot");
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
            let root = entry.snapshot.root.as_ref().expect("root snapshot");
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
                        let before = tpl_entry.session.encode_state_vector_v1().expect("tpl sv");
                        let root_id = tpl_entry
                            .snapshot
                            .root
                            .as_ref()
                            .expect("tpl root")
                            .id
                            .clone();
                        let note_id = tpl_entry
                            .snapshot
                            .root
                            .as_ref()
                            .unwrap()
                            .children
                            .iter()
                            .find(|c| c.is_page_visible_note())
                            .expect("tpl note")
                            .id
                            .clone();
                        tpl_entry
                            .session
                            .add_block(
                                "tpl-surface-1",
                                blocksuite_playground_doc::schema::BlockSpec::Surface,
                                Some(&root_id),
                                Some(0),
                                (NOW + 13) as u64,
                            )
                            .expect("tpl surface");
                        tpl_entry
                            .session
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
                        tpl_entry
                            .session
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
                        tpl_entry.snapshot =
                            tpl_entry.session.read_page_snapshot().expect("tpl snap");
                        tpl_entry.revision = tpl_entry.session.revision();
                        tpl_entry
                            .session
                            .encode_diff_v1(&before)
                            .expect("tpl delta")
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
}
