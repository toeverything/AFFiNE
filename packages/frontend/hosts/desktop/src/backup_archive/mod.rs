//! Local workspace archive, restore, and permanent deletion under `<data_dir>/deleted-workspaces`.

mod disk;
mod recovery;
mod restore;
mod snapshot;
#[cfg(test)]
mod tests;

use std::{
    cell::RefCell,
    fs,
    rc::{Rc, Weak},
};

use affine_desktop::{
    DesktopWorkspace, WorkspaceKind,
    doc_store::{
        ArchiveFuture, ArchivedWorkspace, RestoredWorkspace, WorkspaceArchivePort,
        WorkspaceArchiveSnapshot,
    },
};
use anyhow::ensure;
use blocksuite_playground_doc::try_random_client_id;
#[cfg(test)]
use futures::channel::oneshot;
#[cfg(test)]
use std::path::PathBuf;

use self::disk::{
    ARCHIVE_DB_FILE, ARCHIVE_META_FILE, ArchiveLockGuard, ArchiveMeta, DrainOnDrop, TempDirGuard,
    allocate_archive_id, clean_dir_sidecars, is_regular_file, other_archive_references_original_id,
    read_original_id_before_delete, run_on_runtime, sync_parent_dir, write_archive_meta_atomic,
};
pub use self::disk::{archive_root, resolve_archive_dir, validate_archive_id};
use self::recovery::{cleanup_tombstoned_original_db, ensure_startup_recovered};
use self::restore::prepare_restore_on_disk;
use self::snapshot::{finalize_archive_database, read_archive_summary, vacuum_source_into_staging};
use crate::session_pool::WorkspaceSessionPool;

/// Host [`WorkspaceArchivePort`] backed by `<data_dir>/deleted-workspaces` and [`WorkspaceSessionPool`].
pub(crate) struct DesktopWorkspaceArchive {
    pool: Weak<WorkspaceSessionPool>,
    last_error: RefCell<Option<String>>,
    #[cfg(test)]
    test_hooks: RefCell<RestoreTestHooks>,
}

#[cfg(test)]
#[derive(Default)]
struct RestoreTestHooks {
    pause_after_prepare: Option<(oneshot::Sender<PathBuf>, oneshot::Receiver<()>)>,
    pause_list_before_scan: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    pause_before_vacuum: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    fail_staged_cleanup: bool,
    fail_archive_stage: bool,
}

impl DesktopWorkspaceArchive {
    pub(crate) fn new(pool: Weak<WorkspaceSessionPool>) -> Rc<Self> {
        Rc::new(Self {
            pool,
            last_error: RefCell::new(None),
            #[cfg(test)]
            test_hooks: RefCell::default(),
        })
    }
}

impl WorkspaceArchivePort for DesktopWorkspaceArchive {
    fn archive_revision(&self) -> u64 {
        self.pool
            .upgrade()
            .map_or(0, |pool| pool.archive_revision.get())
    }

    fn set_last_archive_error(&self, error: Option<String>) {
        *self.last_error.borrow_mut() = error;
    }

    fn last_archive_error(&self) -> Option<String> {
        self.last_error.borrow().clone()
    }

    fn list_archived_workspaces(&self) -> ArchiveFuture<'_, Vec<ArchivedWorkspace>> {
        let pool = self.pool.clone();
        #[cfg(test)]
        let pause_list = self.test_hooks.borrow_mut().pause_list_before_scan.take();
        Box::pin(async move {
            let Some(pool) = pool.upgrade() else {
                anyhow::bail!("desktop session pool closed");
            };
            let data_dir = pool.store.data_dir().to_path_buf();
            let root = archive_root(&data_dir);
            let known = pool.store.known_workspaces();
            let startup_recovery = pool.archive_startup_recovery.clone();
            let now_ms = (pool.clock)();
            let runtime = pool.store.runtime_handle();
            drop(pool);
            #[cfg(test)]
            if let Some((tx, rx)) = pause_list {
                let _ = tx.send(());
                let _ = rx.await;
            }
            run_on_runtime(runtime, async move {
                ensure_startup_recovered(&startup_recovery, &root, &data_dir, &known).await?;
                if !root.exists() {
                    return Ok(Vec::new());
                }
                let root_meta = fs::symlink_metadata(&root)?;
                ensure!(
                    !root_meta.file_type().is_symlink() && root_meta.is_dir(),
                    "archive root is not a valid directory"
                );
                let mut items = Vec::new();
                for entry in fs::read_dir(&root)? {
                    let entry = entry?;
                    let Ok(archive_id) = entry.file_name().into_string() else {
                        continue;
                    };
                    if validate_archive_id(&archive_id).is_err() {
                        continue;
                    }
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_symlink() || !ft.is_dir() {
                        continue;
                    }
                    let Ok(dir) = resolve_archive_dir(&root, &archive_id) else {
                        continue;
                    };
                    if !is_regular_file(&dir.join(ARCHIVE_DB_FILE)) {
                        continue;
                    }
                    if let Ok(item) = read_archive_summary(archive_id, dir, now_ms).await {
                        items.push(item);
                    }
                }
                items.sort_by(|a, b| {
                    b.archived_at_ms
                        .cmp(&a.archived_at_ms)
                        .then_with(|| a.archive_id.cmp(&b.archive_id))
                });
                Ok(items)
            })
            .await
        })
    }

    fn restore_archived_workspace<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, RestoredWorkspace> {
        let pool = self.pool.clone();
        let archive_id = archive_id.to_owned();
        let lock = self
            .pool
            .upgrade()
            .map(|owner| ArchiveLockGuard::acquire_archive(&owner, &archive_id));
        #[cfg(test)]
        let (pause_hook, fail_cleanup) = {
            let mut hooks = self.test_hooks.borrow_mut();
            (hooks.pause_after_prepare.take(), hooks.fail_staged_cleanup)
        };
        Box::pin(async move {
            let _lock = match lock {
                Some(res) => res?,
                None => anyhow::bail!("desktop session pool closed"),
            };
            let Some(owner) = pool.upgrade() else {
                anyhow::bail!("desktop session pool closed");
            };
            let data_dir = owner.store.data_dir().to_path_buf();
            let root = archive_root(&data_dir);
            let known = owner.store.known_workspaces();
            let quarantined = owner.store.quarantined_workspaces();
            let startup_recovery = owner.archive_startup_recovery.clone();
            let now_ms = (owner.clock)();
            let runtime = owner.store.runtime_handle();
            drop(owner);

            let root_for_prepare = root.clone();
            let mut prepared = run_on_runtime(runtime.clone(), async move {
                ensure_startup_recovered(&startup_recovery, &root_for_prepare, &data_dir, &known)
                    .await?;
                let prepared =
                    prepare_restore_on_disk(data_dir, archive_id, known, quarantined, now_ms)
                        .await?;
                #[cfg(test)]
                if let Some((tx, rx)) = pause_hook {
                    let _ = tx.send(prepared.target_path.clone());
                    let _ = rx.await;
                }
                Ok(prepared)
            })
            .await?;

            let Some(owner) = pool.upgrade() else {
                anyhow::bail!("desktop session pool closed");
            };
            owner
                .store
                .register_import(&prepared.new_id, &prepared.name)?;
            prepared.committed = true;
            owner.remember_registry_baseline(&prepared.new_id, &prepared.name);
            owner.bump_archive_revision();
            owner.notify_registry_changed();
            let restored_at_ms = (owner.clock)();
            drop(owner);

            let staged_dir = prepared.staged_archive_dir.clone();
            let orig_id = (prepared.orig_id != prepared.new_id).then(|| prepared.orig_id.clone());
            let orig_for_refs = orig_id.clone();
            let other_refs = run_on_runtime(runtime.clone(), async move {
                clean_dir_sidecars(&staged_dir)?;
                #[cfg(test)]
                anyhow::ensure!(!fail_cleanup, "injected staged archive cleanup failure");
                fs::remove_dir_all(&staged_dir)?;
                let other_refs = if let Some(orig) = orig_for_refs.as_deref() {
                    other_archive_references_original_id(&root, orig).await
                } else {
                    false
                };
                Ok(other_refs)
            })
            .await?;

            let _ = cleanup_tombstoned_original_db(&pool, runtime, orig_id, other_refs).await;

            let docs = std::mem::take(&mut prepared.docs);
            let blobs = std::mem::take(&mut prepared.blobs);
            let id = std::mem::take(&mut prepared.new_id);
            let name = std::mem::take(&mut prepared.name);
            Ok(RestoredWorkspace {
                workspace: DesktopWorkspace {
                    id,
                    name,
                    kind: WorkspaceKind::Local,
                },
                docs,
                blobs,
                restored_at_ms,
            })
        })
    }

    fn delete_archived_workspace_permanently<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, ()> {
        let pool = self.pool.clone();
        let archive_id = archive_id.to_owned();
        let lock = self
            .pool
            .upgrade()
            .map(|owner| ArchiveLockGuard::acquire_archive(&owner, &archive_id));
        Box::pin(async move {
            let _lock = match lock {
                Some(res) => res?,
                None => anyhow::bail!("desktop session pool closed"),
            };
            let Some(owner) = pool.upgrade() else {
                anyhow::bail!("desktop session pool closed");
            };
            let data_dir = owner.store.data_dir().to_path_buf();
            let root = archive_root(&data_dir);
            let known = owner.store.known_workspaces();
            let startup_recovery = owner.archive_startup_recovery.clone();
            let runtime = owner.store.runtime_handle();
            drop(owner);

            let runtime_task = runtime.clone();
            let root_for_task = root.clone();
            let (orig_id, other_refs) = run_on_runtime(runtime_task, async move {
                ensure_startup_recovered(&startup_recovery, &root_for_task, &data_dir, &known)
                    .await?;
                let target = resolve_archive_dir(&root_for_task, &archive_id)?;
                ensure!(
                    target.is_dir(),
                    "archived workspace `{archive_id}` not found"
                );
                let orig_id = read_original_id_before_delete(&target).await;
                clean_dir_sidecars(&target)?;
                fs::remove_dir_all(&target)?;
                let other_refs = if let Some(orig) = orig_id.as_deref() {
                    other_archive_references_original_id(&root_for_task, orig).await
                } else {
                    false
                };
                Ok((orig_id, other_refs))
            })
            .await?;

            if let Some(owner) = pool.upgrade() {
                owner.bump_archive_revision();
                owner.notify_registry_changed();
            }
            let _ = cleanup_tombstoned_original_db(&pool, runtime, orig_id, other_refs).await;
            Ok(())
        })
    }

    fn archive_local_workspace(&self, snapshot: WorkspaceArchiveSnapshot) -> ArchiveFuture<'_, ()> {
        let pool = self.pool.clone();
        let ws_id = snapshot.workspace_id.clone();
        #[cfg(test)]
        let (fail_stage, pause_before_vacuum) = {
            let mut hooks = self.test_hooks.borrow_mut();
            (hooks.fail_archive_stage, hooks.pause_before_vacuum.take())
        };
        let lock = self
            .pool
            .upgrade()
            .map(|owner| ArchiveLockGuard::acquire_workspace(&owner, &ws_id));
        Box::pin(async move {
            let _lock = match lock {
                Some(res) => res?,
                None => anyhow::bail!("desktop session pool closed"),
            };
            let _drain_on_drop = DrainOnDrop(pool.clone());
            let Some(owner) = pool.upgrade() else {
                anyhow::bail!("desktop session pool closed");
            };
            let pause_guard = owner.store.pause_writes_for_archive(&ws_id);
            let archived_at_ms = (owner.clock)();
            let data_dir = owner.store.data_dir().to_path_buf();
            let known = owner.store.known_workspaces();
            let startup_recovery = owner.archive_startup_recovery.clone();
            owner.store.with_deferred_io(|| {
                for workspaces in owner.all_workspaces() {
                    workspaces.save();
                }
            });
            let (source_db, pending_writes) = owner.store.snapshot_workspace_for_archive(&ws_id)?;
            let runtime = owner.store.runtime_handle();
            drop(owner);

            let has_source_db = source_db.is_some();
            let root = archive_root(&data_dir);
            let space_id_for_stage = snapshot.workspace_id.clone();
            let (final_dir, guard) = run_on_runtime(runtime.clone(), async move {
                ensure_startup_recovered(&startup_recovery, &root, &data_dir, &known).await?;
                fs::create_dir_all(&root)?;
                let archive_id = allocate_archive_id(&root, &space_id_for_stage, archived_at_ms);
                let final_dir = resolve_archive_dir(&root, &archive_id)?;
                let staging_dir = root.join(format!(".staging-{:x}", try_random_client_id()?));
                fs::create_dir_all(&staging_dir)?;
                let guard = TempDirGuard(Some(staging_dir.clone()));

                #[cfg(test)]
                if let Some((tx, rx)) = pause_before_vacuum {
                    let _ = tx.send(());
                    let _ = rx.await;
                }
                if let Some(src_path) = source_db {
                    vacuum_source_into_staging(&src_path, &staging_dir.join(ARCHIVE_DB_FILE))
                        .await?;
                }
                Ok((final_dir, guard))
            })
            .await?;

            // Release the per-workspace write pause as soon as the read-only VACUUM INTO copy finishes.
            drop(pause_guard);

            let space_id = snapshot.workspace_id;
            let name = snapshot.name;
            let docs = snapshot.docs;
            run_on_runtime(runtime, async move {
                let staging_dir = guard
                    .0
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("missing staging directory"))?
                    .clone();
                let staging_db = staging_dir.join(ARCHIVE_DB_FILE);
                let doc_count = finalize_archive_database(
                    &staging_db,
                    &space_id,
                    has_source_db,
                    docs,
                    pending_writes,
                    archived_at_ms,
                )
                .await?;
                let meta = ArchiveMeta {
                    original_workspace_id: space_id,
                    name,
                    archived_at_ms,
                    doc_count,
                };
                write_archive_meta_atomic(&staging_dir.join(ARCHIVE_META_FILE), &meta)?;
                #[cfg(test)]
                anyhow::ensure!(!fail_stage, "injected archive staging failure");

                fs::rename(&staging_dir, &final_dir)?;
                sync_parent_dir(&final_dir);
                guard.disarm();
                Ok(())
            })
            .await?;

            if let Some(owner) = pool.upgrade() {
                owner.bump_archive_revision();
                owner.notify_registry_changed();
            }
            Ok(())
        })
    }
}
