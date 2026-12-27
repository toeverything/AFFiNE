//! Full local `.affine` SQLite workspace backup export for [`DesktopDocStore`].

mod export;
mod local_copy;

pub(crate) use local_copy::StoredCopy;
#[cfg(not(target_family = "wasm"))]
pub(crate) use local_copy::StoredCopyRead;

use std::collections::{BTreeMap, BTreeSet};

use affine_store::workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb};
#[cfg(not(target_family = "wasm"))]
use anyhow::Context as _;
use export::StoredPages;
pub(crate) use export::WorkspaceExport;

use super::{
    DesktopDocStore, DesktopWorkspace, DocHydrationState, WorkspaceBucket, WorkspaceKind,
    load::load_workspace, populate_note_and_surface_ids, try_random_client_id,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceBackup {
    pub filename: String,
    pub bytes: Vec<u8>,
}

impl DesktopDocStore {
    pub fn export_workspace_updates(
        &mut self,
    ) -> anyhow::Result<(String, String, Vec<(String, Vec<u8>)>)> {
        WorkspaceExport::start(self)?.into_updates()
    }

    /// Where the pages that are not in memory are: the read-only file of the workspace, or the
    /// live database of the bound replica.
    fn stored_pages(&self) -> StoredPages {
        #[cfg(not(target_family = "wasm"))]
        if let Some(file) = &self.sqlite_backing {
            return StoredPages::File(file.clone());
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(lease) = self.stored_doc_lease() {
            return StoredPages::Replica(lease.clone());
        }
        StoredPages::None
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
            WorkspaceExport::start(self)?.into_backup(extra_blobs, now_ms)
        }
    }

    /// Read the stored state of every document of the active workspace: the root, the `db$*`
    /// and `userdata$*` tables, and each page, trashed pages included.
    ///
    /// Fails with a [`BlobCheckBlocked`] when the content of a document is not known in full: a
    /// cloud workspace that is not synced, a document that the session still loads, or a page
    /// without stored state.
    pub(crate) fn blob_reference_sources(&mut self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
        let cloud = self.active_workspace().kind == WorkspaceKind::Cloud;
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
        let mut cold = Vec::new();
        for id in ids {
            if let Some(entry) = self.docs.get(&id)
                && (entry.is_hydrated()
                    || (!bound
                        && entry.hydration == DocHydrationState::Unchecked
                        && !self.has_readonly_sqlite_backing()))
            {
                sources.insert(id, entry.encode_update_v1()?);
                continue;
            }
            cold.push(id);
        }
        let stored = self.stored_pages();
        sources.extend(stored.read(&cold)?);
        let missing = cold.iter().filter(|id| !sources.contains_key(*id)).count();
        if missing > 0 {
            return Err(BlobCheckBlocked::Missing(missing).into());
        }
        // The documents that the file holds and the workspace does not list come last.
        #[cfg_attr(target_family = "wasm", allow(unused_mut))]
        let mut orphans = Vec::new();
        #[cfg(not(target_family = "wasm"))]
        if let StoredPages::File(file) = &stored {
            for id in file.list_doc_ids()? {
                if !sources.contains_key(&id)
                    && let Some(bytes) = file.load_doc_update(&id)?
                {
                    orphans.push((id, bytes));
                }
            }
        }
        Ok(sources.into_iter().chain(orphans).collect())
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

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn blob_reference_sources_deduplicates_sqlite_backing_and_keeps_orphans() {
        use affine_store::{
            sqlite::{DocRecord, SqliteDocStorage, millis_to_naive_utc},
            workspace_db::PageIdSource,
        };
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
            try_random_client_id,
        };

        const NOW: i64 = 1_764_370_000;
        let nonce = try_random_client_id().unwrap();
        let src_path = std::env::temp_dir().join(format!("affine-blob-ref-{nonce:x}.affine"));

        let mut db = WorkspaceDb::new("ws-ref", "u-ref", 11);
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit("doc-a"), "Page A", NOW)
            .unwrap();
        db.create_page(PageIdSource::Explicit("doc-b"), "Page B", NOW)
            .unwrap();
        let root_bin = db.root().encode_update_v1().unwrap();
        let make_page = |id: &str| {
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
                    text: id.to_owned(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.encode_update_v1().unwrap()
        };
        let doc_a_bin = make_page("doc-a");
        let doc_b_bin = make_page("doc-b");
        let orphan_bin = make_page("doc-orphan");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ts = millis_to_naive_utc(NOW);
        rt.block_on(async {
            let storage = SqliteDocStorage::new(src_path.to_string_lossy().into_owned());
            storage.connect().await?;
            storage.set_space_id("ws-ref").await?;
            for (doc_id, bin) in [
                ("ws-ref", root_bin),
                ("doc-a", doc_a_bin),
                ("doc-b", doc_b_bin),
                ("doc-orphan", orphan_bin.clone()),
            ] {
                storage
                    .set_doc_snapshot(&DocRecord {
                        doc_id: doc_id.to_owned(),
                        bin,
                        timestamp: ts,
                    })
                    .await?;
            }
            storage.checkpoint().await?;
            storage.close().await;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();

        let (mut store, _) = crate::sqlite_loader::open_sqlite_workspace(&src_path).unwrap();
        assert!(store.ensure_doc_hydrated("doc-a").unwrap());
        let sources = store.blob_reference_sources().unwrap();
        let ids: Vec<&str> = sources.iter().map(|(id, _)| id.as_str()).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(ids.len(), unique.len());
        assert_eq!(ids, vec!["doc-a", "doc-b", "ws-ref", "doc-orphan"]);
        assert_eq!(sources.last().unwrap().1, orphan_bin);

        for suffix in ["", "-wal", "-shm"] {
            let mut os = src_path.as_os_str().to_owned();
            os.push(suffix);
            let _ = std::fs::remove_file(std::path::Path::new(&os));
        }
    }
}
