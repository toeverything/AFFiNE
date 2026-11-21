//! Target-independent local document projection and paragraph-append helpers shared by
//! `wasm_crdt` (on `wasm32`) and native unit tests.

use std::collections::BTreeSet;

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotBlockDto {
    id: String,
    flavour: String,
    text: String,
    depth: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalDocSnapshotDto {
    doc_id: String,
    title: String,
    paragraphs: Vec<String>,
    blocks: Vec<SnapshotBlockDto>,
}

fn node_plain_text(node: &BlockNode) -> Option<&str> {
    match &node.content {
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => Some(text.plain.as_str()),
        BlockContent::Code { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

fn collect_note_children(
    node: &BlockNode,
    depth: usize,
    visited: &mut BTreeSet<String>,
    paragraphs: &mut Vec<String>,
    blocks: &mut Vec<SnapshotBlockDto>,
) {
    for child in &node.children {
        if !visited.insert(child.id.clone()) {
            continue;
        }
        if let Some(text) = node_plain_text(child) {
            paragraphs.push(text.to_string());
            blocks.push(SnapshotBlockDto {
                id: child.id.clone(),
                flavour: child.flavour.clone(),
                text: text.to_string(),
                depth,
            });
        }
        collect_note_children(child, depth + 1, visited, paragraphs, blocks);
    }
}

fn build_snapshot_dto(
    doc_id: &str,
    snapshot: &PageSnapshot,
    appended: Option<(&str, &str, &str)>,
) -> LocalDocSnapshotDto {
    let mut title = String::new();
    let mut paragraphs = Vec::new();
    let mut blocks = Vec::new();
    let mut visited = BTreeSet::new();

    let mut page_roots: Vec<&BlockNode> = Vec::new();
    if let Some(root) = snapshot.root.as_ref() {
        page_roots.push(root);
    }
    for node in &snapshot.detached {
        if matches!(node.content, BlockContent::Page { .. }) {
            page_roots.push(node);
        }
    }
    for page in page_roots {
        if title.is_empty()
            && let BlockContent::Page { title: page_title } = &page.content
        {
            title = page_title.plain.clone();
        }
        for child in &page.children {
            if child.is_page_visible_note() && visited.insert(child.id.clone()) {
                collect_note_children(child, 0, &mut visited, &mut paragraphs, &mut blocks);
                if let Some((target_note_id, para_id, para_text)) = appended
                    && child.id == target_note_id
                {
                    paragraphs.push(para_text.to_string());
                    blocks.push(SnapshotBlockDto {
                        id: para_id.to_string(),
                        flavour: "affine:paragraph".to_string(),
                        text: para_text.to_string(),
                        depth: 0,
                    });
                }
            }
        }
    }

    LocalDocSnapshotDto {
        doc_id: doc_id.to_string(),
        title,
        paragraphs,
        blocks,
    }
}

#[allow(dead_code)]
pub(crate) fn read_local_doc_snapshot_json(
    doc_id: &str,
    session: &PageDocSession,
) -> Result<String, String> {
    let snapshot = session
        .read_page_snapshot()
        .map_err(|err| err.to_string())?;
    serde_json::to_string(&build_snapshot_dto(doc_id, &snapshot, None))
        .map_err(|err| err.to_string())
}

fn append_paragraph_inner(
    doc_id: &str,
    session: &mut PageDocSession,
    edit_seq: &mut u64,
    text: String,
    now_ms: f64,
    emit_snapshot_json: bool,
) -> Result<(Vec<u8>, Option<String>), String> {
    let ts = if now_ms.is_finite() && now_ms > 0.0 {
        now_ms as u64
    } else {
        1
    };
    let prev_sv = session
        .encode_state_vector_v1()
        .map_err(|err| err.to_string())?;
    let snapshot = session
        .read_page_snapshot()
        .map_err(|err| err.to_string())?;

    let target_note_id = snapshot.root.as_ref().and_then(|root| {
        root.children
            .iter()
            .rev()
            .find(|child| child.is_page_visible_note())
            .map(|child| child.id.clone())
    });

    let Some(note_id) = target_note_id else {
        return Err(format!(
            "Document '{doc_id}' has no initialized page note block"
        ));
    };

    *edit_seq += 1;
    let mut para_id = format!("para-native-{}-{ts}-{}", session.client_id(), *edit_seq);
    // `PageSnapshot::block` already searches both `snapshot.root` and `snapshot.detached`.
    while snapshot.block(&para_id).is_some() {
        *edit_seq += 1;
        para_id = format!("para-native-{}-{ts}-{}", session.client_id(), *edit_seq);
    }

    let snapshot_json = if emit_snapshot_json {
        let dto = build_snapshot_dto(doc_id, &snapshot, Some((&note_id, &para_id, &text)));
        Some(serde_json::to_string(&dto).map_err(|err| err.to_string())?)
    } else {
        None
    };

    session
        .add_block(
            para_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text,
            },
            Some(&note_id),
            None,
            ts,
        )
        .map_err(|err| err.to_string())?;

    let delta = session
        .encode_diff_v1(&prev_sv)
        .map_err(|err| err.to_string())?;
    Ok((delta, snapshot_json))
}

/// Append a paragraph under the last visible page note and return only the Yjs v1 delta,
/// skipping snapshot DTO construction and JSON serialization.
#[allow(dead_code)]
pub(crate) fn append_paragraph_core(
    doc_id: &str,
    session: &mut PageDocSession,
    edit_seq: &mut u64,
    text: String,
    now_ms: f64,
) -> Result<Vec<u8>, String> {
    let (delta, _) = append_paragraph_inner(doc_id, session, edit_seq, text, now_ms, false)?;
    Ok(delta)
}

/// Append a paragraph under the last visible page note and return `(delta_v1, snapshot_json)`
/// from a single `read_page_snapshot()` call.
#[allow(dead_code)]
pub(crate) fn append_paragraph_with_snapshot_core(
    doc_id: &str,
    session: &mut PageDocSession,
    edit_seq: &mut u64,
    text: String,
    now_ms: f64,
) -> Result<(Vec<u8>, String), String> {
    let (delta, snapshot_json) =
        append_paragraph_inner(doc_id, session, edit_seq, text, now_ms, true)?;
    Ok((
        delta,
        snapshot_json.ok_or_else(|| "missing projected snapshot JSON".to_string())?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_paragraph_with_snapshot_matches_fresh_read_byte_for_byte_and_avoids_detached_id_collision()
     {
        let doc_id = "doc-parity";
        let mut session = PageDocSession::new(doc_id, 42).expect("session");
        session
            .add_block(
                "page:1",
                BlockSpec::Page {
                    title: "Parity Title".into(),
                },
                None,
                None,
                1,
            )
            .expect("page");
        session
            .add_block("surface:1", BlockSpec::Surface, Some("page:1"), None, 1)
            .expect("surface");
        session
            .add_block(
                "note:visible-1",
                BlockSpec::Note { xywh: None },
                Some("page:1"),
                None,
                1,
            )
            .expect("note 1");
        session
            .add_block(
                "para:initial",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "First paragraph".into(),
                },
                Some("note:visible-1"),
                None,
                1,
            )
            .expect("initial para");
        session
            .add_block(
                "note:visible-2",
                BlockSpec::Note { xywh: None },
                Some("page:1"),
                None,
                1,
            )
            .expect("note 2");
        // Hidden note after note:visible-2 must be skipped so appends land in note:visible-2.
        session
            .add_block(
                "note:hidden",
                BlockSpec::Note { xywh: None },
                Some("page:1"),
                None,
                1,
            )
            .expect("hidden note");
        session
            .set_block_prop(
                "note:hidden",
                "prop:hidden",
                y_octo::SessionValue::Any(y_octo::Any::True),
                1,
            )
            .expect("hide note");

        // Pre-populate a detached block whose ID collides with the first generated para_id
        // (`para-native-42-1000-1`) to verify collision avoidance against detached subtrees.
        session
            .add_block(
                "para-native-42-1000-1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Detached colliding block".into(),
                },
                None,
                None,
                1,
            )
            .expect("detached colliding block");

        let mut edit_seq = 0_u64;
        for (idx, text) in ["Appended one", "Appended two", "Appended three"]
            .into_iter()
            .enumerate()
        {
            let (delta, projected_json) = append_paragraph_with_snapshot_core(
                doc_id,
                &mut session,
                &mut edit_seq,
                text.to_string(),
                1000.0 + idx as f64,
            )
            .expect("append paragraph");
            assert!(!delta.is_empty(), "delta must be non-empty");
            let fresh_json =
                read_local_doc_snapshot_json(doc_id, &session).expect("fresh snapshot");
            assert_eq!(
                projected_json, fresh_json,
                "single-read projection must match fresh read_page_snapshot byte-for-byte on step {idx}"
            );
        }
        // First append skipped colliding seq=1 -> seq=2, then 3, then 4.
        assert_eq!(edit_seq, 4);

        let delta_only = append_paragraph_core(
            doc_id,
            &mut session,
            &mut edit_seq,
            "Delta only".to_string(),
            2000.0,
        )
        .expect("append delta only");
        assert!(!delta_only.is_empty());
        assert_eq!(edit_seq, 5);
        let after_delta_only =
            read_local_doc_snapshot_json(doc_id, &session).expect("snapshot after delta only");
        assert!(after_delta_only.contains("Delta only"));
    }
}
