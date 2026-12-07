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
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use affine_client::SqliteWorkspaceStore;
use affine_desktop::{LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore, StoredDocs, StoredWorkspaces};
use affine_store::sqlite::{SetBlob, SqliteDocStorage, resolve_workspace_db_path};
use anyhow::{Context as _, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

const INDEX_FILE: &str = "local-workspaces.json";
const REGISTRY_DOC: &str = "workspaces";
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

pub(crate) enum Change {
    Doc(String),
    DeletedDoc(String),
    Blob(String),
    Registry,
}

type OnChange = Box<dyn Fn(Option<u64>, &str, Change)>;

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
    queue: RefCell<VecDeque<(Option<u64>, Write)>>,
    on_change: Option<OnChange>,
    error: RefCell<Option<String>>,
    quarantined: RefCell<BTreeMap<String, String>>,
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
            on_change: None,
            error: RefCell::default(),
            quarantined: RefCell::default(),
        })
    }

    /// Every document of every allowlisted workspace, and the workspace registry.
    pub fn load(&self) -> Result<StoredWorkspaces> {
        self.load_workspaces(false)
    }

    pub(crate) fn load_for_boot(&self) -> Result<StoredWorkspaces> {
        self.load_workspaces(true)
    }

    fn load_workspaces(&self, include_unregistered: bool) -> Result<StoredWorkspaces> {
        let index = self.latest(LocalIndex::clone);
        let mut stored = StoredWorkspaces::new();
        for workspace in &index.workspaces {
            if self.is_deleted(workspace) || self.is_quarantined(workspace) {
                continue;
            }
            match self.read_workspace(workspace) {
                Ok(docs) => {
                    stored.insert(workspace.clone(), docs);
                }
                Err(error) => self.quarantine(workspace, &error),
            }
        }
        self.load_registry(&index, &mut stored, include_unregistered)?;
        Ok(stored)
    }

    pub(crate) fn read_workspace(&self, workspace: &str) -> Result<StoredDocs> {
        let path = workspace_path(&self.data_dir, workspace)?;
        ensure!(
            fs::metadata(&path)?.is_file(),
            "the workspace database is not a file"
        );
        self.runtime.block_on(async {
            let storage = SqliteDocStorage::open_read_only(path.to_string_lossy());
            let docs = read_docs(&storage, workspace).await;
            storage.close().await;
            docs.with_context(|| format!("read {}", path.display()))
        })
    }

    pub(crate) fn read_doc(&self, workspace: &str, id: &str) -> Result<Option<Vec<u8>>> {
        let store = self.store(workspace)?;
        Ok(self
            .runtime
            .block_on(store.storage().get_doc_readonly(id))?
            .map(|doc| doc.bin))
    }

    pub(crate) fn read_blob(&self, workspace: &str, id: &str) -> Result<Option<Arc<Vec<u8>>>> {
        let store = self.store(workspace)?;
        Ok(self
            .runtime
            .block_on(store.storage().get_blob(id))?
            .map(|blob| Arc::new(blob.data)))
    }

    pub(crate) fn registry(&self, include_pending: bool) -> Result<Vec<Value>> {
        if include_pending {
            return self.latest(|index| read_registry(index.registry.get(REGISTRY_DOC)));
        }
        read_registry(self.index.borrow().registry.get(REGISTRY_DOC))
    }

    pub(crate) fn on_change(&mut self, callback: OnChange) {
        self.on_change = Some(callback);
    }

    fn load_registry(
        &self,
        index: &LocalIndex,
        stored: &mut StoredWorkspaces,
        include_unregistered: bool,
    ) -> Result<()> {
        let mut registry: StoredDocs = index
            .registry
            .iter()
            .map(|(doc, bytes)| Ok((doc.clone(), vec![STANDARD.decode(bytes)?])))
            .collect::<Result<_>>()
            .context("decode the workspace registry")?;
        let mut entries: Vec<Value> = registry
            .get(REGISTRY_DOC)
            .and_then(|frames| frames.last())
            .and_then(|frame| serde_json::from_slice(frame).ok())
            .unwrap_or_default();
        if !include_unregistered && self.quarantined.borrow().is_empty() && index.deleted.is_empty()
        {
            if !registry.is_empty() {
                stored.insert(LOCAL_REGISTRY_WORKSPACE_ID.to_owned(), registry);
            }
            return Ok(());
        }
        entries.retain(|entry| {
            entry["id"].as_str().is_some_and(|id| {
                !index.deleted.iter().any(|deleted| deleted == id) && !self.is_quarantined(id)
            })
        });
        if include_unregistered {
            for id in &index.workspaces {
                if stored.contains_key(id) && !entries.iter().any(|entry| entry["id"] == *id) {
                    entries.push(registry_entry(id, "Local workspace"));
                }
            }
            if entries.is_empty() && !self.quarantined.borrow().is_empty() {
                for number in 1.. {
                    let id = format!("local-recovery-{number}");
                    if index.workspaces.contains(&id) || index.deleted.contains(&id) {
                        continue;
                    }
                    match workspace_path(&self.data_dir, &id)?.symlink_metadata() {
                        Ok(_) => continue,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            entries.push(registry_entry(&id, "Local workspace"));
                            break;
                        }
                        Err(error) => return Err(error).context("find a path for a new workspace"),
                    }
                }
            }
        }
        if entries.is_empty() && include_unregistered {
            registry.remove(REGISTRY_DOC);
        } else if !entries.is_empty() || registry.contains_key(REGISTRY_DOC) {
            registry.insert(REGISTRY_DOC.to_owned(), vec![serde_json::to_vec(&entries)?]);
        }
        if !registry.is_empty() {
            stored.insert(LOCAL_REGISTRY_WORKSPACE_ID.to_owned(), registry);
        }
        Ok(())
    }

    /// Workspace databases the host could not read. The original files stay in place.
    pub fn quarantined_workspaces(&self) -> BTreeMap<String, String> {
        self.quarantined.borrow().clone()
    }

    pub(crate) fn is_quarantined(&self, workspace: &str) -> bool {
        self.quarantined.borrow().contains_key(workspace)
    }

    pub(crate) fn quarantine(&self, workspace: &str, error: &anyhow::Error) {
        let message = format!("AFFiNE isolated workspace `{workspace}`: {error:#}");
        eprintln!("{message}");
        *self.error.borrow_mut() = Some(message.clone());
        self.quarantined
            .borrow_mut()
            .insert(workspace.to_owned(), message);
        self.queue
            .borrow_mut()
            .retain(|(_, write)| write.workspace() != workspace);
    }

    /// The app tabs that the store kept, as JSON by workspace ID.
    pub fn saved_tabs(&self) -> BTreeMap<String, String> {
        self.latest(|index| index.tabs.clone())
    }

    /// The workspace and the document that the app showed last.
    pub fn route(&self) -> Option<(String, Option<String>)> {
        self.latest(|index| {
            index
                .route
                .clone()
                .filter(|(id, _)| !self.is_quarantined(id))
        })
    }

    /// The last storage error since the previous call.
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

    pub(crate) fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    pub(crate) fn known_workspaces(&self) -> BTreeSet<String> {
        self.latest(|index| {
            index
                .workspaces
                .iter()
                .chain(&index.deleted)
                .cloned()
                .collect()
        })
    }

    pub(crate) fn register_import(&self, id: &str, name: &str) -> Result<()> {
        let mut entries = self.latest(|index| read_registry(index.registry.get(REGISTRY_DOC)))?;
        if !entries.iter().any(|entry| entry["id"] == id) {
            entries.push(registry_entry(id, name));
        }
        let encoded = STANDARD.encode(serde_json::to_vec(&entries)?);
        let pending = self.pending_index.borrow().clone();
        let result = self.edit_index(|index| {
            index.workspaces.push(id.to_owned());
            index.registry.insert(REGISTRY_DOC.to_owned(), encoded);
        });
        if result.is_err() {
            *self.pending_index.borrow_mut() = pending;
        }
        result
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
                let registry_changed = {
                    let mut index = self.index.borrow_mut();
                    let changed = next.registry != index.registry || next.deleted != index.deleted;
                    *index = next;
                    changed
                };
                self.pending_index.take();
                if registry_changed && let Some(notify) = &self.on_change {
                    notify(None, LOCAL_REGISTRY_WORKSPACE_ID, Change::Registry);
                }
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
        ensure!(
            !self.is_quarantined(workspace),
            "workspace `{workspace}` is isolated"
        );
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
                let Some((_, write)) = queue.front() else {
                    return;
                };
                self.run(write)
            };
            if let Err(error) = result {
                self.report(Err(error));
                return;
            }
            let committed = self.queue.borrow_mut().pop_front();
            if let Some((source, write)) = committed
                && let Some(notify) = &self.on_change
            {
                match write {
                    Write::Update { workspace, doc, .. } => {
                        notify(source, &workspace, Change::Doc(doc))
                    }
                    Write::Delete { workspace, doc } => {
                        self.queue
                            .borrow_mut()
                            .retain(|(_, pending)| match pending {
                                Write::Update {
                                    workspace: pending_ws,
                                    doc: pending_doc,
                                    ..
                                } => *pending_ws != workspace || *pending_doc != doc,
                                _ => true,
                            });
                        notify(source, &workspace, Change::DeletedDoc(doc));
                    }
                }
            }
        }
    }

    pub(crate) fn write_doc(
        &self,
        source: Option<u64>,
        workspace: &str,
        doc: &str,
        update: Option<Vec<u8>>,
    ) {
        if self.is_quarantined(workspace) || self.is_deleted(workspace) {
            return;
        }
        let write = match update {
            Some(update) => Write::Update {
                workspace: workspace.to_owned(),
                doc: doc.to_owned(),
                update,
            },
            None if self.allows(workspace) => Write::Delete {
                workspace: workspace.to_owned(),
                doc: doc.to_owned(),
            },
            None => return,
        };
        self.queue.borrow_mut().push_back((source, write));
        self.drain();
    }
}

impl LocalDocStore for SqliteLocalStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
            let result = self.edit_index(|index| {
                let bytes = if doc_id == REGISTRY_DOC && !self.quarantined.borrow().is_empty() {
                    preserve_quarantined_registry(index, &update, &self.quarantined.borrow())
                } else {
                    None
                };
                index.registry.insert(
                    doc_id.to_owned(),
                    STANDARD.encode(bytes.as_deref().unwrap_or(&update)),
                );
            });
            self.report(result);
            return;
        }
        self.write_doc(None, workspace_id, doc_id, Some(update));
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.write_doc(None, workspace_id, doc_id, None);
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        let route = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        let result = self.edit_index(|index| index.route = route);
        self.report(result);
    }

    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        if !self.allows(workspace_id) || self.is_quarantined(workspace_id) {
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
        if self.is_quarantined(workspace_id) {
            return;
        }
        self.queue
            .borrow_mut()
            .retain(|(_, write)| write.workspace() != workspace_id);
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
            if let Some(encoded) = index.registry.get(REGISTRY_DOC)
                && let Ok(mut entries) = read_registry(Some(encoded))
            {
                entries.retain(|entry| entry["id"] != workspace_id);
                if let Ok(bytes) = serde_json::to_vec(&entries) {
                    index
                        .registry
                        .insert(REGISTRY_DOC.to_owned(), STANDARD.encode(bytes));
                }
            }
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

pub(crate) fn workspace_path(data_dir: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        id != LOCAL_REGISTRY_WORKSPACE_ID,
        "the workspace ID is reserved"
    );
    Ok(resolve_workspace_db_path(
        data_dir, SPACE_TYPE, LOCAL_PEER, id,
    )?)
}

pub(crate) async fn read_docs(storage: &SqliteDocStorage, id: &str) -> Result<StoredDocs> {
    ensure!(
        storage.validate_required_tables().await?,
        "workspace tables are missing"
    );
    let space_id = storage.get_space_id().await?;
    ensure!(
        space_id.as_deref().is_none_or(|space_id| space_id == id),
        "workspace ID does not match `{id}`"
    );
    // Prepare the native read queries even if this database has no documents or blobs.
    storage.get_doc_readonly("").await?;
    storage.get_blob("").await?;
    storage.list_blobs().await?;
    let mut docs = StoredDocs::new();
    for doc in storage.list_doc_ids().await? {
        if let Some(record) = storage.get_doc_readonly(&doc).await? {
            docs.insert(doc, vec![record.bin]);
        }
    }
    Ok(docs)
}

pub(crate) fn workspace_registry(id: &str, name: &str) -> Result<StoredWorkspaces> {
    let bytes = serde_json::to_vec(&[registry_entry(id, name)])?;
    Ok(BTreeMap::from([(
        LOCAL_REGISTRY_WORKSPACE_ID.to_owned(),
        BTreeMap::from([(REGISTRY_DOC.to_owned(), vec![bytes])]),
    )]))
}

fn registry_entry(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "cloud": false })
}

fn read_registry(encoded: Option<&String>) -> Result<Vec<Value>> {
    encoded.map_or_else(
        || Ok(Vec::new()),
        |encoded| Ok(serde_json::from_slice(&STANDARD.decode(encoded)?)?),
    )
}

fn preserve_quarantined_registry(
    index: &LocalIndex,
    update: &[u8],
    quarantined: &BTreeMap<String, String>,
) -> Option<Vec<u8>> {
    let mut entries: Vec<Value> = serde_json::from_slice(update).ok()?;
    let saved = read_registry(index.registry.get(REGISTRY_DOC)).ok()?;
    for (position, entry) in saved.into_iter().enumerate() {
        if entry["id"]
            .as_str()
            .is_some_and(|id| quarantined.contains_key(id))
            && !entries.iter().any(|incoming| incoming["id"] == entry["id"])
        {
            entries.insert(position.min(entries.len()), entry);
        }
    }
    serde_json::to_vec(&entries).ok()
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

    fn replace_database_with_damage(path: &Path) {
        fs::remove_file(path).unwrap();
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            match fs::remove_file(sidecar) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("{error}"),
            }
        }
        fs::write(path, b"damaged").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"damaged");
    }

    #[test]
    fn isolated_workspace_writes_do_not_block_healthy_workspaces() {
        for pending in [false, true] {
            let (dir, store) = fresh(&format!("isolated-write-{pending}"));
            store.push_update("isolated", "original", page("original"));
            store.push_update("healthy", "original", page("original"));
            store.close().unwrap();
            drop(store);
            replace_database_with_damage(&workspace_path(&dir, "isolated").unwrap());

            let store = SqliteLocalStore::open(&dir, clock()).unwrap();
            if pending {
                let blocked = dir.join("local-workspaces.json.tmp");
                fs::create_dir(&blocked).unwrap();
                store.push_update("isolated", "pending", page("pending"));
                assert!(store.flush().is_err());
                fs::remove_dir(blocked).unwrap();
            }
            assert!(!store.load().unwrap().contains_key("isolated"));
            assert!(store.quarantined_workspaces().contains_key("isolated"));

            store.push_update("isolated", "late", page("late"));
            assert!(store.put_blob("isolated", "late", b"late").is_err());
            store.push_update("healthy", "new", page("new"));
            store.flush().unwrap();
            store.close().unwrap();
            drop(store);

            assert_eq!(doc_ids(&dir, "healthy"), ["new", "original"]);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn clearing_an_isolated_workspace_keeps_its_registry_and_allows_recovery() {
        let (dir, store) = fresh("isolated-clear");
        let registry = serde_json::to_vec(&[registry_entry("isolated", "Original name")]).unwrap();
        store.push_update(LOCAL_REGISTRY_WORKSPACE_ID, REGISTRY_DOC, registry.clone());
        store.push_update("isolated", "original", page("original"));
        store
            .put_blob("isolated", "image", b"original image")
            .unwrap();
        store.close().unwrap();
        drop(store);

        let path = workspace_path(&dir, "isolated").unwrap();
        let backup = fs::read(&path).unwrap();
        replace_database_with_damage(&path);
        let store = SqliteLocalStore::open(&dir, clock()).unwrap();
        assert!(!store.load().unwrap().contains_key("isolated"));
        assert!(store.quarantined_workspaces().contains_key("isolated"));
        store.clear_workspace_blobs("isolated");
        assert!(store.allows("isolated"));
        assert!(!store.is_deleted("isolated"));
        store.close().unwrap();
        drop(store);
        assert_eq!(fs::read(&path).unwrap(), b"damaged");

        fs::write(path, backup).unwrap();
        let reopened = SqliteLocalStore::open(&dir, clock()).unwrap();
        let stored = reopened.load().unwrap();
        assert_eq!(
            stored[LOCAL_REGISTRY_WORKSPACE_ID][REGISTRY_DOC],
            [registry]
        );
        assert_eq!(stored["isolated"]["original"].len(), 1);
        assert_eq!(
            &**reopened.load_blobs("isolated")["image"],
            b"original image"
        );
        reopened.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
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
