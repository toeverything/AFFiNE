//! Full local `.affine` SQLite workspace backup export for [`DesktopDocStore`].

use std::collections::{BTreeMap, BTreeSet};

use affine_store::workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb};
use anyhow::Context as _;
use blocksuite_playground_doc::{
    crdt_v1::{merge_crdt_updates_v1, read_validated_snapshot_v1, validate_crdt_snapshot_v1},
    read::{BlockContent, PageSnapshot},
};

use super::DesktopDocStore;

/// The documents, the blobs (`key`, `mime`, `bytes`), and the shell bucket of a local copy.
pub(crate) struct LocalCopySnapshot {
    pub(crate) docs: Vec<(String, Vec<u8>)>,
    pub(crate) blobs: Vec<(String, String, Vec<u8>)>,
    pub(crate) bucket: super::WorkspaceBucket,
}

fn merge_copy_updates(doc_id: &str, updates: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
    let segments: Vec<_> = updates.iter().map(Vec::as_slice).collect();
    merge_crdt_updates_v1(&segments).with_context(|| format!("Cannot merge document {doc_id}"))
}

fn copy_table_update(
    doc_id: &str,
    memory: Option<&affine_store::workspace_db::YjsTableDoc>,
    disk: Option<Vec<u8>>,
) -> anyhow::Result<Option<Vec<u8>>> {
    let memory = memory.map(|table| table.encode_update_v1()).transpose()?;
    let updates: Vec<_> = [memory, disk].into_iter().flatten().collect();
    if updates.is_empty() {
        return Ok(None);
    }
    let bytes = merge_copy_updates(doc_id, &updates)?;
    validate_crdt_snapshot_v1(&bytes)
        .with_context(|| format!("Cannot decode document {doc_id}"))?;
    Ok(Some(bytes))
}

/// Add the blob keys that the images and attachments of `snapshot` refer to.
fn collect_blob_keys(snapshot: &PageSnapshot, keys: &mut BTreeSet<String>) {
    for node in snapshot.root.iter().chain(&snapshot.detached) {
        for block in node.walk() {
            if let BlockContent::Image { source_id, .. }
            | BlockContent::Attachment { source_id, .. } = &block.content
                && !source_id.is_empty()
            {
                keys.insert(source_id.clone());
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceBackup {
    pub filename: String,
    pub bytes: Vec<u8>,
}

impl DesktopDocStore {
    pub fn export_workspace_updates(
        &mut self,
    ) -> anyhow::Result<(String, String, Vec<(String, Vec<u8>)>)> {
        let mut updates = Vec::new();
        let (space_id, workspace_name) = self.stream_workspace_updates(|id, bytes| {
            updates.push((id, bytes));
            Ok(())
        })?;
        Ok((space_id, workspace_name, updates))
    }

    fn stream_workspace_updates(
        &mut self,
        mut emit: impl FnMut(String, Vec<u8>) -> anyhow::Result<()>,
    ) -> anyhow::Result<(String, String)> {
        let ws = self.active_workspace();
        let (space_id, workspace_name) = (ws.id.clone(), ws.name.clone());
        let mut doc_ids: BTreeSet<String> = self.docs.keys().cloned().collect();
        let mut emitted = BTreeSet::new();
        let now = self.writer_now();
        let extra = if let Some(res) = self.with_session(now, |session| {
            let store_err = |e: anyhow::Error| affine_client::ClientError::Store(e.to_string());
            let dir = session.directory().lock_directory();
            emit_db_records(&space_id, dir.db(), &mut |id, bytes| {
                emitted.insert(id.clone());
                emit(id, bytes)
            })
            .map_err(store_err)?;
            drop(dir);
            doc_ids.extend(session.open_doc_revisions().map(|(id, _)| id.to_owned()));
            let mut extra = Vec::new();
            for id in &doc_ids {
                if let Some(bytes) = session.doc_update_v1(id) {
                    emitted.insert(id.clone());
                    emit(id.clone(), bytes).map_err(store_err)?;
                } else {
                    extra.push(id.clone());
                }
            }
            Ok(extra)
        }) {
            res.map_err(|e| anyhow::anyhow!("{e}"))?
        } else {
            emit_db_records(&space_id, self.directory.db(), &mut |id, bytes| {
                emitted.insert(id.clone());
                emit(id, bytes)
            })?;
            doc_ids.into_iter().collect()
        };
        for id in extra {
            if let Some(bytes) = self.export_local_doc_bytes(&id)? {
                emitted.insert(id.clone());
                emit(id, bytes)?;
            }
        }
        self.stream_sqlite_backing_records(&emitted, &mut emit)?;
        Ok((space_id, workspace_name))
    }

    fn export_local_doc_bytes(&self, doc_id: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(entry) = self.docs.get(doc_id) else {
            return Ok(None);
        };
        if !entry.is_hydrated() {
            #[cfg(not(target_family = "wasm"))]
            if let Some(backing) = &self.sqlite_backing
                && let Some(bytes) = backing.load_doc_update(doc_id)?
            {
                return Ok(Some(bytes));
            }
        }
        Ok(Some(entry.session.encode_update_v1()?))
    }

    fn stream_sqlite_backing_records(
        &self,
        existing: &BTreeSet<String>,
        emit: &mut impl FnMut(String, Vec<u8>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        #[cfg(target_family = "wasm")]
        let _ = (existing, emit);
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = &self.sqlite_backing {
            for doc_id in backing.list_doc_ids()? {
                if !existing.contains(&doc_id)
                    && let Some(bytes) = backing.load_doc_update(&doc_id)?
                {
                    emit(doc_id, bytes)?;
                }
            }
        }
        Ok(())
    }

    pub fn export_workspace_backup(&mut self, now_ms: i64) -> anyhow::Result<WorkspaceBackup> {
        self.export_workspace_backup_with_blobs(&BTreeMap::new(), now_ms)
    }

    /// Export a full backup: every document and every blob of the workspace.
    pub fn export_workspace_backup_with_blobs(
        &mut self,
        extra_blobs: &BTreeMap<String, Vec<u8>>,
        now_ms: i64,
    ) -> anyhow::Result<WorkspaceBackup> {
        self.export_backup(Some(extra_blobs), now_ms)
    }

    /// Export a quick backup: every document of the workspace and no blob.
    pub fn export_quick_workspace_backup(
        &mut self,
        now_ms: i64,
    ) -> anyhow::Result<WorkspaceBackup> {
        self.export_backup(None, now_ms)
    }

    fn export_backup(
        &mut self,
        extra_blobs: Option<&BTreeMap<String, Vec<u8>>>,
        now_ms: i64,
    ) -> anyhow::Result<WorkspaceBackup> {
        #[cfg(target_family = "wasm")]
        {
            let _ = (extra_blobs, now_ms);
            anyhow::bail!("full SQLite workspace backup is only supported on native builds")
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let ws = self.active_workspace();
            let (space_id, stem) = (ws.id.clone(), sanitize_backup_stem(&ws.name, &ws.id));
            let nonce = blocksuite_playground_doc::try_random_client_id()?;
            let path = std::env::temp_dir().join(format!("affine-export-{nonce:x}.affine"));
            let backing_path = self.sqlite_backing.as_ref().map(|b| b.path.clone());
            let path_ref = path.as_path();
            let space_ref = space_id.as_str();
            let bp = backing_path.as_deref();
            let (tx, rx) = std::sync::mpsc::sync_channel::<Option<(String, Vec<u8>)>>(1);
            let write_res = std::thread::scope(|scope| {
                let worker = scope.spawn(move || {
                    write_backup_sqlite(path_ref, space_ref, bp, extra_blobs, now_ms, rx)
                });
                let stream_res = self.stream_workspace_updates(|id, bin| {
                    tx.send(Some((id, bin)))
                        .map_err(|_| anyhow::anyhow!("backup export worker stopped"))
                });
                if stream_res.is_ok() {
                    let _ = tx.send(None);
                }
                drop(tx);
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("backup export worker panicked"))??;
                stream_res
            });
            let bytes_res = write_res.and_then(|_| Ok(std::fs::read(&path)?));
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
            Ok(WorkspaceBackup {
                filename: format!("{stem}.affine"),
                bytes: bytes_res?,
            })
        }
    }

    /// Read the stored state of every document of the active workspace: the root, the `db$*`
    /// and `userdata$*` tables, and each page, trashed pages included.
    ///
    /// Fails with a [`BlobCheckBlocked`] when the content of a document is not known in full: a
    /// cloud workspace that is not synced, a document that the session still loads, or a page
    /// without stored state.
    pub(crate) fn blob_reference_sources(&mut self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
        let cloud = self.active_workspace().kind == super::WorkspaceKind::Cloud;
        let space_id = self.active_workspace().id.clone();
        let mut ids: BTreeSet<String> = self.docs.keys().cloned().collect();
        let mut sources = BTreeMap::new();
        let mut loading = 0usize;
        let now = self.writer_now();
        let bound = self.with_session(now, |session| {
            if cloud && session.sync_status() != affine_client::WorkspaceSyncStatus::Synced {
                return Ok(false);
            }
            {
                let dir = session.directory().lock_directory();
                let store = |e: anyhow::Error| affine_client::ClientError::Store(e.to_string());
                emit_db_records(&space_id, dir.db(), &mut |id, bytes| {
                    sources.insert(id, bytes);
                    Ok(())
                })
                .map_err(store)?;
            }
            ids.extend(session.open_doc_revisions().map(|(id, _)| id.to_owned()));
            ids.retain(|id| {
                if session.is_doc_loading(id) {
                    loading += 1;
                    return false;
                }
                match session.doc_update_v1(id) {
                    Some(bytes) => {
                        sources.insert(id.clone(), bytes);
                        false
                    }
                    None => true,
                }
            });
            Ok(true)
        });
        let bound = match bound.transpose().map_err(|e| anyhow::anyhow!("{e}"))? {
            Some(true) => true,
            Some(false) => return Err(BlobCheckBlocked::NotSynced.into()),
            None => {
                emit_db_records(&space_id, self.directory.db(), &mut |id, bytes| {
                    sources.insert(id, bytes);
                    Ok(())
                })?;
                false
            }
        };
        if cloud && !bound {
            return Err(BlobCheckBlocked::NotSynced.into());
        }
        if loading > 0 {
            return Err(BlobCheckBlocked::Loading(loading).into());
        }
        let mut missing = 0usize;
        for id in ids {
            if let Some(entry) = self.docs.get(&id)
                && (entry.is_hydrated()
                    || (!bound
                        && entry.hydration == super::DocHydrationState::Unchecked
                        && !self.has_readonly_sqlite_backing()))
            {
                sources.insert(id, entry.session.encode_update_v1()?);
                continue;
            }
            #[cfg(not(target_family = "wasm"))]
            if let Some(backing) = &self.sqlite_backing
                && let Some(bytes) = backing.load_doc_update(&id)?
            {
                sources.insert(id, bytes);
                continue;
            }
            missing += 1;
        }
        if missing > 0 {
            return Err(BlobCheckBlocked::Missing(missing).into());
        }
        let existing: BTreeSet<String> = sources.keys().cloned().collect();
        let mut sources: Vec<_> = sources.into_iter().collect();
        self.stream_sqlite_backing_records(&existing, &mut |id, bytes| {
            sources.push((id, bytes));
            Ok(())
        })?;
        Ok(sources)
    }
}

/// Why the content of the workspace is not known in full, so that no blob reference check can
/// run now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlobCheckBlocked {
    /// The cloud workspace is not synced.
    NotSynced,
    /// The session still loads this many documents.
    Loading(usize),
    /// This many pages have no stored state.
    Missing(usize),
}

impl std::fmt::Display for BlobCheckBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSynced => f.write_str("This workspace is not synced."),
            Self::Loading(count) => write!(f, "{count} documents are still loading."),
            Self::Missing(count) => write!(f, "{count} documents have no stored state yet."),
        }
    }
}

impl std::error::Error for BlobCheckBlocked {}

impl DesktopDocStore {
    /// Record keys of `candidates` found in any top-level map or sequence of `doc_id`.
    ///
    /// Fails closed if `bytes` does not decode in full or a top-level root reads as neither.
    pub fn collect_doc_blob_keys(
        doc_id: &str,
        bytes: &[u8],
        candidates: &BTreeSet<String>,
        found: &mut BTreeSet<String>,
    ) -> anyhow::Result<()> {
        use y_octo::{DocOptions, Update};

        if bytes.is_empty() || bytes == [0, 0] {
            return Ok(());
        }
        let mut doc = DocOptions::from_identity(0, String::new())
            .auto_gc(false)
            .build();
        Update::decode_v1(bytes)
            .and_then(|update| doc.apply_update(update))
            .with_context(|| format!("Cannot decode document {doc_id}"))?;
        anyhow::ensure!(
            !doc.has_pending_updates(),
            "Document {doc_id} is not complete"
        );
        for root in doc.keys() {
            // A root keeps keyed values or a sequence. A root that reads as neither fails
            // the check, so no reference stays hidden.
            let values = if doc.root_has_sequence_content(&root) {
                doc.get_or_create_array(&root).map(|array| array.iter())
            } else {
                doc.get_map(&root).map(|map| map.values())
            };
            let values =
                values.with_context(|| format!("Cannot read {root} of document {doc_id}"))?;
            for value in values {
                collect_candidate_strings(&value, candidates, found, 0)
                    .with_context(|| format!("Cannot read document {doc_id}"))?;
            }
        }
        Ok(())
    }

    /// Return the keys of `candidates` that a document of `sources` refers to.
    ///
    /// A key counts as referenced when any string in a top-level map of any document holds it:
    /// the workspace avatar and every other `meta` field, each block of any flavour (with
    /// `prop:sourceId` of images and attachments), and each row of the `db$*` and `userdata$*`
    /// tables. A document that does not decode in full fails the whole check.
    pub(crate) fn referenced_blob_keys(
        sources: &[(String, Vec<u8>)],
        candidates: &BTreeSet<String>,
    ) -> anyhow::Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for (doc_id, bytes) in sources {
            Self::collect_doc_blob_keys(doc_id, bytes, candidates, &mut found)?;
        }
        Ok(found)
    }
}

const MAX_VALUE_DEPTH: usize = 64;

fn collect_candidate_strings(
    value: &y_octo::Value,
    candidates: &BTreeSet<String>,
    found: &mut BTreeSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        depth <= MAX_VALUE_DEPTH,
        "A document nests values deeper than {MAX_VALUE_DEPTH} levels"
    );
    match value {
        y_octo::Value::Any(any) => collect_candidate_any(any, candidates, found, depth),
        y_octo::Value::Map(map) => map
            .values()
            .try_for_each(|v| collect_candidate_strings(&v, candidates, found, depth + 1)),
        y_octo::Value::Array(array) => array
            .iter()
            .try_for_each(|v| collect_candidate_strings(&v, candidates, found, depth + 1)),
        _ => Ok(()),
    }
}

fn collect_candidate_any(
    any: &y_octo::Any,
    candidates: &BTreeSet<String>,
    found: &mut BTreeSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        depth <= MAX_VALUE_DEPTH,
        "A document nests values deeper than {MAX_VALUE_DEPTH} levels"
    );
    match any {
        y_octo::Any::String(text) if candidates.contains(text) => {
            found.insert(text.clone());
            Ok(())
        }
        y_octo::Any::Object(object) => object
            .values()
            .try_for_each(|v| collect_candidate_any(v, candidates, found, depth + 1)),
        y_octo::Any::Array(values) => values
            .iter()
            .try_for_each(|v| collect_candidate_any(v, candidates, found, depth + 1)),
        _ => Ok(()),
    }
}

fn emit_db_records(
    space_id: &str,
    db: &WorkspaceDb,
    emit: &mut impl FnMut(String, Vec<u8>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    emit(space_id.to_owned(), db.root().encode_update_v1()?)?;
    for &table in WORKSPACE_DB_TABLE_NAMES {
        if let Some(doc) = db.db_table(table) {
            emit(table.local_doc_id(), doc.encode_update_v1()?)?;
        }
    }
    for &table in USERDATA_TABLE_NAMES {
        if let Some(doc) = db.userdata_table(table) {
            emit(table.local_doc_id(db.user_id()), doc.encode_update_v1()?)?;
        }
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn sanitize_backup_stem(name: &str, fallback: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|ch| match ch {
            c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => c,
            c if c.is_whitespace() => '-',
            _ => '_',
        })
        .collect();
    while stem.contains("--") {
        stem = stem.replace("--", "-");
    }
    let trimmed = stem.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(not(target_family = "wasm"))]
fn write_backup_sqlite(
    path: &std::path::Path,
    space_id: &str,
    backing_path: Option<&std::path::Path>,
    extra_blobs: Option<&BTreeMap<String, Vec<u8>>>,
    now_ms: i64,
    rx: std::sync::mpsc::Receiver<Option<(String, Vec<u8>)>>,
) -> anyhow::Result<()> {
    use affine_store::sqlite::{DocRecord, SqliteDocStorage, millis_to_naive_utc};

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let storage = SqliteDocStorage::new(path.to_string_lossy().into_owned());
        storage.connect().await?;
        let timestamp = millis_to_naive_utc(now_ms);
        let res = async {
            storage.set_space_id(space_id).await?;
            let mut committed = false;
            for msg in rx {
                let Some((doc_id, bin)) = msg else {
                    committed = true;
                    break;
                };
                let rec = DocRecord {
                    doc_id,
                    bin,
                    timestamp,
                };
                storage.set_doc_snapshot(&rec).await?;
            }
            if committed {
                if let Some(extra) = extra_blobs {
                    stream_blobs_to_storage(&storage, backing_path, extra).await?;
                }
                storage.checkpoint().await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        storage.close().await;
        res
    })
}

#[cfg(not(target_family = "wasm"))]
async fn stream_blobs_to_storage(
    dst: &affine_store::sqlite::SqliteDocStorage,
    backing_path: Option<&std::path::Path>,
    extra_blobs: &BTreeMap<String, Vec<u8>>,
) -> anyhow::Result<()> {
    use affine_store::sqlite::{SetBlob, SqliteDocStorage};

    let mut overridden = BTreeSet::<&str>::new();
    let put = |key, data, mime| dst.set_blob(SetBlob { key, data, mime });
    if let Some(src_path) = backing_path {
        let path_str = std::fs::canonicalize(src_path)
            .with_context(|| format!("canonicalizing SQLite path `{}`", src_path.display()))?
            .to_string_lossy()
            .into_owned();
        let mut src = SqliteDocStorage::open_read_only(path_str.clone());
        let listed = match src.list_blobs().await {
            Ok(listed) => Ok(listed),
            Err(err) => {
                src.close().await;
                let msg = format!("{err:#}").to_ascii_lowercase();
                anyhow::ensure!(
                    msg.contains("readonly database") || msg.contains("unable to open database"),
                    "{err}"
                );
                src = SqliteDocStorage::open_backup_immutable(path_str)?;
                src.list_blobs().await.map_err(anyhow::Error::from)
            }
        };
        let copy_res = async {
            for entry in listed? {
                if let Some((key, data)) = extra_blobs.get_key_value(&entry.key) {
                    overridden.insert(key.as_str());
                    put(entry.key, data.clone(), entry.mime).await?;
                } else if let Some(r) = src.get_blob(&entry.key).await? {
                    put(r.key, r.data, r.mime).await?;
                }
            }
            anyhow::Ok(())
        }
        .await;
        src.close().await;
        copy_res?;
    }
    for (key, data) in extra_blobs {
        if !overridden.contains(key.as_str()) {
            put(key.clone(), data.clone(), "application/octet-stream".into()).await?;
        }
    }
    Ok(())
}

impl DesktopDocStore {
    pub(crate) fn allocate_unique_local_copy_id(&self, base_workspace_id: &str) -> String {
        std::iter::once(format!("{base_workspace_id}-local"))
            .chain((2u64..).map(|n| format!("{base_workspace_id}-local-{n}")))
            .find(|c| self.workspaces.iter().all(|ws| ws.id != *c))
            .unwrap_or_default()
    }

    /// Snapshot every document and blob of `shell_workspace_id` for a local copy.
    ///
    /// The copy merges the shell state, the documents that `source_session` holds, and the
    /// SQLite file of the active workspace. A document that no view opened thus keeps its stored
    /// content, and a document that only the SQLite file holds is copied too. A document or blob
    /// that does not read or decode stops the snapshot with an error.
    pub(crate) fn snapshot_workspace_for_local_copy(
        &self,
        shell_workspace_id: &str,
        local_copy_id: &str,
        source_session: &affine_client::WorkspaceSession,
        shell_blobs: BTreeMap<String, Vec<u8>>,
    ) -> anyhow::Result<LocalCopySnapshot> {
        anyhow::ensure!(
            self.active_workspace().id == shell_workspace_id,
            "The workspace is no longer open"
        );
        let mut bucket = super::WorkspaceBucket::empty_for_workspace(local_copy_id)
            .ok_or_else(|| anyhow::anyhow!("no random source for the local copy"))?;
        bucket.folder_rows = self.folder_rows.clone();
        bucket.collections = self.collections.clone();
        bucket.tag_colors = self.tag_colors.clone();
        bucket.link_graph = self.link_graph.clone();

        let mut stored_docs = BTreeMap::<String, Vec<u8>>::new();
        let mut blobs: BTreeMap<String, (String, Vec<u8>)> = BTreeMap::new();
        #[cfg(not(target_family = "wasm"))]
        if let Some(stored) = &self.sqlite_backing {
            anyhow::ensure!(
                stored.space_id == shell_workspace_id,
                "The stored workspace does not match this account and workspace"
            );
            for doc_id in stored
                .list_doc_ids()
                .context("Cannot list stored documents")?
            {
                if let Some(bytes) = stored
                    .load_doc_update(&doc_id)
                    .with_context(|| format!("Cannot read document {doc_id}"))?
                {
                    stored_docs.insert(doc_id, bytes);
                }
            }
            for (key, mime, data) in stored
                .load_all_blobs()
                .context("Cannot read stored files")?
            {
                blobs.insert(key, (mime, data));
            }
        }
        for (key, data) in shell_blobs {
            blobs
                .entry(key)
                .or_insert_with(|| ("application/octet-stream".to_owned(), data));
        }

        let db = bucket.directory.db_mut();
        let mut docs = Vec::new();
        {
            let session_dir = source_session.directory().lock_directory();
            let (primary, fallback) = (session_dir.db(), self.directory.db());
            let mut roots = vec![primary.root().encode_update_v1()?];
            roots.extend(stored_docs.remove(shell_workspace_id));
            let root = merge_copy_updates(shell_workspace_id, &roots)?;
            validate_crdt_snapshot_v1(&root).context("Cannot decode the workspace root")?;
            db.apply_remote_root_update(&root)?;
            for &table in WORKSPACE_DB_TABLE_NAMES {
                let id = table.local_doc_id();
                let mem = primary.db_table(table).or_else(|| fallback.db_table(table));
                if let Some(bytes) = copy_table_update(&id, mem, stored_docs.remove(&id))? {
                    db.load_db_table(table, &bytes)?;
                    docs.push((id, bytes));
                }
            }
            let local_uid = db.user_id().to_owned();
            for &table in USERDATA_TABLE_NAMES {
                let (local_id, cloud_id) = (
                    table.local_doc_id(&local_uid),
                    table.local_doc_id(primary.user_id()),
                );
                let mem = primary
                    .userdata_table(table)
                    .or_else(|| fallback.userdata_table(table));
                let disk = stored_docs
                    .remove(&cloud_id)
                    .or_else(|| stored_docs.remove(&local_id));
                if let Some(bytes) = copy_table_update(&local_id, mem, disk)? {
                    db.load_userdata_table(table, &bytes)?;
                    docs.push((local_id, bytes));
                }
            }
        }
        for (id, entry) in &self.docs {
            if db.root().get_page(id)?.is_none() {
                db.create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(id),
                    &entry.meta.title,
                    entry.meta.updated_at_ms.max(1),
                )?;
            }
        }
        let db = bucket.directory.into_db();
        let loaded = super::load::load_workspace(db, super::try_random_client_id()?)?;
        bucket.directory = loaded.directory;
        bucket.docs = loaded.docs;
        if self.has_readonly_sqlite_backing() {
            bucket.folder_rows = loaded.folder_rows;
        }

        let mut updates = BTreeMap::<String, Vec<Vec<u8>>>::new();
        for (doc_id, _) in source_session.open_doc_revisions() {
            let bytes = source_session
                .doc_update_v1(doc_id)
                .with_context(|| format!("Cannot encode document {doc_id}"))?;
            updates.entry(doc_id.to_owned()).or_default().push(bytes);
        }

        for (doc_id, bytes) in stored_docs {
            if doc_id.starts_with("db$") || doc_id.starts_with("userdata$") {
                validate_crdt_snapshot_v1(&bytes)
                    .with_context(|| format!("Cannot decode document {doc_id}"))?;
                docs.push((doc_id, bytes));
            } else {
                updates.entry(doc_id).or_default().push(bytes);
            }
        }

        let mut blob_keys = BTreeSet::new();
        for id in bucket.docs.keys() {
            updates.entry(id.clone()).or_default();
        }
        let local_ready = !self.has_readonly_sqlite_backing();
        for (doc_id, entry) in &self.docs {
            if entry.is_hydrated()
                || (entry.hydration == super::DocHydrationState::Unchecked && local_ready)
            {
                updates
                    .entry(doc_id.clone())
                    .or_default()
                    .push(entry.session.encode_update_v1()?);
            }
        }
        for (doc_id, updates) in updates {
            let bytes = merge_copy_updates(&doc_id, &updates)?;
            anyhow::ensure!(bytes != [0, 0], "Document {doc_id} has no local content");
            let snapshot = read_validated_snapshot_v1(&doc_id, &bytes)
                .with_context(|| format!("Cannot decode document {doc_id}"))?;
            collect_blob_keys(&snapshot, &mut blob_keys);
            if let Some(entry) = bucket.docs.get_mut(&doc_id) {
                if let Some(source) = self.docs.get(&doc_id) {
                    entry.meta = source.meta.clone();
                }
                entry.session.apply_remote_update_v1(&bytes)?;
                entry.revision = entry.session.revision();
                super::populate_note_and_surface_ids(entry, &snapshot);
                entry.snapshot = snapshot;
                entry.hydration = super::DocHydrationState::Hydrated;
            }
            docs.push((doc_id, bytes));
        }
        for key in &blob_keys {
            if let (Some(r), Some(d)) = (
                source_session.blob_record(key),
                source_session.blob_bytes(key),
            ) {
                blobs.insert(key.clone(), (r.mime_type.clone(), d.to_vec()));
            }
            anyhow::ensure!(blobs.contains_key(key), "Cannot read file {key}");
        }
        // Encode the root last: it now also registers the pages that the copy created.
        let root_bin = bucket.directory.db().root().encode_update_v1()?;
        docs.insert(0, (local_copy_id.to_owned(), root_bin));
        let _ = bucket.directory.db_mut().drain_pending_updates();
        let blobs = blobs.into_iter().map(|(k, (m, d))| (k, m, d)).collect();
        Ok(LocalCopySnapshot {
            docs,
            blobs,
            bucket,
        })
    }

    pub(crate) fn append_local_workspace_with_bucket(
        &mut self,
        id: String,
        name: String,
        bucket: super::WorkspaceBucket,
    ) -> usize {
        let index = self.workspaces.len();
        let kind = super::WorkspaceKind::Local;
        self.workspaces
            .push(super::DesktopWorkspace { id, name, kind });
        self.workspace_buckets.insert(index, bucket);
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_doc_blob_keys_reads_map_and_sequence_roots_and_rejects_bad_frames() {
        use y_octo::{Any, DocOptions};

        let candidates = BTreeSet::from(["blob-map".to_owned(), "blob-seq".to_owned()]);
        let map_bytes = {
            let doc = DocOptions::from_identity(1, String::new()).build();
            let mut root = doc.get_or_create_map("meta").unwrap();
            root.insert("avatar".into(), Any::String("blob-map".into()))
                .unwrap();
            doc.encode_update_v1().unwrap()
        };
        let seq_bytes = {
            let doc = DocOptions::from_identity(2, String::new()).build();
            let mut arr = doc.get_or_create_array("items").unwrap();
            arr.insert(0, Any::String("blob-seq".into())).unwrap();
            doc.encode_update_v1().unwrap()
        };
        let found = DesktopDocStore::referenced_blob_keys(
            &[
                ("map-doc".to_owned(), map_bytes),
                ("seq-doc".to_owned(), seq_bytes),
            ],
            &candidates,
        )
        .unwrap();
        assert_eq!(found, candidates);
        assert!(
            DesktopDocStore::referenced_blob_keys(
                &[("bad".to_owned(), vec![1, 2, 3])],
                &candidates,
            )
            .is_err()
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn streaming_backup_preserves_docs_tables_blobs_and_mime_overrides() {
        use affine_store::{
            sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc},
            workspace_db::PageIdSource,
        };
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
            try_random_client_id,
        };

        const NOW: i64 = 1_764_370_000;
        let nonce = try_random_client_id().unwrap();
        let src_path = std::env::temp_dir().join(format!("affine-stream-src-{nonce:x}.affine"));
        let dst_path = std::env::temp_dir().join(format!("affine-stream-dst-{nonce:x}.affine"));
        let quick_path = std::env::temp_dir().join(format!("affine-stream-quick-{nonce:x}.affine"));

        let mut db = WorkspaceDb::new("ws-stream", "u-stream", 11);
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit("doc-live"), "Live Page", NOW)
            .unwrap();
        db.create_page(
            PageIdSource::Explicit("doc-unhydrated"),
            "Unhydrated Page",
            NOW,
        )
        .unwrap();
        let root_bin = db.root().encode_update_v1().unwrap();
        let make_page = |id: &str, text: &str| {
            let mut page = PageDocSession::new(id, 12).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: id.to_owned(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.to_owned(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.encode_update_v1().unwrap()
        };
        let live_bin = make_page("doc-live", "live body");
        let unhydrated_bin = make_page("doc-unhydrated", "unhydrated body");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ts = millis_to_naive_utc(NOW);
        rt.block_on(async {
            let storage = SqliteDocStorage::new(src_path.to_string_lossy().into_owned());
            storage.connect().await?;
            storage.set_space_id("ws-stream").await?;
            for (doc_id, bin) in [
                ("ws-stream", root_bin),
                ("doc-live", live_bin),
                ("doc-unhydrated", unhydrated_bin.clone()),
            ] {
                storage
                    .set_doc_snapshot(&DocRecord {
                        doc_id: doc_id.to_owned(),
                        bin,
                        timestamp: ts,
                    })
                    .await?;
            }
            storage
                .set_blob(SetBlob {
                    key: "blob-backing".into(),
                    data: b"webp-bytes".to_vec(),
                    mime: "image/webp".into(),
                })
                .await?;
            storage
                .set_blob(SetBlob {
                    key: "blob-override".into(),
                    data: b"old-png".to_vec(),
                    mime: "image/png".into(),
                })
                .await?;
            storage.checkpoint().await?;
            storage.close().await;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();

        let (mut store, _) = crate::sqlite_loader::open_sqlite_workspace(&src_path).unwrap();
        assert!(store.ensure_doc_hydrated("doc-live").unwrap());
        let extra = BTreeMap::from([
            ("blob-override".to_owned(), b"new-png-bytes".to_vec()),
            ("blob-extra".to_owned(), b"extra-bytes".to_vec()),
        ]);
        let full = store
            .export_workspace_backup_with_blobs(&extra, NOW + 100)
            .unwrap();
        let quick = store.export_quick_workspace_backup(NOW + 200).unwrap();
        std::fs::write(&dst_path, &full.bytes).unwrap();
        std::fs::write(&quick_path, &quick.bytes).unwrap();

        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&dst_path).unwrap();
        assert!(reopened.ensure_doc_hydrated("doc-live").unwrap());
        assert!(reopened.ensure_doc_hydrated("doc-unhydrated").unwrap());
        let backing = reopened.sqlite_backing.as_ref().unwrap();
        assert_eq!(
            backing
                .load_doc_update("doc-unhydrated")
                .unwrap()
                .as_deref(),
            Some(unhydrated_bin.as_slice())
        );
        let blobs: BTreeMap<_, _> = backing
            .load_all_blobs()
            .unwrap()
            .into_iter()
            .map(|(k, m, d)| (k, (m, d)))
            .collect();
        assert_eq!(
            blobs.get("blob-backing"),
            Some(&("image/webp".to_owned(), b"webp-bytes".to_vec()))
        );
        assert_eq!(
            blobs.get("blob-override"),
            Some(&("image/png".to_owned(), b"new-png-bytes".to_vec()))
        );
        assert_eq!(
            blobs.get("blob-extra"),
            Some(&(
                "application/octet-stream".to_owned(),
                b"extra-bytes".to_vec()
            ))
        );

        let (quick_reopened, _) = crate::sqlite_loader::open_sqlite_workspace(&quick_path).unwrap();
        assert!(
            quick_reopened
                .sqlite_backing
                .as_ref()
                .unwrap()
                .load_all_blobs()
                .unwrap()
                .is_empty()
        );

        // Missing backing file fails cleanly without panic.
        store.sqlite_backing.as_mut().unwrap().path =
            std::env::temp_dir().join(format!("missing-{nonce:x}.affine"));
        assert!(store.export_workspace_backup(NOW + 300).is_err());

        for p in [src_path, dst_path, quick_path] {
            for suffix in ["", "-wal", "-shm"] {
                let mut os = p.as_os_str().to_owned();
                os.push(suffix);
                let _ = std::fs::remove_file(std::path::Path::new(&os));
            }
        }
    }
}
