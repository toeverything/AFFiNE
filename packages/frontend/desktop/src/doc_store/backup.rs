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
        let ws = self.active_workspace();
        let space_id = ws.id.clone();
        let workspace_name = ws.name.clone();
        let mut doc_ids: BTreeSet<String> = self.docs.keys().cloned().collect();
        let now = self.writer_now();
        if let Some(res) = self.with_session(now, |session| {
            let mut updates = Vec::new();
            {
                let dir = session.directory().lock_directory();
                let db = dir.db();
                updates.push((
                    space_id.clone(),
                    db.root()
                        .encode_update_v1()
                        .map_err(|e| affine_client::ClientError::Store(e.to_string()))?,
                ));
                collect_table_updates(db, &mut updates)
                    .map_err(|e| affine_client::ClientError::Store(e.to_string()))?;
            }
            for (id, _) in session.open_doc_revisions() {
                doc_ids.insert(id.to_owned());
            }
            let mut extra = Vec::new();
            for id in &doc_ids {
                if let Some(bytes) = session.doc_update_v1(id) {
                    updates.push((id.clone(), bytes));
                } else {
                    extra.push(id.clone());
                }
            }
            Ok((updates, extra))
        }) {
            let (mut updates, extra) = res.map_err(|e| anyhow::anyhow!("{e}"))?;
            for id in extra {
                if let Some(bytes) = self.export_local_doc_bytes(&id)? {
                    updates.push((id, bytes));
                }
            }
            self.append_sqlite_backing_records(&mut updates)?;
            return Ok((space_id, workspace_name, updates));
        }

        let db = self.directory.db();
        let mut updates = vec![(space_id.clone(), db.root().encode_update_v1()?)];
        collect_table_updates(db, &mut updates)?;
        for id in &doc_ids {
            if let Some(bytes) = self.export_local_doc_bytes(id)? {
                updates.push((id.clone(), bytes));
            }
        }
        self.append_sqlite_backing_records(&mut updates)?;
        Ok((space_id, workspace_name, updates))
    }

    fn export_local_doc_bytes(&self, doc_id: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(entry) = self.docs.get(doc_id) else {
            return Ok(None);
        };
        if entry.is_hydrated() {
            return Ok(Some(entry.session.encode_update_v1()?));
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = &self.sqlite_backing
            && let Some(bytes) = backing.load_doc_update(doc_id)?
        {
            return Ok(Some(bytes));
        }
        Ok(Some(entry.session.encode_update_v1()?))
    }

    fn append_sqlite_backing_records(
        &self,
        updates: &mut Vec<(String, Vec<u8>)>,
    ) -> anyhow::Result<()> {
        #[cfg(target_family = "wasm")]
        {
            let _ = updates;
            Ok(())
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let Some(backing) = &self.sqlite_backing else {
                return Ok(());
            };
            let existing: BTreeSet<String> = updates.iter().map(|(id, _)| id.clone()).collect();
            for doc_id in backing.list_doc_ids()? {
                if existing.contains(&doc_id) {
                    continue;
                }
                if let Some(bytes) = backing.load_doc_update(&doc_id)? {
                    updates.push((doc_id, bytes));
                }
            }
            Ok(())
        }
    }

    pub fn export_workspace_backup(&mut self, now_ms: i64) -> anyhow::Result<WorkspaceBackup> {
        self.export_workspace_backup_with_blobs(&BTreeMap::new(), now_ms)
    }

    pub fn export_workspace_backup_with_blobs(
        &mut self,
        extra_blobs: &BTreeMap<String, Vec<u8>>,
        now_ms: i64,
    ) -> anyhow::Result<WorkspaceBackup> {
        #[cfg(target_family = "wasm")]
        {
            let _ = (extra_blobs, now_ms);
            anyhow::bail!("full SQLite workspace backup is only supported on native builds")
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let (space_id, name, updates) = self.export_workspace_updates()?;
            let stem = sanitize_backup_stem(&name, &space_id);
            let mut blobs: BTreeMap<String, (String, Vec<u8>)> = BTreeMap::new();
            if let Some(backing) = &self.sqlite_backing {
                for (key, mime, data) in backing.load_all_blobs()? {
                    blobs.insert(key, (mime, data));
                }
            }
            for (key, data) in extra_blobs {
                let mime = blobs
                    .get(key)
                    .map_or_else(|| "application/octet-stream".to_owned(), |(m, _)| m.clone());
                blobs.insert(key.clone(), (mime, data.clone()));
            }
            let blob_rows: Vec<(String, String, Vec<u8>)> = blobs
                .into_iter()
                .map(|(key, (mime, data))| (key, mime, data))
                .collect();
            let bytes = export_sqlite_backup_bytes(&space_id, &updates, &blob_rows, now_ms)?;
            Ok(WorkspaceBackup {
                filename: format!("{stem}.affine"),
                bytes,
            })
        }
    }
}

fn collect_table_updates(
    db: &WorkspaceDb,
    updates: &mut Vec<(String, Vec<u8>)>,
) -> anyhow::Result<()> {
    for &table in WORKSPACE_DB_TABLE_NAMES {
        if let Some(doc) = db.db_table(table) {
            updates.push((table.local_doc_id(), doc.encode_update_v1()?));
        }
    }
    for &table in USERDATA_TABLE_NAMES {
        if let Some(doc) = db.userdata_table(table) {
            updates.push((table.local_doc_id(db.user_id()), doc.encode_update_v1()?));
        }
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn sanitize_backup_stem(name: &str, fallback: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else if ch.is_whitespace() {
                '-'
            } else {
                '_'
            }
        })
        .collect();
    while stem.contains("--") {
        stem = stem.replace("--", "-");
    }
    let trimmed = stem.trim_matches(|ch| ch == '-' || ch == '_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(not(target_family = "wasm"))]
fn export_sqlite_backup_bytes(
    space_id: &str,
    updates: &[(String, Vec<u8>)],
    blobs: &[(String, String, Vec<u8>)],
    now_ms: i64,
) -> anyhow::Result<Vec<u8>> {
    use affine_store::sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc};

    let nonce = blocksuite_playground_doc::try_random_client_id()?;
    let path = std::env::temp_dir().join(format!("affine-export-{nonce:x}.affine"));
    let path_str = path.to_string_lossy().into_owned();
    let space_id = space_id.to_owned();
    let timestamp = millis_to_naive_utc(now_ms);
    let result = std::thread::scope(|scope| {
        scope
            .spawn(|| -> anyhow::Result<Vec<u8>> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                rt.block_on(async {
                    let storage = SqliteDocStorage::new(path_str.clone());
                    storage.connect().await?;
                    storage.set_space_id(&space_id).await?;
                    for (id, bin) in updates {
                        storage
                            .set_doc_snapshot(&DocRecord {
                                doc_id: id.clone(),
                                bin: bin.clone(),
                                timestamp,
                            })
                            .await?;
                    }
                    for (key, mime, data) in blobs {
                        storage
                            .set_blob(SetBlob {
                                key: key.clone(),
                                data: data.clone(),
                                mime: mime.clone(),
                            })
                            .await?;
                    }
                    storage.checkpoint().await?;
                    storage.close().await;
                    Ok::<_, anyhow::Error>(())
                })?;
                Ok(std::fs::read(&path)?)
            })
            .join()
            .map_err(|_| anyhow::anyhow!("backup export worker panicked"))?
    });
    for suffix in ["", "-wal", "-shm"] {
        let mut os = path.as_os_str().to_owned();
        os.push(suffix);
        let _ = std::fs::remove_file(std::path::Path::new(&os));
    }
    result
}

impl DesktopDocStore {
    pub(crate) fn allocate_unique_local_copy_id(&self, base_workspace_id: &str) -> String {
        let first = format!("{base_workspace_id}-local");
        if self.workspaces.iter().all(|ws| ws.id != first) {
            return first;
        }
        let mut suffix = 2u64;
        loop {
            let candidate = format!("{base_workspace_id}-local-{suffix}");
            if self.workspaces.iter().all(|ws| ws.id != candidate) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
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
            let primary = session_dir.db();
            let fallback = self.directory.db();
            let root_bytes = primary.root().encode_update_v1()?;
            let mut roots = vec![root_bytes];
            if let Some(bytes) = stored_docs.remove(shell_workspace_id) {
                roots.push(bytes);
            }
            let root = merge_copy_updates(shell_workspace_id, &roots)?;
            validate_crdt_snapshot_v1(&root).context("Cannot decode the workspace root")?;
            db.apply_remote_root_update(&root)?;
            for &table in WORKSPACE_DB_TABLE_NAMES {
                let id = table.local_doc_id();
                let memory = primary.db_table(table).or_else(|| fallback.db_table(table));
                if let Some(bytes) = copy_table_update(&id, memory, stored_docs.remove(&id))? {
                    db.load_db_table(table, &bytes)?;
                    docs.push((id, bytes));
                }
            }
            let local_uid = db.user_id().to_owned();
            for &table in USERDATA_TABLE_NAMES {
                let local_id = table.local_doc_id(&local_uid);
                let cloud_id = table.local_doc_id(primary.user_id());
                let memory = primary
                    .userdata_table(table)
                    .or_else(|| fallback.userdata_table(table));
                let disk = stored_docs
                    .remove(&cloud_id)
                    .or_else(|| stored_docs.remove(&local_id));
                if let Some(bytes) = copy_table_update(&local_id, memory, disk)? {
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
        for (doc_id, entry) in &self.docs {
            if entry.is_hydrated()
                || (entry.hydration == super::DocHydrationState::Unchecked
                    && !self.has_readonly_sqlite_backing())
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
            if let (Some(record), Some(data)) = (
                source_session.blob_record(key),
                source_session.blob_bytes(key),
            ) {
                blobs.insert(key.clone(), (record.mime_type.clone(), data.to_vec()));
            }
            anyhow::ensure!(blobs.contains_key(key), "Cannot read file {key}");
        }
        // Encode the root last: it now also registers the pages that the copy created.
        let root_bytes = bucket.directory.db().root().encode_update_v1()?;
        docs.insert(0, (local_copy_id.to_owned(), root_bytes));
        let _ = bucket.directory.db_mut().drain_pending_updates();
        Ok(LocalCopySnapshot {
            docs,
            blobs: blobs
                .into_iter()
                .map(|(key, (mime, data))| (key, mime, data))
                .collect(),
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
        self.workspaces.push(super::DesktopWorkspace {
            id,
            name,
            kind: super::WorkspaceKind::Local,
        });
        self.workspace_buckets.insert(index, bucket);
        index
    }
}
