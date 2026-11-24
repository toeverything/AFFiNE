//! Archive directory layout, path-traversal guards, metadata persistence, and ID allocation.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::Future,
    io::Write as _,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::UNIX_EPOCH,
};

use affine_client::block_search::{remove_sidecar, sidecar_path};
use affine_desktop::LOCAL_REGISTRY_WORKSPACE_ID;
use affine_store::sqlite::SqliteDocStorage;
use anyhow::{Context as _, Result, anyhow, ensure};
use blocksuite_playground_doc::try_random_client_id;
use futures::channel::oneshot;
use serde::{Deserialize, Serialize};

use crate::{local_host::workspace_path, session_pool::WorkspaceSessionPool};

pub(super) const ARCHIVE_DIR: &str = "deleted-workspaces";
pub(super) const ARCHIVE_DB_FILE: &str = "storage.db";
pub(super) const ARCHIVE_META_FILE: &str = "archive-meta.json";
pub(super) const RESTORE_INTENT_FILE: &str = ".restore-intent.json";
const MAX_ARCHIVE_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct RestoreIntent {
    pub(super) archive_id: String,
    pub(super) target_workspace_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ArchiveMeta {
    pub(super) original_workspace_id: String,
    pub(super) name: String,
    pub(super) archived_at_ms: i64,
    pub(super) doc_count: usize,
}

pub(super) struct TempDirGuard(pub(super) Option<PathBuf>);
impl TempDirGuard {
    pub(super) fn disarm(mut self) {
        let _ = self.0.take();
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub(super) struct TempFileGuard(pub(super) Option<PathBuf>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            remove_sqlite_and_sidecars(&path);
        }
    }
}

pub(super) struct TempIntentGuard(pub(super) Option<PathBuf>);
impl Drop for TempIntentGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
}

pub(super) fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
}

/// Directory holding archived local workspaces for `data_dir`.
pub fn archive_root(data_dir: &Path) -> PathBuf {
    data_dir.join(ARCHIVE_DIR)
}

/// Reject empty, dot, hidden, control-character, or path-separating archive identifiers.
pub fn validate_archive_id(id: &str) -> Result<()> {
    ensure!(!id.is_empty(), "archive id must not be empty");
    ensure!(
        id.len() <= MAX_ARCHIVE_ID_BYTES,
        "archive id exceeds {MAX_ARCHIVE_ID_BYTES} bytes"
    );
    ensure!(
        id != "." && id != ".." && !id.starts_with('.'),
        "invalid archive id `{id}`"
    );
    ensure!(
        !id.contains('/') && !id.contains('\\') && !id.contains(':'),
        "archive id `{id}` contains path separator"
    );
    ensure!(
        !id.chars().any(char::is_control),
        "archive id `{id}` contains control character"
    );
    Ok(())
}

/// Resolve `<archive_root>/<archive_id>` while rejecting path traversal and symlink escapes.
pub fn resolve_archive_dir(archive_root: &Path, archive_id: &str) -> Result<PathBuf> {
    validate_archive_id(archive_id)?;
    let candidate = archive_root.join(archive_id);
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        ensure!(
            !meta.file_type().is_symlink(),
            "archive entry `{archive_id}` must not be a symlink"
        );
    }
    if archive_root.exists() {
        let root_meta = fs::symlink_metadata(archive_root)
            .with_context(|| format!("stat {}", archive_root.display()))?;
        ensure!(
            !root_meta.file_type().is_symlink(),
            "archive root must not be a symlink"
        );
        let canon_root = fs::canonicalize(archive_root)
            .with_context(|| format!("canonicalize {}", archive_root.display()))?;
        if candidate.exists() {
            let canon_cand = fs::canonicalize(&candidate)
                .with_context(|| format!("canonicalize {}", candidate.display()))?;
            ensure!(
                canon_cand.parent() == Some(canon_root.as_path())
                    && canon_cand.starts_with(&canon_root),
                "archive path escapes archive root"
            );
        }
    }
    Ok(candidate)
}

pub(super) fn sanitize_archive_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    let trimmed = cleaned.trim_matches(['.', '-', '_']);
    if trimmed.is_empty() {
        "workspace".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn allocate_archive_id(
    archive_root: &Path,
    workspace_id: &str,
    archived_at_ms: i64,
) -> String {
    let base = sanitize_archive_id(workspace_id);
    if validate_archive_id(&base).is_ok() && !archive_root.join(&base).exists() {
        return base;
    }
    let stamped = format!("{base}-{archived_at_ms}");
    if validate_archive_id(&stamped).is_ok() && !archive_root.join(&stamped).exists() {
        return stamped;
    }
    let mut n = 2u64;
    loop {
        let candidate = format!("{base}-{archived_at_ms}-{n}");
        if !archive_root.join(&candidate).exists() {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

pub(super) fn allocate_restored_id(
    data_dir: &Path,
    preferred: &str,
    known: &BTreeSet<String>,
    quarantined: &BTreeMap<String, String>,
) -> Result<String> {
    if validate_archive_id(preferred).is_ok()
        && preferred != LOCAL_REGISTRY_WORKSPACE_ID
        && !known.contains(preferred)
        && !quarantined.contains_key(preferred)
        && !workspace_path(data_dir, preferred)?.exists()
    {
        return Ok(preferred.to_owned());
    }
    for _ in 0..64 {
        let candidate = format!("ws-local-{:x}", try_random_client_id()?);
        if !known.contains(&candidate)
            && !quarantined.contains_key(&candidate)
            && !workspace_path(data_dir, &candidate)?.exists()
        {
            return Ok(candidate);
        }
    }
    anyhow::bail!("could not allocate a unique workspace id")
}

pub(super) fn remove_sqlite_and_sidecars(db_path: &Path) {
    let _ = remove_sidecar(&sidecar_path(db_path));
    for suffix in ["", "-wal", "-shm"] {
        let mut os = db_path.as_os_str().to_owned();
        os.push(suffix);
        let _ = fs::remove_file(Path::new(&os));
    }
}

pub(super) fn clean_dir_sidecars(dir: &Path) -> Result<()> {
    let _ = remove_sidecar(&sidecar_path(&dir.join(ARCHIVE_DB_FILE)));
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".memidx")
            || name.ends_with(".memidx.tmp")
            || (name.starts_with(".archive-meta-") && name.ends_with(".tmp"))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

pub(super) fn archive_mtime_ms(db_path: &Path) -> i64 {
    fs::metadata(db_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

pub(super) fn read_archive_meta(archive_dir: &Path) -> Option<ArchiveMeta> {
    let meta_path = archive_dir.join(ARCHIVE_META_FILE);
    is_regular_file(&meta_path)
        .then(|| fs::read(&meta_path).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<ArchiveMeta>(&bytes).ok())
}

pub(super) fn write_archive_meta_atomic(meta_path: &Path, meta: &ArchiveMeta) -> Result<()> {
    if fs::symlink_metadata(meta_path).is_ok_and(|m| m.file_type().is_symlink()) {
        anyhow::bail!("archive metadata path is a symlink");
    }
    let parent = meta_path
        .parent()
        .ok_or_else(|| anyhow!("archive metadata path has no parent"))?;
    let temp_path = parent.join(format!(".archive-meta-{:x}.tmp", try_random_client_id()?));
    let bytes = serde_json::to_vec_pretty(meta)?;
    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, meta_path)?;
        sync_parent_dir(meta_path);
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    Ok(write_res?)
}

pub(super) fn write_archive_meta_best_effort(meta_path: &Path, meta: &ArchiveMeta) {
    let _ = write_archive_meta_atomic(meta_path, meta);
}

pub(super) async fn run_on_runtime<T: Send + 'static>(
    runtime: tokio::runtime::Handle,
    fut: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = oneshot::channel();
    runtime.spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.await
        .map_err(|_| anyhow!("archive task terminated unexpectedly"))?
}

pub(super) async fn read_original_id_before_delete(archive_dir: &Path) -> Option<String> {
    if let Some(meta) = read_archive_meta(archive_dir) {
        return Some(meta.original_workspace_id);
    }
    let db_path = archive_dir.join(ARCHIVE_DB_FILE);
    if !is_regular_file(&db_path) {
        return None;
    }
    let storage = SqliteDocStorage::open_backup_immutable(db_path.to_string_lossy()).ok()?;
    let space_id = storage.get_space_id().await.ok().flatten();
    storage.close().await;
    space_id
}

fn dir_name_matches_original_id(dir_name: &str, orig_id: &str) -> bool {
    let sanitized = sanitize_archive_id(orig_id);
    [orig_id, sanitized.as_str()].into_iter().any(|prefix| {
        dir_name == prefix
            || dir_name
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|tail| {
                    tail.split('-')
                        .next()
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                })
    })
}

pub(super) async fn other_archive_references_original_id(
    archive_root: &Path,
    orig_id: &str,
) -> bool {
    let Ok(entries) = fs::read_dir(archive_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if validate_archive_id(&name).is_err() {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        if let Some(meta) = read_archive_meta(&path) {
            if meta.original_workspace_id == orig_id {
                return true;
            }
            continue;
        }
        if dir_name_matches_original_id(&name, orig_id) {
            return true;
        }
        let db_path = path.join(ARCHIVE_DB_FILE);
        if is_regular_file(&db_path)
            && let Ok(storage) = SqliteDocStorage::open_backup_immutable(db_path.to_string_lossy())
        {
            let matches = storage.get_space_id().await.ok().flatten().as_deref() == Some(orig_id);
            storage.close().await;
            if matches {
                return true;
            }
        }
    }
    false
}

pub(super) struct DrainOnDrop(pub(super) Weak<WorkspaceSessionPool>);

impl Drop for DrainOnDrop {
    fn drop(&mut self) {
        if let Some(owner) = self.0.upgrade() {
            owner.store.drain();
        }
    }
}

pub(super) struct ArchiveLockGuard {
    pool: Weak<WorkspaceSessionPool>,
    lock_key: String,
}

impl ArchiveLockGuard {
    pub(super) fn acquire_archive(
        pool: &Rc<WorkspaceSessionPool>,
        archive_id: &str,
    ) -> Result<Self> {
        validate_archive_id(archive_id)?;
        Self::acquire_key(
            pool,
            archive_id.to_owned(),
            format!("archive operation already in progress for `{archive_id}`"),
        )
    }

    pub(super) fn acquire_workspace(
        pool: &Rc<WorkspaceSessionPool>,
        workspace_id: &str,
    ) -> Result<Self> {
        Self::acquire_key(
            pool,
            format!("ws:{workspace_id}"),
            format!("workspace archive already in progress for `{workspace_id}`"),
        )
    }

    fn acquire_key(
        pool: &Rc<WorkspaceSessionPool>,
        lock_key: String,
        message: String,
    ) -> Result<Self> {
        ensure!(
            pool.in_flight_archives
                .borrow_mut()
                .insert(lock_key.clone()),
            "{message}"
        );
        Ok(Self {
            pool: Rc::downgrade(pool),
            lock_key,
        })
    }
}

impl Drop for ArchiveLockGuard {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            pool.in_flight_archives.borrow_mut().remove(&self.lock_key);
        }
    }
}
