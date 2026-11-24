//! Publish the first local workspace after its SQLite seed is complete.

use std::{fs, io, path::Path};

use affine_client::{ClientError, ClientResult};
use affine_mobile::host_sync_bridge::seed_first_workspace;
use affine_store::{
    sqlite::{SqliteDocStorage, resolve_workspace_db_path},
    workspace_db::derive_page_id_for_op,
};
use blocksuite_playground_doc::{DocError, session::PageDocSession};
use uuid::{Uuid, Version};

/// The caller keeps the UUID until it registers the workspace. An interruption after
/// publication leaves the same complete seed for the next attempt to validate.
pub(crate) fn prepare_first_workspace(
    base_dir: &Path,
    space_id: &str,
    now_ms: i64,
) -> ClientResult<String> {
    if !Uuid::parse_str(space_id)
        .is_ok_and(|id| id.get_version() == Some(Version::Random) && id.to_string() == space_id)
    {
        return Err(ClientError::Store("invalid first workspace ID".into()));
    }
    let path = resolve_workspace_db_path(base_dir, "workspace", "local", space_id)?;
    let parent = path
        .parent()
        .ok_or_else(|| ClientError::Store("the workspace has no parent directory".into()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(storage_io)?;
    if path.try_exists().map_err(storage_io)? {
        return runtime.block_on(read_first_page(&path, space_id));
    }

    fs::create_dir_all(parent).map_err(storage_io)?;
    let stage = parent.join(format!(".first-workspace-{}", Uuid::new_v4()));
    fs::create_dir(&stage).map_err(storage_io)?;
    let staged_db = stage.join("workspace.db");
    let result = (|| {
        let page_id = runtime.block_on(async {
            let storage = SqliteDocStorage::open_single_file(&staged_db).await?;
            let seeded = async {
                storage.set_space_id(space_id).await?;
                seed_first_workspace(&storage, space_id, now_ms).await
            }
            .await;
            storage.close().await;
            seeded
        })?;
        fs::File::open(&staged_db)
            .and_then(|file| file.sync_all())
            .map_err(storage_io)?;
        // Both paths are on the same volume. An existing destination is never replaced.
        match fs::hard_link(&staged_db, &path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                runtime.block_on(read_first_page(&path, space_id))?;
            }
            Err(e) => return Err(storage_io(e)),
        }
        fs::File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(storage_io)?;
        Ok(page_id)
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

async fn read_first_page(path: &Path, space_id: &str) -> ClientResult<String> {
    let storage = SqliteDocStorage::open_read_only(path.to_string_lossy().into_owned());
    let result = async {
        let root = super::workspace_store::read_local_root(&storage, space_id, false).await?;
        let page_id = derive_page_id_for_op(space_id, "getting-started");
        if root.get_page(&page_id)?.is_none() {
            return Err(ClientError::Store(
                "the first page is missing from the root".into(),
            ));
        }
        let page = storage
            .get_doc_readonly(&page_id)
            .await?
            .ok_or_else(|| ClientError::Store("the first page is missing".into()))?;
        let error = |err: DocError| ClientError::Store(err.to_string());
        let mut session = PageDocSession::new(&page_id, 1).map_err(error)?;
        session.apply_remote_update_v1(&page.bin).map_err(error)?;
        if session.read_page_snapshot().map_err(error)?.root.is_none() {
            return Err(ClientError::Store("the first page is empty".into()));
        }
        Ok(page_id)
    }
    .await;
    storage.close().await;
    result
}

fn storage_io(e: io::Error) -> ClientError {
    ClientError::Store(format!("preparing the first workspace: {e}"))
}
