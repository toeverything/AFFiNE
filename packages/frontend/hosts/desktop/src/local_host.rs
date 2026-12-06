//! Local workspaces of the native desktop app in `affine-store` SQLite databases.
//!
//! Each workspace is one `<data>/workspaces/workspace/local/<id>.db` database, shared in place
//! with other clients. `local-workspaces.json` is the allowlist of those workspaces, in the
//! order of their first write. It also keeps the workspace registry, the app tabs, the
//! explorer preferences, and the last route. The store never scans the disk for databases.
//!
//! The shell calls the store on the UI thread. Document writes queue in call order and run
//! at once. A failed write stays at the head of the queue, and the next write or
//! [`SqliteLocalStore::close`] tries it again. A failed index write keeps the new index as
//! pending: the next index change or [`SqliteLocalStore::flush`] writes it again.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use affine_client::SqliteWorkspaceStore;
use affine_desktop::{LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore, StoredWorkspaces};
use affine_store::sqlite::SetBlob;
use anyhow::{Context as _, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;

const INDEX_FILE: &str = "local-workspaces.json";
const SPACE_TYPE: &str = "workspace";
const LOCAL_PEER: &str = "local";
const BLOB_MIME: &str = "application/octet-stream";

/// Host time in Unix milliseconds.
pub type HostClock = Rc<dyn Fn() -> i64>;

type StoredBlobs = BTreeMap<String, Arc<Vec<u8>>>;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct LocalIndex {
    pub(crate) workspaces: Vec<String>,
    /// Registry documents by document ID, as standard base64.
    pub(crate) registry: BTreeMap<String, String>,
    tabs: BTreeMap<String, String>,
    explorer_prefs: BTreeMap<String, String>,
    route: Option<(String, Option<String>)>,
    /// Workspaces that the user deleted. Their databases stay on disk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deleted: Vec<String>,
}

enum Write {
    Update {
        workspace: String,
        doc: String,
        update: Vec<u8>,
    },
    Delete {
        workspace: String,
        doc: String,
    },
}

/// The [`LocalDocStore`] of the native desktop app.
pub struct SqliteLocalStore {
    data_dir: PathBuf,
    clock: HostClock,
    runtime: Runtime,
    /// The index in `local-workspaces.json`.
    index: RefCell<LocalIndex>,
    /// The index that a failed write did not put on disk yet.
    pending_index: RefCell<Option<LocalIndex>>,
    stores: RefCell<BTreeMap<String, Arc<SqliteWorkspaceStore>>>,
    queue: RefCell<VecDeque<Write>>,
    error: RefCell<Option<String>>,
}

impl SqliteLocalStore {
    /// Open the store of `data_dir`. Opens no workspace database yet.
    pub fn open(data_dir: &Path, clock: HostClock) -> Result<Self> {
        let index = match fs::read(data_dir.join(INDEX_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("read {}", data_dir.join(INDEX_FILE).display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LocalIndex::default(),
            Err(error) => return Err(error).context("read the local workspace index"),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("affine-desktop-sqlite")
            .enable_all()
            .build()
            .context("start the SQLite runtime")?;
        Ok(Self {
            data_dir: data_dir.to_owned(),
            clock,
            runtime,
            index: RefCell::new(index),
            pending_index: RefCell::default(),
            stores: RefCell::default(),
            queue: RefCell::default(),
            error: RefCell::default(),
        })
    }

    /// Every document of every allowlisted workspace, and the workspace registry.
    pub fn load(&self) -> Result<StoredWorkspaces> {
        let index = self.latest(LocalIndex::clone);
        let mut stored = StoredWorkspaces::new();
        for workspace in &index.workspaces {
            let store = self.store(workspace)?;
            let docs = self.runtime.block_on(async {
                let mut docs = BTreeMap::new();
                for doc in store.storage().list_doc_ids().await? {
                    if let Some(record) = store.storage().get_doc(&doc).await? {
                        docs.insert(doc, vec![record.bin]);
                    }
                }
                anyhow::Ok(docs)
            });
            stored.insert(
                workspace.clone(),
                docs.with_context(|| format!("load workspace `{workspace}`"))?,
            );
        }
        if !index.registry.is_empty() {
            let registry = index
                .registry
                .iter()
                .map(|(doc, bytes)| Ok((doc.clone(), vec![STANDARD.decode(bytes)?])))
                .collect::<Result<_>>()
                .context("decode the workspace registry")?;
            stored.insert(LOCAL_REGISTRY_WORKSPACE_ID.to_owned(), registry);
        }
        Ok(stored)
    }

    /// The app tabs that the store kept, as JSON by workspace ID.
    pub fn saved_tabs(&self) -> BTreeMap<String, String> {
        self.latest(|index| index.tabs.clone())
    }

    /// The workspace and the document that the app showed last.
    pub fn route(&self) -> Option<(String, Option<String>)> {
        self.latest(|index| index.route.clone())
    }

    /// The last write error, if one happened since the previous call.
    pub fn take_error(&self) -> Option<String> {
        self.error.borrow_mut().take()
    }

    /// Write the queued documents and move the WAL of each open database into the database
    /// file. Fails while a write fails or another connection keeps WAL frames from the file.
    pub fn flush(&self) -> Result<()> {
        self.edit_index(|_| {})
            .context("write the local workspace index")?;
        self.drain();
        let pending = self.queue.borrow().len();
        if pending > 0 {
            return Err(anyhow!(
                "{pending} document writes failed: {}",
                self.error.borrow().as_deref().unwrap_or_default()
            ));
        }
        let stores: Vec<_> = self
            .stores
            .borrow()
            .iter()
            .map(|(id, store)| (id.clone(), store.clone()))
            .collect();
        let mut first = Ok(());
        for (workspace, store) in stores {
            let result = self.runtime.block_on(checkpoint(&store));
            if first.is_ok() {
                first = result.with_context(|| format!("checkpoint workspace `{workspace}`"));
            }
        }
        first
    }

    /// [`Self::flush`], then close every database, also when the flush failed.
    pub fn close(&self) -> Result<()> {
        let flushed = self.flush();
        let stores = std::mem::take(&mut *self.stores.borrow_mut());
        self.runtime.block_on(async {
            for store in stores.values() {
                store.close().await;
            }
        });
        flushed
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Run `future` on the SQLite runtime.
    pub(crate) fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    fn store(&self, workspace: &str) -> Result<Arc<SqliteWorkspaceStore>> {
        if let Some(store) = self.stores.borrow().get(workspace) {
            return Ok(store.clone());
        }
        let store = Arc::new(
            self.runtime
                .block_on(SqliteWorkspaceStore::open(
                    &self.data_dir,
                    SPACE_TYPE,
                    LOCAL_PEER,
                    workspace,
                ))
                .with_context(|| format!("open workspace `{workspace}`"))?,
        );
        self.stores
            .borrow_mut()
            .insert(workspace.to_owned(), store.clone());
        Ok(store)
    }

    /// Read the newest index: the pending one, else the one on disk.
    fn latest<R>(&self, read: impl FnOnce(&LocalIndex) -> R) -> R {
        match &*self.pending_index.borrow() {
            Some(pending) => read(pending),
            None => read(&self.index.borrow()),
        }
    }

    /// Change the newest index and write it to disk. The index on disk changes in memory only
    /// after the write. A failed write keeps the change pending for the next write.
    pub(crate) fn edit_index(&self, edit: impl FnOnce(&mut LocalIndex)) -> Result<()> {
        let mut next = self.latest(LocalIndex::clone);
        edit(&mut next);
        let after = serde_json::to_vec_pretty(&next)?;
        if serde_json::to_vec_pretty(&*self.index.borrow())? == after {
            self.pending_index.take();
            return Ok(());
        }
        let written = (|| {
            fs::create_dir_all(&self.data_dir)?;
            let path = self.data_dir.join(INDEX_FILE);
            let temp = path.with_extension("json.tmp");
            let mut file = fs::File::create(&temp)?;
            file.write_all(&after)?;
            file.sync_all()?;
            fs::rename(&temp, &path)
        })();
        match written {
            Ok(()) => {
                *self.index.borrow_mut() = next;
                self.pending_index.take();
                Ok(())
            }
            Err(error) => {
                *self.pending_index.borrow_mut() = Some(next);
                Err(error.into())
            }
        }
    }

    /// Whether the user deleted `workspace`.
    pub(crate) fn is_deleted(&self, workspace: &str) -> bool {
        self.latest(|index| index.deleted.iter().any(|id| id == workspace))
    }

    pub(crate) fn allows(&self, workspace: &str) -> bool {
        self.latest(|index| index.workspaces.iter().any(|id| id == workspace))
    }

    fn report(&self, result: Result<()>) {
        if let Err(error) = result {
            *self.error.borrow_mut() = Some(format!("{error:#}"));
        }
    }

    /// Allowlist `workspace` before its database gets its first document.
    fn allow(&self, workspace: &str) -> Result<()> {
        self.edit_index(|index| {
            if !index.workspaces.iter().any(|id| id == workspace) {
                index.workspaces.push(workspace.to_owned());
            }
        })
    }

    fn run(&self, write: &Write) -> Result<()> {
        let now_ms = (self.clock)();
        match write {
            Write::Update {
                workspace,
                doc,
                update,
            } => {
                self.allow(workspace)?;
                let store = self.store(workspace)?;
                self.runtime
                    .block_on(store.storage().push_update(doc, update, now_ms))?;
            }
            Write::Delete { workspace, doc } => {
                let store = self.store(workspace)?;
                self.runtime.block_on(store.storage().delete_doc(doc))?;
            }
        }
        Ok(())
    }

    fn drain(&self) {
        loop {
            let result = {
                let queue = self.queue.borrow();
                let Some(write) = queue.front() else { return };
                self.run(write)
            };
            if let Err(error) = result {
                self.report(Err(error));
                return;
            }
            self.queue.borrow_mut().pop_front();
        }
    }

    fn enqueue(&self, write: Write) {
        self.queue.borrow_mut().push_back(write);
        self.drain();
    }
}

impl LocalDocStore for SqliteLocalStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
            let result = self.edit_index(|index| {
                index
                    .registry
                    .insert(doc_id.to_owned(), STANDARD.encode(&update));
            });
            self.report(result);
            return;
        }
        self.enqueue(Write::Update {
            workspace: workspace_id.to_owned(),
            doc: doc_id.to_owned(),
            update,
        });
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        if !self.allows(workspace_id) {
            return;
        }
        self.enqueue(Write::Delete {
            workspace: workspace_id.to_owned(),
            doc: doc_id.to_owned(),
        });
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        let route = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        let result = self.edit_index(|index| index.route = route);
        self.report(result);
    }

    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        if !self.allows(workspace_id) {
            return StoredBlobs::new();
        }
        let result = self.store(workspace_id).and_then(|store| {
            self.runtime.block_on(async {
                let mut blobs = StoredBlobs::new();
                for listed in store.storage().list_blobs().await? {
                    if let Some(blob) = store.storage().get_blob(&listed.key).await? {
                        blobs.insert(blob.key, Arc::new(blob.data));
                    }
                }
                anyhow::Ok(blobs)
            })
        });
        result.unwrap_or_else(|error| {
            self.report(Err(error));
            Default::default()
        })
    }

    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        self.allow(workspace_id)?;
        let store = self.store(workspace_id)?;
        self.runtime.block_on(store.storage().set_blob(SetBlob {
            key: blob_id.to_owned(),
            data: bytes.to_vec(),
            mime: BLOB_MIME.to_owned(),
        }))?;
        Ok(())
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        let result = self.edit_index(|index| {
            match tabs {
                "" => index.tabs.remove(workspace_id),
                _ => index.tabs.insert(workspace_id.to_owned(), tabs.to_owned()),
            };
        });
        self.report(result);
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.tabs.get(workspace_id).cloned())
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        let result = self.edit_index(|index| {
            match prefs {
                "" => index.explorer_prefs.remove(workspace_id),
                _ => index
                    .explorer_prefs
                    .insert(workspace_id.to_owned(), prefs.to_owned()),
            };
        });
        self.report(result);
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.explorer_prefs.get(workspace_id).cloned())
    }

    /// Forget a deleted workspace and keep a tombstone of it. Its database stays on disk, and
    /// no later start opens or imports it.
    fn clear_workspace_blobs(&self, workspace_id: &str) {
        self.queue
            .borrow_mut()
            .retain(|write| write.workspace() != workspace_id);
        if let Some(store) = self.stores.borrow_mut().remove(workspace_id) {
            let closed = self.runtime.block_on(async {
                let result = checkpoint(&store).await;
                store.close().await;
                result
            });
            self.report(closed);
        }
        let result = self.edit_index(|index| {
            index.workspaces.retain(|id| id != workspace_id);
            if !index.deleted.iter().any(|id| id == workspace_id) {
                index.deleted.push(workspace_id.to_owned());
            }
            index.tabs.remove(workspace_id);
            index.explorer_prefs.remove(workspace_id);
            if index
                .route
                .as_ref()
                .is_some_and(|(id, _)| id == workspace_id)
            {
                index.route = None;
            }
        });
        self.report(result);
    }
}

impl Drop for SqliteLocalStore {
    fn drop(&mut self) {
        let stores = std::mem::take(self.stores.get_mut());
        self.runtime.block_on(async {
            for store in stores.values() {
                store.close().await;
            }
        });
    }
}

impl Write {
    fn workspace(&self) -> &str {
        match self {
            Self::Update { workspace, .. } | Self::Delete { workspace, .. } => workspace,
        }
    }
}

/// A `FULL` checkpoint, then a check that the database file holds every WAL frame.
async fn checkpoint(store: &SqliteWorkspaceStore) -> Result<()> {
    store.checkpoint().await?;
    let (busy, log, checkpointed) = store.storage().checkpoint_passive().await?;
    if busy != 0 || checkpointed < log {
        return Err(anyhow!(
            "the database file holds {checkpointed} of {log} WAL frames (busy {busy})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{Connection as _, SqliteConnection};

    const NOW_MS: i64 = 1_764_400_000_000;

    fn fresh(name: &str) -> (PathBuf, SqliteLocalStore) {
        let dir =
            std::env::temp_dir().join(format!("affine-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = SqliteLocalStore::open(&dir, clock()).unwrap();
        (dir, store)
    }

    fn clock() -> HostClock {
        Rc::new(|| NOW_MS)
    }

    fn page(id: &str) -> Vec<u8> {
        blocksuite_playground_doc::session::PageDocSession::new(id, 7)
            .and_then(|doc| doc.encode_update_v1())
            .unwrap()
    }

    fn doc_ids(dir: &Path, workspace: &str) -> Vec<String> {
        let store = SqliteLocalStore::open(dir, clock()).unwrap();
        let ids = store
            .load()
            .unwrap()
            .get(workspace)
            .map(|docs| docs.keys().cloned().collect())
            .unwrap_or_default();
        store.close().unwrap();
        ids
    }

    #[test]
    fn reopens_only_allowlisted_workspaces_with_their_documents_and_records() {
        let (dir, store) = fresh("index");
        store.push_update("kept", "p", page("p"));
        store.push_update("gone", "p", page("p"));
        store.push_update(LOCAL_REGISTRY_WORKSPACE_ID, "workspaces", b"[]".to_vec());
        store.set_tabs("kept", "{\"tabs\":1}");
        store.set_tabs("gone", "{\"tabs\":2}");
        store.set_route("kept", Some("p"));
        store.clear_workspace_blobs("gone");
        assert_eq!(store.take_error(), None);
        store.close().unwrap();

        let reopened = SqliteLocalStore::open(&dir, clock()).unwrap();
        let stored = reopened.load().unwrap();
        assert_eq!(
            stored.keys().map(String::as_str).collect::<Vec<_>>(),
            [LOCAL_REGISTRY_WORKSPACE_ID, "kept"]
        );
        assert_eq!(stored["kept"]["p"].len(), 1);
        assert_eq!(
            stored[LOCAL_REGISTRY_WORKSPACE_ID]["workspaces"],
            [b"[]".to_vec()]
        );
        assert_eq!(reopened.tabs("kept").as_deref(), Some("{\"tabs\":1}"));
        assert_eq!(reopened.tabs("gone"), None);
        assert_eq!(reopened.route(), Some(("kept".into(), Some("p".into()))));
        // The database of a deleted workspace stays on disk.
        assert!(dir.join("workspaces/workspace/local/gone.db").is_file());
        reopened.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_index_or_database_write_retries_and_both_documents_reopen() {
        for blocker in ["local-workspaces.json.tmp", "workspaces"] {
            let (dir, store) = fresh(&format!("retry-{}", blocker.len()));
            fs::create_dir_all(&dir).unwrap();
            // A directory where the index goes fails the index write. A file where the
            // workspace directory goes fails the database open.
            let blocked = dir.join(blocker);
            if blocker.ends_with(".tmp") {
                fs::create_dir(&blocked).unwrap();
            } else {
                fs::write(&blocked, b"occupied").unwrap();
            }
            store.push_update("demo", "first", page("first"));
            assert!(store.take_error().is_some(), "{blocker}");
            assert!(store.flush().is_err(), "{blocker}");
            store.take_error();
            if blocked.is_dir() {
                fs::remove_dir(&blocked).unwrap();
            } else {
                fs::remove_file(&blocked).unwrap();
            }
            store.push_update("demo", "second", page("second"));
            assert_eq!(store.take_error(), None, "{blocker}");
            store.close().unwrap();
            assert_eq!(doc_ids(&dir, "demo"), ["first", "second"], "{blocker}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_failed_index_only_change_stays_pending_until_flush_writes_it() {
        let (dir, store) = fresh("index-only");
        store.push_update("kept", "p", page("p"));
        store.push_update("gone", "p", page("p"));
        store.set_route("gone", Some("p"));
        store.flush().unwrap();
        let on_disk = || -> LocalIndex {
            serde_json::from_slice(&fs::read(dir.join(INDEX_FILE)).unwrap()).unwrap()
        };
        let blocked = dir.join("local-workspaces.json.tmp");
        fs::create_dir(&blocked).unwrap();
        // No document write waits: only the index changes.
        store.set_route("kept", Some("p"));
        store.clear_workspace_blobs("gone");
        assert!(store.take_error().is_some());
        assert!(store.queue.borrow().is_empty());
        assert!(store.flush().is_err());
        assert_eq!(store.route(), Some(("kept".into(), Some("p".into()))));
        assert!(store.load_blobs("gone").is_empty() && !store.allows("gone"));
        assert_eq!(on_disk().route, Some(("gone".into(), Some("p".into()))));
        assert_eq!(on_disk().workspaces, ["kept", "gone"]);
        fs::remove_dir(&blocked).unwrap();
        store.flush().unwrap();
        store.close().unwrap();
        drop(store);

        let reopened = SqliteLocalStore::open(&dir, clock()).unwrap();
        assert_eq!(reopened.route(), Some(("kept".into(), Some("p".into()))));
        assert_eq!(
            reopened.load().unwrap().keys().collect::<Vec<_>>(),
            ["kept"]
        );
        reopened.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_deleted_workspace_drops_its_queued_writes_route_and_blobs() {
        let (dir, store) = fresh("deleted");
        store.push_update("kept", "p", page("p"));
        store.set_route("gone", Some("p"));
        let blocked = dir.join("local-workspaces.json.tmp");
        fs::create_dir(&blocked).unwrap();
        store.push_update("gone", "p", page("p"));
        assert_eq!(store.queue.borrow().len(), 1);
        fs::remove_dir(&blocked).unwrap();
        store.clear_workspace_blobs("gone");
        assert!(store.queue.borrow().is_empty());
        assert_eq!(store.route(), None);
        assert!(store.load_blobs("gone").is_empty());
        assert!(!dir.join("workspaces/workspace/local/gone.db").exists());
        store.close().unwrap();
        assert_eq!(doc_ids(&dir, "gone"), Vec::<String>::new());
        assert_eq!(doc_ids(&dir, "kept"), ["p"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn flush_fails_while_a_reader_keeps_wal_frames_out_of_the_database_file() {
        let (dir, store) = fresh("reader");
        store.push_update("books", "before", page("before"));
        store.flush().unwrap();
        let path = dir.join("workspaces/workspace/local/books.db");
        let url = format!("sqlite://{}", path.display());
        let mut reader = store.runtime.block_on(async {
            let mut reader = SqliteConnection::connect(&url).await.unwrap();
            sqlx::query("BEGIN").execute(&mut reader).await.unwrap();
            sqlx::query("SELECT count(*) FROM sqlite_schema")
                .fetch_one(&mut reader)
                .await
                .unwrap();
            reader
        });
        store.push_update("books", "after", page("after"));
        assert_eq!(store.take_error(), None);
        assert!(store.flush().is_err());
        store.runtime.block_on(async {
            sqlx::query("COMMIT").execute(&mut reader).await.unwrap();
            reader.close().await.unwrap();
        });
        store.close().unwrap();
        // The database file alone holds both documents after a successful close.
        let copy = dir.join("copy");
        fs::create_dir_all(copy.join("workspaces/workspace/local")).unwrap();
        fs::copy(&path, copy.join("workspaces/workspace/local/books.db")).unwrap();
        fs::copy(dir.join(INDEX_FILE), copy.join(INDEX_FILE)).unwrap();
        assert_eq!(doc_ids(&copy, "books"), ["after", "before"]);
        fs::remove_dir_all(dir).unwrap();
    }
}
