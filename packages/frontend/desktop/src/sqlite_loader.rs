//! In-place `.affine` / `<spaceId>.db` SQLite workspace loader with lazy per-document
//! CRDT hydration and zero writeback on read-only inspection.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

const DEFAULT_SQLITE_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

use affine_client::{LinkGraph, WeightedSearchEngine};
use affine_store::{
    sqlite::SqliteDocStorage,
    workspace_db::{
        FavoriteKind, LOCAL_USER_ID, USERDATA_TABLE_NAMES, UserdataTableName,
        WORKSPACE_DB_TABLE_NAMES, WorkspaceDb, WorkspaceDbTableName, WorkspaceRootDoc,
    },
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::try_random_client_id;

use crate::doc_store::{
    DesktopDocStore, DesktopWorkspace, LOCAL_DESKTOP_USER, LoadedWorkspace, WorkspaceKind,
    load_workspace,
};

/// The stored state that opening a workspace reads: its ID, root, `db$` tables, `userdata$`
/// tables with their source document IDs, and blob count.
type WorkspaceOpenPayload = (
    String,
    Vec<u8>,
    Vec<(WorkspaceDbTableName, Vec<u8>)>,
    Vec<(UserdataTableName, String, Vec<u8>)>,
    usize,
);

/// Read a known local user's table. Other user IDs are accepted only for workspace settings.
async fn read_userdata_table(
    storage: &SqliteDocStorage,
    table: UserdataTableName,
) -> Result<Option<(String, Vec<u8>)>> {
    for user in [LOCAL_USER_ID, LOCAL_DESKTOP_USER, "u-demo"] {
        let doc_id = table.local_doc_id(user);
        if let Some(rec) = storage
            .get_doc_readonly(&doc_id)
            .await
            .with_context(|| format!("failed to read SQLite user table `{doc_id}`"))?
            && !rec.bin.is_empty()
        {
            return Ok(Some((doc_id, rec.bin)));
        }
    }
    if table == UserdataTableName::Settings {
        let suffix = format!("${}", table.as_str());
        let userdata_ids = storage
            .list_doc_ids_with_prefix("userdata$")
            .await
            .unwrap_or_default();
        if let Some(doc_id) = userdata_ids
            .into_iter()
            .find(|id| id.starts_with("userdata$") && id.ends_with(&suffix))
            && let Some(rec) = storage
                .get_doc_readonly(&doc_id)
                .await
                .with_context(|| format!("failed to read SQLite user table `{doc_id}`"))?
            && !rec.bin.is_empty()
        {
            return Ok(Some((doc_id, rec.bin)));
        }
    }
    Ok(None)
}

enum SqliteWorkerReq {
    OpenWorkspace {
        path: PathBuf,
        busy_timeout: Duration,
        reply: mpsc::Sender<Result<WorkspaceOpenPayload>>,
    },
    LoadDoc {
        path: PathBuf,
        doc_id: String,
        opens: Arc<AtomicU64>,
        busy_timeout: Duration,
        reply: mpsc::Sender<Result<Option<Vec<u8>>>>,
    },
    ListDocIds {
        path: PathBuf,
        opens: Arc<AtomicU64>,
        busy_timeout: Duration,
        reply: mpsc::Sender<Result<Vec<String>>>,
    },
    LoadAllBlobs {
        path: PathBuf,
        opens: Arc<AtomicU64>,
        busy_timeout: Duration,
        reply: mpsc::Sender<Result<Vec<(String, String, Vec<u8>)>>>,
    },
    LoadBlob {
        path: PathBuf,
        key: String,
        opens: Arc<AtomicU64>,
        busy_timeout: Duration,
        reply: mpsc::Sender<Result<Option<Vec<u8>>>>,
    },
    /// The last handle of a backing went away: close its read connection.
    Release { opens: Arc<AtomicU64> },
}

async fn read_workspace_snapshot(storage: &SqliteDocStorage) -> Result<WorkspaceOpenPayload> {
    let tables_ok = storage.validate_required_tables().await?;
    anyhow::ensure!(
        tables_ok,
        "SQLite workspace is missing required AFFiNE tables"
    );
    let space_id = storage
        .get_space_id()
        .await
        .context("failed to read SQLite workspace space_id")?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("SQLite workspace has no stored space_id"))?;
    let blob_count = storage
        .count_blobs()
        .await
        .context("failed to count SQLite blobs")?;
    let blob_count = usize::try_from(blob_count)?;
    let root_bytes = storage
        .get_doc_readonly(&space_id)
        .await
        .with_context(|| format!("failed to read SQLite workspace root `{space_id}`"))?
        .map(|rec| rec.bin)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| anyhow::anyhow!("SQLite workspace root document `{space_id}` is missing"))?;

    let mut db_tables: Vec<(WorkspaceDbTableName, Vec<u8>)> = Vec::new();
    for &table in WORKSPACE_DB_TABLE_NAMES {
        let doc_id = table.local_doc_id();
        if let Some(rec) = storage
            .get_doc_readonly(&doc_id)
            .await
            .with_context(|| format!("failed to read SQLite workspace table `{doc_id}`"))?
            && !rec.bin.is_empty()
        {
            db_tables.push((table, rec.bin));
        }
    }
    let mut userdata = Vec::new();
    for &table in USERDATA_TABLE_NAMES {
        if let Some((source_doc_id, bytes)) = read_userdata_table(storage, table).await? {
            userdata.push((table, source_doc_id, bytes));
        }
    }
    Ok((space_id, root_bytes, db_tables, userdata, blob_count))
}

fn is_readonly_shm_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}").to_ascii_lowercase();
    msg.contains("readonly database") || msg.contains("unable to open database")
}

/// Identity of an on-disk SQLite file. A replaced or rewritten file gets a new identity.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileIdentity {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl FileIdentity {
    fn of(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path)
            .with_context(|| format!("reading SQLite file metadata `{}`", path.display()))?;
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt as _;
                (meta.dev(), meta.ino())
            },
        })
    }
}

/// Read-only connection pool of the current backing, kept by the worker between requests.
///
/// No read transaction outlives a request, so a reused connection still observes new WAL
/// commits of a live writer.
struct ReadConnection {
    opens: Arc<AtomicU64>,
    path: PathBuf,
    identity: FileIdentity,
    storage: SqliteDocStorage,
    immutable: bool,
}

impl ReadConnection {
    /// `true` while the connection still reads the file at `path` with `identity`.
    fn serves(&self, path: &Path, identity: &FileIdentity) -> bool {
        self.path == path && &self.identity == identity && !(self.immutable && has_sidecar(path))
    }
}

/// `true` when a `-wal` or `-shm` sidecar exists, which marks a database with a live writer.
fn has_sidecar(path: &Path) -> bool {
    ["-wal", "-shm"].iter().any(|suffix| {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        Path::new(&sidecar).exists()
    })
}

async fn close_connection(cached: &mut Option<ReadConnection>) {
    if let Some(conn) = cached.take() {
        conn.storage.close().await;
    }
}

async fn read_doc(storage: &SqliteDocStorage, doc_id: &str) -> Result<Option<Vec<u8>>> {
    storage
        .get_doc_readonly(doc_id)
        .await
        .map(|r| r.map(|rec| rec.bin))
        .map_err(anyhow::Error::from)
}

async fn with_read_connection<T, F>(
    cached: &mut Option<ReadConnection>,
    path: &Path,
    opens: &Arc<AtomicU64>,
    busy_timeout: Duration,
    op: F,
) -> Result<T>
where
    F: for<'a> Fn(
        &'a SqliteDocStorage,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + 'a>>,
{
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("canonicalizing SQLite path `{}`", path.display()))?;
    let identity = FileIdentity::of(&canonical)?;
    if cached
        .as_ref()
        .is_some_and(|c| !Arc::ptr_eq(&c.opens, opens) || !c.serves(&canonical, &identity))
    {
        close_connection(cached).await;
    }
    let path_str = canonical.to_string_lossy().into_owned();
    let conn = cached.get_or_insert_with(|| {
        opens.fetch_add(1, Ordering::Relaxed);
        ReadConnection {
            opens: opens.clone(),
            path: canonical.clone(),
            identity: identity.clone(),
            storage: SqliteDocStorage::open_read_only_with_busy_timeout(
                path_str.clone(),
                busy_timeout,
            ),
            immutable: false,
        }
    });
    match op(&conn.storage).await {
        Ok(value) => Ok(value),
        Err(err) if !conn.immutable && is_readonly_shm_error(&err) => {
            close_connection(cached).await;
            let storage = SqliteDocStorage::open_backup_immutable(path_str)?;
            opens.fetch_add(1, Ordering::Relaxed);
            let conn = cached.insert(ReadConnection {
                opens: opens.clone(),
                path: canonical,
                identity,
                storage,
                immutable: true,
            });
            let res = op(&conn.storage).await;
            if res.is_err() {
                close_connection(cached).await;
            }
            res
        }
        Err(err) => {
            close_connection(cached).await;
            Err(err)
        }
    }
}

/// Read one document through the cached read connection of `path`, opening it first when the
/// cache holds another file or a stale identity of this one.
async fn load_doc(
    cached: &mut Option<ReadConnection>,
    path: &Path,
    doc_id: &str,
    opens: &Arc<AtomicU64>,
    busy_timeout: Duration,
) -> Result<Option<Vec<u8>>> {
    let doc_id = doc_id.to_owned();
    with_read_connection(cached, path, opens, busy_timeout, move |storage| {
        let doc_id = doc_id.clone();
        Box::pin(async move { read_doc(storage, &doc_id).await })
    })
    .await
}

async fn read_all_blobs(storage: &SqliteDocStorage) -> Result<Vec<(String, String, Vec<u8>)>> {
    let listed = storage.list_blobs().await?;
    let mut out = Vec::with_capacity(listed.len());
    for entry in listed {
        if let Some(rec) = storage.get_blob(&entry.key).await? {
            out.push((rec.key, rec.mime, rec.data));
        }
    }
    Ok(out)
}

async fn read_doc_ids(storage: &SqliteDocStorage) -> Result<Vec<String>> {
    Ok(storage.list_doc_ids().await?)
}

async fn load_all_blobs(
    cached: &mut Option<ReadConnection>,
    path: &Path,
    opens: &Arc<AtomicU64>,
    busy_timeout: Duration,
) -> Result<Vec<(String, String, Vec<u8>)>> {
    with_read_connection(cached, path, opens, busy_timeout, |storage| {
        Box::pin(read_all_blobs(storage))
    })
    .await
}

async fn read_blob(storage: &SqliteDocStorage, key: &str) -> Result<Option<Vec<u8>>> {
    storage
        .get_blob(key)
        .await
        .map(|r| r.map(|rec| rec.data))
        .map_err(anyhow::Error::from)
}

async fn load_blob(
    cached: &mut Option<ReadConnection>,
    path: &Path,
    key: &str,
    opens: &Arc<AtomicU64>,
    busy_timeout: Duration,
) -> Result<Option<Vec<u8>>> {
    let key = key.to_owned();
    with_read_connection(cached, path, opens, busy_timeout, move |storage| {
        let key = key.clone();
        Box::pin(async move { read_blob(storage, &key).await })
    })
    .await
}

async fn list_doc_ids(
    cached: &mut Option<ReadConnection>,
    path: &Path,
    opens: &Arc<AtomicU64>,
    busy_timeout: Duration,
) -> Result<Vec<String>> {
    with_read_connection(cached, path, opens, busy_timeout, |storage| {
        Box::pin(read_doc_ids(storage))
    })
    .await
}

static SQLITE_WORKER: OnceLock<std::result::Result<mpsc::Sender<SqliteWorkerReq>, String>> =
    OnceLock::new();

/// Dedicated single-thread background Tokio worker for read-only SQLite access.
///
/// Opens workspaces through the single authoritative [`SqliteDocStorage::open_read_only`]
/// entry point. Document reads reuse one read-only connection of the current backing and
/// reopen it when the backing changes, the file is replaced, or its last handle is released.
/// When the parent directory itself is read-only and no `-wal`/`-shm` sidecar exists, falls
/// back to [`SqliteDocStorage::open_backup_immutable`] and leaves it as soon as a sidecar appears.
fn sqlite_worker() -> Result<&'static mpsc::Sender<SqliteWorkerReq>> {
    SQLITE_WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel::<SqliteWorkerReq>();
            std::thread::Builder::new()
                .name("affine-desktop-sqlite-ro".into())
                .spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    let mut cached: Option<ReadConnection> = None;
                    while let Ok(req) = rx.recv() {
                        match req {
                            SqliteWorkerReq::OpenWorkspace {
                                path,
                                busy_timeout,
                                reply,
                            } => {
                                let _ =
                                    reply.send(rt.block_on(open_workspace(&path, busy_timeout)));
                            }
                            SqliteWorkerReq::LoadDoc {
                                path,
                                doc_id,
                                opens,
                                busy_timeout,
                                reply,
                            } => {
                                let res = rt.block_on(load_doc(
                                    &mut cached,
                                    &path,
                                    &doc_id,
                                    &opens,
                                    busy_timeout,
                                ));
                                let _ = reply.send(res);
                            }
                            SqliteWorkerReq::ListDocIds {
                                path,
                                opens,
                                busy_timeout,
                                reply,
                            } => {
                                let res = rt.block_on(list_doc_ids(
                                    &mut cached,
                                    &path,
                                    &opens,
                                    busy_timeout,
                                ));
                                let _ = reply.send(res);
                            }
                            SqliteWorkerReq::LoadAllBlobs {
                                path,
                                opens,
                                busy_timeout,
                                reply,
                            } => {
                                let res = rt.block_on(load_all_blobs(
                                    &mut cached,
                                    &path,
                                    &opens,
                                    busy_timeout,
                                ));
                                let _ = reply.send(res);
                            }
                            SqliteWorkerReq::LoadBlob {
                                path,
                                key,
                                opens,
                                busy_timeout,
                                reply,
                            } => {
                                let res = rt.block_on(load_blob(
                                    &mut cached,
                                    &path,
                                    &key,
                                    &opens,
                                    busy_timeout,
                                ));
                                let _ = reply.send(res);
                            }
                            SqliteWorkerReq::Release { opens } => {
                                if cached
                                    .as_ref()
                                    .is_some_and(|c| Arc::ptr_eq(&c.opens, &opens))
                                {
                                    rt.block_on(close_connection(&mut cached));
                                }
                            }
                        }
                    }
                })
                .map(|_| tx)
                .map_err(|e| format!("failed to spawn affine-desktop-sqlite-ro worker thread: {e}"))
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

async fn open_workspace(path: &Path, busy_timeout: Duration) -> Result<WorkspaceOpenPayload> {
    let canonical_path = std::fs::canonicalize(path)
        .with_context(|| format!("canonicalizing SQLite path `{}`", path.display()))?;
    let path_str = canonical_path.to_string_lossy().into_owned();
    let storage =
        SqliteDocStorage::open_read_only_with_busy_timeout(path_str.clone(), busy_timeout);
    let snapshot_res = read_workspace_snapshot(&storage).await;
    storage.close().await;
    match snapshot_res {
        Ok(ok) => Ok(ok),
        Err(err) if is_readonly_shm_error(&err) => {
            let immutable =
                SqliteDocStorage::open_backup_immutable(path_str).map_err(anyhow::Error::from)?;
            let fallback = read_workspace_snapshot(&immutable).await;
            immutable.close().await;
            fallback
        }
        Err(err) => Err(err),
    }
}

/// Releases the worker read connection of a backing once its last handle is dropped.
#[derive(Debug)]
struct BackingLease {
    opens: Arc<AtomicU64>,
}

impl Drop for BackingLease {
    fn drop(&mut self) {
        if let Some(Ok(tx)) = SQLITE_WORKER.get() {
            let _ = tx.send(SqliteWorkerReq::Release {
                opens: self.opens.clone(),
            });
        }
    }
}

/// Backing handle for on-demand lazy CRDT hydration from an on-disk SQLite workspace file.
#[derive(Clone, Debug)]
pub struct SqliteLazyBacking {
    pub path: PathBuf,
    pub space_id: String,
    pub blob_count: usize,
    busy_timeout: Duration,
    lease: Arc<BackingLease>,
}

impl SqliteLazyBacking {
    pub fn new(path: impl Into<PathBuf>, space_id: impl Into<String>, blob_count: usize) -> Self {
        Self::with_busy_timeout(path, space_id, blob_count, DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    pub(crate) fn same_backing(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.lease, &other.lease)
    }

    fn with_busy_timeout(
        path: impl Into<PathBuf>,
        space_id: impl Into<String>,
        blob_count: usize,
        busy_timeout: Duration,
    ) -> Self {
        Self {
            lease: Arc::new(BackingLease {
                opens: Arc::default(),
            }),
            path: path.into(),
            space_id: space_id.into(),
            blob_count,
            busy_timeout,
        }
    }

    /// Number of read connections the worker opened for this backing.
    pub fn read_connection_opens(&self) -> u64 {
        self.lease.opens.load(Ordering::Relaxed)
    }

    /// Read and merge one document's `snapshots` + `updates` from SQLite without writing back.
    pub fn load_doc_update(&self, doc_id: &str) -> Result<Option<Vec<u8>>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        sqlite_worker()?
            .send(SqliteWorkerReq::LoadDoc {
                path: self.path.clone(),
                doc_id: doc_id.to_string(),
                opens: Arc::clone(&self.lease.opens),
                busy_timeout: self.busy_timeout,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("sqlite read-only worker channel closed"))?;
        reply_rx
            .recv()
            .context("receiving sqlite doc hydration reply")?
    }

    pub fn list_doc_ids(&self) -> Result<Vec<String>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        sqlite_worker()?
            .send(SqliteWorkerReq::ListDocIds {
                path: self.path.clone(),
                opens: Arc::clone(&self.lease.opens),
                busy_timeout: self.busy_timeout,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("sqlite read-only worker channel closed"))?;
        reply_rx
            .recv()
            .context("receiving sqlite doc id list reply")?
    }

    pub fn load_all_blobs(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        sqlite_worker()?
            .send(SqliteWorkerReq::LoadAllBlobs {
                path: self.path.clone(),
                opens: Arc::clone(&self.lease.opens),
                busy_timeout: self.busy_timeout,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("sqlite read-only worker channel closed"))?;
        reply_rx
            .recv()
            .context("receiving sqlite blob export reply")?
    }

    /// Read one non-deleted blob from SQLite without writing back.
    pub fn load_blob(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        sqlite_worker()?
            .send(SqliteWorkerReq::LoadBlob {
                path: self.path.clone(),
                key: key.to_string(),
                opens: Arc::clone(&self.lease.opens),
                busy_timeout: self.busy_timeout,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("sqlite read-only worker channel closed"))?;
        reply_rx
            .recv()
            .context("receiving sqlite blob read reply")?
    }
}

/// Summary metrics produced when opening a real SQLite workspace (strictly privacy-safe counts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SqliteLoadStats {
    pub total_docs: usize,
    pub visible_docs: usize,
    pub trashed_docs: usize,
    pub journal_docs: usize,
    pub favorite_docs: usize,
    pub folder_rows: usize,
    pub blob_count: usize,
    pub pending_writebacks: usize,
}

/// Open an existing 5-step-migrated `.affine` / `<spaceId>.db` SQLite workspace in place
/// with zero CRDT writeback and lazy per-document hydration.
pub fn open_sqlite_workspace(path: impl AsRef<Path>) -> Result<(DesktopDocStore, SqliteLoadStats)> {
    open_sqlite_workspace_with_timeout(path.as_ref(), DEFAULT_SQLITE_BUSY_TIMEOUT)
}

fn open_sqlite_workspace_with_timeout(
    path: &Path,
    busy_timeout: Duration,
) -> Result<(DesktopDocStore, SqliteLoadStats)> {
    let path = std::fs::canonicalize(path)
        .with_context(|| format!("canonicalizing SQLite workspace path `{}`", path.display()))?;
    let (reply_tx, reply_rx) = mpsc::channel();
    sqlite_worker()?
        .send(SqliteWorkerReq::OpenWorkspace {
            path: path.clone(),
            busy_timeout,
            reply: reply_tx,
        })
        .map_err(|_| anyhow::anyhow!("sqlite read-only worker channel closed"))?;
    let (space_id, root_bytes, db_tables, userdata, blob_count) = reply_rx
        .recv()
        .context("receiving sqlite workspace open reply")??;

    let client_id =
        try_random_client_id().context("failed to generate CSPRNG client_id for SQLite open")?;

    let mut db = if !root_bytes.is_empty() {
        let root = WorkspaceRootDoc::from_update_v1_readonly(&*space_id, client_id, root_bytes)
            .with_context(|| {
                format!("failed to decode SQLite snapshots/updates for workspace root `{space_id}`")
            })?;
        WorkspaceDb::with_root(root, LOCAL_USER_ID, client_id)
    } else {
        WorkspaceDb::new(space_id.clone(), LOCAL_USER_ID, client_id)
    };
    for (table, bytes) in &db_tables {
        db.load_db_table(*table, bytes).with_context(|| {
            format!(
                "failed to decode SQLite workspace table `{}`",
                table.local_doc_id()
            )
        })?;
    }
    for (table, source_doc_id, bytes) in &userdata {
        db.load_userdata_table_from(*table, source_doc_id, bytes)
            .with_context(|| {
                format!("failed to decode SQLite workspace user table `{source_doc_id}`")
            })?;
    }
    let pending_writebacks = db.pending_updates().len();
    let LoadedWorkspace {
        directory,
        docs,
        folder_rows,
    } = load_workspace(db, client_id)?;

    let mut store = DesktopDocStore {
        workspaces: vec![DesktopWorkspace {
            id: space_id.clone(),
            name: "Local SQLite Workspace".to_string(),
            kind: WorkspaceKind::Local,
        }],
        active_workspace_idx: 0,
        default_full_width: false,
        directory,
        docs,
        folder_rows,
        folder_cache: Default::default(),
        collections: Vec::new(),
        tag_colors: BTreeMap::new(),
        link_graph: LinkGraph::default(),
        search_engine: WeightedSearchEngine::default(),
        next_seq: 1000,
        workspace_buckets: BTreeMap::new(),
        derived: crate::doc_store::DerivedCache::default(),
        wall_clock: None,
        writer: None,
        replica_wake: None,
        frozen_workspace_id: None,
        archive_port: None,
        sqlite_backing: Some(SqliteLazyBacking::with_busy_timeout(
            path,
            space_id,
            blob_count,
            busy_timeout,
        )),
    };
    store.reindex_all();

    let mut visible_docs = 0usize;
    let mut trashed_docs = 0usize;
    let mut journal_docs = 0usize;
    for entry in store.docs.values() {
        if entry.meta.trashed {
            trashed_docs += 1;
        } else {
            visible_docs += 1;
            if entry.meta.journal_date.is_some() {
                journal_docs += 1;
            }
        }
    }
    let favorite_docs = store
        .directory
        .db()
        .favorites()
        .into_iter()
        .filter(|record| {
            record.target.kind == FavoriteKind::Doc
                && store
                    .docs
                    .get(&record.target.id)
                    .is_some_and(|entry| !entry.meta.trashed)
        })
        .count();

    let stats = SqliteLoadStats {
        total_docs: store.docs.len(),
        visible_docs,
        trashed_docs,
        journal_docs,
        favorite_docs,
        folder_rows: store.folder_rows.len(),
        blob_count,
        pending_writebacks,
    };
    Ok((store, stats))
}

#[cfg(test)]
pub(crate) fn open_sqlite_workspace_with_busy_timeout(
    path: &Path,
    busy_timeout: Duration,
) -> Result<(DesktopDocStore, SqliteLoadStats)> {
    open_sqlite_workspace_with_timeout(path, busy_timeout)
}

#[cfg(test)]
mod tests {
    use affine_store::{
        directory::DocMode,
        workspace_db::{DocPropertiesRow, FolderRow, PageIdSource},
    };
    use blocksuite_playground_doc::{
        random_client_id,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::*;

    fn sha256_file(path: &Path) -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        Some(
            crate::draft_store::ContentHash::of_bytes(&bytes)
                .as_str()
                .to_string(),
        )
    }

    #[test]
    fn reopen_observes_external_wal_writes_with_zero_loader_writeback() {
        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-wal-reopen-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("live-wal.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        // 1. Seed initial workspace with doc-1, checkpoint, and close so no -wal remains.
        let mut ws_db = WorkspaceDb::new("ws-wal-test", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-1"),
                "Initial Doc",
                1_764_360_000,
            )
            .unwrap();
        let mut doc1 = PageDocSession::new("doc-1", random_client_id()).unwrap();
        doc1.add_block(
            "root-1",
            BlockSpec::Page {
                title: "Initial Doc".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        doc1.add_block(
            "n1",
            BlockSpec::Note { xywh: None },
            Some("root-1"),
            None,
            2,
        )
        .unwrap();
        doc1.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "v1".into(),
            },
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-wal-test").await.unwrap();
            writer
                .push_update(
                    "ws-wal-test",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_764_360_000,
                )
                .await
                .unwrap();
            writer
                .push_update("doc-1", doc1.encode_update_v1().unwrap(), 1_764_360_001)
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        // 2. First desktop read-only open (before external WAL write).
        let (store1, stats1) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(stats1.pending_writebacks, 0);
        assert!(store1.get_doc("doc-1").is_some());
        assert!(store1.get_doc("doc-2").is_none());
        assert_readonly_editor_and_header(store1);

        // 3. External writer opens the same file in WAL mode and writes doc-2 WITHOUT checkpointing.
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-2"),
                "WAL Fresh Doc",
                1_764_360_500,
            )
            .unwrap();
        let mut doc2 = PageDocSession::new("doc-2", random_client_id()).unwrap();
        doc2.add_block(
            "root-2",
            BlockSpec::Page {
                title: "WAL Fresh Doc".into(),
            },
            None,
            None,
            4,
        )
        .unwrap();
        doc2.add_block(
            "n2",
            BlockSpec::Note { xywh: None },
            Some("root-2"),
            None,
            5,
        )
        .unwrap();
        doc2.add_block(
            "p2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "written-in-wal".into(),
            },
            Some("n2"),
            None,
            6,
        )
        .unwrap();
        let ext_writer = rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer
                .push_update(
                    "ws-wal-test",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_764_360_500,
                )
                .await
                .unwrap();
            writer
                .push_update("doc-2", doc2.encode_update_v1().unwrap(), 1_764_360_501)
                .await
                .unwrap();
            writer
        });
        let wal_path = PathBuf::from(format!("{db_str}-wal"));
        let db_hash_before = sha256_file(&db_path);
        let wal_hash_before = sha256_file(&wal_path);

        // 4. Desktop re-opens the same path — must see doc-2 from live WAL with 0 writeback.
        let (mut store2, stats2) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(stats2.pending_writebacks, 0);
        assert!(
            store2.get_doc("doc-2").is_some(),
            "reopen must observe doc-2 written into live WAL"
        );
        assert!(store2.ensure_doc_hydrated("doc-2").unwrap());
        let snap2 = &store2.get_doc("doc-2").unwrap().snapshot();
        let p2_text = match &snap2.block("p2").unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.as_str(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(p2_text, "written-in-wal");
        assert_eq!(
            sha256_file(&db_path),
            db_hash_before,
            "read-only desktop loader must not mutate main .affine file"
        );
        assert_eq!(
            sha256_file(&wal_path),
            wal_hash_before,
            "read-only desktop loader must not mutate -wal file"
        );

        rt.block_on(async {
            ext_writer.close().await;
        });
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    fn assert_readonly_editor_and_header(store: DesktopDocStore) {
        use ui_tokens::ThemeMode;

        let state =
            crate::DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) =
            crate::editor_host::tests::open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    assert!(shell.state.store.is_readonly_sqlite());
                    let pane = shell.state.split.active();
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    assert!(editor.read(cx).page_readonly());
                    assert!(editor.read(cx).edgeless_readonly());
                })
                .unwrap();
        });
        let click = |id: &str| {
            let at = app.update(|app| {
                handle
                    .update(app, |_, window, _| {
                        let bounds = window.frame_snapshot().elements[id].bounds;
                        ui::point(
                            ui::px(bounds.x + bounds.width / 2.0),
                            ui::px(bounds.y + bounds.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            window.simulate_click(at);
            window.request_frame();
            platform.run_until_parked();
        };
        click("desktop.topbar.more");
        app.update(|app| {
            handle
                .update(app, |_, window, _| {
                    for id in ["rename", "switch_mode", "duplicate", "trash", "favorite"] {
                        let row =
                            &window.frame_snapshot().elements[&format!("desktop.header.menu.{id}")];
                        assert!(!row.interactive, "{id}");
                    }
                })
                .unwrap();
        });
        click("desktop.header.menu.doc_info");
        app.update(|app| {
            handle
                .update(app, |shell, window, _| {
                    let doc = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .unwrap()
                        .to_owned();
                    let frame = window.frame_snapshot();
                    for width in ["standard", "full"] {
                        let id = format!("desktop.header.info.page_width.{width}");
                        assert!(frame.elements.get(&id).is_none_or(|row| !row.interactive));
                    }
                    assert!(
                        !shell
                            .state
                            .store
                            .set_doc_page_width(&doc, crate::doc_store::PageWidth::Full)
                    );
                    assert!(
                        !shell
                            .state
                            .store
                            .set_doc_default_mode(&doc, DocMode::Edgeless)
                    );
                })
                .unwrap();
        });
    }

    #[cfg(unix)]
    #[test]
    fn readonly_dir_rejects_non_empty_wal_without_shm_and_allows_clean_immutable_read() {
        use std::os::unix::fs::PermissionsExt as _;

        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-ro-wal-test");
        if temp_dir.exists() {
            let _ = std::fs::set_permissions(&temp_dir, std::fs::Permissions::from_mode(0o755));
            for sub in ["ro-with-wal", "ro-clean"] {
                let p = temp_dir.join(sub);
                if p.exists() {
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
                }
            }
            let _ = std::fs::remove_dir_all(&temp_dir);
        }
        std::fs::create_dir_all(&temp_dir).unwrap();
        let src_db = temp_dir.join("src.affine");
        let src_str = src_db.to_string_lossy().into_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        // 1. Create checkpointed base DB containing doc-1.
        let mut ws_db = WorkspaceDb::new("ws-ro-wal", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-1"), "Base Doc", 1_764_361_000)
            .unwrap();
        let mut doc1 = PageDocSession::new("doc-1", random_client_id()).unwrap();
        doc1.add_block(
            "root-1",
            BlockSpec::Page {
                title: "Base Doc".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(src_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-ro-wal").await.unwrap();
            writer
                .push_update(
                    "ws-ro-wal",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_764_361_000,
                )
                .await
                .unwrap();
            writer
                .push_update("doc-1", doc1.encode_update_v1().unwrap(), 1_764_361_001)
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        // 2. Copy clean checkpointed DB (no -wal) into a read-only directory (0o555)
        //    and point a symlink from a writable directory to it.
        let ro_clean_dir = temp_dir.join("ro-clean");
        std::fs::create_dir_all(&ro_clean_dir).unwrap();
        let ro_clean_db = ro_clean_dir.join("clean.affine");
        std::fs::copy(&src_db, &ro_clean_db).unwrap();
        let ro_clean_symlink = temp_dir.join("shortcut-clean.affine");
        std::os::unix::fs::symlink(&ro_clean_db, &ro_clean_symlink).unwrap();
        std::fs::set_permissions(&ro_clean_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        for target in [&ro_clean_db, &ro_clean_symlink] {
            let (clean_store, clean_stats) = open_sqlite_workspace(target).unwrap();
            assert_eq!(clean_stats.pending_writebacks, 0);
            assert!(
                clean_store.get_doc("doc-1").is_some(),
                "read-only dir with no -wal must safely open via immutable=1 fallback ({})",
                target.display()
            );
        }

        // 3. Write doc-2 into live WAL without checkpointing, verify writable-dir symlink sees
        //    both doc-1 and doc-2, then copy DB + non-empty -wal (without -shm) into a read-only
        //    directory (0o555) and verify both direct path and symlink return Err.
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-2"),
                "Uncheckpointed WAL Doc",
                1_764_361_500,
            )
            .unwrap();
        let mut doc2 = PageDocSession::new("doc-2", random_client_id()).unwrap();
        doc2.add_block(
            "root-2",
            BlockSpec::Page {
                title: "Uncheckpointed WAL Doc".into(),
            },
            None,
            None,
            2,
        )
        .unwrap();
        let live_writer = rt.block_on(async {
            let writer = SqliteDocStorage::new(src_str.clone());
            writer
                .push_update(
                    "ws-ro-wal",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_764_361_500,
                )
                .await
                .unwrap();
            writer
                .push_update("doc-2", doc2.encode_update_v1().unwrap(), 1_764_361_501)
                .await
                .unwrap();
            writer
        });

        let rw_symlink = temp_dir.join("shortcut-rw-wal.affine");
        std::os::unix::fs::symlink(&src_db, &rw_symlink).unwrap();
        let (mut rw_sym_store, rw_sym_stats) = open_sqlite_workspace(&rw_symlink).unwrap();
        assert_eq!(rw_sym_stats.pending_writebacks, 0);
        assert!(rw_sym_store.get_doc("doc-1").is_some());
        assert!(
            rw_sym_store.get_doc("doc-2").is_some(),
            "writable-dir symlink must read doc-2 from target's live WAL"
        );
        assert!(rw_sym_store.ensure_doc_hydrated("doc-2").unwrap());

        let ro_wal_dir = temp_dir.join("ro-with-wal");
        std::fs::create_dir_all(&ro_wal_dir).unwrap();
        let ro_wal_db = ro_wal_dir.join("with-wal.affine");
        let ro_wal_sidecar = ro_wal_dir.join("with-wal.affine-wal");
        std::fs::copy(&src_db, &ro_wal_db).unwrap();
        std::fs::copy(format!("{src_str}-wal"), &ro_wal_sidecar).unwrap();
        assert!(
            std::fs::metadata(&ro_wal_sidecar).unwrap().len() > 0,
            "copied WAL sidecar must be non-empty"
        );
        let ro_wal_symlink = temp_dir.join("shortcut-ro-wal.affine");
        std::os::unix::fs::symlink(&ro_wal_db, &ro_wal_symlink).unwrap();
        std::fs::set_permissions(&ro_wal_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        for target in [&ro_wal_db, &ro_wal_symlink] {
            let res = open_sqlite_workspace(target);
            assert!(
                res.is_err(),
                "read-only dir with non-empty -wal and no -shm must return Err instead of silently dropping doc-2 via immutable=1 ({})",
                target.display()
            );
        }

        let _ = std::fs::set_permissions(&ro_clean_dir, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::set_permissions(&ro_wal_dir, std::fs::Permissions::from_mode(0o755));
        rt.block_on(async {
            live_writer.close().await;
        });
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn sqlite_favorite_lookup_skips_other_users() {
        use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage.set_space_id("workspace").await.unwrap();
        let table = UserdataTableName::Favorite;
        let alice_id = table.local_doc_id("alice");
        let mut alice = WorkspaceDb::new("workspace", "alice", 11);
        let bytes = alice
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-arch"),
                FavoritePosition::First,
            )
            .unwrap()
            .unwrap();
        storage.push_update(&alice_id, bytes, 1_000).await.unwrap();
        assert!(
            read_userdata_table(&storage, table)
                .await
                .unwrap()
                .is_none()
        );
        storage.close().await;
    }

    #[tokio::test]
    async fn sqlite_userdata_lookup_skips_other_users_except_settings() {
        use affine_store::workspace_db::{DocIntegrationRefRow, SettingsRow};
        use serde_json::json;

        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage.set_space_id("workspace").await.unwrap();

        let mut alice = WorkspaceDb::new("workspace", "alice", 13);
        let ref_bytes = alice
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-alice".into(),
                    integration_type: "readwise".into(),
                    integration_id: "rw-1".into(),
                    ref_meta: json!({"origin": "alice"}),
                },
            )
            .unwrap();
        let settings_bytes = alice
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:theme".into(),
                    value: json!({"mode": "dark"}),
                },
            )
            .unwrap();
        let alice_ref_id = UserdataTableName::DocIntegrationRef.local_doc_id("alice");
        let alice_settings_id = UserdataTableName::Settings.local_doc_id("alice");
        storage
            .push_update(&alice_ref_id, ref_bytes, 1_000)
            .await
            .unwrap();
        storage
            .push_update(&alice_settings_id, settings_bytes, 1_001)
            .await
            .unwrap();

        assert!(
            read_userdata_table(&storage, UserdataTableName::DocIntegrationRef)
                .await
                .unwrap()
                .is_none(),
            "other-user DocIntegrationRef must never fall back"
        );
        let (source_id, _) = read_userdata_table(&storage, UserdataTableName::Settings)
            .await
            .unwrap()
            .expect("Settings may fall back to another user");
        assert_eq!(source_id, alice_settings_id);
        storage.close().await;
    }

    #[test]
    fn open_sqlite_preserves_all_userdata_tables_and_snapshots_legacy_first_write() {
        use affine_store::workspace_db::{
            DocIntegrationRefRow, FavoriteKind, FavoritePosition, FavoriteRef, SettingsRow,
        };
        use serde_json::json;

        let temp_dir = std::env::temp_dir().join(format!(
            "affine-desktop-sqlite-all-userdata-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("all-userdata.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-all-userdata", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-1"), "Doc 1", 1_764_366_000)
            .unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-2"), "Doc 2", 1_764_366_001)
            .unwrap();
        ws_db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:theme".into(),
                    value: json!({"mode": "dark"}),
                },
            )
            .unwrap();
        ws_db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-1"),
                FavoritePosition::First,
            )
            .unwrap();
        ws_db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-legacy".into(),
                    integration_type: "readwise".into(),
                    integration_id: "rw-legacy".into(),
                    ref_meta: json!({"origin": "legacy"}),
                },
            )
            .unwrap();
        let mut pending = ws_db.drain_pending_updates();

        let mut other_user = WorkspaceDb::new("ws-all-userdata", "alice", random_client_id());
        other_user
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-alice".into(),
                    integration_type: "calendar".into(),
                    integration_id: "cal-alice".into(),
                    ref_meta: json!({"origin": "alice"}),
                },
            )
            .unwrap();
        pending.extend(other_user.drain_pending_updates());

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-all-userdata").await.unwrap();
            for (idx, upd) in pending.into_iter().enumerate() {
                writer
                    .push_update(&upd.doc_id, upd.update, 1_764_366_000 + idx as i64)
                    .await
                    .unwrap();
            }
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let (mut store, stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(stats.pending_writebacks, 0);
        assert!(store.collections.is_empty());

        let db = store.directory.db();
        assert_eq!(
            db.userdata_table(UserdataTableName::Settings)
                .unwrap()
                .get_row::<SettingsRow>("workspace:theme")
                .unwrap()
                .unwrap()
                .value,
            json!({"mode": "dark"})
        );
        assert_eq!(
            db.favorites()
                .into_iter()
                .map(|r| r.target)
                .collect::<Vec<_>>(),
            vec![FavoriteRef::new(FavoriteKind::Doc, "doc-1")]
        );
        let refs = db
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .expect("DocIntegrationRef table must be loaded")
            .list_rows::<DocIntegrationRefRow>()
            .unwrap();
        assert_eq!(
            refs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["ref-legacy"]
        );

        // First write on each legacy `local-user` userdata table must emit a full snapshot under
        // `LOCAL_USER_ID` so reloading from that single update keeps both legacy and new rows.
        let db = store.directory.db_mut();
        let settings_upd = db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:extra".into(),
                    value: json!(true),
                },
            )
            .unwrap();
        let fav_upd = db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-2"),
                FavoritePosition::Last,
            )
            .unwrap()
            .unwrap();
        let ref_upd = db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-new".into(),
                    integration_type: "calendar".into(),
                    integration_id: "cal-new".into(),
                    ref_meta: json!({"origin": "new"}),
                },
            )
            .unwrap();

        let mut cold = WorkspaceDb::new("ws-all-userdata", LOCAL_USER_ID, random_client_id());
        cold.load_userdata_table(UserdataTableName::Settings, &settings_upd)
            .unwrap();
        cold.load_userdata_table(UserdataTableName::Favorite, &fav_upd)
            .unwrap();
        cold.load_userdata_table(UserdataTableName::DocIntegrationRef, &ref_upd)
            .unwrap();

        let cold_settings = cold.userdata_table(UserdataTableName::Settings).unwrap();
        assert!(
            cold_settings
                .get_row::<SettingsRow>("workspace:theme")
                .unwrap()
                .is_some()
        );
        assert!(
            cold_settings
                .get_row::<SettingsRow>("editor:extra")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            cold.favorites()
                .into_iter()
                .map(|r| r.target)
                .collect::<Vec<_>>(),
            vec![
                FavoriteRef::new(FavoriteKind::Doc, "doc-1"),
                FavoriteRef::new(FavoriteKind::Doc, "doc-2"),
            ]
        );
        let cold_refs = cold
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .unwrap()
            .list_rows::<DocIntegrationRefRow>()
            .unwrap();
        assert_eq!(
            cold_refs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["ref-legacy", "ref-new"]
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_reads_db_prefixed_folders_doc_properties_and_local_user_favorites() {
        use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-db-tables-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("db-tables.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-db-tables", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-edgeless-journal"),
                "Daily Board",
                1_764_362_000,
            )
            .unwrap();
        ws_db
            .upsert_db_row(
                WorkspaceDbTableName::Folders,
                &FolderRow {
                    id: "folder-1".into(),
                    parent_id: None,
                    data: "Synthetic Folder".into(),
                    folder_type: "folder".into(),
                    index: "a0".into(),
                },
            )
            .unwrap();
        ws_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: "doc-edgeless-journal".into(),
                    primary_mode: Some("edgeless".into()),
                    edgeless_color_theme: None,
                    journal: Some("2026-11-28".into()),
                    page_width: Some("fullWidth".into()),
                    is_template: None,
                    integration_type: None,
                    created_by: None,
                    updated_by: None,
                    custom_fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let mut pending = ws_db.drain_pending_updates();
        // `0.27.5` keeps the favorites of a local workspace under the `__local__` user.
        let favorites = [
            FavoriteRef::new(FavoriteKind::Folder, "folder-1"),
            FavoriteRef::new(FavoriteKind::Doc, "doc-edgeless-journal"),
        ];
        let mut user_db = WorkspaceDb::new("ws-db-tables", "__local__", random_client_id());
        for target in &favorites {
            user_db
                .place_favorite(target, FavoritePosition::Last)
                .unwrap();
        }
        pending.extend(user_db.drain_pending_updates());
        assert!(
            pending
                .iter()
                .any(|u| u.doc_id == WorkspaceDbTableName::Folders.local_doc_id()),
            "Folders table update must be stored under db$folders"
        );
        assert!(
            pending
                .iter()
                .any(|u| u.doc_id == WorkspaceDbTableName::DocProperties.local_doc_id()),
            "DocProperties table update must be stored under db$docProperties"
        );

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-db-tables").await.unwrap();
            for (idx, upd) in pending.into_iter().enumerate() {
                writer
                    .push_update(&upd.doc_id, upd.update, 1_764_362_000 + idx as i64)
                    .await
                    .unwrap();
            }
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let (store, stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(stats.pending_writebacks, 0);
        assert_eq!(
            stats.folder_rows, 1,
            "open_sqlite_workspace must load db$folders rows"
        );
        assert_eq!(
            stats.journal_docs, 1,
            "open_sqlite_workspace must load journal flags from db$docProperties"
        );
        let doc = store.get_doc("doc-edgeless-journal").unwrap();
        assert_eq!(doc.meta.default_mode, DocMode::Edgeless);
        assert_eq!(doc.meta.page_width, Some(crate::doc_store::PageWidth::Full));
        assert_eq!(doc.meta.journal_date.as_deref(), Some("2026-11-28"));
        assert!(doc.meta.is_favorite);
        assert_eq!(stats.favorite_docs, 1);
        assert_eq!(store.views().favorites, favorites);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_fails_with_table_name_when_doc_properties_corrupted() {
        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-corrupt-props-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("corrupt-props.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-corrupt-props", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-valid"),
                "Valid Page",
                1_764_363_000,
            )
            .unwrap();
        ws_db
            .upsert_db_row(
                WorkspaceDbTableName::Folders,
                &FolderRow {
                    id: "folder-valid".into(),
                    parent_id: None,
                    data: "Valid Folder".into(),
                    folder_type: "folder".into(),
                    index: "a0".into(),
                },
            )
            .unwrap();
        ws_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: "doc-valid".into(),
                    primary_mode: Some("page".into()),
                    edgeless_color_theme: None,
                    journal: Some("2026-11-28".into()),
                    page_width: None,
                    is_template: None,
                    integration_type: None,
                    created_by: None,
                    updated_by: None,
                    custom_fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let pending = ws_db.drain_pending_updates();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-corrupt-props").await.unwrap();
            for (idx, upd) in pending.into_iter().enumerate() {
                writer
                    .push_update(&upd.doc_id, upd.update, 1_764_363_000 + idx as i64)
                    .await
                    .unwrap();
            }
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        // Baseline valid workspace opens cleanly with 1 page, 1 folder, 1 journal.
        let (_, ok_stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(ok_stats.total_docs, 1);
        assert_eq!(ok_stats.folder_rows, 1);
        assert_eq!(ok_stats.journal_docs, 1);

        // Corrupt `db$docProperties` bytes; opening must return Err naming `db$docProperties`
        // rather than swallowing the decode failure and falling back to an empty workspace.
        let props_doc_id = WorkspaceDbTableName::DocProperties.local_doc_id();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer
                .push_update(
                    &props_doc_id,
                    vec![0xFF, 0xFF, 0x00, 0xFE, 0xCA, 0xBE],
                    1_764_363_999,
                )
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let err = match open_sqlite_workspace(&db_path) {
            Ok((_, stats)) => {
                panic!("corrupted db$docProperties must return Err, not Ok with stats {stats:?}")
            }
            Err(err) => err,
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("db$docProperties"),
            "error message must identify corrupted table `db$docProperties`, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_preserves_valid_empty_root_workspace_id_with_zero_pages() {
        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-empty-root-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("empty-root.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-empty-root-id", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        let root_update = ws_db.root().encode_update_v1().unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-empty-root-id").await.unwrap();
            writer
                .push_update("ws-empty-root-id", root_update, 1_764_364_000)
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let (store, stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(
            store.active_workspace().id,
            "ws-empty-root-id",
            "valid 0-page empty root must preserve its workspace id"
        );
        assert_eq!(
            stats.total_docs, 0,
            "empty root workspace must have 0 pages"
        );
        assert!(store.visible_docs().is_empty());
        assert!(
            store.get_doc("ws-empty-root-id").is_none(),
            "workspace root doc must never leak into ordinary document list"
        );
        assert_eq!(stats.pending_writebacks, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_projects_root_workspace_avatar_once() {
        use blocksuite_playground_doc::crdt_v1::new_doc_session;
        use y_octo::{
            Any, DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig,
            SessionValue, TypeTarget, YTypeKind,
        };

        let temp_dir = std::env::temp_dir().join(format!(
            "affine-desktop-sqlite-root-avatar-test-{}-{}",
            std::process::id(),
            random_client_id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("root-avatar.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-root-avatar", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        let avatar = affine_store::blob::compute_blob_key(b"synthetic avatar");
        let mut root: DocSession<()> = new_doc_session(
            DocOptions::from_identity(random_client_id(), "ws-root-avatar".to_owned()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        root.apply_update_v1(&ws_db.root().encode_update_v1().unwrap())
            .unwrap();
        let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).unwrap());
        root.begin_tx(SessionTxOrigin::Untracked).unwrap();
        for (key, value) in [("name", "Design Lab"), ("avatar", avatar.as_str())] {
            root.map_set(
                &meta,
                key.to_owned(),
                SessionValue::Any(Any::String(value.to_owned())),
            )
            .unwrap();
        }
        root.commit_tx().unwrap();
        let root_update = root.encode_update_v1().unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-root-avatar").await.unwrap();
            writer
                .push_update("ws-root-avatar", root_update, 1_764_364_000)
                .await
                .unwrap();
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let (store, _) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(
            store.derived.active_workspace_avatar_key.as_deref(),
            Some(avatar.as_str())
        );
        assert_eq!(store.derived.workspace_avatar_generation, 1);
        assert_eq!(store.active_workspace().name, "Design Lab");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_fails_with_doc_id_when_compacted_root_snapshot_is_truncated() {
        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-trunc-root-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("trunc-root.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let mut ws_db = WorkspaceDb::new("ws-trunc-root", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-keep"),
                "Surviving Page",
                1_764_365_000,
            )
            .unwrap();
        let valid_root_bytes = ws_db.root().encode_update_v1().unwrap();
        let mut doc_keep = PageDocSession::new("doc-keep", random_client_id()).unwrap();
        doc_keep
            .add_block(
                "rk",
                BlockSpec::Page {
                    title: "Surviving Page".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-trunc-root").await.unwrap();
            writer
                .push_update("ws-trunc-root", valid_root_bytes.clone(), 1_764_365_000)
                .await
                .unwrap();
            writer
                .push_update(
                    "doc-keep",
                    doc_keep.encode_update_v1().unwrap(),
                    1_764_365_001,
                )
                .await
                .unwrap();
            // Compact `ws-trunc-root` from `updates` into `snapshots`, then truncate its snapshot.
            let compacted = writer.get_doc("ws-trunc-root").await.unwrap().unwrap();
            let truncated = valid_root_bytes[..valid_root_bytes.len().min(3)].to_vec();
            assert!(
                writer
                    .set_doc_snapshot(&affine_store::sqlite::DocRecord {
                        doc_id: "ws-trunc-root".to_string(),
                        bin: truncated,
                        timestamp: compacted.timestamp,
                    })
                    .await
                    .unwrap()
            );
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let err = match open_sqlite_workspace(&db_path) {
            Ok((store, stats)) => panic!(
                "truncated root snapshot must return Err, not Ok (ws={}, total_docs={})",
                store.active_workspace().id,
                stats.total_docs
            ),
            Err(err) => err,
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("ws-trunc-root"),
            "error message must name corrupted candidate doc_id `ws-trunc-root`, got: {msg}"
        );
        assert!(
            msg.contains("snapshots"),
            "error message must name SQLite snapshots/updates source, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn lazy_doc_entry_stays_unloaded_across_cold_open_reindex_search_backup_and_hydrates_on_demand()
    {
        let temp_dir = std::env::temp_dir().join("affine-desktop-sqlite-lazy-doc-entry-test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("lazy-docs.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let mut ws_db = WorkspaceDb::new("ws-lazy-test", "local-user", random_client_id());
        ws_db.initialize_meta().unwrap();
        let mut updates = Vec::new();
        for i in 0..16usize {
            let doc_id = format!("doc-{i:02}");
            let title = format!("Lazy Doc {i:02}");
            ws_db
                .create_page(
                    PageIdSource::Explicit(&doc_id),
                    &title,
                    1_764_360_000 + i as i64,
                )
                .unwrap();
            let mut page = PageDocSession::new(&doc_id, random_client_id()).unwrap();
            page.add_block(
                &format!("root-{i}"),
                BlockSpec::Page { title },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                &format!("note-{i}"),
                BlockSpec::Note { xywh: None },
                Some(&format!("root-{i}")),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                &format!("para-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Body text {i:02}"),
                },
                Some(&format!("note-{i}")),
                None,
                3,
            )
            .unwrap();
            updates.push((doc_id, page.encode_update_v1().unwrap()));
        }

        rt.block_on(async {
            let writer = SqliteDocStorage::new(db_str.clone());
            writer.connect().await.unwrap();
            writer.set_space_id("ws-lazy-test").await.unwrap();
            writer
                .push_update(
                    "ws-lazy-test",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_764_360_000,
                )
                .await
                .unwrap();
            for (idx, (doc_id, bytes)) in updates.iter().enumerate() {
                writer
                    .push_update(doc_id, bytes.clone(), 1_764_360_001 + idx as i64)
                    .await
                    .unwrap();
            }
            writer.checkpoint().await.unwrap();
            writer.close().await;
        });

        let (mut store, stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(stats.total_docs, 16);
        assert_eq!(
            store.loaded_session_count(),
            0,
            "cold open must not materialize PageDocSession for unopened docs"
        );
        let unloaded = store.get_doc("doc-00").unwrap();
        assert!(!unloaded.is_loaded());
        assert_eq!(unloaded.session_instance_id(), 0);
        assert!(unloaded.try_session().is_none());
        assert!(unloaded.snapshot().root.is_none());
        assert_eq!(
            PageDocSession::new("empty", 1)
                .unwrap()
                .encode_update_v1()
                .unwrap(),
            [0, 0],
            "unloaded empty V1 update encoding [0, 0] must match an empty PageDocSession"
        );

        store.reindex_all();
        let hits = store.search_docs("Lazy Doc", 10);
        assert_eq!(hits.len(), 10);
        let backup = store.export_workspace_backup(1_764_360_100).unwrap();
        assert!(!backup.bytes.is_empty());
        assert_eq!(
            store.loaded_session_count(),
            0,
            "reindex_all, search_docs, and backup export must not materialize unloaded docs"
        );

        assert_eq!(store.ensure_doc_hydrated("doc-00"), Ok(true));
        assert_eq!(store.loaded_session_count(), 1);
        let hydrated = store.get_doc("doc-00").unwrap();
        assert!(hydrated.is_loaded());
        assert!(hydrated.is_hydrated());
        assert!(hydrated.session_instance_id() >= 1);
        assert!(hydrated.snapshot().root.is_some());
        assert!(
            hydrated
                .snapshot()
                .root
                .as_ref()
                .unwrap()
                .walk()
                .any(|node| matches!(
                    &node.content,
                    BlockContent::Paragraph { text, .. } if text.plain == "Body text 00"
                ))
        );
        assert!(
            store
                .append_paragraph("doc-00", "Appended paragraph", 1_764_360_200)
                .is_some()
        );
        assert_eq!(store.loaded_session_count(), 1);

        let (_, doc01_update) = &updates[1];
        assert!(store.apply_stored_doc_update("doc-01", doc01_update));
        assert_eq!(store.loaded_session_count(), 2);
        let merged = store.get_doc("doc-01").unwrap();
        assert!(merged.is_loaded());
        assert!(merged.is_hydrated());
        assert!(
            merged
                .snapshot()
                .root
                .as_ref()
                .unwrap()
                .walk()
                .any(|node| matches!(
                    &node.content,
                    BlockContent::Paragraph { text, .. } if text.plain == "Body text 01"
                ))
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn open_sqlite_workspace_stats_match_views_without_building_views_and_loads_fallback_settings()
    {
        let temp_dir = std::env::temp_dir().join(format!(
            "affine-desktop-sqlite-stats-and-prefix-{}-{}",
            std::process::id(),
            random_client_id()
        ));
        std::fs::create_dir(&temp_dir).unwrap();
        let db_path = temp_dir.join("stats.affine");
        let db_str = db_path.to_string_lossy().into_owned();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let mut ws_db = WorkspaceDb::new("ws-stats", "custom-owner", random_client_id());
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-vis"), "Visible", 1_764_360_000)
            .unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-journal"),
                "Journal",
                1_764_360_001,
            )
            .unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-trashed-journal"),
                "Trashed Journal",
                1_764_360_002,
            )
            .unwrap();
        ws_db
            .trash_page("doc-trashed-journal", 1_764_360_003)
            .unwrap();
        ws_db
            .create_page(
                PageIdSource::Explicit("doc-dup-pk"),
                "Dup PK",
                1_764_360_004,
            )
            .unwrap();

        // Corrupt row (non-string id) and duplicate PK rows where higher PK must win.
        let props_doc = y_octo::DocOptions::from_identity(99, "db$docProperties".into()).build();
        for (pk, fields) in [
            (
                "doc-journal",
                vec![
                    ("id", y_octo::Any::String("doc-journal".into())),
                    ("journal", y_octo::Any::String("2026-12-19".into())),
                ],
            ),
            (
                "doc-trashed-journal",
                vec![
                    ("id", y_octo::Any::String("doc-trashed-journal".into())),
                    ("journal", y_octo::Any::String("2026-12-18".into())),
                ],
            ),
            (
                "pk-corrupt",
                vec![
                    ("id", y_octo::Any::Integer(12345)),
                    ("primaryMode", y_octo::Any::String("edgeless".into())),
                ],
            ),
            (
                "pk-1",
                vec![
                    ("id", y_octo::Any::String("doc-dup-pk".into())),
                    ("primaryMode", y_octo::Any::String("page".into())),
                ],
            ),
            (
                "pk-2",
                vec![
                    ("id", y_octo::Any::String("doc-dup-pk".into())),
                    ("primaryMode", y_octo::Any::String("edgeless".into())),
                    ("pageWidth", y_octo::Any::String("fullWidth".into())),
                ],
            ),
        ] {
            let mut map = props_doc.get_or_create_map(pk).unwrap();
            for (field, val) in fields {
                map.insert(field.into(), val).unwrap();
            }
        }
        let props_bin = props_doc
            .encode_state_as_update_v1(&Default::default())
            .unwrap();

        // Favorites table with visible doc, trashed doc, missing doc, and folder.
        ws_db
            .place_favorite(
                &affine_store::workspace_db::FavoriteRef::new(FavoriteKind::Doc, "doc-vis"),
                affine_store::workspace_db::FavoritePosition::Last,
            )
            .unwrap();
        ws_db
            .place_favorite(
                &affine_store::workspace_db::FavoriteRef::new(
                    FavoriteKind::Doc,
                    "doc-trashed-journal",
                ),
                affine_store::workspace_db::FavoritePosition::Last,
            )
            .unwrap();
        ws_db
            .place_favorite(
                &affine_store::workspace_db::FavoriteRef::new(FavoriteKind::Doc, "doc-missing"),
                affine_store::workspace_db::FavoritePosition::Last,
            )
            .unwrap();
        ws_db
            .place_favorite(
                &affine_store::workspace_db::FavoriteRef::new(FavoriteKind::Folder, "folder-1"),
                affine_store::workspace_db::FavoritePosition::Last,
            )
            .unwrap();

        let settings_doc =
            y_octo::DocOptions::from_identity(100, "userdata$custom-owner$settings".into()).build();
        {
            let mut map = settings_doc.get_or_create_map("theme").unwrap();
            map.insert("id".into(), y_octo::Any::String("theme".into()))
                .unwrap();
            map.insert("value".into(), y_octo::Any::String("dark".into()))
                .unwrap();
        }
        let settings_bin = settings_doc
            .encode_state_as_update_v1(&Default::default())
            .unwrap();
        let fav_bin = ws_db
            .userdata_table(UserdataTableName::Favorite)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let root_bin = ws_db.root().encode_update_v1().unwrap();

        rt.block_on(async {
            let storage = SqliteDocStorage::new(&db_str);
            storage.connect().await.unwrap();
            storage.set_space_id("ws-stats").await.unwrap();
            storage
                .push_update("ws-stats", root_bin, 1_764_360_010)
                .await
                .unwrap();
            storage
                .push_update(
                    &WorkspaceDbTableName::DocProperties.local_doc_id(),
                    props_bin,
                    1_764_360_010,
                )
                .await
                .unwrap();
            storage
                .push_update(
                    &UserdataTableName::Favorite.local_doc_id(LOCAL_USER_ID),
                    fav_bin,
                    1_764_360_010,
                )
                .await
                .unwrap();
            storage
                .push_update(
                    "userdata$custom-owner$settings",
                    settings_bin,
                    1_764_360_010,
                )
                .await
                .unwrap();
            storage.close().await;
        });

        let (store, stats) = open_sqlite_workspace(&db_path).unwrap();
        assert_eq!(
            store.derived_work().view_builds,
            0,
            "cold open must compute SqliteLoadStats without triggering DocViews::build"
        );
        assert_eq!(stats.total_docs, 4);
        assert_eq!(stats.visible_docs, store.visible_docs().len());
        assert_eq!(stats.trashed_docs, store.trashed_docs().len());
        assert_eq!(stats.journal_docs, store.journal_docs().len());
        assert_eq!(stats.favorite_docs, store.favorite_docs().len());
        assert_eq!(stats.visible_docs, 3);
        assert_eq!(stats.trashed_docs, 1);
        assert_eq!(stats.journal_docs, 1);
        assert_eq!(stats.favorite_docs, 1);
        let dup_meta = &store.get_doc("doc-dup-pk").unwrap().meta;
        assert_eq!(dup_meta.default_mode, DocMode::Edgeless);
        assert_eq!(dup_meta.page_width, Some(crate::doc_store::PageWidth::Full));
        assert!(
            store
                .directory
                .db()
                .userdata_table(UserdataTableName::Settings)
                .is_some(),
            "lazy userdata$ prefix lookup must load fallback custom-owner settings"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
