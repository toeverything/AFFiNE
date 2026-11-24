//! Archive staging (`VACUUM INTO` plus pending-write merge) and root-only summary reading.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use affine_desktop::{DesktopAppState, StoredDocs, doc_store::ArchivedWorkspace};
use affine_store::{
    sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc},
    workspace_db::root_doc::WorkspaceRootDoc,
};
use anyhow::{Context as _, Result, ensure};
use ui_tokens::ThemeMode;

use super::disk::{
    ARCHIVE_DB_FILE, ARCHIVE_META_FILE, ArchiveMeta, archive_mtime_ms, read_archive_meta,
    write_archive_meta_best_effort,
};
use crate::local_host::{BLOB_MIME, PendingWrite, workspace_registry};

fn count_pages_from_docs(space_id: &str, root_bin: &[u8]) -> usize {
    WorkspaceRootDoc::from_update_v1(space_id, 1, root_bin)
        .and_then(|root| root.list_pages())
        .map_or(0, |pages| pages.len())
}

async fn count_pages_from_storage(storage: &SqliteDocStorage, space_id: &str) -> Result<usize> {
    let Some(rec) = storage.get_doc_readonly(space_id).await? else {
        return Ok(0);
    };
    Ok(count_pages_from_docs(space_id, &rec.bin))
}

async fn apply_pending_writes(
    dst: &SqliteDocStorage,
    pending_writes: Vec<PendingWrite>,
    timestamp_ms: i64,
) -> Result<()> {
    let mut deleted_docs = BTreeSet::new();
    for write in pending_writes {
        match write {
            PendingWrite::Delete { doc } => {
                deleted_docs.insert(doc.clone());
                dst.delete_doc(&doc).await?;
            }
            PendingWrite::Update { doc, update } => {
                if !deleted_docs.contains(&doc) {
                    dst.push_update(&doc, &update, timestamp_ms).await?;
                }
            }
            PendingWrite::Blob { key, data } => {
                dst.set_blob(SetBlob {
                    key,
                    data,
                    mime: BLOB_MIME.to_owned(),
                })
                .await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn vacuum_source_into_staging(src_path: &Path, staging_db: &Path) -> Result<()> {
    let src = SqliteDocStorage::open_read_only(src_path.to_string_lossy());
    let vacuum_res = src.vacuum_into(&staging_db.to_string_lossy()).await;
    src.close().await;
    vacuum_res.with_context(|| {
        format!(
            "vacuum {} into {}",
            src_path.display(),
            staging_db.display()
        )
    })
}

async fn apply_pending_to_vacuumed_db(
    staging_db: &Path,
    space_id: &str,
    pending_writes: Vec<PendingWrite>,
    archived_at_ms: i64,
) -> Result<usize> {
    let dst = SqliteDocStorage::new(staging_db.to_string_lossy().into_owned());
    let apply_res = async {
        dst.connect().await?;
        dst.set_space_id(space_id).await?;
        apply_pending_writes(&dst, pending_writes, archived_at_ms).await?;
        let doc_count = count_pages_from_storage(&dst, space_id).await?;
        dst.checkpoint().await?;
        Ok::<_, anyhow::Error>(doc_count)
    }
    .await;
    dst.close().await;
    apply_res
}

async fn write_sqlite_snapshot(
    dst_path: &Path,
    space_id: &str,
    docs: Vec<(String, Vec<u8>)>,
    pending_writes: Vec<PendingWrite>,
    timestamp_ms: i64,
) -> Result<usize> {
    let dst = SqliteDocStorage::new(dst_path.to_string_lossy().into_owned());
    dst.connect().await?;
    let timestamp = millis_to_naive_utc(timestamp_ms);
    let write_res = async {
        dst.set_space_id(space_id).await?;
        for (doc_id, bin) in docs {
            dst.set_doc_snapshot(&DocRecord {
                doc_id,
                bin,
                timestamp,
            })
            .await?;
        }
        apply_pending_writes(&dst, pending_writes, timestamp_ms).await?;
        let doc_count = count_pages_from_storage(&dst, space_id).await?;
        dst.checkpoint().await?;
        Ok::<_, anyhow::Error>(doc_count)
    }
    .await;
    dst.close().await;
    write_res
}

pub(super) async fn finalize_archive_database(
    staging_db: &Path,
    space_id: &str,
    has_source_db: bool,
    snapshot_docs: Vec<(String, Vec<u8>)>,
    pending_writes: Vec<PendingWrite>,
    archived_at_ms: i64,
) -> Result<usize> {
    if has_source_db {
        return apply_pending_to_vacuumed_db(staging_db, space_id, pending_writes, archived_at_ms)
            .await;
    }
    write_sqlite_snapshot(
        staging_db,
        space_id,
        snapshot_docs,
        pending_writes,
        archived_at_ms,
    )
    .await
}

pub(super) fn validate_and_inspect_workspace(
    docs: &StoredDocs,
    root_id: &str,
    hint_name: Option<&str>,
    now_ms: i64,
) -> Result<(String, usize)> {
    ensure!(
        docs.contains_key(root_id),
        "archived workspace is missing root document `{root_id}`"
    );
    let fallback_name = hint_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Local workspace");
    let mut stored = workspace_registry(root_id, fallback_name)?;
    stored.insert(root_id.to_owned(), docs.clone());
    let (state, _) = DesktopAppState::open_local(
        &stored,
        ThemeMode::Light,
        &crate::launch::local_date(now_ms),
        now_ms,
    )
    .with_context(|| format!("decode archived workspace `{root_id}`"))?;
    let decoded_name = state.store.active_workspace().name.trim();
    let name = if !decoded_name.is_empty() && decoded_name != "Local workspace" {
        decoded_name.to_owned()
    } else if let Some(hint) = hint_name.map(str::trim).filter(|s| !s.is_empty()) {
        hint.to_owned()
    } else {
        "Local workspace".to_owned()
    };
    Ok((name, state.store.docs.len()))
}

pub(super) async fn read_archive_summary(
    archive_id: String,
    archive_dir: PathBuf,
    now_ms: i64,
) -> Result<ArchivedWorkspace> {
    let db_path = archive_dir.join(ARCHIVE_DB_FILE);
    let db_meta =
        fs::symlink_metadata(&db_path).with_context(|| format!("stat {}", db_path.display()))?;
    ensure!(
        db_meta.is_file() && !db_meta.file_type().is_symlink(),
        "archived database `{}` is not a regular file",
        db_path.display()
    );
    let file_size_bytes = db_meta.len();
    if let Some(meta) = read_archive_meta(&archive_dir) {
        return Ok(ArchivedWorkspace {
            archive_id,
            original_workspace_id: Some(meta.original_workspace_id),
            name: meta.name,
            archived_at_ms: meta.archived_at_ms,
            doc_count: meta.doc_count,
            file_size_bytes,
        });
    }
    let storage = SqliteDocStorage::open_backup_immutable(db_path.to_string_lossy())
        .with_context(|| format!("open archived database {}", db_path.display()))?;
    let root_read = async {
        ensure!(
            storage.validate_required_tables().await?,
            "archived workspace tables are missing"
        );
        let space_id = storage.get_space_id().await?;
        let root_id = space_id.as_deref().unwrap_or(&archive_id);
        let root_rec = storage.get_doc_readonly(root_id).await.ok().flatten();
        Ok::<_, anyhow::Error>((space_id, root_rec))
    }
    .await;
    storage.close().await;
    let (space_id, root_rec) = root_read?;
    let root_id = space_id.as_deref().unwrap_or(&archive_id);
    let archived_at_ms = archive_mtime_ms(&db_path);
    let mut parsed_ok = false;
    let (name, doc_count) = match root_rec {
        Some(rec) => {
            let page_count = count_pages_from_docs(root_id, &rec.bin);
            let root_docs = BTreeMap::from([(root_id.to_owned(), vec![rec.bin])]);
            match validate_and_inspect_workspace(&root_docs, root_id, None, now_ms) {
                Ok((name, _)) => {
                    parsed_ok = true;
                    (name, page_count)
                }
                Err(_) => ("Local workspace".to_owned(), 0),
            }
        }
        None => ("Local workspace".to_owned(), 0),
    };
    if parsed_ok && let Some(orig_id) = space_id.as_ref() {
        let meta = ArchiveMeta {
            original_workspace_id: orig_id.clone(),
            name: name.clone(),
            archived_at_ms,
            doc_count,
        };
        write_archive_meta_best_effort(&archive_dir.join(ARCHIVE_META_FILE), &meta);
    }
    Ok(ArchivedWorkspace {
        archive_id,
        original_workspace_id: space_id,
        name,
        archived_at_ms,
        doc_count,
        file_size_bytes,
    })
}
