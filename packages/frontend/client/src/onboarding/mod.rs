//! Shared onboarding workspace seeding (`onboarding.zip` + `'First Folder'`) aligned with
//! JS `v0.27.5` `first-app-data.ts`.

pub mod compat_bs_zip_v1;
pub mod image_mime;
pub mod mini_zip;
pub mod portable;

use std::{collections::BTreeMap, sync::Arc};

use affine_store::{
    blob::matches_blob_sha256,
    directory::{CreateDocId, CreateDocRequest, DocId},
    workspace_db::{FolderRow, WorkspaceDbTableName},
};
use blocksuite_playground_doc::{fractional_index::generate_key_between, session::PageDocSession};

use crate::{ClientError, ClientResult, WorkspaceSession, random_uuid_v4};

pub use compat_bs_zip_v1::{DecodedSnapshotBundle, DecodedSnapshotDoc};
pub use portable::{PortableBlob, PortableDoc, PortableDocBundle, SnapshotKind, snapshot_kind};

/// Single non-Wasm embedded copy of the official `onboarding.zip` archive.
#[cfg(not(target_family = "wasm"))]
pub const ONBOARDING_ZIP_BYTES: &[u8] =
    include_bytes!("../../../templates/onboarding/onboarding.zip");

/// Default first-open workspace name matching JS `v0.27.5` `DEFAULT_WORKSPACE_NAME`.
pub const DEFAULT_ONBOARDING_WORKSPACE_NAME: &str = "Demo Workspace";

/// Default folder name created for the folder/tags tutorial document.
pub const FIRST_FOLDER_NAME: &str = "First Folder";

/// Title prefix used to identify the default opened onboarding page.
pub const GETTING_STARTED_TITLE_PREFIX: &str = "Getting Started";

/// Title prefix used to identify the document linked inside `'First Folder'`.
pub const FOLDER_TUTORIAL_TITLE_PREFIX: &str = "How to use folder and Tags";

/// How document, client, and folder IDs are generated when decoding `onboarding.zip`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnboardingIdMode<'a> {
    /// Deterministic IDs derived from `(space_id, snapshot_orig_id)` so concurrent lock-free
    /// first-open tabs merge idempotently into a single workspace copy.
    Deterministic { space_id: &'a str },
    /// Independent random IDs for user-initiated workspace creation.
    Random,
}

/// Decoded onboarding bundle ready to seed into a local or cloud workspace.
#[derive(Clone, Debug)]
pub struct OnboardingSeed {
    pub docs: Vec<DecodedSnapshotDoc>,
    pub blobs: BTreeMap<String, PortableBlob>,
    pub default_doc_id: String,
    pub first_folder_rows: Vec<FolderRow>,
}

/// Deterministic `WorkspaceDb` client ID derived from `space_id` for lock-free first-open merge.
pub fn deterministic_workspace_client_id(space_id: &str) -> u64 {
    compat_bs_zip_v1::deterministic_client_id("onboarding-ws-client", space_id, "root")
}

/// Decode `onboarding.zip` into documents, SHA-256 keyed blobs, `default_doc_id`, and optional
/// `'First Folder'` placement rows.
pub fn decode_onboarding_seed(
    zip_bytes: &[u8],
    now_ms: i64,
    id_mode: OnboardingIdMode<'_>,
) -> ClientResult<OnboardingSeed> {
    let entries: Vec<(String, Vec<u8>)> = mini_zip::read(zip_bytes)?
        .into_iter()
        .map(|(path, bytes)| (path.to_owned(), bytes))
        .collect();
    let decoded = compat_bs_zip_v1::decode_entries_with_id_mode(entries, now_ms, id_mode)?;
    preflight_blobs(&decoded.blobs)?;

    let default_doc_id = decoded
        .docs
        .iter()
        .find(|doc| doc.title.starts_with(GETTING_STARTED_TITLE_PREFIX))
        .or_else(|| decoded.docs.first())
        .map(|doc| doc.doc.id.clone())
        .ok_or_else(|| ClientError::Store("Onboarding archive contains no documents.".into()))?;

    let first_folder_rows = if let Some(tutorial) = decoded
        .docs
        .iter()
        .find(|doc| doc.title.starts_with(FOLDER_TUTORIAL_TITLE_PREFIX))
    {
        let (folder_id, link_id) = match id_mode {
            OnboardingIdMode::Deterministic { space_id } => (
                compat_bs_zip_v1::deterministic_id(
                    "onboarding-folder-id",
                    space_id,
                    FIRST_FOLDER_NAME,
                    "fld",
                ),
                compat_bs_zip_v1::deterministic_id(
                    "onboarding-folder-link-id",
                    space_id,
                    &tutorial.orig_id,
                    "flk",
                ),
            ),
            OnboardingIdMode::Random => (
                random_uuid_v4().map_err(ClientError::Store)?,
                random_uuid_v4().map_err(ClientError::Store)?,
            ),
        };
        let end_index = generate_key_between(None, None).unwrap_or_else(|_| "a0".to_owned());
        vec![
            FolderRow {
                id: folder_id.clone(),
                parent_id: None,
                folder_type: "folder".to_owned(),
                data: FIRST_FOLDER_NAME.to_owned(),
                index: end_index.clone(),
            },
            FolderRow {
                id: link_id,
                parent_id: Some(folder_id),
                folder_type: "doc".to_owned(),
                data: tutorial.doc.id.clone(),
                index: end_index,
            },
        ]
    } else {
        Vec::new()
    };

    Ok(OnboardingSeed {
        docs: decoded.docs,
        blobs: decoded.blobs,
        default_doc_id,
        first_folder_rows,
    })
}

fn preflight_blobs(blobs: &BTreeMap<String, PortableBlob>) -> ClientResult<()> {
    for (key, blob) in blobs {
        if blob.bytes.is_empty() || !matches_blob_sha256(key, &blob.bytes) {
            return Err(ClientError::Store(format!(
                "Onboarding blob `{key}` failed SHA-256 preflight."
            )));
        }
    }
    Ok(())
}

/// Atomically seed `seed` into an empty `WorkspaceSession` (idempotent guard: returns `Ok(None)`
/// if `meta.pages` or `db$folders` is already non-empty).
///
/// Preflights all blob SHA-256 digests before touching CRDT state, queues all blobs for upload,
/// writes all documents via transactional `apply_batch`, and writes `'First Folder'` + doc link
/// in a single `db$folders` transaction only after all documents succeed (rolling back documents
/// in reverse order if folder write fails).
pub fn seed_onboarding_into_session(
    session: &mut WorkspaceSession,
    seed: &OnboardingSeed,
    now_ms: i64,
) -> ClientResult<Option<String>> {
    // 1. Empty-workspace idempotency guard: only seed when both meta.pages and db$folders are empty.
    {
        let dir = session.directory().lock_directory();
        let db = dir.db();
        let pages = db
            .root()
            .list_pages()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if !pages.is_empty() {
            return Ok(None);
        }
        if let Some(table) = db.db_table(WorkspaceDbTableName::Folders) {
            let rows = table
                .list_rows::<FolderRow>()
                .map_err(|e| ClientError::Store(e.to_string()))?;
            if !rows.is_empty() {
                return Ok(None);
            }
        }
    }

    // 2. Preflight all blobs before touching any CRDT state.
    preflight_blobs(&seed.blobs)?;

    // 3. Write all documents atomically with reverse rollback.
    for item in &seed.docs {
        let dir = session.directory().lock_directory();
        let existing = dir
            .db()
            .root()
            .get_page(&item.doc.id)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if existing.is_some() {
            return Err(ClientError::Store(
                "The document ID is already in use.".into(),
            ));
        }
    }
    portable::apply_batch(
        session,
        &seed.docs,
        |session, item| save_onboarding_doc(session, item, now_ms),
        |session, item| rollback_onboarding_doc(session, &item.doc.id, now_ms),
    )?;

    // 4. Only after all documents succeed, write 'First Folder' + doc link in one db$folders tx.
    if !seed.first_folder_rows.is_empty() {
        let folder_result = (|| -> ClientResult<()> {
            let diff = {
                let mut dir = session.directory().lock_directory();
                dir.db_mut()
                    .upsert_db_rows(WorkspaceDbTableName::Folders, &seed.first_folder_rows)
                    .map_err(|e| ClientError::Store(e.to_string()))?
            };
            session.push_db_table_update(WorkspaceDbTableName::Folders, diff, now_ms)
        })();
        if let Err(err) = folder_result {
            for item in seed.docs.iter().rev() {
                let _ = rollback_onboarding_doc(session, &item.doc.id, now_ms);
            }
            return Err(err);
        }
    }

    // 5. Only after all CRDT docs and folder rows succeed, queue blobs for upload/persistence.
    for (key, blob) in &seed.blobs {
        let mime = image_mime::sniff(&blob.bytes).unwrap_or("application/octet-stream");
        session.queue_shared_blob_upload(key, Arc::new(blob.bytes.clone()), mime, now_ms)?;
    }

    Ok(Some(seed.default_doc_id.clone()))
}

fn save_onboarding_doc(
    session: &mut WorkspaceSession,
    item: &DecodedSnapshotDoc,
    now_ms: i64,
) -> ClientResult<()> {
    let doc = &item.doc;
    let empty =
        PageDocSession::new(&doc.id, doc.client).map_err(|e| ClientError::Store(e.to_string()))?;
    {
        let mut dir = session.directory().lock_directory();
        dir.create_doc(CreateDocRequest {
            id: CreateDocId::explicit(
                DocId::new(doc.id.clone()).map_err(|e| ClientError::Store(e.to_string()))?,
            ),
            title: item.title.clone(),
            mode: doc.mode,
            now_ms: doc.create_date_ms,
        })
        .map_err(|e| ClientError::Store(e.to_string()))?;
        if !doc.tags.is_empty() {
            dir.db_mut()
                .set_page_tags(&doc.id, &doc.tags)
                .map_err(|e| ClientError::Store(e.to_string()))?;
        }
    }
    let updates = session.directory_mut().drain_pending_updates();
    session.enqueue_pending_persist_updates(updates.clone());
    for update in updates {
        session.queue_doc_update(&update.doc_id, update.update, now_ms)?;
    }
    session.register_loaded_doc(doc.id.clone(), empty);
    if session.merge_local_doc_update(&doc.id, &doc.update_v1, now_ms)? {
        Ok(())
    } else {
        Err(ClientError::Store(
            "Cannot save the onboarding document.".into(),
        ))
    }
}

fn rollback_onboarding_doc(
    session: &mut WorkspaceSession,
    doc_id: &str,
    now_ms: i64,
) -> ClientResult<()> {
    let res = session.delete_document_permanently(doc_id, now_ms);
    if res.is_err() {
        let compensating = session.directory_mut().drain_pending_updates();
        if !compensating.is_empty() {
            session.enqueue_pending_persist_updates(compensating);
        }
    }
    res.map(|_| ())
}

#[cfg(test)]
mod tests;
