//! Open page sessions of [`WorkspaceSession`]: safe installation of loaded content, the instance
//! and write marks that outlive one page session, and the eviction of clean idle pages.

use std::collections::{BTreeMap, BTreeSet};

use blocksuite_editor::EditorDocId;
use blocksuite_playground_doc::session::PageDocSession;

use crate::{
    ClientError, ClientResult,
    doc_sync::is_non_empty_update,
    session::{WorkspaceSession, rotate_page_client_if_required},
};

/// Default soft target for the page sessions that a workspace session keeps open.
pub const DEFAULT_MAX_OPEN_DOCS: usize = 16;

/// Number of one page session of a document. A document that opens again gets a higher number,
/// so a repeated CRDT revision of another instance never compares equal.
pub type DocInstanceGen = u64;

/// Outcome of [`WorkspaceSession::evict_idle_open_docs`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EvictedOpenDocs {
    pub doc_ids: Vec<String>,
}

/// Marks of a document that was open or changed in this session.
#[derive(Clone, Copy, Debug, Default)]
struct DocMarks {
    /// The number of the open page session, and `0` for a page that is not open.
    instance: DocInstanceGen,
    last_used: u64,
    /// Accepted local changes of the document. It never goes back while the session lives.
    local: u64,
    queued: u64,
    persisted: u64,
}

/// Order of use, pins, and marks of the page sessions in `open_docs`.
#[derive(Debug)]
pub(crate) struct OpenDocTracker {
    max_open: usize,
    durable: bool,
    pinned: BTreeSet<String>,
    docs: BTreeMap<String, DocMarks>,
    last_instance: DocInstanceGen,
    use_clock: u64,
    releases: u64,
}

impl Default for OpenDocTracker {
    fn default() -> Self {
        Self {
            max_open: DEFAULT_MAX_OPEN_DOCS,
            durable: false,
            pinned: BTreeSet::new(),
            docs: BTreeMap::new(),
            last_instance: 0,
            use_clock: 0,
            releases: 0,
        }
    }
}

impl OpenDocTracker {
    fn get(&self, doc_id: &str) -> DocMarks {
        self.docs.get(doc_id).copied().unwrap_or_default()
    }

    fn get_mut(&mut self, doc_id: &str) -> &mut DocMarks {
        self.docs.entry(doc_id.to_owned()).or_default()
    }

    fn touch(&mut self, doc_id: &str) {
        if let Some(marks) = self.docs.get_mut(doc_id) {
            self.use_clock += 1;
            marks.last_used = self.use_clock;
        }
    }

    fn start_instance(&mut self, doc_id: &str) -> DocInstanceGen {
        self.last_instance += 1;
        let instance = self.last_instance;
        self.get_mut(doc_id).instance = instance;
        self.touch(doc_id);
        instance
    }

    /// Record that the session no longer needs the memory copy of a page.
    pub(crate) fn note_release(&mut self) {
        self.releases += 1;
    }

    pub(crate) fn note_local_write(&mut self, doc_id: &str) {
        self.get_mut(doc_id).local += 1;
    }

    /// Forget a deleted document. Its count of local changes stays for the sign-out guard.
    pub(crate) fn forget_doc(&mut self, doc_id: &str) {
        self.pinned.remove(doc_id);
        if let Some(marks) = self.docs.get_mut(doc_id) {
            marks.instance = 0;
            marks.persisted = marks.queued;
        }
    }
}

impl WorkspaceSession {
    /// Merge a refreshed IndexedDB body into an unopened page before reconciling its writes.
    #[cfg(feature = "cloud-sync")]
    pub fn merge_web_unopened_doc(&mut self, id: String, page: PageDocSession) -> ClientResult<()> {
        if let Some(existing) = self.unopened_unpushed_docs.get_mut(&id) {
            merge_page_state(existing, &encode_page(&page)?)?;
        } else {
            self.register_unopened_unpushed_doc(id, page);
        }
        Ok(())
    }

    /// Set the soft target for open page sessions. Protected pages can exceed it.
    pub fn set_max_open_docs(&mut self, cap: usize) {
        self.open_marks.max_open = cap;
    }

    /// Replace the set of pages that a view, an attached editor, or a running copy still needs.
    /// Pin a page before it opens. Hand off the edits of a page before it leaves the set.
    pub fn set_pinned_open_docs(&mut self, ids: impl IntoIterator<Item = String>) {
        self.open_marks.pinned = ids.into_iter().collect();
    }

    /// Mark an open page as the most recently used one. Scans, search, and remote broadcasts do
    /// not use a page.
    pub fn touch_open_doc(&mut self, doc_id: &str) {
        self.open_marks.touch(doc_id);
    }

    /// Allow the eviction of pages whose content the host can read again from its durable store.
    /// It is on only for a session of a writable SQLite store until a host turns it on.
    pub fn enable_durable_doc_eviction(&mut self, enabled: bool) {
        self.open_marks.durable = enabled;
    }

    /// Record that the host started to store the changes of `doc_id` through `write_seq`.
    pub fn note_doc_write_queued(&mut self, doc_id: &str, write_seq: u64) {
        let marks = self.open_marks.get_mut(doc_id);
        marks.queued = marks.queued.max(write_seq);
    }

    /// Record that the durable store holds the changes of `doc_id` through `write_seq`. A late
    /// call for an older write leaves a newer one waiting.
    pub fn confirm_doc_write_persisted(&mut self, doc_id: &str, write_seq: u64) {
        if let Some(marks) = self.open_marks.docs.get_mut(doc_id) {
            let persisted = write_seq.min(marks.queued);
            if persisted > marks.persisted {
                marks.persisted = persisted;
                self.open_marks.note_release();
            }
        }
    }

    /// Record that the store did not keep write `write_seq`. The page stays open until the host
    /// confirms a write that covers it.
    pub fn abort_doc_write_persisted(&mut self, doc_id: &str, write_seq: u64) {
        let marks = self.open_marks.get_mut(doc_id);
        marks.queued = marks.queued.max(write_seq);
        marks.persisted = marks.persisted.min(write_seq.saturating_sub(1));
    }

    /// Release a write discarded by IndexedDB, without recording a durable baseline.
    pub fn finish_superseded_doc_write(&mut self, id: &str, seq: u64) {
        if let Some(marks) = self.open_marks.docs.get_mut(id)
            && marks.queued == seq
        {
            marks.queued = marks.persisted;
        }
        self.disk_baseline_doc_ids.remove(id);
    }

    /// Number of accepted local changes of `doc_id` in this session, also after an eviction.
    pub fn local_write_seq(&self, doc_id: &str) -> u64 {
        self.open_marks.get(doc_id).local
    }

    /// The documents with local changes in this session and the number of these changes.
    pub fn local_write_seqs(&self) -> impl Iterator<Item = (&str, u64)> {
        self.open_marks
            .docs
            .iter()
            .filter(|(_, marks)| marks.local > 0)
            .map(|(id, marks)| (id.as_str(), marks.local))
    }

    /// The instance number and the CRDT revision of an open page. Projections compare both.
    pub fn doc_instance_version(&self, doc_id: &str) -> Option<(DocInstanceGen, u64)> {
        let page = self.open_docs.get(doc_id)?;
        Some((self.open_marks.get(doc_id).instance, page.revision()))
    }

    /// The instance numbers and revisions of all open pages.
    pub fn open_doc_versions(&self) -> impl Iterator<Item = (&str, (DocInstanceGen, u64))> {
        self.open_docs
            .keys()
            .filter_map(|id| Some((id.as_str(), self.doc_instance_version(id)?)))
    }

    /// Register a loaded page. See [`Self::install_loaded_doc`]. A page that cannot merge leaves
    /// the open page and the staged changes as they are.
    pub fn register_loaded_doc(&mut self, doc_id: impl Into<String>, page: PageDocSession) {
        let _ = self.install_loaded_doc(doc_id, page);
    }

    /// Install the stored content of a page, with the changes that arrived while it was not open.
    ///
    /// An open page keeps its instance, its client ID, its edits, and its undo history: the
    /// stored content merges into it. The call returns `None` for a permanently deleted page.
    /// If a merge fails, the call returns the error and keeps every staged change.
    pub fn install_loaded_doc(
        &mut self,
        doc_id: impl Into<String>,
        mut page: PageDocSession,
    ) -> ClientResult<Option<DocInstanceGen>> {
        let doc_id = doc_id.into();
        if self.doc_sync.is_permanently_deleted(&doc_id) {
            return Ok(None);
        }
        let unopened = self
            .unopened_unpushed_docs
            .get(&doc_id)
            .map(encode_page)
            .transpose()?;
        let live = self.open_docs.remove(&doc_id);
        let is_live = live.is_some();
        let merged = match live {
            Some(mut live) => {
                let merged =
                    encode_page(&page).and_then(|stored| merge_page_state(&mut live, &stored));
                page = live;
                merged
            }
            None => Ok(()),
        }
        .and_then(|()| match &unopened {
            Some(unopened) => merge_page_state(&mut page, unopened),
            None => Ok(()),
        });
        if let Err(error) = merged {
            if is_live {
                self.open_docs.insert(doc_id, page);
            }
            return Err(error);
        }
        self.unopened_unpushed_docs.remove(&doc_id);
        self.forget_unverified_remote_doc(&doc_id);
        let failed_ms = self.replay_and_drain_unhydrated_deltas(&doc_id, &mut page);
        if let Ok(snapshot) = page.read_page_snapshot_arc() {
            self.directory.upsert_doc_snapshot(
                &EditorDocId::new(&doc_id),
                snapshot,
                page.revision(),
            );
        }
        self.open_docs.insert(doc_id.clone(), page);
        let instance = match self.open_marks.get(&doc_id).instance {
            instance if is_live && instance > 0 => {
                self.open_marks.touch(&doc_id);
                instance
            }
            _ => self.open_marks.start_instance(&doc_id),
        };
        #[cfg(feature = "cloud-sync")]
        if let Some(failed_ms) = failed_ms {
            self.trigger_reconcile_after_remote_error(&doc_id, failed_ms);
        }
        #[cfg(not(feature = "cloud-sync"))]
        let _ = failed_ms;
        Ok(Some(instance))
    }

    /// Put a page that this session created into the open pages.
    pub(crate) fn insert_created_doc(&mut self, doc_id: &str, page: PageDocSession) {
        self.open_docs.insert(doc_id.to_owned(), page);
        self.open_marks.start_instance(doc_id);
    }

    /// Whether the durable store holds all known content of `doc_id` and no page session of it is
    /// open, so a shell can drop its copy of the page and read it again.
    pub fn is_stored_doc_cold(&self, doc_id: &str) -> bool {
        self.open_marks.durable
            && !self.open_docs.contains_key(doc_id)
            && self.disk_baseline_doc_ids.contains(doc_id)
            && !self.unopened_unpushed_docs.contains_key(doc_id)
            && !self.unhydrated_pending_deltas.contains_key(doc_id)
            && !self.awaits_store(doc_id)
    }

    /// A number that changes when [`Self::is_stored_doc_cold`] can become true for a page. A shell
    /// checks the pages that it shows no longer only after it changes.
    pub fn doc_release_mark(&self) -> u64 {
        self.open_marks.releases
    }

    /// Whether the durable store still has to confirm a write of `doc_id`.
    pub(super) fn awaits_store(&self, doc_id: &str) -> bool {
        !self.stored_every_write(doc_id)
            || self
                .pending_persist_updates
                .iter()
                .any(|(update, _)| update.doc_id == doc_id)
    }

    fn stored_every_write(&self, doc_id: &str) -> bool {
        let marks = self.open_marks.get(doc_id);
        marks.persisted >= marks.queued
    }

    /// Close the least recently used clean pages above the target. The durable store holds each
    /// one, so it can open again. A protected page stays open, and a later call closes it once
    /// nothing protects it.
    pub fn evict_idle_open_docs(&mut self) -> EvictedOpenDocs {
        let excess = self
            .open_docs
            .len()
            .saturating_sub(self.open_marks.max_open);
        if excess == 0 || !self.open_marks.durable {
            return EvictedOpenDocs::default();
        }
        let unsaved: BTreeSet<&str> = self
            .pending_persist_updates
            .iter()
            .map(|(update, _)| update.doc_id.as_str())
            .chain(self.pending_deleted_docs.iter().map(String::as_str))
            .collect();
        let mut idle: Vec<(u64, &String)> = self
            .open_docs
            .keys()
            .filter(|id| !unsaved.contains(id.as_str()) && self.can_evict_open_doc(id))
            .map(|id| (self.open_marks.get(id).last_used, id))
            .collect();
        crate::sort_slice(&mut idle);
        let doc_ids: Vec<String> = idle
            .into_iter()
            .take(excess)
            .map(|(_, id)| id.clone())
            .collect();
        for id in &doc_ids {
            self.close_evicted_doc(id);
        }
        #[cfg(feature = "cloud-sync")]
        self.unsubscribe_evicted_docs(&doc_ids);
        EvictedOpenDocs { doc_ids }
    }

    fn can_evict_open_doc(&self, id: &str) -> bool {
        self.disk_baseline_doc_ids.contains(id)
            && self.active_doc_id.as_deref() != Some(id)
            && !self.open_marks.pinned.contains(id)
            && !self
                .edited_pages
                .as_ref()
                .is_some_and(|edited| edited.contains(id))
            && !self.edit_windows.contains_key(id)
            && !self.unhydrated_pending_deltas.contains_key(id)
            && !self.unopened_unpushed_docs.contains_key(id)
            && self.stored_every_write(id)
            && self.doc_sync.can_evict_doc(id)
    }

    fn close_evicted_doc(&mut self, id: &str) {
        self.open_docs.remove(id);
        self.open_marks.get_mut(id).instance = 0;
        self.open_marks.note_release();
        self.directory.evict_doc_snapshot(id);
        #[cfg(feature = "cloud-sync")]
        self.fetched_blobs.forget_doc_refs(id);
        self.doc_sync.on_doc_evicted(id);
    }
}

fn encode_page(page: &PageDocSession) -> ClientResult<Vec<u8>> {
    page.encode_update_v1()
        .map_err(|e| ClientError::Store(e.to_string()))
}

/// Merge the full state of another replica into `page`. A page whose client ID the other replica
/// also used takes a new one, so two writable replicas never share a clock sequence.
fn merge_page_state(page: &mut PageDocSession, state: &[u8]) -> ClientResult<()> {
    if is_non_empty_update(state) {
        page.apply_remote_update_v1(state)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        rotate_page_client_if_required(page)?;
    }
    Ok(())
}
