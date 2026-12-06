//! Full local `.affine` SQLite workspace backup export for [`DesktopDocStore`].

use std::collections::{BTreeMap, BTreeSet};

use affine_store::workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb};

use super::DesktopDocStore;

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

    pub(crate) fn snapshot_workspace_for_local_copy(
        &self,
        shell_workspace_id: &str,
        local_copy_id: &str,
        source_session: Option<&affine_client::WorkspaceSession>,
    ) -> Option<(Vec<(String, Vec<u8>)>, super::WorkspaceBucket)> {
        let (
            source_directory,
            source_docs,
            source_folders,
            source_collections,
            source_tags,
            source_links,
        ) = if self.active_workspace().id == shell_workspace_id {
            (
                &self.directory,
                &self.docs,
                &self.folder_rows,
                &self.collections,
                &self.tag_colors,
                &self.link_graph,
            )
        } else {
            let idx = self
                .workspaces
                .iter()
                .position(|ws| ws.id == shell_workspace_id)?;
            let b = self.workspace_buckets.get(&idx)?;
            (
                &b.directory,
                &b.docs,
                &b.folder_rows,
                &b.collections,
                &b.tag_colors,
                &b.link_graph,
            )
        };
        let mut bucket = super::WorkspaceBucket::empty_for_workspace(local_copy_id)?;
        bucket.folder_rows = source_folders.clone();
        bucket.collections = source_collections.clone();
        bucket.tag_colors = source_tags.clone();
        bucket.link_graph = source_links.clone();

        let mut encoded = Vec::with_capacity(
            1 + WORKSPACE_DB_TABLE_NAMES.len() + USERDATA_TABLE_NAMES.len() + source_docs.len(),
        );
        let session_dir_guard = source_session.map(|s| s.directory().lock_directory());
        let primary_db = session_dir_guard
            .as_deref()
            .map_or_else(|| source_directory.db(), |dir| dir.db());
        let fallback_db = source_directory.db();
        if let Ok(root_bytes) = primary_db.root().encode_update_v1() {
            let _ = bucket
                .directory
                .db_mut()
                .apply_remote_root_update(&root_bytes);
            encoded.push((local_copy_id.to_owned(), root_bytes));
        }
        for &table in WORKSPACE_DB_TABLE_NAMES {
            if let Some(doc) = primary_db
                .db_table(table)
                .or_else(|| fallback_db.db_table(table))
                && let Ok(bytes) = doc.encode_update_v1()
            {
                let _ = bucket.directory.db_mut().load_db_table(table, &bytes);
                encoded.push((table.local_doc_id(), bytes));
            }
        }
        let local_uid = bucket.directory.db().user_id().to_owned();
        for &table in USERDATA_TABLE_NAMES {
            if let Some(doc) = primary_db
                .userdata_table(table)
                .or_else(|| fallback_db.userdata_table(table))
                && let Ok(bytes) = doc.encode_update_v1()
            {
                let _ = bucket.directory.db_mut().load_userdata_table(table, &bytes);
                encoded.push((table.local_doc_id(&local_uid), bytes));
            }
        }
        drop(session_dir_guard);

        for (doc_id, entry) in source_docs {
            let Ok(bytes) = entry.session.encode_update_v1() else {
                continue;
            };
            let Ok(client_id) = super::try_random_client_id() else {
                continue;
            };
            let Ok(mut page) =
                blocksuite_playground_doc::session::PageDocSession::new(doc_id, client_id)
            else {
                continue;
            };
            if page.apply_remote_update_v1(&bytes).is_err() {
                continue;
            }
            if bucket
                .directory
                .db()
                .root()
                .get_page(doc_id)
                .ok()
                .flatten()
                .is_none()
            {
                let _ = bucket.directory.db_mut().create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(doc_id),
                    &entry.meta.title,
                    entry.meta.updated_at_ms.max(1),
                );
            }
            let snapshot = page
                .read_page_snapshot()
                .unwrap_or_else(|_| entry.snapshot.clone());
            let revision = page.revision();
            encoded.push((doc_id.clone(), bytes));
            bucket.docs.insert(
                doc_id.clone(),
                super::LiveDocEntry {
                    meta: entry.meta.clone(),
                    session: page,
                    note_id: entry.note_id.clone(),
                    surface_id: entry.surface_id.clone(),
                    snapshot,
                    revision,
                    hydration: super::DocHydrationState::Hydrated,
                },
            );
        }
        let _ = bucket.directory.db_mut().drain_pending_updates();
        Some((encoded, bucket))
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
