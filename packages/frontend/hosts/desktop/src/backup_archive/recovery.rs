//! Startup recovery, orphan cleanup, and tombstoned database removal.

use std::{collections::BTreeSet, fs, path::Path, rc::Weak};

use affine_desktop::LOCAL_REGISTRY_WORKSPACE_ID;
use anyhow::Result;

use super::disk::{
    ARCHIVE_DB_FILE, RESTORE_INTENT_FILE, RestoreIntent, allocate_archive_id, archive_mtime_ms,
    clean_dir_sidecars, is_regular_file, read_archive_meta, remove_sqlite_and_sidecars,
    resolve_archive_dir, run_on_runtime, sync_parent_dir, validate_archive_id,
};
use crate::{local_host::workspace_path, search::local_db, session_pool::WorkspaceSessionPool};

pub(super) async fn ensure_startup_recovered(
    recovery: &tokio::sync::OnceCell<()>,
    root: &Path,
    data_dir: &Path,
    known: &BTreeSet<String>,
) -> Result<()> {
    recovery
        .get_or_try_init(|| async { recover_interrupted_restores(root, data_dir, known) })
        .await?;
    Ok(())
}

pub(super) async fn cleanup_tombstoned_original_db(
    pool: &Weak<WorkspaceSessionPool>,
    runtime: tokio::runtime::Handle,
    orig_id: Option<String>,
    other_refs: bool,
) -> Result<()> {
    let cleanup_db = if let Some(owner) = pool.upgrade()
        && let Some(orig_id) = orig_id
        && !other_refs
        && owner.store.is_deleted(&orig_id)
        && !owner.store.allows(&orig_id)
    {
        local_db(owner.store.data_dir(), &orig_id).inspect(|orig_db| {
            owner.search.discard(orig_db);
        })
    } else {
        None
    };
    if let Some(orig_db) = cleanup_db {
        run_on_runtime(runtime, async move {
            remove_sqlite_and_sidecars(&orig_db);
            Ok(())
        })
        .await?;
    }
    Ok(())
}

fn cleanup_orphan_restore_temps(data_dir: &Path) {
    let Ok(probe) = workspace_path(data_dir, "probe") else {
        return;
    };
    let Some(local_dir) = probe.parent() else {
        return;
    };
    if !local_dir.is_dir()
        || fs::symlink_metadata(local_dir).is_ok_and(|m| m.file_type().is_symlink())
    {
        return;
    }
    let Ok(entries) = fs::read_dir(local_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_file() || !name.contains(".db.restore-") {
            continue;
        }
        if name.ends_with("-wal")
            || name.ends_with("-shm")
            || name.ends_with(".memidx")
            || name.ends_with(".memidx.tmp")
        {
            let _ = fs::remove_file(entry.path());
        } else {
            remove_sqlite_and_sidecars(&entry.path());
        }
    }
}

fn recover_restoring_dir(root: &Path, data_dir: &Path, known_ids: &BTreeSet<String>, path: &Path) {
    let intent_path = path.join(RESTORE_INTENT_FILE);
    let parsed = fs::read(&intent_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RestoreIntent>(&bytes).ok())
        .filter(|intent| {
            validate_archive_id(&intent.archive_id).is_ok()
                && validate_archive_id(&intent.target_workspace_id).is_ok()
                && intent.target_workspace_id != LOCAL_REGISTRY_WORKSPACE_ID
        });
    if let Some(intent) = &parsed
        && known_ids.contains(&intent.target_workspace_id)
        && workspace_path(data_dir, &intent.target_workspace_id).is_ok_and(|p| is_regular_file(&p))
    {
        let _ = clean_dir_sidecars(path);
        let _ = fs::remove_dir_all(path);
        return;
    }
    if let Some(intent) = &parsed
        && let Ok(target_db) = workspace_path(data_dir, &intent.target_workspace_id)
    {
        remove_sqlite_and_sidecars(&target_db);
    }
    let db_path = path.join(ARCHIVE_DB_FILE);
    if !is_regular_file(&db_path) {
        let _ = clean_dir_sidecars(path);
        let _ = fs::remove_dir_all(path);
        return;
    }
    let preferred_dir = parsed
        .as_ref()
        .and_then(|intent| resolve_archive_dir(root, &intent.archive_id).ok())
        .filter(|dir| !dir.exists());
    let dest_dir = match preferred_dir {
        Some(dir) => Ok(dir),
        None => {
            let preferred = read_archive_meta(path)
                .map(|meta| meta.original_workspace_id)
                .filter(|id| !id.trim().is_empty())
                .or_else(|| parsed.map(|intent| intent.archive_id));
            let base = preferred.as_deref().unwrap_or("recovered");
            let recovered_id = allocate_archive_id(root, base, archive_mtime_ms(&db_path));
            resolve_archive_dir(root, &recovered_id)
        }
    };
    if let Ok(dest_dir) = dest_dir
        && fs::rename(path, &dest_dir).is_ok()
    {
        let _ = fs::remove_file(dest_dir.join(RESTORE_INTENT_FILE));
        sync_parent_dir(&dest_dir);
    }
}

/// Recover interrupted restore operations after a hard exit: remove crash orphans and either
/// drop `.restoring-*` once `target_workspace_id` is registered with its DB file on disk, or
/// remove the orphan DB and move the archive back.
pub(super) fn recover_interrupted_restores(
    root: &Path,
    data_dir: &Path,
    known_ids: &BTreeSet<String>,
) -> Result<()> {
    cleanup_orphan_restore_temps(data_dir);
    if !root.exists() {
        return Ok(());
    }
    let root_meta = fs::symlink_metadata(root)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        if name.starts_with(".staging-") {
            let _ = clean_dir_sidecars(&path);
            let _ = fs::remove_dir_all(&path);
        } else if name.starts_with(".restoring-") {
            recover_restoring_dir(root, data_dir, known_ids, &path);
        } else if validate_archive_id(&name).is_ok() {
            let intent_path = path.join(RESTORE_INTENT_FILE);
            if is_regular_file(&intent_path)
                && let Ok(bytes) = fs::read(&intent_path)
                && let Ok(intent) = serde_json::from_slice::<RestoreIntent>(&bytes)
                && validate_archive_id(&intent.target_workspace_id).is_ok()
                && intent.target_workspace_id != LOCAL_REGISTRY_WORKSPACE_ID
            {
                if !known_ids.contains(&intent.target_workspace_id)
                    && let Ok(target_db) = workspace_path(data_dir, &intent.target_workspace_id)
                {
                    remove_sqlite_and_sidecars(&target_db);
                }
                let _ = fs::remove_file(&intent_path);
            }
        }
    }
    Ok(())
}
