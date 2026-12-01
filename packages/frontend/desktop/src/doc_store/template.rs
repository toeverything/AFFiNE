//! Document template body cloning and workspace root name helpers for [`DesktopDocStore`].

use affine_store::workspace_db::WorkspaceRootDoc;
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
    try_random_client_id,
};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypePath, TypeTarget, YTypeKind,
};

use super::LiveDocEntry;

/// Clone visible body blocks from `tpl_doc` into `session`, advancing `next_seq` for fresh block IDs.
pub(super) fn clone_template_body(
    tpl_doc: &LiveDocEntry,
    session: &mut PageDocSession,
    next_seq: &mut u64,
    now_ms: u64,
) -> Option<(Vec<u8>, Option<String>)> {
    let before = session.encode_state_vector_v1().ok()?;
    let mut seq = *next_seq;
    let mut fresh_id = || {
        seq += 1;
        format!("b-{seq}")
    };
    let cloned = session
        .clone_body_blocks_from(&tpl_doc.session, &mut fresh_id, now_ms)
        .ok()
        .flatten();
    *next_seq = seq;
    cloned?;
    let diff = session.encode_diff_v1(&before).ok()?;
    let summary = first_nonempty_block_text(&tpl_doc.snapshot);
    Some((diff, summary))
}

fn first_nonempty_block_text(snapshot: &PageSnapshot) -> Option<String> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if !child.is_page_visible_note() {
            continue;
        }
        for node in child.walk() {
            let text = match &node.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    text.plain.trim()
                }
                BlockContent::Callout { text, .. } => text.plain.trim(),
                BlockContent::Code { text, .. } => text.trim(),
                _ => "",
            };
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn open_root_y_doc(root: &WorkspaceRootDoc, client_id: u64) -> Option<DocSession<()>> {
    let bytes = root.encode_update_v1().ok()?;
    let mut doc = DocSession::with_config(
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

pub(super) fn read_root_workspace_name(root: &WorkspaceRootDoc) -> Option<String> {
    let doc = open_root_y_doc(root, 1)?;
    let meta = TypeTarget::Path(TypePath::root("meta"));
    match doc.get_map_value(&meta, "name").ok().flatten() {
        Some(SessionReadValue::Any(Any::String(name))) => Some(name),
        _ => None,
    }
}

pub(super) fn write_root_workspace_name(root: &WorkspaceRootDoc, name: &str) -> Option<Vec<u8>> {
    let client_id = try_random_client_id().ok()?;
    let mut doc = open_root_y_doc(root, client_id)?;
    let before_sv = doc.encode_state_vector_v1().ok()?;
    let meta_id = doc.ensure_root("meta", YTypeKind::Map).ok()?;
    let meta_target = TypeTarget::from(meta_id);
    if matches!(
        doc.get_map_value(&meta_target, "name").ok().flatten(),
        Some(SessionReadValue::Any(Any::String(ref current))) if current == name
    ) {
        return None;
    }
    doc.begin_tx(SessionTxOrigin::Untracked).ok()?;
    let set_res = doc.map_set(
        &meta_target,
        "name".to_owned(),
        SessionValue::Any(Any::String(name.to_owned())),
    );
    let commit_res = doc.commit_tx();
    set_res.ok()?;
    commit_res.ok()?;
    let diff = doc.encode_diff_v1(&before_sv).ok()?;
    (!diff.is_empty() && diff != [0, 0]).then_some(diff)
}
