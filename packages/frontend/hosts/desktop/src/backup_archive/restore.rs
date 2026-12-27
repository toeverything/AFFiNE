//! Restore preparation, `VACUUM INTO` database cloning, and space-ID rebinding.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use affine_desktop::StoredDocs;
use affine_store::sqlite::SqliteDocStorage;
use anyhow::{Context as _, Result, anyhow, ensure};
use blocksuite_playground_doc::try_random_client_id;

use super::{
    disk::{
        ARCHIVE_DB_FILE, RESTORE_INTENT_FILE, RestoreIntent, TempFileGuard, TempIntentGuard,
        allocate_restored_id, archive_root, read_archive_meta, remove_sqlite_and_sidecars,
        resolve_archive_dir, sync_parent_dir,
    },
    snapshot::validate_and_inspect_workspace,
};
use crate::local_host::workspace_path;

pub(super) struct PreparedRestore {
    pub(super) orig_id: String,
    pub(super) new_id: String,
    pub(super) name: String,
    pub(super) docs: StoredDocs,
    pub(super) blobs: BTreeMap<String, Arc<Vec<u8>>>,
    pub(super) target_path: PathBuf,
    pub(super) staged_archive_dir: PathBuf,
    pub(super) original_archive_dir: PathBuf,
    pub(super) committed: bool,
}

impl Drop for PreparedRestore {
    fn drop(&mut self) {
        if !self.committed {
            remove_sqlite_and_sidecars(&self.target_path);
            if self.staged_archive_dir.exists()
                && !self.original_archive_dir.exists()
                && fs::rename(&self.staged_archive_dir, &self.original_archive_dir).is_ok()
            {
                let _ = fs::remove_file(self.original_archive_dir.join(RESTORE_INTENT_FILE));
                sync_parent_dir(&self.original_archive_dir);
            }
        }
    }
}

pub(super) struct WorkspaceCopy {
    pub(super) space_id: Option<String>,
    pub(super) root_id: String,
    pub(super) name: String,
    pub(super) docs: StoredDocs,
    pub(super) blobs: BTreeMap<String, Arc<Vec<u8>>>,
}

pub(super) async fn read_workspace_copy(
    src: &SqliteDocStorage,
    preferred_id: Option<&str>,
    fallback_id: Option<&str>,
    hint_name: Option<&str>,
    now_ms: i64,
) -> Result<WorkspaceCopy> {
    let space_id = src.get_space_id().await?;
    let mut docs = StoredDocs::new();
    for doc_id in src.list_doc_ids().await? {
        if let Some(rec) = src.get_doc_readonly(&doc_id).await? {
            docs.insert(doc_id, vec![rec.bin]);
        }
    }
    let root_id = [preferred_id, space_id.as_deref(), fallback_id]
        .into_iter()
        .flatten()
        .find(|id| docs.contains_key(*id))
        .ok_or_else(|| anyhow!("workspace has no root document"))?
        .to_owned();
    let (name, _) = validate_and_inspect_workspace(&docs, &root_id, hint_name, now_ms)?;
    let mut blobs = BTreeMap::new();
    for listed in src.list_blobs().await? {
        if let Some(blob) = src.get_blob(&listed.key).await? {
            blobs.insert(blob.key, Arc::new(blob.data));
        }
    }
    Ok(WorkspaceCopy {
        space_id,
        root_id,
        name,
        docs,
        blobs,
    })
}

pub(super) fn publish_workspace_copy(
    temp_path: &Path,
    target_path: &Path,
) -> Result<TempFileGuard> {
    fs::OpenOptions::new()
        .write(true)
        .open(temp_path)?
        .sync_all()?;
    fs::hard_link(temp_path, target_path)?;
    sync_parent_dir(target_path);
    Ok(TempFileGuard(Some(target_path.to_owned())))
}

pub(super) async fn rebind_restored_db(
    db_path: &Path,
    source_space_id: Option<&str>,
    old_id: &str,
    new_id: &str,
) -> Result<()> {
    let dst = SqliteDocStorage::open_single_file(db_path).await?;
    let res = async {
        if source_space_id != Some(old_id) {
            dst.set_space_id(old_id).await?;
        }
        if old_id != new_id || source_space_id != Some(new_id) {
            dst.set_space_id(new_id).await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    dst.close().await;
    res
}

pub(super) async fn prepare_restore_on_disk(
    data_dir: PathBuf,
    archive_id: String,
    known: BTreeSet<String>,
    quarantined: BTreeMap<String, String>,
    now_ms: i64,
) -> Result<PreparedRestore> {
    let root = archive_root(&data_dir);
    let archive_dir = resolve_archive_dir(&root, &archive_id)?;
    ensure!(
        archive_dir.is_dir(),
        "archived workspace `{archive_id}` does not exist"
    );
    let db_path = archive_dir.join(ARCHIVE_DB_FILE);
    let db_meta =
        fs::symlink_metadata(&db_path).with_context(|| format!("stat {}", db_path.display()))?;
    ensure!(
        db_meta.is_file() && !db_meta.file_type().is_symlink(),
        "archived database `{archive_id}` is not a regular file"
    );

    let meta = read_archive_meta(&archive_dir);
    let src = SqliteDocStorage::open_backup_immutable(db_path.to_string_lossy())
        .with_context(|| format!("open archived database {}", db_path.display()))?;
    let read_res = async {
        ensure!(
            src.validate_required_tables().await?,
            "archived workspace tables are missing"
        );
        let copy = read_workspace_copy(
            &src,
            meta.as_ref().map(|m| m.original_workspace_id.as_str()),
            Some(&archive_id),
            meta.as_ref().map(|m| m.name.as_str()),
            now_ms,
        )
        .await?;
        let new_id = allocate_restored_id(&data_dir, &copy.root_id, &known, &quarantined)?;
        let target_path = workspace_path(&data_dir, &new_id)?;
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp_path =
            target_path.with_extension(format!("db.restore-{:x}", try_random_client_id()?));
        let temp_guard = TempFileGuard(Some(temp_path.clone()));
        src.vacuum_into(&temp_path.to_string_lossy())
            .await
            .with_context(|| {
                format!("vacuum {} into {}", db_path.display(), temp_path.display())
            })?;
        Ok::<_, anyhow::Error>((copy, new_id, target_path, temp_path, temp_guard))
    }
    .await;
    src.close().await;
    let (copy, new_id, target_path, temp_path, _temp_guard) = read_res?;
    let WorkspaceCopy {
        space_id,
        root_id: old_id,
        name,
        mut docs,
        blobs,
    } = copy;

    rebind_restored_db(&temp_path, space_id.as_deref(), &old_id, &new_id).await?;
    if new_id != old_id
        && let Some(root_frames) = docs.remove(&old_id)
    {
        docs.insert(new_id.clone(), root_frames);
    }

    let intent_path = archive_dir.join(RESTORE_INTENT_FILE);
    let intent = RestoreIntent {
        archive_id: archive_id.clone(),
        target_workspace_id: new_id.clone(),
    };
    let mut intent_file = fs::File::create(&intent_path)?;
    intent_file.write_all(&serde_json::to_vec(&intent)?)?;
    intent_file.sync_all()?;
    drop(intent_file);
    let mut intent_guard = TempIntentGuard(Some(intent_path));

    let mut target_guard = publish_workspace_copy(&temp_path, &target_path)?;

    let staged_archive_dir = root.join(format!(".restoring-{:x}", try_random_client_id()?));
    fs::rename(&archive_dir, &staged_archive_dir)?;
    sync_parent_dir(&staged_archive_dir);
    intent_guard.0 = None;
    target_guard.0 = None;

    Ok(PreparedRestore {
        orig_id: old_id,
        new_id,
        name,
        docs,
        blobs,
        target_path,
        staged_archive_dir,
        original_archive_dir: archive_dir,
        committed: false,
    })
}
