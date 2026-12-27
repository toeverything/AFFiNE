//! Page skeleton of a new desktop document and note and surface ID resolution.

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

use super::LiveDocEntry;

/// Resolve and backfill `note_id` (first page-visible note) and `surface_id` from a hydrated snapshot.
pub(crate) fn populate_note_and_surface_ids(entry: &mut LiveDocEntry, snap: &PageSnapshot) {
    let Some(root) = &snap.root else {
        return;
    };
    let mut fallback_note: Option<String> = None;
    let mut visible_note: Option<String> = None;
    let mut surface_id: Option<String> = None;
    for child in &root.children {
        match &child.content {
            BlockContent::Note { .. } => {
                if child.is_page_visible_note() && visible_note.is_none() {
                    visible_note = Some(child.id.clone());
                } else if fallback_note.is_none() {
                    fallback_note = Some(child.id.clone());
                }
            }
            BlockContent::Surface { .. } if surface_id.is_none() => {
                surface_id = Some(child.id.clone());
            }
            _ => {}
        }
    }
    if let Some(id) = visible_note.or(fallback_note) {
        entry.note_id = id;
    }
    if let Some(id) = surface_id {
        entry.surface_id = id;
    }
}

pub(crate) fn build_basic_doc_session(
    doc_id: &str,
    title: &str,
    now_ms: u64,
    client_id: u64,
) -> Option<(PageDocSession, String, String)> {
    let mut s = PageDocSession::new(doc_id, client_id).ok()?;
    let note_id = format!("note-{doc_id}");
    let surface_id = format!("surface-{doc_id}");
    s.add_block(
        "root",
        BlockSpec::Page {
            title: title.to_string(),
        },
        None,
        None,
        now_ms,
    )
    .ok()?;
    s.add_block(
        &surface_id,
        BlockSpec::Surface,
        Some("root"),
        None,
        now_ms + 1,
    )
    .ok()?;
    s.add_block(
        &note_id,
        BlockSpec::Note {
            xywh: Some("[60,80,500,260]".into()),
        },
        Some("root"),
        None,
        now_ms + 2,
    )
    .ok()?;
    s.add_block(
        &format!("p-init-{doc_id}"),
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        },
        Some(&note_id),
        None,
        now_ms + 3,
    )
    .ok()?;
    Some((s, note_id, surface_id))
}
