//! Workspace root metadata and profile read/write helpers.

use affine_store::workspace_db::{WorkspaceDb, WorkspaceRootDoc};
use blocksuite_playground_doc::{crdt_v1::new_doc_session, try_random_client_id};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypeTarget, YTypeKind,
};

pub(crate) fn write_root_page_updated_date(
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

/// Convert local wall-clock epoch milliseconds (`day_index * 86_400_000 + time of day`) to UTC
/// epoch milliseconds under `offset_at_ms` (matching `editor::database::calendar_edit`).
fn local_wall_ms_to_utc_ms(local_ms: i64, offset_at_ms: &dyn Fn(i64) -> i32) -> i64 {
    let with_offset_at = |utc_ms: i64| {
        local_ms.saturating_sub(i64::from(offset_at_ms(utc_ms)).saturating_mul(60_000))
    };
    let before = with_offset_at(local_ms.saturating_sub(86_400_000));
    let after = with_offset_at(local_ms.saturating_add(86_400_000));
    match (
        with_offset_at(before) == before,
        with_offset_at(after) == after,
    ) {
        (true, true) => before.min(after),
        (true, false) => before,
        (false, true) => after,
        (false, false) => before.max(after),
    }
}

/// Compute `createDate` for a journal on `YYYY-MM-DD`, preserving the local time-of-day of
/// `now_ms` on the target local calendar date and clamping to `[day_start, next_day_start - 1]`
/// across DST transitions (matching `0.27.5` `journal.ts:46-60`).
pub(crate) fn journal_create_date_ms_with_offset(
    date: &str,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<i64> {
    const DAY_MS: i64 = 86_400_000;
    let target_day =
        blocksuite_editor::database::parse_date_input_ms(date, &|_| 0)?.div_euclid(DAY_MS);
    let now_local_ms =
        now_ms.saturating_add(i64::from(offset_at_ms(now_ms)).saturating_mul(60_000));
    let local_tod_ms = now_local_ms.rem_euclid(DAY_MS);
    let day_start_local = target_day.checked_mul(DAY_MS)?;
    let next_day_start_local = target_day.checked_add(1)?.checked_mul(DAY_MS)?;
    let day_start_utc = local_wall_ms_to_utc_ms(day_start_local, offset_at_ms);
    let next_day_start_utc = local_wall_ms_to_utc_ms(next_day_start_local, offset_at_ms);
    let utc = local_wall_ms_to_utc_ms(day_start_local.checked_add(local_tod_ms)?, offset_at_ms);
    let max_utc = next_day_start_utc.saturating_sub(1).max(day_start_utc);
    Some(utc.clamp(day_start_utc, max_utc))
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
    try_write_root_workspace_name(root, name).ok().flatten()
}

pub(crate) fn try_write_root_workspace_name(
    root: &WorkspaceRootDoc,
    name: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    write_root_workspace_field(root, "name", name)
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
