//! Publish the first local workspace after its SQLite seed is complete.

use std::{fs, io, path::Path};

use affine_client::{ClientError, ClientResult, onboarding::GETTING_STARTED_TITLE_PREFIX};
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
    prepare_first_workspace_inner(base_dir, space_id, now_ms, |_| {})
}

fn prepare_first_workspace_inner(
    base_dir: &Path,
    space_id: &str,
    now_ms: i64,
    before_hard_link: impl FnOnce(&Path),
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
        let mut page_id = runtime.block_on(async {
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
        before_hard_link(&path);
        // Both paths are on the same volume. An existing destination is never replaced.
        match fs::hard_link(&staged_db, &path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                page_id = runtime.block_on(read_first_page(&path, space_id))?;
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
        let pages = root.list_pages()?;
        let page_id = pages
            .iter()
            .find(|page| page.title.starts_with(GETTING_STARTED_TITLE_PREFIX))
            .map(|page| page.id.clone())
            .or_else(|| {
                let legacy_id = derive_page_id_for_op(space_id, "getting-started");
                root.get_page(&legacy_id).ok().flatten().map(|_| legacy_id)
            })
            .ok_or_else(|| ClientError::Store("the first page is missing from the root".into()))?;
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

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{PageIdSource, PendingDocUpdate, WorkspaceRootDoc};
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    use super::*;

    fn write_custom_workspace(
        path: &Path,
        space_id: &str,
        id_source: PageIdSource<'_>,
        title: &str,
    ) -> String {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::open_single_file(path).await.unwrap();
            storage.set_space_id(space_id).await.unwrap();
            let mut root = WorkspaceRootDoc::new(space_id, 7);
            root.initialize_named_meta("Demo Workspace").unwrap();
            let page_id = root.create_page(id_source, title, 100).unwrap().page_id;
            let mut page = PageDocSession::new(&page_id, 7).unwrap();
            page.add_block(
                "page",
                BlockSpec::Page {
                    title: title.into(),
                },
                None,
                None,
                100,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                100,
            )
            .unwrap();
            page.add_block(
                "body",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Winner content".into(),
                },
                Some("note"),
                None,
                100,
            )
            .unwrap();
            let updates = [
                PendingDocUpdate {
                    doc_id: space_id.to_owned(),
                    update: root.encode_update_v1().unwrap(),
                },
                PendingDocUpdate {
                    doc_id: page_id.clone(),
                    update: page.encode_update_v1().unwrap(),
                },
            ];
            storage
                .push_updates_batch(&updates, None, 100)
                .await
                .unwrap();
            storage.close().await;
            page_id
        })
    }

    #[test]
    fn prepare_first_workspace_already_exists_race_returns_winner_page_id() {
        let base = std::env::temp_dir().join(format!("affine-ios-fw-race-{}", Uuid::new_v4()));
        let space_id = Uuid::new_v4().to_string();
        let winner_id = std::cell::RefCell::new(String::new());

        let returned = prepare_first_workspace_inner(&base, &space_id, 1_000, |dest| {
            // Simulate a concurrent winner publishing a workspace with a distinct page ID
            // right before this caller's `fs::hard_link`.
            let id = write_custom_workspace(
                dest,
                &space_id,
                PageIdSource::Explicit("winner-getting-started-page"),
                "Getting Started (Winner)",
            );
            *winner_id.borrow_mut() = id;
        })
        .expect("AlreadyExists must recover winner page_id");

        assert_eq!(returned, *winner_id.borrow());
        assert_eq!(returned, "winner-getting-started-page");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn read_first_page_falls_back_to_legacy_derived_page_id_on_upgrade() {
        let base = std::env::temp_dir().join(format!("affine-ios-fw-legacy-{}", Uuid::new_v4()));
        let space_id = Uuid::new_v4().to_string();
        let path = resolve_workspace_db_path(&base, "workspace", "local", &space_id).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        let legacy_id = write_custom_workspace(
            &path,
            &space_id,
            PageIdSource::DerivedFromOp("getting-started"),
            "Renamed Legacy First Page",
        );
        assert_eq!(
            legacy_id,
            derive_page_id_for_op(&space_id, "getting-started")
        );

        let resolved = prepare_first_workspace(&base, &space_id, 2_000)
            .expect("legacy workspace must resolve via derived fallback");
        assert_eq!(resolved, legacy_id);
        let _ = fs::remove_dir_all(&base);
    }
}
