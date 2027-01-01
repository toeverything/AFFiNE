//! Single-thread Tokio background worker and read-only connection cache for SQLite workspaces.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use affine_store::{
    sqlite::{ListedBlob, SqliteDocStorage},
    workspace_db::{UserdataTableName, WorkspaceDbTableName},
};
use anyhow::{Context as _, Result};

use super::read_workspace_snapshot;

/// The stored state that opening a workspace reads: its ID, root, `db$` tables, `userdata$`
/// tables with their source document IDs, and blob count.
pub(super) type WorkspaceOpenPayload = (
    String,
    Vec<u8>,
    Vec<(WorkspaceDbTableName, Vec<u8>)>,
    Vec<(UserdataTableName, String, Vec<u8>)>,
    usize,
);

pub(super) enum SqliteWorkerReq {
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
        Err(err) if !conn.immutable && !has_sidecar(&canonical) && is_readonly_shm_error(&err) => {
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

pub(super) async fn read_listed_blobs(
    storage: &SqliteDocStorage,
    listed: &mut [ListedBlob],
) -> Result<Vec<(String, String, Vec<u8>)>> {
    affine_client::sort_slice_by(listed, |a, b| a.key.cmp(&b.key));
    let mut out = Vec::with_capacity(listed.len());
    for entry in listed.iter() {
        if let Some(rec) = storage.get_blob(&entry.key).await? {
            out.push((rec.key, rec.mime, rec.data));
        }
    }
    Ok(out)
}

async fn read_all_blobs(storage: &SqliteDocStorage) -> Result<Vec<(String, String, Vec<u8>)>> {
    let mut listed = storage.list_blobs().await?;
    read_listed_blobs(storage, &mut listed).await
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

pub(super) fn release_backing(opens: &Arc<AtomicU64>) {
    if let Some(Ok(tx)) = SQLITE_WORKER.get() {
        let _ = tx.send(SqliteWorkerReq::Release {
            opens: opens.clone(),
        });
    }
}

/// Dedicated single-thread background Tokio worker for read-only SQLite access.
///
/// Opens workspaces through the single authoritative [`SqliteDocStorage::open_read_only`]
/// entry point. Document reads reuse one read-only connection of the current backing and
/// reopen it when the backing changes, the file is replaced, or its last handle is released.
/// When the parent directory itself is read-only and no `-wal`/`-shm` sidecar exists, falls
/// back to [`SqliteDocStorage::open_backup_immutable`] and leaves it as soon as a sidecar appears.
pub(super) fn sqlite_worker() -> Result<&'static mpsc::Sender<SqliteWorkerReq>> {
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
        Err(err) if !has_sidecar(&canonical_path) && is_readonly_shm_error(&err) => {
            let immutable =
                SqliteDocStorage::open_backup_immutable(path_str).map_err(anyhow::Error::from)?;
            let fallback = read_workspace_snapshot(&immutable).await;
            immutable.close().await;
            fallback
        }
        Err(err) => Err(err),
    }
}
