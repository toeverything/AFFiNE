//! Non-destructive share-item block ingestion on [`PlaygroundView`]:
//! appends `Bookmark`, `Paragraph::Quote`, and SHA-256 `Image` blocks into the
//! active Page-visible `affine:note` without touching `DocumentSelection` or IME state.

use std::sync::Arc;

use blocksuite_playground_doc::{
    read::{BlockNode, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
};
use ui::{Context, Window};

use crate::PlaygroundView;

use super::sha256_base64url;

fn block_node_to_json(snap: &PageSnapshot, node: &BlockNode) -> serde_json::Value {
    serde_json::json!({
        "id": node.id,
        "flavour": node.flavour,
        "version": node.version,
        "props": snap.materialized_props(node),
        "children": node.children.iter().map(|c| block_node_to_json(snap, c)).collect::<Vec<_>>(),
    })
}

/// One pre-validated shared item to append as a real BlockSuite block.
#[derive(Debug, Clone)]
pub struct SharedNoteBlockItem {
    /// Original queue identifier returned on successful or idempotent commit.
    pub queue_id: String,
    /// Sanitized identifier component used to derive the deterministic `block_id`.
    pub share_id: String,
    pub spec: SharedNoteBlockKind,
}

/// Supported shared block kinds for live `PlaygroundView` append.
#[derive(Debug, Clone)]
pub enum SharedNoteBlockKind {
    Bookmark {
        url: String,
        title: String,
    },
    Quote {
        text: String,
    },
    Image {
        caption: String,
        bytes: Vec<u8>,
    },
    Pdf {
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    },
}

impl PlaygroundView {
    /// Returns `true` when the active Page surface is locked read-only.
    pub fn is_page_readonly(&self) -> bool {
        self.page_readonly
    }

    /// Serializes the active `PageSnapshot` as JSON for host verification.
    pub fn active_page_snapshot_json(&self) -> Option<String> {
        let snap = self.snapshot.as_ref()?;
        let val = serde_json::json!({
            "docId": snap.doc_id,
            "root": snap.root.as_ref().map(|r| block_node_to_json(snap, r)),
            "detached": snap.detached.iter().map(|d| block_node_to_json(snap, d)).collect::<Vec<_>>(),
        });
        serde_json::to_string(&val).ok()
    }

    /// Inserts `items` at the top of the active Page-visible `affine:note` while preserving
    /// any active `DocumentSelection` (`[anchor, focus)` and IME focused block) untouched.
    /// Returns the exact `queue_id`s committed (or already idempotently present), never
    /// marking skipped/failed items as consumed.
    pub fn append_shared_blocks_preserving_selection(
        &mut self,
        items: &[SharedNoteBlockItem],
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        if self.page_readonly || items.is_empty() {
            return Vec::new();
        }
        let Some(note_id) = self.snapshot.as_ref().and_then(|snap| {
            snap.root
                .as_ref()?
                .children
                .iter()
                .find(|c| c.is_page_visible_note())
                .map(|c| c.id.clone())
        }) else {
            return Vec::new();
        };
        if self.is_note_locked(&note_id) {
            return Vec::new();
        }

        type PreparedItem = (
            String,
            String,
            BlockSpec,
            Option<usize>,
            Option<(String, Arc<Vec<u8>>)>,
        );
        let mut prepared: Vec<PreparedItem> = Vec::with_capacity(items.len());
        for item in items {
            let block_id = format!("share-{}-live", item.share_id);
            match &item.spec {
                SharedNoteBlockKind::Bookmark { url, title } => {
                    if url.trim().is_empty() {
                        continue;
                    }
                    prepared.push((
                        item.queue_id.clone(),
                        block_id,
                        BlockSpec::Bookmark {
                            url: url.clone(),
                            title: (!title.is_empty()).then(|| title.clone()),
                            description: None,
                        },
                        None,
                        None,
                    ));
                }
                SharedNoteBlockKind::Quote { text } => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    prepared.push((
                        item.queue_id.clone(),
                        block_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Quote,
                            text: text.clone(),
                        },
                        None,
                        None,
                    ));
                }
                SharedNoteBlockKind::Image { caption, bytes } => {
                    if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
                        continue;
                    }
                    let source_id = sha256_base64url(bytes);
                    let shared = Arc::new(bytes.clone());
                    prepared.push((
                        item.queue_id.clone(),
                        block_id,
                        BlockSpec::Image {
                            source_id: source_id.clone(),
                            caption: caption.clone(),
                            width: 0.0,
                            height: 0.0,
                            xywh: None,
                        },
                        Some(bytes.len()),
                        Some((source_id, shared)),
                    ));
                }
                SharedNoteBlockKind::Pdf {
                    file_name,
                    mime_type,
                    bytes,
                } => {
                    if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
                        continue;
                    }
                    let source_id = sha256_base64url(bytes);
                    let shared = Arc::new(bytes.clone());
                    let clean_name = if file_name.trim().is_empty() {
                        "shared-document.pdf".to_string()
                    } else {
                        file_name.trim().to_string()
                    };
                    let clean_mime = if mime_type.trim().is_empty() {
                        "application/pdf".to_string()
                    } else {
                        mime_type.trim().to_string()
                    };
                    prepared.push((
                        item.queue_id.clone(),
                        block_id,
                        BlockSpec::Attachment {
                            name: clean_name,
                            size: bytes.len() as i64,
                            mime_type: clean_mime,
                            source_id: source_id.clone(),
                            caption: String::new(),
                            embed: true,
                        },
                        None,
                        Some((source_id, shared)),
                    ));
                }
            }
        }
        if prepared.is_empty() {
            return Vec::new();
        }

        let before = self.selection_snapshot();
        let preserved_selection = self.editor.selection.clone();
        let mut committed_ids = Vec::with_capacity(prepared.len());
        let mut committed_blobs: Vec<(String, Arc<Vec<u8>>)> = Vec::new();
        let mut inserted_any = false;
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let sv_before = page.encode_state_vector_v1().ok()?;
            let mut last_commit = None;
            for (slot, (queue_id, block_id, spec, image_size, blob)) in prepared.iter().enumerate()
            {
                if page.read_page_snapshot().ok()?.block(block_id).is_some() {
                    committed_ids.push(queue_id.clone());
                    continue;
                }
                if let Some(c) = page
                    .add_block(
                        block_id,
                        spec.clone(),
                        Some(&note_id),
                        Some(slot as u64),
                        now_ms,
                    )
                    .ok()
                    .flatten()
                {
                    if let Some(sz) = image_size {
                        let _ = page.set_block_size_bytes(block_id, *sz as i64, now_ms);
                    }
                    if let Some((source_id, shared)) = blob {
                        committed_blobs.push((source_id.clone(), shared.clone()));
                    }
                    last_commit = Some(c);
                    inserted_any = true;
                    committed_ids.push(queue_id.clone());
                }
            }
            if let Some(mut final_c) = last_commit {
                if let Ok(diff) = page.encode_diff_v1(&sv_before) {
                    final_c.update = diff;
                }
                if let Some(before) = before {
                    let _ = page.set_undo_selection_snapshot(before);
                }
                let _ = page.stop_capturing();
                Some(final_c)
            } else {
                let _ = page.stop_capturing();
                None
            }
        });

        if commit.is_some() && inserted_any {
            for (source_id, shared) in committed_blobs {
                self.state.blobs.insert(source_id.clone(), shared.clone());
                self.queue_blob_upload(source_id, shared, cx);
            }
            self.did_edit(commit, None, window, cx);
            if let Some(sel) = preserved_selection {
                self.editor.selection = Some(sel);
            }
        }
        committed_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlaygroundOptions, overlays::tests::open_with_options};

    #[test]
    fn share_ingest_blocks_locked_note_without_leaking_blob() {
        let session = open_with_options(1024, 768, PlaygroundOptions::default());
        let bytes = b"\x89PNG\r\n\x1a\nfake-share-image".to_vec();
        let source_id = sha256_base64url(&bytes);

        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let note_id = view
                        .snapshot
                        .as_ref()
                        .and_then(|s| {
                            s.root
                                .as_ref()?
                                .children
                                .iter()
                                .find(|c| c.is_page_visible_note())
                                .map(|c| c.id.clone())
                        })
                        .expect("visible note");
                    let page_id = view.page_id.clone().expect("active page");
                    view.edit_document(cx, |doc| {
                        let page = doc.workspace.page_mut(&page_id).unwrap();
                        let _ = page.set_block_prop(
                            &note_id,
                            "prop:lockedBySelf",
                            y_octo::SessionValue::Any(y_octo::Any::True),
                            100,
                        );
                    });
                    assert!(view.is_note_locked(&note_id));

                    let committed = view.append_shared_blocks_preserving_selection(
                        &[SharedNoteBlockItem {
                            queue_id: "q-locked".into(),
                            share_id: "locked-img".into(),
                            spec: SharedNoteBlockKind::Image {
                                caption: "Blocked".into(),
                                bytes: bytes.clone(),
                            },
                        }],
                        200,
                        window,
                        cx,
                    );
                    assert!(committed.is_empty(), "locked note must reject share ingest");
                    assert!(
                        !view.state.blobs.contains_key(&source_id),
                        "rejected share ingest must not leak blob into state.blobs"
                    );
                })
                .unwrap();
        });
    }
}
