//! Idempotent `0.27.5` `hasValidSharePlan` block-authoring helper for share imports.

use std::collections::BTreeMap;

use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

use super::{
    ShareIngestAttachmentSpec, ShareIngestRequest, SharePayloadKind, share_url_title,
    sqlite_exec::check_plan_block,
};
use crate::error::{StoreError, StoreResult};

pub(super) fn author_share_blocks_idempotent(
    session: &mut PageDocSession,
    existing_blocks: &BTreeMap<String, (String, Option<String>)>,
    note_id: &str,
    prefix: &str,
    req: &ShareIngestRequest,
    attachment_slices: &[(&ShareIngestAttachmentSpec, &[u8], String)],
    mut ts: u64,
) -> StoreResult<(String, bool)> {
    let title = req.title.trim();
    let primary = req.text_or_url.trim();
    let secondary = req.secondary_text.trim();
    let mut mutated = false;

    match req.kind {
        SharePayloadKind::Url => {
            let b_id = format!("{prefix}-bookmark");
            if !check_plan_block(existing_blocks, &b_id, "affine:bookmark", Some(note_id))? {
                let b_title = (!title.is_empty()).then(|| title.to_string());
                session
                    .add_block(
                        &b_id,
                        BlockSpec::Bookmark {
                            url: primary.to_string(),
                            title: b_title,
                            description: None,
                        },
                        Some(note_id),
                        None,
                        ts,
                    )
                    .map_err(|e| StoreError::YOcto(e.to_string()))?;
                mutated = true;
            }
            ts = ts.saturating_add(1);
            if !secondary.is_empty() {
                let q_id = format!("{prefix}-selected-text");
                if !check_plan_block(existing_blocks, &q_id, "affine:paragraph", Some(note_id))? {
                    session
                        .add_block(
                            &q_id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Quote,
                                text: secondary.to_string(),
                            },
                            Some(note_id),
                            None,
                            ts,
                        )
                        .map_err(|e| StoreError::YOcto(e.to_string()))?;
                    mutated = true;
                }
            }
            Ok((primary.to_string(), mutated))
        }
        SharePayloadKind::Text => {
            let q_id = format!("{prefix}-selected-text");
            if !check_plan_block(existing_blocks, &q_id, "affine:paragraph", Some(note_id))? {
                session
                    .add_block(
                        &q_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Quote,
                            text: primary.to_string(),
                        },
                        Some(note_id),
                        None,
                        ts,
                    )
                    .map_err(|e| StoreError::YOcto(e.to_string()))?;
                mutated = true;
            }
            ts = ts.saturating_add(1);
            if secondary.starts_with("https://") || secondary.starts_with("http://") {
                let s_id = format!("{prefix}-source-link");
                if !check_plan_block(existing_blocks, &s_id, "affine:bookmark", Some(note_id))? {
                    let link_title = if title.is_empty() {
                        Some(share_url_title(secondary))
                    } else {
                        Some(title.to_string())
                    };
                    session
                        .add_block(
                            &s_id,
                            BlockSpec::Bookmark {
                                url: secondary.to_string(),
                                title: link_title,
                                description: None,
                            },
                            Some(note_id),
                            None,
                            ts,
                        )
                        .map_err(|e| StoreError::YOcto(e.to_string()))?;
                    mutated = true;
                }
            }
            Ok((primary.to_string(), mutated))
        }
        SharePayloadKind::Image | SharePayloadKind::Pdf => {
            if !secondary.is_empty() {
                let q_id = format!("{prefix}-selected-text");
                if !check_plan_block(existing_blocks, &q_id, "affine:paragraph", Some(note_id))? {
                    session
                        .add_block(
                            &q_id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Quote,
                                text: secondary.to_string(),
                            },
                            Some(note_id),
                            None,
                            ts,
                        )
                        .map_err(|e| StoreError::YOcto(e.to_string()))?;
                    mutated = true;
                }
                ts = ts.saturating_add(1);
            }
            if primary.starts_with("https://") || primary.starts_with("http://") {
                let s_id = format!("{prefix}-source-link");
                if !check_plan_block(existing_blocks, &s_id, "affine:bookmark", Some(note_id))? {
                    let link_title = if title.is_empty() {
                        Some(share_url_title(primary))
                    } else {
                        Some(title.to_string())
                    };
                    session
                        .add_block(
                            &s_id,
                            BlockSpec::Bookmark {
                                url: primary.to_string(),
                                title: link_title,
                                description: None,
                            },
                            Some(note_id),
                            None,
                            ts,
                        )
                        .map_err(|e| StoreError::YOcto(e.to_string()))?;
                    mutated = true;
                }
                ts = ts.saturating_add(1);
            }
            let mut summary_keys = Vec::with_capacity(attachment_slices.len());
            for (idx, &(spec, data, ref content_key)) in attachment_slices.iter().enumerate() {
                let (block_id, expected_flavour) = match (req.kind, idx) {
                    (SharePayloadKind::Image, 0) => (format!("{prefix}-image"), "affine:image"),
                    (SharePayloadKind::Image, n) => (format!("{prefix}-image-{n}"), "affine:image"),
                    (_, 0) => (format!("{prefix}-attachment"), "affine:attachment"),
                    (_, n) => (format!("{prefix}-attachment-{n}"), "affine:attachment"),
                };
                if !check_plan_block(existing_blocks, &block_id, expected_flavour, Some(note_id))? {
                    match req.kind {
                        SharePayloadKind::Image => {
                            session
                                .add_block(
                                    &block_id,
                                    BlockSpec::Image {
                                        source_id: content_key.clone(),
                                        caption: String::new(),
                                        width: 0.0,
                                        height: 0.0,
                                        xywh: None,
                                    },
                                    Some(note_id),
                                    None,
                                    ts,
                                )
                                .map_err(|e| StoreError::YOcto(e.to_string()))?;
                            session
                                .set_block_size_bytes(&block_id, data.len() as i64, ts)
                                .map_err(|e| StoreError::YOcto(e.to_string()))?;
                        }
                        _ => {
                            session
                                .add_block(
                                    &block_id,
                                    BlockSpec::Attachment {
                                        name: spec.file_name.clone(),
                                        size: data.len() as i64,
                                        mime_type: spec.mime_type.clone(),
                                        source_id: content_key.clone(),
                                        caption: String::new(),
                                        embed: true,
                                    },
                                    Some(note_id),
                                    None,
                                    ts,
                                )
                                .map_err(|e| StoreError::YOcto(e.to_string()))?;
                        }
                    }
                    mutated = true;
                }
                ts = ts.saturating_add(1);
                summary_keys.push(content_key.clone());
            }
            Ok((summary_keys.join("\n"), mutated))
        }
    }
}
