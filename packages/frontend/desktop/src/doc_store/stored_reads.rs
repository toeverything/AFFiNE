//! Page opens from the workspace database of the bound cloud replica.
//!
//! The replica holds its session lock while it writes SQLite. A page that its session has not
//! loaded opens from a read-only connection, so no page switch waits for that lock. The answer
//! belongs to the writer that asked: an answer for another workspace, account, or mount reaches
//! no store.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, TryLockError},
};

use affine_client::{LiveDocLease, StoredDocRead, WorkspaceSession};

use super::{DesktopDocStore, DocHydrationState};

type Answers = Arc<Mutex<Vec<(String, u64, StoredDocRead)>>>;

/// The page reads of one bound session writer.
pub(super) struct StoredDocReads {
    lease: LiveDocLease,
    answers: Answers,
    /// The request number of each page whose answer is not in the store yet.
    waiting: BTreeMap<String, u64>,
    last_request: u64,
}

impl StoredDocReads {
    pub(super) fn new(session: &WorkspaceSession) -> Option<Self> {
        Some(Self {
            lease: session.live_doc_reader()?.lease(),
            answers: Answers::default(),
            waiting: BTreeMap::new(),
            last_request: 0,
        })
    }

    /// Ask for the stored content of `doc_id`. Only the answer of the last request counts.
    fn request(&mut self, doc_id: &str, wake: affine_client::doc_sync::SyncWake) {
        self.last_request += 1;
        let request = self.last_request;
        self.waiting.insert(doc_id.to_owned(), request);
        let answers = self.answers.clone();
        let id = doc_id.to_owned();
        self.lease.read(doc_id.to_owned(), move |answer| {
            answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((id, request, answer));
            wake.wake();
        });
    }
}

impl DesktopDocStore {
    /// Whether the content of `doc_id` is on its way from the workspace database, so a view
    /// shows no loading text for the short wait.
    pub(crate) fn is_reading_stored_doc(&self, doc_id: &str) -> bool {
        self.active_stored_reads()
            .is_some_and(|reads| reads.waiting.contains_key(doc_id))
    }

    fn active_stored_reads(&self) -> Option<&StoredDocReads> {
        self.writer_of_active_workspace()?.stored_reads()
    }

    fn writer_of_active_workspace(&self) -> Option<&super::SessionWriter> {
        let active = &self.active_workspace().id;
        (self.writer.as_ref()).filter(|writer| writer.workspace_id() == active)
    }

    /// Access to the live database of the bound cloud replica, for an export.
    pub(super) fn stored_doc_lease(&self) -> Option<&LiveDocLease> {
        self.writer_of_active_workspace()?.copy_lease()
    }

    /// Open `doc_id` from the replica session when it is free, else ask the workspace database.
    /// Returns `None` for a workspace without a stored page reader.
    pub(super) fn open_stored_doc(&mut self, doc_id: &str) -> Option<Result<bool, String>> {
        self.active_stored_reads()?;
        self.take_stored_docs();
        if self.docs.get(doc_id)?.is_hydrated() {
            return Some(Ok(true));
        }
        if let Some(bytes) = self.free_session_doc(doc_id) {
            return Some(self.hydrate_doc(doc_id, Some(bytes)));
        }
        if self.docs.get(doc_id)?.hydration == DocHydrationState::Unchecked
            && !self.is_reading_stored_doc(doc_id)
        {
            self.request_stored_doc(doc_id);
        }
        Some(Err(format!("DocumentLoading: `{doc_id}` is not read yet")))
    }

    /// The content of a page that the replica session has loaded, without a wait for its lock.
    fn free_session_doc(&self, doc_id: &str) -> Option<Vec<u8>> {
        let session = self.writer.as_ref()?.session();
        let session = match session.try_lock() {
            Ok(session) => session,
            Err(TryLockError::Poisoned(session)) => session.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        session.doc_update_v1(doc_id)
    }

    fn request_stored_doc(&mut self, doc_id: &str) {
        let wake = self.replica_wake.clone().unwrap_or_default();
        if let Some(reads) = self
            .active_writer()
            .and_then(|writer| writer.stored_reads_mut())
        {
            reads.request(doc_id, wake);
        }
    }

    /// Start the reads of the pages in `opened`, which a view starts to show, and drop those of
    /// the pages in `closed`, which no view shows any more. The store can change between two
    /// visits of a page, so each visit reads it again. A command that still needs a closed page
    /// asks again.
    pub(crate) fn change_shown_docs<'a>(
        &mut self,
        opened: impl Iterator<Item = &'a String>,
        closed: impl Iterator<Item = &'a String>,
    ) {
        let Some(reads) = self
            .active_writer()
            .and_then(|writer| writer.stored_reads_mut())
        else {
            return;
        };
        for id in closed {
            reads.waiting.remove(id);
        }
        for id in opened {
            let Some(entry) = self.docs.get(id).filter(|entry| !entry.is_hydrated()) else {
                continue;
            };
            // The replica can have stored a page since its last visit.
            if entry.is_loading()
                && let Some(entry) = self.docs.get_mut(id)
            {
                entry.hydration = DocHydrationState::Unchecked;
            }
            self.request_stored_doc(id);
        }
    }

    /// Put the finished page reads into the store. A page that hydrated since its request keeps
    /// its newer content. Returns whether an entry changed.
    pub(crate) fn take_stored_docs(&mut self) -> bool {
        let Some(reads) = self
            .active_writer()
            .and_then(|writer| writer.stored_reads_mut())
        else {
            return false;
        };
        let answers =
            std::mem::take(&mut *reads.answers.lock().unwrap_or_else(PoisonError::into_inner));
        let current: Vec<_> = answers
            .into_iter()
            .filter(|(id, request, _)| {
                let current = reads.waiting.get(id) == Some(request);
                if current {
                    reads.waiting.remove(id);
                }
                current
            })
            .collect();
        let mut changed = false;
        for (id, _, answer) in current {
            if self.docs.get(&id).is_none_or(|entry| entry.is_hydrated()) {
                continue;
            }
            changed = true;
            let bytes = match answer {
                StoredDocRead::Found(bytes) => Some(bytes),
                StoredDocRead::Missing | StoredDocRead::Unavailable(_) => None,
            };
            // The database holds this content, so the next edit goes to the session as a delta.
            match self.hydrate_doc(&id, bytes) {
                Ok(true) => self.mark_writer_started(&id),
                Ok(false) => {}
                Err(_) => {
                    if let Some(entry) = self.docs.get_mut(&id) {
                        entry.hydration = DocHydrationState::DocumentLoading;
                    }
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{HostKind, LiveDocReader, SqliteWorkspaceStore, doc_sync::SyncWake};
    use blocksuite_playground_doc::{
        client_id_from_seed, schema::BlockSpec, session::PageDocSession,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState,
        doc_store::{PendingUpdates, SessionWriter, unhydrated_doc_entry},
    };

    const DOC: &str = "doc-arch";

    fn page_update(title: &str) -> Vec<u8> {
        let mut page = PageDocSession::new(DOC, client_id_from_seed(7)).unwrap();
        let spec = BlockSpec::Page {
            title: title.into(),
        };
        page.add_block("root", spec, None, None, 1).unwrap();
        page.encode_update_v1().unwrap()
    }

    fn holds(store: &DesktopDocStore, title: &str) -> bool {
        format!("{:?}", store.docs[DOC].snapshot().root).contains(title)
    }

    #[test]
    fn an_answer_reaches_only_the_writer_and_the_visit_that_asked() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("desktop-stored-reads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-20");
        let mut store = state.store;
        let wake = SyncWake::default();
        store.set_replica_wake(wake.clone());
        let id = store.active_workspace().id.clone();
        let mount = |space: &str| {
            runtime.block_on(async {
                let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", space)
                    .await
                    .unwrap();
                sqlite
                    .storage()
                    .push_update(DOC, &page_update(space), 1_000)
                    .await
                    .unwrap();
                let mut session = sqlite
                    .load_workspace_session("lin", 21, HostKind::Native, "", "http://x", 1)
                    .await
                    .unwrap();
                let path = sqlite.storage().path();
                let reader = LiveDocReader::new(path, 2_000, runtime.handle().clone());
                session.set_live_doc_reader(reader.clone());
                let session = Arc::new(Mutex::new(session));
                let writer = SessionWriter::new(&id, session, PendingUpdates::default(), 1);
                (sqlite, reader, writer)
            })
        };
        let release = |store: &mut DesktopDocStore| {
            let meta = store.docs[DOC].meta.clone();
            let entry = unhydrated_doc_entry(meta, client_id_from_seed(3)).unwrap();
            store.docs.insert(DOC.into(), entry);
        };
        let request = |store: &mut DesktopDocStore| {
            let mut waiter = wake.waiter();
            store.change_shown_docs([DOC.to_owned()].iter(), [].iter());
            assert!(store.is_reading_stored_doc(DOC));
            let answered = runtime.block_on(async {
                waiter
                    .wait_or(tokio::time::sleep(std::time::Duration::from_secs(10)))
                    .await
            });
            assert!(answered, "the database answers");
        };
        let (first, first_reader, writer) = mount("first");
        let (second, second_reader, next_writer) = mount("second");

        release(&mut store);
        store.bind_writer(writer);
        request(&mut store);
        store.bind_writer(next_writer);
        assert!(!store.take_stored_docs(), "the writer that asked is gone");
        assert!(!store.docs[DOC].is_hydrated());

        request(&mut store);
        // The view leaves the page before its answer arrives, and the page changes before the view
        // comes back.
        let answers = |store: &mut DesktopDocStore| {
            let reads = store.active_writer().unwrap().stored_reads_mut().unwrap();
            std::mem::take(&mut *reads.answers.lock().unwrap())
        };
        let late = answers(&mut store);
        store.change_shown_docs([].iter(), [DOC.to_owned()].iter());
        assert!(!store.is_reading_stored_doc(DOC));
        let mut peer = PageDocSession::new(DOC, client_id_from_seed(8)).unwrap();
        peer.apply_remote_update_v1(&page_update("second")).unwrap();
        peer.insert_text("root", "prop:title", 0, "newer ", 2_000)
            .unwrap();
        let newer = peer.encode_update_v1().unwrap();
        runtime
            .block_on(second.storage().push_update(DOC, &newer, 2_000))
            .unwrap();
        request(&mut store);
        let current = answers(&mut store);
        let deliver = |store: &mut DesktopDocStore, answers| {
            let reads = store.active_writer().unwrap().stored_reads_mut().unwrap();
            *reads.answers.lock().unwrap() = answers;
            store.take_stored_docs()
        };
        assert!(!deliver(&mut store, late), "the visit that asked is over");
        assert!(!store.docs[DOC].is_hydrated());
        assert!(deliver(&mut store, current));
        assert!(holds(&store, "newer"));

        release(&mut store);
        request(&mut store);
        assert_eq!(store.hydrate_doc(DOC, Some(page_update("live"))), Ok(true));
        assert!(!store.take_stored_docs());
        assert!(holds(&store, "live"), "a loaded page keeps its content");
        assert!(!store.is_reading_stored_doc(DOC));

        store.unbind_writer();
        runtime.block_on(async {
            first_reader.close().await;
            second_reader.close().await;
            first.close().await;
            second.close().await;
        });
        std::fs::remove_dir_all(dir).unwrap();
    }
}
