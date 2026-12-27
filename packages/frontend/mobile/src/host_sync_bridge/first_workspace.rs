//! Initial content of a new local workspace on the native mobile hosts.

use affine_client::{ClientError, ClientResult};
use affine_store::{
    sqlite::SqliteDocStorage,
    workspace_db::{PageIdSource, PendingDocUpdate, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{
    DocError,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    try_random_client_id,
};

pub const FIRST_WORKSPACE_NAME: &str = "Demo Workspace";

/// Write the root and the first page together. The host owns this empty, private store
/// until it publishes the database and registers its ID.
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
    let error = |err: DocError| ClientError::Store(err.to_string());
    let client = try_random_client_id().map_err(error)?;
    let mut root = WorkspaceRootDoc::new(space_id, client);
    root.initialize_named_meta(FIRST_WORKSPACE_NAME)?;
    let title = "Getting Started";
    let page_id = root
        .create_page(
            PageIdSource::DerivedFromOp("getting-started"),
            title,
            now_ms,
        )?
        .page_id;
    let mut page = PageDocSession::new(&page_id, client).map_err(error)?;
    let time = now_ms.max(1) as u64;
    page.add_block(
        "page",
        BlockSpec::Page {
            title: title.into(),
        },
        None,
        None,
        time,
    )
    .map_err(error)?;
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        time,
    )
    .map_err(error)?;
    page.add_block(
        "welcome",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Welcome to AFFiNE! ".into(),
        },
        Some("note"),
        None,
        time,
    )
    .map_err(error)?;
    let updates = [
        PendingDocUpdate {
            doc_id: space_id.to_owned(),
            update: root.encode_update_v1()?,
        },
        PendingDocUpdate {
            doc_id: page_id.clone(),
            update: page.encode_update_v1().map_err(error)?,
        },
    ];
    storage.push_updates_batch(&updates, None, now_ms).await?;
    Ok(page_id)
}
