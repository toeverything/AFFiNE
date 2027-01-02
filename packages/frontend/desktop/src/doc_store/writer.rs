//! Single writer of a connected workspace.
//!
//! While the workbench drives a writable [`WorkspaceSession`], that session is the only
//! durable writer of the workspace. Shell commands write to it first and project the result
//! into [`DesktopDocStore`]. Document edits that start in the store or in a mounted editor
//! join one ordered queue, and every session write drains that queue first, so session
//! operations always see the edits made before them.

use std::{
    cell::Cell,
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientResult, WorkspaceSession, doc_sync::SyncWake, space_sync::AwarenessWorkspace,
};
use blocksuite_playground_doc::session::PageDocSession;

use super::DesktopDocStore;

/// Document updates waiting to be merged into the connected session, in edit order.
pub type PendingUpdates = Arc<Mutex<VecDeque<(String, Vec<u8>)>>>;

/// Merge every queued document update into `session` in edit order.
pub fn merge_pending_updates(
    pending: &PendingUpdates,
    session: &mut WorkspaceSession,
    time: i64,
) -> ClientResult<()> {
    merge_edits(pending, session, time, false)
}

/// Finish the editor queue and the last edit time before a save or an account change.
pub fn flush_pending_updates(
    pending: &PendingUpdates,
    session: &mut WorkspaceSession,
    time: i64,
) -> ClientResult<()> {
    merge_edits(pending, session, time, true)
}

fn merge_edits(
    pending: &PendingUpdates,
    session: &mut WorkspaceSession,
    time: i64,
    flush: bool,
) -> ClientResult<()> {
    let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
    while let Some((doc_id, bytes)) = pending.front() {
        session.merge_local_doc_update(doc_id, bytes, time)?;
        pending.pop_front();
    }
    drop(pending);
    session.flush_page_edits(time, flush)
}

/// The connected session bound to one workspace of the store.
pub struct SessionWriter {
    workspace_id: String,
    session: Arc<Mutex<WorkspaceSession>>,
    pending: PendingUpdates,
    /// Documents whose complete state the session already holds, so a delta is enough.
    started: HashSet<String>,
    /// Latest shell timestamp written through this writer, for commands that carry none.
    last_ms: i64,
    /// The sync of a cloud workspace takes each queued edit at once.
    wake: Option<SyncWake>,
    /// Whether the session has a document peer.
    synced: Cell<bool>,
    awareness: Option<AwarenessWorkspace>,
    awareness_name: String,
    /// The release mark of the session and the shown pages at the last check for cold pages.
    released: Option<(u64, std::collections::BTreeSet<String>)>,
    #[cfg(not(target_family = "wasm"))]
    stored_reads: Option<super::stored_reads::StoredDocReads>,
    #[cfg(not(target_family = "wasm"))]
    copy_lease: Option<affine_client::LiveDocLease>,
}

impl SessionWriter {
    pub fn new(
        workspace_id: impl Into<String>,
        session: Arc<Mutex<WorkspaceSession>>,
        pending: PendingUpdates,
        now_ms: i64,
    ) -> Self {
        let bound = session.lock().unwrap_or_else(|e| e.into_inner());
        let awareness = bound.awareness_workspace();
        let synced = Cell::new(bound.document_peer().is_some());
        #[cfg(not(target_family = "wasm"))]
        let stored_reads = super::stored_reads::StoredDocReads::new(&bound);
        #[cfg(not(target_family = "wasm"))]
        let copy_lease = bound.stored_copy_lease();
        drop(bound);
        Self {
            workspace_id: workspace_id.into(),
            session,
            pending,
            started: HashSet::new(),
            last_ms: now_ms.max(1),
            wake: None,
            synced,
            awareness,
            awareness_name: String::new(),
            released: None,
            #[cfg(not(target_family = "wasm"))]
            stored_reads,
            #[cfg(not(target_family = "wasm"))]
            copy_lease,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn session(&self) -> &Arc<Mutex<WorkspaceSession>> {
        &self.session
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn stored_reads(&self) -> Option<&super::stored_reads::StoredDocReads> {
        self.stored_reads.as_ref()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn copy_lease(&self) -> Option<&affine_client::LiveDocLease> {
        self.copy_lease.as_ref()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn stored_reads_mut(&mut self) -> Option<&mut super::stored_reads::StoredDocReads> {
        self.stored_reads.as_mut()
    }

    /// Whether a page can have become cold since the last call, for the pages in `shown`.
    pub(super) fn take_release(
        &mut self,
        mark: u64,
        shown: &std::collections::BTreeSet<String>,
    ) -> bool {
        let is_known = self
            .released
            .as_ref()
            .is_some_and(|(last, pages)| *last == mark && pages == shown);
        if !is_known {
            self.released = Some((mark, shown.clone()));
        }
        !is_known
    }

    pub(crate) fn with_awareness_name(mut self, name: String) -> Self {
        self.awareness_name = name;
        self
    }

    /// Lock the session after merging every queued edit into it.
    fn lock(&mut self, now_ms: i64) -> ClientResult<std::sync::MutexGuard<'_, WorkspaceSession>> {
        self.last_ms = self.last_ms.max(now_ms);
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        merge_pending_updates(&self.pending, &mut session, now_ms)?;
        Ok(session)
    }

    /// Whether the session syncs with a document peer. A session keeps its peer for good, so the
    /// answer needs no wait for a sync tick that holds the session.
    fn syncs(&self) -> bool {
        if !self.synced.get()
            && let Ok(session) = self.session.try_lock()
        {
            self.synced.set(session.document_peer().is_some());
        }
        self.synced.get()
    }

    fn enqueue(&mut self, doc_id: &str, page: &PageDocSession, delta: Vec<u8>) {
        // A newly bound SQLite store may not have the base of a document edited before binding.
        let bytes = if self.started.contains(doc_id) {
            delta
        } else if let Ok(base) = page.encode_update_v1() {
            self.started.insert(doc_id.to_owned());
            base
        } else {
            delta
        };
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back((doc_id.to_owned(), bytes));
        if let Some(wake) = &self.wake {
            wake.wake();
        }
    }
}

impl DesktopDocStore {
    /// A shell command can carry a logical ordering key. Document edits use the host time.
    pub(crate) fn doc_time_ms(&self, supplied_ms: i64) -> i64 {
        self.wall_clock
            .as_ref()
            .map_or(supplied_ms, |clock| clock())
    }

    pub(crate) fn editor_awareness(&self) -> Option<(&AwarenessWorkspace, SyncWake, &str)> {
        let writer = self
            .writer
            .as_ref()
            .filter(|writer| writer.workspace_id == self.active_workspace().id)?;
        let workspace = writer.awareness.as_ref()?;
        let name = if writer.awareness_name.is_empty() {
            self.member_display_name(&workspace.account().user_id)
                .unwrap_or_default()
        } else {
            &writer.awareness_name
        };
        Some((workspace, writer.wake.clone()?, name))
    }

    /// Make `writer` the single durable writer of its workspace. A writer of a session that
    /// syncs with a document peer wakes the replica clock with each edit from the start.
    pub fn bind_writer(&mut self, mut writer: SessionWriter) {
        if writer.wake.is_none() && writer.syncs() {
            writer.wake = self.replica_wake.clone();
        }
        self.writer = Some(writer);
        self.load_connected_navigation();
        self.load_connected_favorites();
    }

    /// Keep the wake of the cloud replica clock for the writers of synced sessions, the bound
    /// one included.
    pub(crate) fn set_replica_wake(&mut self, wake: SyncWake) {
        if let Some(writer) = self
            .writer
            .as_mut()
            .filter(|writer| writer.wake.is_none() && writer.syncs())
        {
            writer.wake = Some(wake.clone());
        }
        self.replica_wake = Some(wake);
    }

    /// Detach the connected session. Later edits stay in memory only.
    pub fn unbind_writer(&mut self) {
        self.writer = None;
    }

    /// Whether a session writer saves the active workspace.
    pub(crate) fn saves_active_workspace(&self) -> bool {
        let active = &self.workspaces[self.active_workspace_idx].id;
        self.writer
            .as_ref()
            .is_some_and(|w| &w.workspace_id == active)
    }

    /// Read the stored CRDT state of `doc_id` from the connected session of the active workspace
    /// without mutating the store or holding the session lock across decoding.
    pub(crate) fn session_doc_update_v1(&self, doc_id: &str) -> Option<Vec<u8>> {
        self.read_active_session(|session| session.doc_update_v1(doc_id))
            .flatten()
    }

    /// Run a read-only closure on the connected session of the active workspace without mutating
    /// the store.
    pub(super) fn read_active_session<T>(
        &self,
        op: impl FnOnce(&WorkspaceSession) -> T,
    ) -> Option<T> {
        let active = &self.workspaces[self.active_workspace_idx].id;
        let writer = self.writer.as_ref().filter(|w| &w.workspace_id == active)?;
        let session = writer.session.lock().ok()?;
        Some(op(&session))
    }

    /// The connected session of `workspace_id` and the latest shell time of its writer, when
    /// the session syncs with a document peer.
    pub(crate) fn synced_session(
        &self,
        workspace_id: &str,
    ) -> Option<(Arc<Mutex<WorkspaceSession>>, i64)> {
        let writer = self
            .writer
            .as_ref()
            .filter(|writer| writer.workspace_id == workspace_id && writer.syncs())?;
        Some((writer.session.clone(), writer.last_ms))
    }

    /// The connected session writer when it belongs to the active workspace.
    pub(crate) fn active_writer(&mut self) -> Option<&mut SessionWriter> {
        let active = &self.workspaces[self.active_workspace_idx].id;
        self.writer.as_mut().filter(|w| &w.workspace_id == active)
    }

    /// Run `op` on the connected session of the active workspace after it merged every
    /// queued edit. Returns `None` when the active workspace has no connected session.
    pub(crate) fn with_session<T>(
        &mut self,
        now_ms: i64,
        op: impl FnOnce(&mut WorkspaceSession) -> ClientResult<T>,
    ) -> Option<ClientResult<T>> {
        let now_ms = self.doc_time_ms(now_ms);
        let writer = self.active_writer()?;
        let wake = writer.wake.clone();
        let queued = !writer
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        // What the session still has to write or push: a write changes it, a read does not.
        let unsent = |session: &WorkspaceSession| {
            (
                session.pending_persist_count(),
                session.pending_push_doc_ids().len(),
                session.unpersisted_blob_keys().count(),
            )
        };
        let (result, wrote) = match writer.lock(now_ms) {
            Ok(mut session) => {
                let before = unsent(&session);
                let result = op(&mut session);
                let wrote = queued || unsent(&session) != before;
                (result, wrote)
            }
            Err(error) => (Err(error), false),
        };
        // The session lock is released: the replica clock takes the write at once.
        if let Some(wake) = wake.filter(|_| wrote) {
            wake.wake();
        }
        Some(result)
    }

    /// Queue a document edit for the connected session of the active workspace.
    pub(crate) fn enqueue_doc_update(&mut self, doc_id: &str, delta: Vec<u8>) {
        let Some(entry) = self.docs.get(doc_id) else {
            return;
        };
        let active = &self.workspaces[self.active_workspace_idx].id;
        if let Some(writer) = self.writer.as_mut().filter(|w| &w.workspace_id == active) {
            debug_assert!(
                entry.is_loaded(),
                "enqueue_doc_update called on unloaded doc `{doc_id}`"
            );
            if let Some(session) = entry.try_session() {
                writer.enqueue(doc_id, session, delta);
            }
        }
    }

    /// The documents with edits that the connected session has not taken yet.
    pub(super) fn queued_edit_docs(&self) -> HashSet<String> {
        self.writer.as_ref().map_or_else(HashSet::new, |writer| {
            let pending = writer.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.iter().map(|(id, _)| id.clone()).collect()
        })
    }

    /// Make the next write of `doc_id` carry its complete state to the connected session.
    pub(crate) fn forget_writer_started(&mut self, doc_id: &str) {
        if let Some(writer) = self.active_writer() {
            writer.started.remove(doc_id);
        }
    }

    /// Mark `doc_id` as fully known by the connected session.
    pub(crate) fn mark_writer_started(&mut self, doc_id: &str) {
        if let Some(writer) = self.active_writer() {
            writer.started.insert(doc_id.to_owned());
        }
    }

    /// Latest shell timestamp of the connected session, for commands that carry none.
    pub(crate) fn writer_now(&mut self) -> i64 {
        self.active_writer().map_or(0, |w| w.last_ms)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession, doc_sync::SyncWake};
    use affine_store::blob::compute_blob_key;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::DesktopAppState;

    #[test]
    fn with_session_wakes_replica_when_only_a_blob_is_queued() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let workspace = state.store.active_workspace().id.clone();
        let session = WorkspaceSession::new(
            &workspace,
            "user-1",
            1,
            HostKind::Native,
            "wake-test",
            "https://wake.example",
            1_000,
        )
        .unwrap();
        let wake = SyncWake::default();
        let mut writer = SessionWriter::new(
            &workspace,
            Arc::new(Mutex::new(session)),
            Arc::default(),
            1_000,
        );
        writer.wake = Some(wake.clone());
        state.store.bind_writer(writer);
        assert_eq!(wake.generation(), 0);

        let payload = Arc::new(b"blob-only wake payload".to_vec());
        let key = compute_blob_key(&payload);
        state
            .store
            .with_session(1_001, |s| {
                s.queue_shared_blob_upload(&key, Arc::clone(&payload), "text/plain", 1_001)
            })
            .expect("bound session")
            .expect("queue blob");
        assert_eq!(
            wake.generation(),
            1,
            "queueing a blob alone through with_session must trigger replica wake"
        );
    }
}
