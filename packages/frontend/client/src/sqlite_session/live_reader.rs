//! Reads of stored pages beside the writer of a live workspace database.
//!
//! One read-only connection serves the shells that show the workspace. It waits for no session
//! lock and for no SQLite writer, and it holds a read transaction only while one read runs.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use affine_store::sqlite::SqliteDocStorage;
use tokio::{runtime::Handle, sync::Notify};

use crate::{ClientError, ClientResult, SqliteWorkspaceStore, WorkspaceSession};

/// Longest wait of a read for a SQLite lock. Reads run on the store runtime only.
const READ_BUSY_TIMEOUT: Duration = Duration::from_millis(500);

/// Most documents that one read transaction of [`LiveDocLease::read_all_docs`] merges.
const COPY_BATCH: usize = 64;

/// The answer of one page read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoredDocRead {
    /// The merged stored content.
    Found(Vec<u8>),
    /// The store has no row for the page, or it holds a delete tombstone of the page.
    Missing,
    /// The store was busy, closed, or replaced, or the rows did not merge.
    Unavailable(String),
}

#[derive(Default)]
struct ReaderState {
    open: Option<Arc<SqliteDocStorage>>,
    leases: usize,
    /// Reads and closing connections that can still use the database file.
    busy: usize,
    closed: bool,
    /// Another file is at the path. Only the reader of a new writer reads it.
    moved: bool,
}

struct ReaderShared {
    path: String,
    /// The database file of the writer that made this reader.
    file: Option<FileId>,
    /// The connections of the writer, when the reader uses them in place of its own one.
    writer: Option<Arc<SqliteDocStorage>>,
    cache_kib: u32,
    runtime: Handle,
    state: Mutex<ReaderState>,
    idle: Notify,
}

/// One read or one closing connection. [`LiveDocReader::close`] waits for its end.
struct BusyReader(Arc<ReaderShared>);

impl BusyReader {
    fn new(shared: &Arc<ReaderShared>) -> Self {
        Self::count(shared, &mut shared.state())
    }

    /// Count under the lock that `state` holds. The caller releases it before the value drops.
    fn count(shared: &Arc<ReaderShared>, state: &mut ReaderState) -> Self {
        state.busy += 1;
        Self(shared.clone())
    }
}

impl Drop for BusyReader {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.busy -= 1;
        if state.busy == 0 {
            self.0.idle.notify_waiters();
        }
    }
}

/// The read-only connection of one workspace database. It opens at the first read and closes
/// with the last lease, so a workspace that no shell shows keeps none.
#[derive(Clone)]
pub struct LiveDocReader(Arc<ReaderShared>);

/// Keeps the connection of a [`LiveDocReader`] available for one shell.
pub struct LiveDocLease(Arc<ReaderShared>);

/// Device and inode of the database file. A file that replaces it gets another inode.
type FileId = (u64, u64);

/// Whether both files are known and the same. An unknown file never counts as the same one, so a
/// platform without file IDs uses the normal load of the session.
fn is_same_file(writer: Option<FileId>, now: Option<FileId>) -> bool {
    matches!((writer, now), (Some(writer), Some(now)) if writer == now)
}

fn file_id(path: &str) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

impl LiveDocReader {
    /// Make a reader for the database file at `path` with a page cache of `cache_kib` KiB. The
    /// file exists: its writer is open. The reader never reads a file that replaces it.
    pub fn new(path: impl Into<String>, cache_kib: u32, runtime: Handle) -> Self {
        Self::with(path.into(), cache_kib, None, runtime)
    }

    /// Make a reader that copies and exports the database of `store` through the connections of
    /// `store`, for a platform without file IDs. Its reads can wait for a write, so no page opens
    /// from it.
    pub fn over_writer(store: &SqliteWorkspaceStore, runtime: Handle) -> Self {
        let storage = store.storage().clone();
        Self::with(
            storage.path().to_owned(),
            0,
            Some(Arc::new(storage)),
            runtime,
        )
    }

    fn with(
        path: String,
        cache_kib: u32,
        writer: Option<Arc<SqliteDocStorage>>,
        runtime: Handle,
    ) -> Self {
        Self(Arc::new(ReaderShared {
            file: file_id(&path),
            writer,
            path,
            cache_kib,
            runtime,
            state: Mutex::default(),
            idle: Notify::new(),
        }))
    }

    pub fn lease(&self) -> LiveDocLease {
        self.0.state().leases += 1;
        LiveDocLease(self.0.clone())
    }

    /// Close the connection for good, and wait for each read and each other close that still runs.
    /// Await it before the database file closes, moves, or goes.
    pub async fn close(&self) {
        let open = {
            let mut state = self.0.state();
            state.closed = true;
            self.0.take_open(&mut state)
        };
        if let Some((storage, busy)) = open {
            storage.close().await;
            drop(busy);
        }
        loop {
            let idle = self.0.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.0.state().busy == 0 {
                break;
            }
            idle.await;
        }
    }

    /// Whether the connection is open.
    pub fn is_open(&self) -> bool {
        self.0.state().open.is_some()
    }
}

impl ReaderShared {
    fn state(&self) -> MutexGuard<'_, ReaderState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take the open connection to close it. It counts as busy in the same lock section, so no
    /// [`LiveDocReader::close`] sees an idle reader before the connection closed.
    fn take_open(
        self: &Arc<Self>,
        state: &mut ReaderState,
    ) -> Option<(Arc<SqliteDocStorage>, BusyReader)> {
        let storage = state.open.take()?;
        Some((storage, BusyReader::count(self, state)))
    }

    /// The connection of a read that starts now.
    fn storage(&self) -> ClientResult<Arc<SqliteDocStorage>> {
        let mut state = self.state();
        if state.closed || state.leases == 0 {
            return Err(ClientError::Store("The stored workspace is closed".into()));
        }
        if state.moved {
            return Err(moved_error());
        }
        if let Some(writer) = &self.writer {
            return Ok(writer.clone());
        }
        Ok(state
            .open
            .get_or_insert_with(|| {
                Arc::new(SqliteDocStorage::open_live_reader(
                    &self.path,
                    READ_BUSY_TIMEOUT,
                    self.cache_kib,
                ))
            })
            .clone())
    }

    /// Check after a read that `storage` read the file of the writer. The connection opens at its
    /// first query, so a check before the read proves nothing.
    async fn check_file(&self, storage: &Arc<SqliteDocStorage>) -> ClientResult<()> {
        if is_same_file(self.file, file_id(&self.path)) || self.is_unnamed_writer_file() {
            return Ok(());
        }
        {
            let mut state = self.state();
            state.moved = true;
            state.open.take_if(|open| Arc::ptr_eq(open, storage));
        }
        // The writer closes its own connections.
        if self.writer.is_none() {
            storage.close().await;
        }
        Err(moved_error())
    }

    /// Whether the writer reads its own file on a platform that gives the file no ID. There an
    /// open database keeps its path, so only a path without a file shows a loss.
    fn is_unnamed_writer_file(&self) -> bool {
        self.writer.is_some() && self.file.is_none() && std::path::Path::new(&self.path).exists()
    }

    async fn read(&self, doc_id: &str) -> StoredDocRead {
        let read = async {
            let storage = self.storage()?;
            let record = storage.get_live_doc_readonly(doc_id).await;
            self.check_file(&storage).await?;
            ClientResult::Ok(record?)
        };
        match read.await {
            Ok(Some(record)) => StoredDocRead::Found(record.bin),
            Ok(None) => StoredDocRead::Missing,
            Err(error) => StoredDocRead::Unavailable(error.to_string()),
        }
    }
}

fn moved_error() -> ClientError {
    ClientError::Store("The stored workspace moved".into())
}

impl LiveDocLease {
    /// Read `doc_id` on the store runtime and give the answer to `done` there.
    pub fn read(&self, doc_id: String, done: impl FnOnce(StoredDocRead) + Send + 'static) {
        let busy = BusyReader::new(&self.0);
        self.0.runtime.spawn(async move {
            let answer = busy.0.read(&doc_id).await;
            drop(busy);
            done(answer);
        });
    }

    /// Read every stored document in batches, for a copy of the workspace.
    pub fn read_all_docs(&self) -> ClientResult<BTreeMap<String, Vec<u8>>> {
        self.run_blocking(async |storage| {
            let ids = storage.list_doc_ids().await?;
            read_docs_from(storage, &ids).await
        })
    }

    /// Read the stored content of `doc_ids` for a copy or an export. A page that the database does
    /// not hold is absent from the result.
    pub fn read_docs(&self, doc_ids: &[String]) -> ClientResult<BTreeMap<String, Vec<u8>>> {
        self.run_blocking(async |storage| read_docs_from(storage, doc_ids).await)
    }

    /// List the keys of all stored files.
    pub fn blob_keys(&self) -> ClientResult<Vec<String>> {
        self.run_blocking(async |storage| {
            let blobs = storage.list_blobs().await?;
            Ok(blobs.into_iter().map(|blob| blob.key).collect())
        })
    }

    /// Read the type and the bytes of the stored files in `keys`.
    pub fn read_blobs(&self, keys: &[String]) -> ClientResult<BTreeMap<String, (String, Vec<u8>)>> {
        self.run_blocking(async |storage| {
            let mut blobs = BTreeMap::new();
            for key in keys {
                if let Some(blob) = storage.get_blob(key).await? {
                    blobs.insert(key.clone(), (blob.mime, blob.data));
                }
            }
            Ok(blobs)
        })
    }

    /// Run a read of a user command on the store runtime from a thread outside it.
    fn run_blocking<T: Send>(
        &self,
        read: impl AsyncFnOnce(&SqliteDocStorage) -> ClientResult<T> + Send,
    ) -> ClientResult<T> {
        let _busy = BusyReader::new(&self.0);
        let storage = self.0.storage()?;
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    self.0.runtime.block_on(async {
                        let answer = read(&storage).await;
                        self.0.check_file(&storage).await?;
                        answer
                    })
                })
                .join()
                .map_err(|_| ClientError::Store("The stored workspace did not read".into()))?
        })
    }
}

async fn read_docs_from(
    storage: &SqliteDocStorage,
    doc_ids: &[String],
) -> ClientResult<BTreeMap<String, Vec<u8>>> {
    let mut docs = BTreeMap::new();
    for batch in doc_ids.chunks(COPY_BATCH) {
        let read = storage.get_docs_readonly_batch(batch).await?;
        docs.extend(read.into_iter().map(|(id, record)| (id, record.bin)));
    }
    Ok(docs)
}

impl WorkspaceSession {
    /// Give the shells of this session a way to read stored pages without its lock.
    pub fn set_live_doc_reader(&mut self, reader: LiveDocReader) {
        self.live_docs = Some(reader);
    }

    /// The reader for the pages that a shell opens. A reader over the writer opens none.
    pub fn live_doc_reader(&self) -> Option<&LiveDocReader> {
        (self.live_docs.as_ref()).filter(|reader| reader.0.writer.is_none())
    }

    /// Access to the workspace database for a copy or an export.
    pub fn stored_copy_lease(&self) -> Option<LiveDocLease> {
        self.live_docs.as_ref().map(LiveDocReader::lease)
    }
}

impl Clone for LiveDocLease {
    fn clone(&self) -> Self {
        self.0.state().leases += 1;
        Self(self.0.clone())
    }
}

impl Drop for LiveDocLease {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.leases -= 1;
        if state.leases == 0
            && let Some((storage, busy)) = self.0.take_open(&mut state)
        {
            drop(state);
            self.0.runtime.spawn(async move {
                storage.close().await;
                drop(busy);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::future::Future as _;

    #[cfg(unix)]
    use affine_store::sqlite::SetBlob;
    use blocksuite_editor::EditorDocMode;
    #[cfg(unix)]
    use blocksuite_playground_doc::session::PageDocSession;

    use super::*;

    fn page_bytes(title: &str) -> Vec<u8> {
        let mut session = WorkspaceSession::new(
            "ws",
            "u-1",
            5,
            crate::HostKind::Native,
            "local",
            "http://localhost",
            1,
        )
        .unwrap();
        let (page, _) = session
            .create_document(title, EditorDocMode::Page, None, 1)
            .unwrap();
        session.doc_update_v1(page.id.as_str()).unwrap()
    }

    #[cfg(unix)]
    fn title_is(read: &StoredDocRead, title: &str) -> bool {
        let StoredDocRead::Found(bytes) = read else {
            panic!("no stored page: {read:?}");
        };
        let mut page = PageDocSession::new("page", 9).unwrap();
        page.apply_remote_update_v1(bytes).unwrap();
        format!("{:?}", page.read_page_snapshot().unwrap()).contains(title)
    }

    #[cfg(unix)]
    #[test]
    fn live_reads_follow_commits_leases_and_file_identity() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("affine-live-reader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = |id: &str| {
            runtime
                .block_on(SqliteWorkspaceStore::open(&dir, "workspace", "local", id))
                .unwrap()
        };
        let store = open("ws");
        let write = |store: &SqliteWorkspaceStore, id: &str, bytes: &[u8]| {
            runtime
                .block_on(store.storage().push_update(id, bytes, 1_000))
                .unwrap();
        };
        write(&store, "page", &page_bytes("First"));
        let path = store.storage().path().to_owned();
        let reader = LiveDocReader::new(&path, 2_000, runtime.handle().clone());
        let read = |id: &str| {
            let (tx, rx) = std::sync::mpsc::channel();
            reader
                .lease()
                .read(id.to_owned(), move |answer| tx.send(answer).unwrap());
            rx.recv().unwrap()
        };

        assert!(!reader.is_open(), "a reader opens at its first read");
        let lease = reader.lease();
        assert!(title_is(&read("page"), "First"));
        assert_eq!(read("absent"), StoredDocRead::Missing);
        assert!(reader.is_open());

        let writer = runtime
            .block_on(store.storage().acquire_immediate_write_lock())
            .unwrap();
        assert!(title_is(&read("page"), "First"), "a writer blocks no read");
        runtime.block_on(writer.release()).unwrap();
        write(&store, "other", &page_bytes("Other"));
        assert!(title_is(&read("other"), "Other"), "a read sees new commits");

        let docs = lease.read_all_docs().unwrap();
        assert_eq!(docs.keys().collect::<Vec<_>>(), ["other", "page"]);
        runtime
            .block_on(store.storage().set_blob(SetBlob {
                key: "file".into(),
                data: vec![7],
                mime: "image/png".into(),
            }))
            .unwrap();
        assert_eq!(
            lease.read_blobs(&["file".into(), "gone".into()]).unwrap(),
            BTreeMap::from([("file".to_owned(), ("image/png".to_owned(), vec![7]))])
        );

        drop(lease);
        assert!(!reader.is_open(), "the last lease closes the connection");
        let lease = reader.lease();
        assert!(title_is(&read("page"), "First"));

        // These readers belong to the same file and read nothing before it goes.
        let unread: Vec<_> = (0..3)
            .map(|_| LiveDocReader::new(&path, 2_000, runtime.handle().clone()).lease())
            .collect();
        let next = open("next");
        write(&next, "page", &page_bytes("Replaced"));
        runtime.block_on(next.checkpoint()).unwrap();
        runtime.block_on(next.close());
        runtime.block_on(store.checkpoint()).unwrap();
        runtime.block_on(store.close());
        for sidecar in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path}{sidecar}"));
        }
        std::fs::rename(next.storage().path(), &path).unwrap();
        // Every kind of read refuses the new file, also when it is the first one of its reader, and
        // no later read takes it. A reader of the new writer does.
        let (tx, rx) = std::sync::mpsc::channel();
        unread[0].read("page".to_owned(), move |answer| tx.send(answer).unwrap());
        assert!(matches!(rx.recv().unwrap(), StoredDocRead::Unavailable(_)));
        assert!(unread[1].read_docs(&["page".to_owned()]).is_err());
        assert!(unread[2].read_all_docs().is_err());
        for lease in &unread {
            assert!(lease.read_docs(&["page".to_owned()]).is_err());
        }
        assert!(lease.read_docs(&["page".to_owned()]).is_err());
        assert!(lease.read_all_docs().is_err());
        assert!(lease.read_blobs(&["file".into()]).is_err());
        for _ in 0..2 {
            assert!(matches!(read("page"), StoredDocRead::Unavailable(_)));
        }
        let next_reader = LiveDocReader::new(&path, 2_000, runtime.handle().clone());
        let docs = next_reader.lease().read_docs(&["page".to_owned()]).unwrap();
        assert!(title_is(
            &StoredDocRead::Found(docs["page"].clone()),
            "Replaced"
        ));
        runtime.block_on(next_reader.close());

        runtime.block_on(reader.close());
        assert!(!reader.is_open());
        assert!(matches!(read("page"), StoredDocRead::Unavailable(_)));
        drop(lease);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The runtime has one thread, so a read that was asked for runs only while the test waits.
    #[cfg(unix)]
    #[test]
    fn a_read_after_the_last_lease_opens_nothing_and_a_close_waits_for_each_read() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("affine-live-close-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = runtime
            .block_on(SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws"))
            .unwrap();
        runtime
            .block_on(
                store
                    .storage()
                    .push_update("page", &page_bytes("First"), 1_000),
            )
            .unwrap();
        let reader = LiveDocReader::new(store.storage().path(), 2_000, runtime.handle().clone());
        let answers = Arc::new(Mutex::new(Vec::new()));
        let ask = |lease: &LiveDocLease| {
            let answers = answers.clone();
            lease.read("page".to_owned(), move |answer| {
                answers.lock().unwrap().push(answer);
            });
        };

        ask(&reader.lease());
        runtime.block_on(async {
            while answers.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        });
        assert!(matches!(
            answers.lock().unwrap().remove(0),
            StoredDocRead::Unavailable(_)
        ));
        assert!(!reader.is_open());

        let lease = reader.lease();
        ask(&lease);
        runtime.block_on(async {
            while !reader.is_open() {
                tokio::task::yield_now().await;
            }
        });
        ask(&lease);
        runtime.block_on(reader.close());
        assert_eq!(reader.0.state().busy, 0);
        runtime.block_on(store.close());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_close_waits_for_a_connection_that_a_lease_or_another_close_took() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let dir = std::env::temp_dir().join(format!("affine-live-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = runtime
            .block_on(SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws"))
            .unwrap();
        let open_reader = || {
            let path = store.storage().path();
            let reader = LiveDocReader::new(path, 2_000, runtime.handle().clone());
            let lease = reader.lease();
            lease.read_all_docs().unwrap();
            assert!(reader.is_open());
            (reader, lease)
        };
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());

        // The last lease stops between the lock and the start of its close.
        let (reader, lease) = open_reader();
        let taken = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let last_lease = {
            let (shared, taken, resume) = (reader.0.clone(), taken.clone(), resume.clone());
            let handle = runtime.handle().clone();
            std::thread::spawn(move || {
                let open = shared.take_open(&mut shared.state());
                taken.wait();
                resume.wait();
                let (storage, busy) = open.unwrap();
                handle.block_on(storage.close());
                drop(busy);
            })
        };
        taken.wait();
        let mut closing = Box::pin(reader.close());
        assert!(closing.as_mut().poll(&mut cx).is_pending());
        resume.wait();
        runtime.block_on(closing);
        last_lease.join().unwrap();
        drop(lease);

        // The first close took the connection. SQLite can close it before the first poll returns, so
        // the second close waits exactly when the first one does.
        let (reader, lease) = open_reader();
        let mut first = Box::pin(reader.close());
        let waits = first.as_mut().poll(&mut cx).is_pending();
        assert!(!reader.is_open());
        let mut second = Box::pin(reader.close());
        assert_eq!(second.as_mut().poll(&mut cx).is_pending(), waits);
        if waits {
            runtime.block_on(async {
                first.await;
                second.await;
            });
        }
        assert_eq!(reader.0.state().busy, 0);
        drop(lease);
        runtime.block_on(store.close());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A platform without file IDs, or a file that is not there, proves nothing about the file.
    #[test]
    fn a_reader_without_a_file_id_reads_nothing() {
        for (writer, now, same) in [
            (Some((1, 2)), Some((1, 2)), true),
            (Some((1, 2)), Some((1, 3)), false),
            (Some((1, 2)), None, false),
            (None, Some((1, 2)), false),
            (None, None, false),
        ] {
            assert_eq!(is_same_file(writer, now), same, "{writer:?} {now:?}");
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("affine-live-no-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = runtime
            .block_on(SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws"))
            .unwrap();
        let mut reader =
            LiveDocReader::new(store.storage().path(), 2_000, runtime.handle().clone());
        Arc::get_mut(&mut reader.0).unwrap().file = None;
        let lease = reader.lease();
        let (tx, rx) = std::sync::mpsc::channel();
        lease.read("page".to_owned(), move |answer| tx.send(answer).unwrap());
        assert!(matches!(rx.recv().unwrap(), StoredDocRead::Unavailable(_)));
        assert!(lease.read_docs(&["page".to_owned()]).is_err());
        assert!(lease.read_all_docs().is_err());
        assert!(!reader.is_open());
        runtime.block_on(reader.close());
        runtime.block_on(store.close());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reader_over_the_writer_only_copies_and_refuses_a_file_that_took_the_path() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("affine-live-writer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = |id: &str| {
            let open = SqliteWorkspaceStore::open(&dir, "workspace", "local", id);
            let store = runtime.block_on(open).unwrap();
            let bytes = page_bytes(id);
            let write = store.storage().push_update("page", &bytes, 1_000);
            runtime.block_on(write).unwrap();
            store
        };
        let store = open("ws");
        let path = std::path::PathBuf::from(store.storage().path());
        let named = LiveDocReader::over_writer(&store, runtime.handle().clone());
        let mut unnamed = LiveDocReader::over_writer(&store, runtime.handle().clone());
        Arc::get_mut(&mut unnamed.0).unwrap().file = None;
        let leases = [&named, &unnamed].map(|reader| {
            let user = ("ws", "u-1", 5, crate::HostKind::Native, "local");
            let url = "http://localhost";
            let mut session =
                WorkspaceSession::new(user.0, user.1, user.2, user.3, user.4, url, 1).unwrap();
            session.set_live_doc_reader(reader.clone());
            assert!(session.live_doc_reader().is_none());
            session.stored_copy_lease().unwrap()
        });
        for lease in &leases {
            // The end of a lease leaves the connections of the writer open.
            drop(lease.clone());
            assert!(lease.read_all_docs().unwrap().contains_key("page"));
            assert_eq!(lease.read_docs(&["page".to_owned()]).unwrap().len(), 1);
            assert!(lease.blob_keys().unwrap().is_empty());
        }

        std::fs::rename(&path, path.with_extension("away")).unwrap();
        assert!(leases[1].read_all_docs().is_err(), "no file is at the path");
        let next = open("next");
        std::fs::rename(next.storage().path(), &path).unwrap();
        for _ in 0..2 {
            assert!(leases[0].read_all_docs().is_err());
            assert!(leases[0].blob_keys().is_err());
        }
        assert!(
            runtime.block_on(store.storage().list_doc_ids()).is_ok(),
            "a refusal leaves the writer open"
        );
        for reader in [&named, &unnamed] {
            runtime.block_on(reader.close());
        }
        assert!(leases[0].read_all_docs().is_err());
        runtime.block_on(store.close());
        runtime.block_on(next.close());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn close_enables_idle_notification_before_checking_busy_across_concurrent_drops() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir =
            std::env::temp_dir().join(format!("affine-live-close-notify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = runtime
            .block_on(SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws"))
            .unwrap();
        let path = store.storage().path().to_owned();

        for _ in 0..64 {
            let reader = LiveDocReader::new(&path, 2_000, runtime.handle().clone());
            let busy = BusyReader::new(&reader.0);
            let start = Arc::new(std::sync::Barrier::new(2));
            let drop_start = start.clone();
            let dropper = std::thread::spawn(move || {
                drop_start.wait();
                drop(busy);
            });
            let close_reader = reader.clone();
            let closer = runtime.spawn(async move {
                start.wait();
                close_reader.close().await;
            });
            runtime.block_on(closer).unwrap();
            dropper.join().unwrap();
            assert_eq!(reader.0.state().busy, 0);
        }
        runtime.block_on(store.close());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
