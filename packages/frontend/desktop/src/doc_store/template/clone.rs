//! Template body block cloning and empty-snapshot inspection helpers.

use std::collections::HashSet;

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
    try_random_client_id,
};

use super::{DocHydrationState, LiveDocEntry};

fn collect_used_ids(snapshot: &PageSnapshot, used_ids: &mut HashSet<String>) {
    for root in snapshot.root.iter().chain(&snapshot.detached) {
        for node in root.walk() {
            used_ids.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                for element in elements {
                    used_ids.insert(element.id.clone());
                }
            }
        }
    }
}

/// Clone visible body blocks from `tpl_doc` into `session`, distinguishing a valid empty template
/// (`Ok(None)`) from a clone failure (`Err`).
pub(crate) fn clone_template_body_checked(
    tpl_doc: &LiveDocEntry,
    session: &mut PageDocSession,
    next_seq: &mut u64,
    now_ms: u64,
) -> Result<Option<(Vec<u8>, Option<String>)>, String> {
    if !matches!(tpl_doc.hydration, DocHydrationState::Hydrated) {
        return Err("template document is not hydrated yet".to_owned());
    }
    let Some(tpl_session) = tpl_doc.try_session() else {
        return Err("template document is not loaded".to_owned());
    };
    let source_snap = tpl_session
        .read_verified_page_snapshot()
        .map_err(|err| format!("failed to read source template snapshot: {err}"))?;
    let Some(source_root) = source_snap.snapshot().root.as_ref() else {
        return Err("template document has no affine:page root block".to_owned());
    };
    if source_root.children.is_empty() {
        return Ok(None);
    }

    let target_snap = session
        .read_verified_page_snapshot()
        .map_err(|err| format!("failed to read target snapshot: {err}"))?;
    let mut used_ids: HashSet<String> = HashSet::with_capacity(
        source_snap.snapshot().block_count() + target_snap.snapshot().block_count(),
    );
    collect_used_ids(source_snap.snapshot(), &mut used_ids);
    collect_used_ids(target_snap.snapshot(), &mut used_ids);
    let nonce = try_random_client_id().unwrap_or(*next_seq);
    let mut seq = *next_seq;
    let mut fresh_id = || loop {
        seq += 1;
        let candidate = format!("tpl-{:x}-{seq}", nonce & 0xffff_ffff);
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    };
    let cloned = session
        .clone_body_blocks_from_snapshots(
            tpl_session,
            Some(&source_snap),
            Some(&target_snap),
            &mut fresh_id,
            now_ms,
        )
        .map_err(|err| format!("failed to clone template body blocks: {err}"))?;
    *next_seq = seq;
    if cloned.is_none() {
        return Err("non-empty template body clone produced no commit".to_owned());
    }
    let diff = session
        .encode_diff_v1(target_snap.state_vector())
        .map_err(|err| format!("failed to encode cloned body diff: {err}"))?;
    let summary = first_nonempty_block_text(source_snap.snapshot());
    Ok(Some((diff, summary)))
}

/// Clone visible body blocks from `tpl_doc` into `session`, advancing `next_seq` for fresh block
/// IDs. Used by default page/journal creation paths.
pub(crate) fn clone_template_body(
    tpl_doc: &LiveDocEntry,
    session: &mut PageDocSession,
    next_seq: &mut u64,
    now_ms: u64,
) -> Option<(Vec<u8>, Option<String>)> {
    clone_template_body_checked(tpl_doc, session, next_seq, now_ms)
        .ok()
        .flatten()
}

/// Returns `true` when `snapshot` has no authored body content (matching BlockSuite `doc.isEmpty`).
pub(super) fn is_snapshot_empty(snapshot: &PageSnapshot) -> bool {
    if !snapshot.detached.is_empty() {
        return false;
    }
    let Some(root) = snapshot.root.as_ref() else {
        return true;
    };
    for child in &root.children {
        match &child.content {
            BlockContent::Surface { element_count, .. } => {
                if *element_count > 0 || !child.children.is_empty() {
                    return false;
                }
            }
            BlockContent::Note { .. } => {
                for note_child in &child.children {
                    match &note_child.content {
                        BlockContent::Paragraph { text, .. } => {
                            if !text.is_empty() || !note_child.children.is_empty() {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
    }
    true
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
