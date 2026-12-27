//! Workspace root metadata and profile read/write helpers.

use affine_store::workspace_db::{WorkspaceDb, WorkspaceRootDoc};
use blocksuite_playground_doc::{crdt_v1::new_doc_session, try_random_client_id};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypeTarget, YTypeKind,
};

pub(super) fn write_root_page_updated_date(
    root: &WorkspaceRootDoc,
    page_id: &str,
    now_ms: i64,
) -> affine_client::ClientResult<Option<Vec<u8>>> {
    let Some(page) = root
        .get_page(page_id)
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?
    else {
        return Ok(None);
    };
    if page.updated_date_ms == Some((now_ms as f64) as i64) {
        return Ok(None);
    }
    let client_id =
        try_random_client_id().map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    let bytes = root
        .encode_update_v1()
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    let mut scratch = WorkspaceDb::new(root.space_id(), "", client_id);
    scratch
        .apply_remote_root_update(&bytes)
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
    scratch
        .edit_page_meta(page_id, None, Some(now_ms))
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))
}

pub(super) fn open_root_y_doc(root: &WorkspaceRootDoc, client_id: u64) -> Option<DocSession<()>> {
    let bytes = root.encode_update_v1().ok()?;
    let mut doc = new_doc_session(
        DocOptions::from_identity(client_id, root.space_id().to_owned()),
        SessionConfig {
            undo: SessionUndoConfig::Disabled,
        },
    );
    if !bytes.is_empty() && bytes != [0, 0] {
        doc.apply_update_v1(&bytes).ok()?;
    }
    Some(doc)
}

pub(crate) fn read_root_workspace_name(root: &WorkspaceRootDoc) -> Option<String> {
    read_root_workspace_profile(root).name
}

pub(crate) struct RootWorkspaceProfile {
    pub name: Option<String>,
    pub avatar: Option<String>,
}

pub(crate) fn read_root_workspace_profile(root: &WorkspaceRootDoc) -> RootWorkspaceProfile {
    RootWorkspaceProfile {
        name: root.name(),
        avatar: root.meta_string("avatar").filter(|key| {
            let digest = key.strip_suffix('=').unwrap_or(key);
            digest.len() == 43
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }),
    }
}

pub(crate) fn write_root_workspace_name(root: &WorkspaceRootDoc, name: &str) -> Option<Vec<u8>> {
    write_root_workspace_field(root, "name", name)
        .ok()
        .flatten()
}

pub(crate) fn write_root_workspace_field(
    root: &WorkspaceRootDoc,
    key: &str,
    value: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    let client_id = try_random_client_id().map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut doc = open_root_y_doc(root, client_id)
        .ok_or_else(|| anyhow::anyhow!("Cannot read the workspace root."))?;
    let before_sv = doc.encode_state_vector_v1()?;
    let meta_id = doc.ensure_root("meta", YTypeKind::Map)?;
    let meta_target = TypeTarget::from(meta_id);
    if matches!(
        doc.get_map_value(&meta_target, key)?,
        Some(SessionReadValue::Any(Any::String(ref current))) if current == value
    ) {
        return Ok(None);
    }
    doc.begin_tx(SessionTxOrigin::Untracked)?;
    doc.map_set(
        &meta_target,
        key.to_owned(),
        SessionValue::Any(Any::String(value.to_owned())),
    )?;
    doc.commit_tx()?;
    let diff = doc.encode_diff_v1(&before_sv)?;
    Ok((!diff.is_empty() && diff != [0, 0]).then_some(diff))
}
