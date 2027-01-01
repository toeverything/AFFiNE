//! Initial content of a new local workspace on the native mobile hosts.

use affine_client::{
    ClientError, ClientResult,
    onboarding::{
        DEFAULT_ONBOARDING_WORKSPACE_NAME, ONBOARDING_ZIP_BYTES, OnboardingIdMode,
        decode_onboarding_seed, deterministic_workspace_client_id, image_mime,
    },
};
use affine_store::{
    LOCAL_USER_ID,
    directory::{CreateDocId, CreateDocRequest, DocId, WorkspaceDirectory},
    sqlite::{SetBlob, SqliteDocStorage},
    workspace_db::{PendingDocUpdate, WorkspaceDb, WorkspaceDbTableName, WorkspaceRootDoc},
};

pub const FIRST_WORKSPACE_NAME: &str = DEFAULT_ONBOARDING_WORKSPACE_NAME;

/// Write the onboarding archive (2 documents, 19 attachment blobs, `db$docProperties`, and
/// `'First Folder'` in `db$folders`) into an empty, private SQLite store before it is published.
pub async fn seed_first_workspace(
    storage: &SqliteDocStorage,
    space_id: &str,
    now_ms: i64,
) -> ClientResult<String> {
    if space_id.is_empty()
        || storage.is_read_only()
        || storage.get_space_id().await?.as_deref() != Some(space_id)
        || !storage.get_doc_clocks(None).await?.is_empty()
    {
        return Err(ClientError::Store("Expected a new local workspace.".into()));
    }
    let seed = decode_onboarding_seed(
        ONBOARDING_ZIP_BYTES,
        now_ms,
        OnboardingIdMode::Deterministic { space_id },
    )?;
    let client_id = deterministic_workspace_client_id(space_id);
    let mut root = WorkspaceRootDoc::new(space_id, client_id);
    root.initialize_named_meta(FIRST_WORKSPACE_NAME)?;
    let mut dir = WorkspaceDirectory::new(WorkspaceDb::with_root(root, LOCAL_USER_ID, client_id));
    for item in &seed.docs {
        let doc = &item.doc;
        dir.create_doc(CreateDocRequest {
            id: CreateDocId::explicit(
                DocId::new(doc.id.clone()).map_err(|err| ClientError::Store(err.to_string()))?,
            ),
            title: item.title.clone(),
            mode: doc.mode,
            now_ms: doc.create_date_ms,
        })
        .map_err(|err| ClientError::Store(err.to_string()))?;
        if !doc.tags.is_empty() {
            dir.db_mut().set_page_tags(&doc.id, &doc.tags)?;
        }
    }
    if !seed.first_folder_rows.is_empty() {
        dir.db_mut()
            .upsert_db_rows(WorkspaceDbTableName::Folders, &seed.first_folder_rows)?;
    }

    let blobs: Vec<SetBlob> = seed
        .blobs
        .into_iter()
        .map(|(key, blob)| {
            let mime = image_mime::sniff(&blob.bytes)
                .unwrap_or("application/octet-stream")
                .to_owned();
            SetBlob {
                key,
                data: blob.bytes,
                mime,
            }
        })
        .collect();

    let mut updates = Vec::with_capacity(seed.docs.len() + 3);
    updates.push(PendingDocUpdate {
        doc_id: space_id.to_owned(),
        update: dir.db().root().encode_update_v1()?,
    });
    for item in &seed.docs {
        updates.push(PendingDocUpdate {
            doc_id: item.doc.id.clone(),
            update: item.doc.update_v1.clone(),
        });
    }
    if let Some(table) = dir.db().db_table(WorkspaceDbTableName::DocProperties) {
        updates.push(PendingDocUpdate {
            doc_id: WorkspaceDbTableName::DocProperties.local_doc_id(),
            update: table.encode_update_v1()?,
        });
    }
    if let Some(table) = dir.db().db_table(WorkspaceDbTableName::Folders) {
        updates.push(PendingDocUpdate {
            doc_id: WorkspaceDbTableName::Folders.local_doc_id(),
            update: table.encode_update_v1()?,
        });
    }

    storage.set_blobs_batch(blobs).await?;
    storage.push_updates_batch(&updates, None, now_ms).await?;
    Ok(seed.default_doc_id)
}

#[cfg(test)]
mod tests {
    use affine_client::onboarding::{
        FIRST_FOLDER_NAME, FOLDER_TUTORIAL_TITLE_PREFIX, GETTING_STARTED_TITLE_PREFIX,
    };
    use affine_store::{
        blob::matches_blob_sha256,
        workspace_db::{FolderRow, WorkspaceDb, WorkspaceDbTableName},
    };
    use blocksuite_playground_doc::session::PageDocSession;

    use super::*;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("affine-mobile-fw-{}-{seq}", std::process::id(),));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn seed_first_workspace_writes_two_docs_19_blobs_and_first_folder_deterministically() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = TempDir::new();
        let space_id = "11111111-1111-4111-8111-111111111111";

        let seed_once = |file: &str| {
            let path = dir.0.join(file);
            rt.block_on(async {
                let storage = SqliteDocStorage::open_single_file(&path).await.unwrap();
                storage.set_space_id(space_id).await.unwrap();
                let default_id = seed_first_workspace(&storage, space_id, 1_765_000_000_000)
                    .await
                    .unwrap();
                storage.close().await;
                (path, default_id)
            })
        };

        let (db_a, default_a) = seed_once("a.db");
        let (_db_b, default_b) = seed_once("b.db");
        assert_eq!(default_a, default_b);

        rt.block_on(async {
            let storage = SqliteDocStorage::open_read_only(db_a.to_string_lossy().into_owned());
            let clocks = storage.get_doc_clocks(None).await.unwrap();
            // space_id + 2 docs + db$folders (+ db$docProperties if any doc is non-Page)
            assert!(clocks.len() == 4 || clocks.len() == 5);

            let root_rec = storage.get_doc_readonly(space_id).await.unwrap().unwrap();
            let folders_rec = storage
                .get_doc_readonly(&WorkspaceDbTableName::Folders.local_doc_id())
                .await
                .unwrap()
                .unwrap();
            let props_rec = storage
                .get_doc_readonly(&WorkspaceDbTableName::DocProperties.local_doc_id())
                .await
                .unwrap();
            let mut initial_tables: Vec<(WorkspaceDbTableName, &[u8])> =
                vec![(WorkspaceDbTableName::Folders, &folders_rec.bin)];
            if let Some(ref props) = props_rec {
                initial_tables.push((WorkspaceDbTableName::DocProperties, &props.bin));
            }

            let db = WorkspaceDb::from_root_update_v1(
                space_id,
                LOCAL_USER_ID,
                1,
                &root_rec.bin,
                &initial_tables,
            )
            .unwrap();
            assert_eq!(db.root().name().as_deref(), Some(FIRST_WORKSPACE_NAME));
            let pages = db.root().list_pages().unwrap();
            assert_eq!(pages.len(), 2);
            let getting_started = pages
                .iter()
                .find(|p| p.title.starts_with(GETTING_STARTED_TITLE_PREFIX))
                .expect("Getting Started page");
            assert_eq!(getting_started.id, default_a);
            let tutorial = pages
                .iter()
                .find(|p| p.title.starts_with(FOLDER_TUTORIAL_TITLE_PREFIX))
                .expect("Folder tutorial page");

            let folders = db
                .db_table(WorkspaceDbTableName::Folders)
                .unwrap()
                .list_rows::<FolderRow>()
                .unwrap();
            assert_eq!(folders.len(), 2);
            let folder_row = folders
                .iter()
                .find(|row| row.folder_type == "folder")
                .expect("First Folder row");
            assert_eq!(folder_row.parent_id, None);
            assert_eq!(folder_row.data, FIRST_FOLDER_NAME);
            let link_row = folders
                .iter()
                .find(|row| row.folder_type == "doc")
                .expect("doc link row");
            assert_eq!(link_row.parent_id.as_deref(), Some(folder_row.id.as_str()));
            assert_eq!(link_row.data, tutorial.id);

            for page in &pages {
                let rec = storage.get_doc_readonly(&page.id).await.unwrap().unwrap();
                let mut session = PageDocSession::new(&page.id, 1).unwrap();
                session.apply_remote_update_v1(&rec.bin).unwrap();
                assert!(session.read_page_snapshot().unwrap().root.is_some());
            }

            let blob_keys = storage.list_blobs().await.unwrap();
            assert_eq!(blob_keys.len(), 19);
            for key in &blob_keys {
                let blob = storage.get_blob(&key.key).await.unwrap().unwrap();
                assert!(!blob.data.is_empty());
                assert!(matches_blob_sha256(&key.key, &blob.data));
            }

            // Re-seeding a non-empty store must fail.
            storage.close().await;
            let rw = SqliteDocStorage::open_single_file(&db_a).await.unwrap();
            assert!(seed_first_workspace(&rw, space_id, 2_000).await.is_err());
            rw.close().await;
        });
    }
}
