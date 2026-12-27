//! Import a workspace chosen in the native file prompt.

use std::{
    fs,
    path::{Path, PathBuf},
    rc::Weak,
};

use affine_desktop::{
    DesktopWorkspace, WorkspaceKind,
    sidebar::import_workspace::{
        ImportWorkspaceError, ImportWorkspaceFuture, ImportWorkspacePort, ImportedWorkspace,
    },
};
use affine_store::sqlite::SqliteDocStorage;
use anyhow::{Context as _, Result, ensure};
use ui::{App, PathPromptOptions};

use super::{
    disk::{self, TempFileGuard},
    restore::{publish_workspace_copy, read_workspace_copy, rebind_restored_db},
};
use crate::{local_host::workspace_path, session_pool::WorkspaceSessionPool};

const IMPORT_EXTENSIONS: &[&str] = &["affine", "db"];
const IMPORT_MESSAGE: &str = ".affine, .db";

fn import_prompt_options(prompt: &'static str) -> PathPromptOptions {
    PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.into()),
        message: Some(IMPORT_MESSAGE.into()),
        allowed_extensions: IMPORT_EXTENSIONS,
    }
}

pub(crate) struct NativeWorkspaceImport(pub(crate) Weak<WorkspaceSessionPool>);

impl ImportWorkspacePort for NativeWorkspaceImport {
    fn import_workspace(&self, prompt: &'static str, app: &App) -> ImportWorkspaceFuture {
        let picked = app.prompt_for_paths(import_prompt_options(prompt));
        let pool = self.0.clone();
        Box::pin(async move {
            let outcome = async {
                let path = picked.await??.and_then(|paths| paths.into_iter().next());
                let Some(path) = path else { return Ok(None) };
                import_selected_file(&pool, path).await.map(Some)
            }
            .await;
            outcome.map_err(|error: anyhow::Error| {
                eprintln!("AFFiNE could not import a workspace file: {error:#}");
                error
                    .downcast_ref::<ImportWorkspaceError>()
                    .copied()
                    .unwrap_or(ImportWorkspaceError::Failed)
            })
        })
    }
}

async fn import_selected_file(
    pool: &Weak<WorkspaceSessionPool>,
    path: PathBuf,
) -> Result<ImportedWorkspace> {
    let owner = pool.upgrade().context("desktop session pool closed")?;
    let data_dir = owner.store.data_dir().to_owned();
    let now_ms = (owner.clock)();
    let runtime = owner.store.runtime_handle();
    drop(owner);

    let (imported, mut target_guard) =
        disk::run_on_runtime(runtime, prepare_file_import(data_dir, path, now_ms)).await?;
    let owner = pool.upgrade().context("desktop session pool closed")?;
    owner.register_workspace_copy(&imported.workspace.id, &imported.workspace.name)?;
    target_guard.0 = None;
    Ok(imported)
}

async fn prepare_file_import(
    data_dir: PathBuf,
    selected: PathBuf,
    now_ms: i64,
) -> Result<(ImportedWorkspace, TempFileGuard)> {
    use ImportWorkspaceError::{InvalidFile, InvalidPath};

    ensure!(
        selected
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                IMPORT_EXTENSIONS
                    .iter()
                    .any(|allowed| ext.eq_ignore_ascii_case(allowed))
            }),
        InvalidFile
    );
    let source_path = selected.canonicalize().context(InvalidPath)?;
    let data_dir = data_dir.canonicalize()?;
    ensure!(
        source_path.is_file() && !source_path.starts_with(&data_dir),
        InvalidPath
    );
    let source_name = source_path.to_str().context(InvalidPath)?;
    let id = format!("ws-local-{}", uuid::Uuid::new_v4().simple());
    let target_path = workspace_path(&data_dir, &id)?;
    let temp_path = data_dir.join(format!(".{id}.db"));
    let _temp_guard = TempFileGuard(Some(temp_path.clone()));
    stage_selected_database(source_name, &temp_path, &id).await?;

    let staging = SqliteDocStorage::open_single_file(&temp_path).await?;
    let copy = read_workspace_copy(&staging, None, None, None, now_ms).await;
    staging.close().await;
    let mut copy = copy.context(InvalidFile)?;
    rebind_restored_db(&temp_path, copy.space_id.as_deref(), &copy.root_id, &id).await?;
    let root = copy.docs.remove(&copy.root_id).context(InvalidFile)?;
    ensure!(copy.docs.insert(id.clone(), root).is_none(), InvalidFile);

    let parent = target_path
        .parent()
        .context("workspace path has no parent")?;
    fs::create_dir_all(parent)?;
    let target_guard = publish_workspace_copy(&temp_path, &target_path)?;
    Ok((
        ImportedWorkspace {
            workspace: DesktopWorkspace {
                id,
                name: copy.name,
                kind: WorkspaceKind::Local,
            },
            docs: copy.docs,
            blobs: copy.blobs,
            imported_at_ms: now_ms,
        },
        target_guard,
    ))
}

async fn stage_selected_database(source: &str, target: &Path, root_id: &str) -> Result<()> {
    let invalid = ImportWorkspaceError::InvalidFile;
    let storage = SqliteDocStorage::open_backup_immutable(source)
        .unwrap_or_else(|_| SqliteDocStorage::open_read_only(source));
    let result = async {
        if storage
            .validate_workspace_import_v2()
            .await
            .context(invalid)?
        {
            storage.vacuum_into(&target.to_string_lossy()).await?;
            let copy = SqliteDocStorage::open_backup_immutable(target.to_string_lossy())?;
            let valid = copy.validate_workspace_import_v2().await;
            copy.close().await;
            ensure!(valid.context(invalid)?, invalid);
        } else {
            ensure!(
                storage
                    .validate_workspace_import_v1()
                    .await
                    .context(invalid)?,
                invalid
            );
            storage
                .convert_workspace_import_v1(target, root_id)
                .await
                .context(invalid)?;
        }
        Ok(())
    }
    .await;
    storage.close().await;
    result
}

#[cfg(test)]
mod tests;
