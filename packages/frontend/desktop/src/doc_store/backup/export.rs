//! Export of every document and stored file of the active workspace.
//!
//! [`WorkspaceExport::start`] copies what the memory holds, on the UI thread. The rest runs on
//! any thread: it reads the pages that are not in memory from the store and writes the file.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use blocksuite_playground_doc::{crdt_v1::read_validated_snapshot_v1, read::PageSnapshot};

use super::{DesktopDocStore, emit_db_records};
#[cfg(not(target_family = "wasm"))]
use super::{WorkspaceBackup, sanitize_backup_stem, stream_blobs_to_storage};

/// Most pages that one read of the store holds in memory.
const READ_BATCH: usize = 32;

/// Most files that one read of the store holds in memory.
#[cfg(not(target_family = "wasm"))]
const FILE_BATCH: usize = 4;

/// The store of the pages that a shell does not hold in memory.
pub(super) enum StoredPages {
    /// No store: the memory holds the whole workspace.
    None,
    /// The read-only file of the workspace.
    #[cfg(not(target_family = "wasm"))]
    File(crate::sqlite_loader::SqliteLazyBacking),
    /// The live database of the bound replica.
    #[cfg(not(target_family = "wasm"))]
    Replica(affine_client::LiveDocLease),
}

impl StoredPages {
    /// Read the content of `ids`. A page that the store does not hold is absent.
    pub(super) fn read(&self, ids: &[String]) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        match self {
            Self::None => Ok(BTreeMap::new()),
            #[cfg(not(target_family = "wasm"))]
            Self::File(file) => ids
                .iter()
                .filter_map(|id| match file.load_doc_update(id) {
                    Ok(bytes) => Some(Ok((id.clone(), bytes?))),
                    Err(error) => Some(Err(error)),
                })
                .collect(),
            #[cfg(not(target_family = "wasm"))]
            Self::Replica(lease) => lease
                .read_docs(ids)
                .map_err(|error| anyhow::anyhow!("Cannot read the stored documents: {error}")),
        }
    }
}

/// Decode the content of a page that the workspace lists. A page without a page root is an error
/// too: no editor can show it, so nobody can tell what it lost.
pub(super) fn read_page(doc_id: &str, bytes: &[u8]) -> anyhow::Result<PageSnapshot> {
    let page = read_page_content(doc_id, bytes)?;
    anyhow::ensure!(page.root.is_some(), "Document {doc_id} has no page root");
    Ok(page)
}

/// Decode the content of a document. A document without content or with incomplete content is an
/// error.
pub(super) fn read_page_content(doc_id: &str, bytes: &[u8]) -> anyhow::Result<PageSnapshot> {
    anyhow::ensure!(
        !bytes.is_empty() && bytes != [0, 0],
        "Document {doc_id} has no local content"
    );
    read_validated_snapshot_v1(doc_id, bytes)
        .with_context(|| format!("Cannot decode document {doc_id}"))
}

/// The content of the active workspace at the start of an export.
pub(crate) struct WorkspaceExport {
    space_id: String,
    name: String,
    /// The workspace root, the tables, and the pages in memory.
    docs: Vec<(String, Vec<u8>)>,
    /// The pages that the workspace lists.
    pages: BTreeSet<String>,
    /// The pages that only the store holds.
    cold: Vec<String>,
    stored: StoredPages,
    /// The files of a local workspace, which only the host can read.
    #[cfg(not(target_family = "wasm"))]
    local_files: Option<crate::workbench::StoredBlobReader>,
}

impl WorkspaceExport {
    pub(crate) fn start(store: &mut DesktopDocStore) -> anyhow::Result<Self> {
        let ws = store.active_workspace();
        let (space_id, name) = (ws.id.clone(), ws.name.clone());
        let mut doc_ids: BTreeSet<String> = store.docs.keys().cloned().collect();
        let mut pages = doc_ids.clone();
        let mut docs = Vec::new();
        let now = store.writer_now();
        let in_session = store.with_session(now, |session| {
            let store_err = |e: anyhow::Error| affine_client::ClientError::Store(e.to_string());
            let dir = session.directory().lock_directory();
            emit_db_records(&space_id, dir.db(), &mut |id, bytes| {
                docs.push((id, bytes));
                Ok(())
            })
            .map_err(store_err)?;
            pages.extend((dir.db().root().list_pages_shared()?.iter()).map(|page| page.id.clone()));
            drop(dir);
            doc_ids.extend(pages.iter().cloned());
            doc_ids.extend(session.open_doc_revisions().map(|(id, _)| id.to_owned()));
            doc_ids.retain(|id| match session.doc_update_v1(id) {
                Some(bytes) => {
                    docs.push((id.clone(), bytes));
                    false
                }
                None => true,
            });
            Ok(())
        });
        match in_session {
            Some(result) => result.map_err(|e| anyhow::anyhow!("{e}"))?,
            None => emit_db_records(&space_id, store.directory.db(), &mut |id, bytes| {
                docs.push((id, bytes));
                Ok(())
            })?,
        }
        let stored = store.stored_pages();
        let has_store = !matches!(stored, StoredPages::None);
        let mut cold = Vec::new();
        for id in doc_ids {
            let Some(entry) = store.docs.get(&id) else {
                // The replica can list a page before the shell does.
                #[cfg(not(target_family = "wasm"))]
                if matches!(stored, StoredPages::Replica(_)) && pages.contains(&id) {
                    cold.push(id);
                }
                continue;
            };
            if entry.is_hydrated() || (!has_store && entry.is_loaded()) {
                docs.push((id, entry.encode_update_v1()?));
            } else {
                cold.push(id);
            }
        }
        Ok(Self {
            space_id,
            name,
            docs,
            pages,
            cold,
            stored,
            #[cfg(not(target_family = "wasm"))]
            local_files: None,
        })
    }

    /// Whether the memory holds every page, so that no database of the export has the files.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn needs_local_files(&self) -> bool {
        matches!(self.stored, StoredPages::None)
    }

    /// Take the stored files of a full backup from `files`.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn set_local_files(&mut self, files: Option<crate::workbench::StoredBlobReader>) {
        self.local_files = files;
    }

    /// Give every document to `emit`. A page without valid stored content fails the export.
    /// A page that a read-only file lists but does not hold stays absent, as in that file.
    fn emit_docs(
        &mut self,
        mut emit: impl FnMut(String, Vec<u8>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut emitted: BTreeSet<String> = self.docs.iter().map(|(id, _)| id.clone()).collect();
        #[cfg(not(target_family = "wasm"))]
        let is_replica = matches!(self.stored, StoredPages::Replica(_));
        #[cfg(target_family = "wasm")]
        let is_replica = false;
        for (id, bytes) in self.docs.drain(..) {
            // The replica can hold a page that waits for its content or that lost its root.
            if is_replica && self.pages.contains(&id) {
                read_page(&id, &bytes)?;
            }
            emit(id, bytes)?;
        }
        #[cfg(not(target_family = "wasm"))]
        let can_miss_pages = matches!(self.stored, StoredPages::File(_));
        #[cfg(target_family = "wasm")]
        let can_miss_pages = false;
        for batch in self.cold.chunks(READ_BATCH) {
            let mut stored = self.stored.read(batch)?;
            for id in batch {
                let bytes = match stored.remove(id) {
                    None if can_miss_pages => continue,
                    bytes => bytes.unwrap_or_default(),
                };
                read_page(id, &bytes)?;
                emit(id.clone(), bytes)?;
            }
        }
        emitted.extend(self.cold.drain(..));
        #[cfg(not(target_family = "wasm"))]
        if let StoredPages::File(file) = &self.stored {
            for id in file.list_doc_ids()? {
                if !emitted.contains(&id)
                    && let Some(bytes) = file.load_doc_update(&id)?
                {
                    emit(id, bytes)?;
                }
            }
        }
        Ok(())
    }

    /// Return the workspace ID, its name, and every document.
    pub(crate) fn into_updates(
        mut self,
    ) -> anyhow::Result<(String, String, Vec<(String, Vec<u8>)>)> {
        let mut updates = Vec::new();
        self.emit_docs(|id, bytes| {
            updates.push((id, bytes));
            Ok(())
        })?;
        Ok((self.space_id, self.name, updates))
    }

    /// Write a `.affine` file. With `extra_blobs`, the file also holds every stored file and these
    /// files of the editors. Without them it holds no file.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn into_backup(
        mut self,
        extra_blobs: Option<&BTreeMap<String, Vec<u8>>>,
        now_ms: i64,
    ) -> anyhow::Result<WorkspaceBackup> {
        let nonce = blocksuite_playground_doc::try_random_client_id()?;
        let path = std::env::temp_dir().join(format!("affine-export-{nonce:x}.affine"));
        let bytes = write_backup_sqlite(&path, &mut self, extra_blobs, now_ms)
            .and_then(|()| Ok(std::fs::read(&path)?));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
        let stem = sanitize_backup_stem(&self.name, &self.space_id);
        Ok(WorkspaceBackup {
            filename: format!("{stem}.affine"),
            bytes: bytes?,
        })
    }
}

/// Write the documents of `export` and its files into a new database at `path`.
#[cfg(not(target_family = "wasm"))]
fn write_backup_sqlite(
    path: &std::path::Path,
    export: &mut WorkspaceExport,
    extra_blobs: Option<&BTreeMap<String, Vec<u8>>>,
    now_ms: i64,
) -> anyhow::Result<()> {
    use affine_store::sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // The connection pool starts its task on the runtime.
    let storage =
        runtime.block_on(async { SqliteDocStorage::new(path.to_string_lossy().into_owned()) });
    let timestamp = millis_to_naive_utc(now_ms);
    let written = (|| {
        runtime.block_on(async {
            storage.connect().await?;
            storage.set_space_id(&export.space_id).await
        })?;
        export.emit_docs(|doc_id, bin| {
            let record = DocRecord {
                doc_id,
                bin,
                timestamp,
            };
            runtime.block_on(storage.set_doc_snapshot(&record))?;
            Ok(())
        })?;
        if let Some(extra) = extra_blobs {
            match &export.stored {
                StoredPages::Replica(lease) => {
                    runtime.block_on(copy_replica_blobs(&storage, lease, extra))
                }
                StoredPages::File(file) => {
                    runtime.block_on(stream_blobs_to_storage(&storage, Some(&file.path), extra))
                }
                StoredPages::None => {
                    if let Some(read) = export.local_files.take() {
                        read(&mut |key, data| {
                            if !extra.contains_key(&key) {
                                let mime = "application/octet-stream".into();
                                runtime.block_on(storage.set_blob(SetBlob { key, data, mime }))?;
                            }
                            Ok(())
                        })?;
                    }
                    runtime.block_on(stream_blobs_to_storage(&storage, None, extra))
                }
            }?;
        }
        runtime.block_on(storage.checkpoint())?;
        Ok(())
    })();
    runtime.block_on(storage.close());
    written
}

/// Copy every file of the live replica database, and the files that only the editors hold.
#[cfg(not(target_family = "wasm"))]
async fn copy_replica_blobs(
    dst: &affine_store::sqlite::SqliteDocStorage,
    replica: &affine_client::LiveDocLease,
    extra_blobs: &BTreeMap<String, Vec<u8>>,
) -> anyhow::Result<()> {
    use affine_store::sqlite::SetBlob;

    let cannot_read = |error| anyhow::anyhow!("Cannot read the stored files: {error}");
    let keys = replica.blob_keys().map_err(cannot_read)?;
    for batch in keys.chunks(FILE_BATCH) {
        for (key, (mime, data)) in replica.read_blobs(batch).map_err(cannot_read)? {
            dst.set_blob(SetBlob { key, data, mime }).await?;
        }
    }
    let stored: BTreeSet<String> = keys.into_iter().collect();
    for (key, data) in extra_blobs.iter().filter(|(key, _)| !stored.contains(*key)) {
        dst.set_blob(SetBlob {
            key: key.clone(),
            data: data.clone(),
            mime: "application/octet-stream".into(),
        })
        .await?;
    }
    Ok(())
}
