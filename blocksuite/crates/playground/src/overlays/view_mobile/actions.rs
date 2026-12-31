//! Single-step Undo document commands driven by the mobile `KeyboardToolbar`:
//! inline/block color highlights, block duplicate/delete, block inserts
//! (equation, table, callout, image, bookmark), inline math, and deterministic
//! scheduler-clock date formatting.

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode},
    schema::{BlockSpec, ListType, ParagraphType},
};
use ui::{Context, Window};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    block_flow::{FlowKind, civil_from_days},
    editor_session::{DocPoint, DocumentSelection},
    overlays::{EquationTarget, KeyboardToolbarDateKind, OverlayEvent, find_parent},
};

/// Encodes a 32-byte SHA-256 digest as 44-character padded base64url (`[A-Za-z0-9_-]{43}=`),
/// matching BlockSuite `0.27.5` `sha()` (`toBase64(sha256(bytes)).replace(/\+/g, '-').replace(/\//g, '_')`).
pub(crate) fn sha256_base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(44);
    let mut i = 0usize;
    while i + 3 <= 32 {
        let n = ((digest[i] as u32) << 16) | ((digest[i + 1] as u32) << 8) | (digest[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = ((digest[30] as u32) << 16) | ((digest[31] as u32) << 8);
    out.push(TABLE[((rem >> 18) & 0x3f) as usize] as char);
    out.push(TABLE[((rem >> 12) & 0x3f) as usize] as char);
    out.push(TABLE[((rem >> 6) & 0x3f) as usize] as char);
    out.push('=');
    out
}

/// Format a UTC Unix timestamp (`utc_epoch_ms`) shifted by `utc_offset_minutes` into
/// BlockSuite `0.27.5` local calendar `formatDate` (`yyyy-mm-dd`) or `formatTime` (`mm-dd hh:mm`).
pub(super) fn format_keyboard_toolbar_local_date(
    utc_epoch_ms: i64,
    utc_offset_minutes: i32,
    kind: KeyboardToolbarDateKind,
) -> String {
    let local_ms = utc_epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let total_secs = local_ms.div_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let sec_of_day = total_secs.rem_euclid(86_400);
    match kind {
        KeyboardToolbarDateKind::Today => {
            let (y, m, d) = civil_from_days(days);
            format!("{y:04}-{m:02}-{d:02}")
        }
        KeyboardToolbarDateKind::Tomorrow => {
            let (y, m, d) = civil_from_days(days + 1);
            format!("{y:04}-{m:02}-{d:02}")
        }
        KeyboardToolbarDateKind::Yesterday => {
            let (y, m, d) = civil_from_days(days - 1);
            format!("{y:04}-{m:02}-{d:02}")
        }
        KeyboardToolbarDateKind::Now => {
            let (_, m, d) = civil_from_days(days);
            let hh = sec_of_day / 3_600;
            let mm = (sec_of_day % 3_600) / 60;
            format!("{m:02}-{d:02} {hh:02}:{mm:02}")
        }
    }
}

fn clone_block_spec(node: &BlockNode) -> BlockSpec {
    match &node.content {
        BlockContent::Paragraph { kind, .. } => BlockSpec::Paragraph {
            paragraph_type: *kind,
            text: String::new(),
        },
        BlockContent::List {
            kind,
            checked,
            order,
            ..
        } => BlockSpec::List {
            list_type: *kind,
            text: String::new(),
            checked: *checked,
            order: order.and_then(|v| i32::try_from(v).ok()),
        },
        BlockContent::Code {
            language, caption, ..
        } => BlockSpec::Code {
            text: String::new(),
            language: (!language.is_empty()).then(|| language.clone()),
            caption: caption.clone(),
        },
        BlockContent::Divider => BlockSpec::Divider,
        BlockContent::Latex { latex } => BlockSpec::Latex {
            latex: latex.clone(),
        },
        BlockContent::Callout {
            icon,
            background_color,
            ..
        } => BlockSpec::Callout {
            icon: icon.clone(),
            background_color: background_color.clone(),
        },
        BlockContent::Image {
            source_id,
            caption,
            width,
            height,
            ..
        } => BlockSpec::SizedImage {
            source_id: source_id.clone(),
            caption: caption.clone(),
            width: width.unwrap_or(320.0),
            height: height.unwrap_or(180.0),
            xywh: None,
            size: node
                .props
                .get("prop:size")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
        },
        BlockContent::Bookmark {
            url,
            title,
            description,
            ..
        } => BlockSpec::Bookmark {
            url: url.clone(),
            title: title.clone(),
            description: description.clone(),
        },
        BlockContent::Table(table) => {
            let rows = table
                .rows
                .iter()
                .map(|r| {
                    table
                        .columns
                        .iter()
                        .map(|c| {
                            table
                                .cells
                                .get(&(r.row_id.clone(), c.column_id.clone()))
                                .map(|cell| cell.text.plain.clone())
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();
            BlockSpec::Table { rows }
        }
        _ => BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        },
    }
}

impl PlaygroundView {
    pub(super) fn can_indent_current_block(&self) -> bool {
        let Some(id) = self
            .editor
            .selection
            .as_ref()
            .map(|s| s.focus.block_id.as_str())
        else {
            return false;
        };
        let Some(snapshot) = self.snapshot.as_ref() else {
            return false;
        };
        if snapshot
            .block(id)
            .is_some_and(|n| matches!(n.content, BlockContent::Code { .. }))
        {
            return true;
        }
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        let Some((parent, pos)) = find_parent(root, id) else {
            return false;
        };
        pos.checked_sub(1)
            .and_then(|i| parent.children.get(i))
            .is_some_and(|b| {
                matches!(
                    b.content,
                    BlockContent::List { .. } | BlockContent::Paragraph { .. }
                )
            })
    }

    pub(super) fn can_dedent_current_block(&self) -> bool {
        let Some(id) = self
            .editor
            .selection
            .as_ref()
            .map(|s| s.focus.block_id.as_str())
        else {
            return false;
        };
        let Some(snapshot) = self.snapshot.as_ref() else {
            return false;
        };
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        let Some((parent, _)) = find_parent(root, id) else {
            return false;
        };
        matches!(
            parent.content,
            BlockContent::List { .. } | BlockContent::Paragraph { .. }
        ) && find_parent(root, &parent.id).is_some()
    }

    /// Apply or clear a `color` or `background` rich-text highlight mark in one undo step.
    pub(crate) fn format_color_mark(
        &mut self,
        key: &str,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        if sel.empty() {
            self.editor
                .pending_marks
                .insert(key.into(), value.map(|v| Any::String(v.to_owned())));
            self.editor.pending_marks_used = false;
            return Ok(());
        }
        let Some(layout) = self.flow_layout() else {
            return Ok(());
        };
        let Some((start, end, a, b, _)) = sel.ordered(&layout) else {
            return Ok(());
        };
        let now = self.now_ms(cx) as u64;
        let value = value.map_or(Any::Null, |v| Any::String(v.to_owned()));
        let attrs = TextAttributes::from([(key.to_owned(), value)]);
        let mut ranges = Vec::new();
        for block in layout.blocks[a..=b].iter().filter(|b| b.editable()) {
            let id = &block.block_id;
            let from = if id == &start.block_id {
                start.offset()
            } else {
                0
            };
            let to = if id == &end.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            if to <= from {
                continue;
            }
            let prop = if matches!(block.body.kind, FlowKind::Title) {
                "prop:title"
            } else {
                "prop:text"
            };
            ranges.push((id.as_str(), prop, from, to - from, attrs.clone()));
        }
        if ranges.is_empty() {
            return Ok(());
        }
        let page = self.page_mut()?;
        let snap = sel.snapshot(page)?;
        page.stop_capturing()?;
        let commit = page.format_text_and_props(&[], &ranges, now)?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(snap)?;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, (a == b).then_some(&start.block_id), window, cx);
        Ok(())
    }

    /// Insert an inline LaTeX equation placeholder at the caret and open the equation editor.
    pub(super) fn insert_inline_math_from_toolbar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sel) = self.editor.selection.clone() else {
            return;
        };
        let offset = sel.focus.offset();
        let now = self.now_ms(cx) as u64;
        let prop = self.editable_prop_for_block(&sel.focus.block_id);
        let before = self.selection_snapshot();
        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
            let mut delta = Vec::new();
            if offset > 0 {
                delta.push(TextDeltaOp::Retain {
                    retain: offset,
                    format: None,
                });
            }
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "latex".to_string(),
                    Any::String(String::new()),
                )])),
            });
            if let Ok(commit) = page.apply_text_delta(&sel.focus.block_id, prop, &delta, now) {
                if commit.is_some()
                    && let Some(before) = before
                {
                    let _ = page.set_undo_selection_snapshot(before);
                }
                self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                    &sel.focus.block_id,
                    offset + 1,
                )));
                self.did_edit(commit, Some(&sel.focus.block_id), window, cx);
                self.dispatch_overlay(
                    OverlayEvent::OpenEquationEditor {
                        target: EquationTarget::Inline {
                            block_id: sel.focus.block_id,
                            utf16_offset: offset,
                        },
                        initial: String::new(),
                    },
                    window,
                    cx,
                );
            }
        }
    }

    /// Clone the currently focused block directly below it as one undoable `structural_edit`.
    pub(super) fn duplicate_current_block(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        let block_id = sel.focus.block_id.clone();
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let Some((parent, slot)) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, &block_id))
        else {
            return Ok(());
        };
        let node = &parent.children[slot];
        let spec = clone_block_spec(node);
        let is_numbered = matches!(
            node.content,
            BlockContent::List {
                kind: ListType::Numbered,
                ..
            }
        );
        let has_text = matches!(
            node.content,
            BlockContent::Paragraph { .. } | BlockContent::List { .. } | BlockContent::Code { .. }
        );
        let existing_delta = if has_text {
            self.page()
                .and_then(|p| p.read_editable_text(&block_id).ok())
                .map(|(rich, _)| rich.delta)
        } else {
            None
        };
        let fresh = self.fresh_block_id();
        let parent_id = parent.id.clone();
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
            if let Some(delta) = existing_delta.as_ref()
                && !delta.is_empty()
            {
                page.apply_text_delta(&fresh, "prop:text", delta, now)?;
            }
            if is_numbered {
                page.correct_numbered_order_from(&parent_id, slot + 1, 1)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        if has_text {
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(&fresh, 0)));
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(())
    }

    /// Delete the currently focused block in one undo step.
    /// When deleting the last remaining block of its parent, inserts a fresh empty paragraph.
    pub(crate) fn delete_current_block(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(());
        };
        let block_id = sel.focus.block_id.clone();
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let Some((parent, slot)) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, &block_id))
        else {
            return Ok(());
        };
        let parent_id = parent.id.clone();
        let is_last_child = parent.children.len() <= 1;
        let fallback_id = if is_last_child {
            Some(self.fresh_block_id())
        } else {
            None
        };
        let next_focus_id = if let Some(ref fresh) = fallback_id {
            Some(fresh.clone())
        } else if slot > 0 {
            Some(parent.children[slot - 1].id.clone())
        } else {
            parent.children.get(slot + 1).map(|n| n.id.clone())
        };
        let splice = self.delete_selection_splice_candidate(
            &snapshot,
            &[(parent_id.clone(), block_id.clone())],
            fallback_id.is_some(),
        );
        drop(snapshot);
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = if let Some(ref fresh) = fallback_id {
            page.structural_edit(now, |page| {
                page.add_block(
                    fresh,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&parent_id),
                    Some(0),
                    now,
                )?;
                page.delete_block_subtree(&parent_id, &block_id, now)?;
                Ok(())
            })?
        } else {
            page.delete_block_subtree(&parent_id, &block_id, now)?
        };
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection =
            next_focus_id.map(|id| DocumentSelection::caret(DocPoint::new(id, 0)));
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.arm_delete_selection_splice(splice);
        Ok(())
    }

    pub(crate) fn insert_sibling_after_block(
        &mut self,
        anchor_block_id: &str,
        spec: BlockSpec,
        child_paragraph: bool,
        remove_empty_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<Option<String>> {
        if self.active_mode_readonly() {
            return Ok(None);
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let Some((parent, slot)) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, anchor_block_id))
        else {
            return Ok(None);
        };
        if self.is_block_in_locked_subtree(anchor_block_id) {
            return Ok(None);
        }
        let drop_empty = remove_empty_line
            && parent
                .children
                .get(slot)
                .is_some_and(|n| super::block_is_empty_after_strip(n, None));
        let parent_id = parent.id.clone();
        let fresh = self.fresh_block_id();
        let child_id = child_paragraph.then(|| self.fresh_block_id());
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
            if let Some(ref cid) = child_id {
                page.add_block(
                    cid,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&fresh),
                    Some(0),
                    now,
                )?;
            }
            if drop_empty {
                page.delete_block_subtree(&parent_id, anchor_block_id, now)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        if let Some(ref cid) = child_id {
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(cid, 0)));
        } else if drop_empty {
            self.editor.selection = None;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(Some(fresh))
    }

    pub(crate) fn insert_sibling_block(
        &mut self,
        spec: BlockSpec,
        child_paragraph: bool,
        remove_empty_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<Option<String>> {
        let Some(sel) = self.editor.selection.clone() else {
            return Ok(None);
        };
        let block_id = sel.focus.block_id.clone();
        self.insert_sibling_after_block(
            &block_id,
            spec,
            child_paragraph,
            remove_empty_line,
            window,
            cx,
        )
    }

    pub(super) fn insert_equation_block_from_toolbar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if let Some(block_id) = self.insert_sibling_block(
            BlockSpec::Latex {
                latex: String::new(),
            },
            false,
            true,
            window,
            cx,
        )? {
            self.dispatch_overlay(
                OverlayEvent::OpenEquationEditor {
                    target: EquationTarget::Block { block_id },
                    initial: String::new(),
                },
                window,
                cx,
            );
        }
        Ok(())
    }

    pub(super) fn insert_table_block_from_toolbar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let _ = self.insert_sibling_block(
            BlockSpec::Table {
                rows: vec![
                    vec![String::new(), String::new()],
                    vec![String::new(), String::new()],
                ],
            },
            false,
            true,
            window,
            cx,
        )?;
        Ok(())
    }

    pub(super) fn insert_callout_block_from_toolbar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let _ = self.insert_sibling_block(
            BlockSpec::Callout {
                icon: "\u{1F4A1}".into(),
                background_color: None,
            },
            true,
            false,
            window,
            cx,
        )?;
        Ok(())
    }

    /// Maximum encoded image size accepted when picking a new photo on mobile/Web (32 MiB).
    /// Existing room blobs up to `MAX_BLOB_BYTES` (64 MiB) remain readable.
    const MAX_PICKED_IMAGE_BYTES: usize = 32 * 1024 * 1024;

    /// Reads the header of chosen image bytes, decodes them, stores and uploads the content-addressed
    /// SHA-256 blob, and inserts an `affine:image` block with its intrinsic logical dimensions
    /// as one Undo step. Invalid or oversized bytes leave the document untouched.
    pub(super) fn insert_picked_image_bytes(
        &mut self,
        bytes: &[u8],
        caption: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        self.insert_picked_image_for_request(None, false, bytes, caption, window, cx)
            .map(|_| ())
    }

    /// Return false if the editor rejects the request or the image data.
    pub(crate) fn insert_picked_image_for_request(
        &mut self,
        request_id: Option<u64>,
        ignore_pending: bool,
        bytes: &[u8],
        caption: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if !self.validate_media_pick_delivery(request_id, ignore_pending, false) || bytes.is_empty()
        {
            return Ok(false);
        }
        if bytes.len() > Self::MAX_PICKED_IMAGE_BYTES {
            self.show_timed_context_toast(Key::EditorMediaPickerImageTooLarge.t(self.locale), cx);
            return Ok(false);
        }
        use crate::block_flow::{ImageHeaderProbe, probe_image_header_status};

        let (w, h) = match probe_image_header_status(bytes) {
            ImageHeaderProbe::Header(header) => {
                let width = f64::from(header.width);
                let w = width.min(720.0);
                let scale = w / width;
                (w, (f64::from(header.height) * scale).round().max(1.0))
            }
            ImageHeaderProbe::OverBudget(_) => (0.0, 0.0),
            ImageHeaderProbe::Invalid => return Ok(false),
        };
        let source_id = sha256_base64url(bytes);
        let spec = BlockSpec::SizedImage {
            source_id: source_id.clone(),
            caption: caption.to_string(),
            width: w,
            height: h,
            xywh: None,
            size: bytes.len() as i64,
        };
        if !self.commit_picked_media_block(spec, ignore_pending, false, window, cx)? {
            return Ok(false);
        }
        let shared_bytes = std::sync::Arc::new(bytes.to_vec());
        self.state
            .blobs
            .insert(source_id.clone(), shared_bytes.clone());
        self.images
            .decode_into_slot(source_id.clone(), &shared_bytes);
        self.queue_blob_upload(source_id, shared_bytes, cx);
        self.env_rev += 1;
        Ok(true)
    }

    pub(crate) fn insert_bookmark_after_block_with(
        &mut self,
        anchor_block_id: &str,
        url: String,
        remove_empty_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        if let Some(fresh) = self.insert_sibling_after_block(
            anchor_block_id,
            BlockSpec::Bookmark {
                url: trimmed.to_string(),
                title: None,
                description: None,
            },
            false,
            remove_empty_line,
            window,
            cx,
        )? && remove_empty_line
        {
            self.set_block_selection(vec![fresh], false, window, cx);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_delete_reuses_leaf_snapshot_and_restores_selection_in_one_undo_step() {
        use std::sync::Arc;

        use blocksuite_editor::FormFactor;

        use crate::{
            DocState, HOME_PAGE_ID, PlaygroundOptions, overlays::tests::open_with_options,
        };

        let session = open_with_options(
            420,
            700,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                ..PlaygroundOptions::default()
            },
        );
        for leaves in [&["first", "target"][..], &["target"][..]] {
            let mut state = DocState::new("mobile-delete", 42).unwrap();
            state
                .workspace
                .create_page(HOME_PAGE_ID, "Page", 0)
                .unwrap();
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.untracked_edit(|page| {
                page.add_block(
                    "root",
                    BlockSpec::Page {
                        title: "Page".into(),
                    },
                    None,
                    None,
                    0,
                )?;
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    0,
                )?;
                for &id in leaves {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: id.into(),
                        },
                        Some("note"),
                        None,
                        0,
                    )?;
                }
                Ok(())
            })
            .unwrap();
            page.clear_undo_history().unwrap();
            session.view(|view, cx| view.set_document(state, cx));
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        let caret = DocumentSelection::caret(DocPoint::new("target", 2));
                        view.select_document_range(caret.clone(), window, cx);
                        let before = view.page().unwrap().read_page_snapshot().unwrap();
                        let ptr = Arc::as_ptr(&view.shared_page_snapshot().unwrap());
                        let commits = view.page().unwrap().local_commits();
                        assert!(!view.page().unwrap().has_validation_shadow());

                        view.delete_current_block(window, cx).unwrap();

                        let page = view.page().unwrap();
                        let after = page.read_page_snapshot().unwrap();
                        let snapshot = view.shared_page_snapshot().unwrap();
                        assert_eq!(*snapshot, after);
                        assert_eq!(page.local_commits(), commits + 1);
                        assert!(after.block("target").is_none());
                        let [remaining] = after.block("note").unwrap().children.as_slice() else {
                            panic!("expected exactly one paragraph");
                        };
                        if leaves.len() > 1 {
                            assert!(!page.has_validation_shadow());
                            assert_eq!(Arc::as_ptr(&snapshot), ptr);
                            assert_eq!(remaining.id, "first");
                        } else {
                            assert!(page.has_validation_shadow());
                            assert_eq!(page.read_editable_text(&remaining.id).unwrap().0.plain, "");
                        }
                        drop(snapshot);
                        let next = DocumentSelection::caret(DocPoint::new(&remaining.id, 0));
                        assert_eq!(view.document_selection(), Some(&next));
                        view.history(false, window, cx).unwrap();
                        assert_eq!(*view.shared_page_snapshot().unwrap(), before);
                        assert_eq!(view.document_selection(), Some(&caret));
                        assert!(!view.page().unwrap().can_undo());
                        view.history(true, window, cx).unwrap();
                        assert_eq!(*view.shared_page_snapshot().unwrap(), after);
                        assert_eq!(view.document_selection(), Some(&next));
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn picked_image_writes_the_file_size_to_the_document() {
        use crate::{PlaygroundTheme, overlays::tests::open};

        let session = open(420, 700, PlaygroundTheme::Light);
        let bytes = crate::showcase::showcase_gradient_png();
        let key = sha256_base64url(&bytes);
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                        window,
                        cx,
                    );
                    view.dispatch_overlay(
                        OverlayEvent::InsertImageBytes {
                            bytes: bytes.clone(),
                            caption: "Picked photo".into(),
                        },
                        window,
                        cx,
                    );
                    let snapshot = view.page().unwrap().read_page_snapshot().unwrap();
                    let image = snapshot
                        .root
                        .iter()
                        .flat_map(BlockNode::walk)
                        .find(|block| {
                            matches!(&block.content,
                                BlockContent::Image { source_id, caption, .. }
                                    if source_id == &key && caption == "Picked photo"
                            )
                        })
                        .expect("picked image");
                    assert_eq!(image.props["prop:size"].as_u64(), Some(bytes.len() as u64));
                })
                .unwrap();
        });
    }

    #[test]
    fn image_picker_keeps_images_past_the_probe_budget_and_rejects_truncation() {
        use crate::{PlaygroundTheme, overlays::tests::open};

        let session = open(420, 700, PlaygroundTheme::Light);
        let bytes = crate::image_cache::tests::over_budget_png();
        let source = sha256_base64url(&bytes);
        session.frame();
        session.app.update(|cx| {
            session.window.update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection::caret(DocPoint::new("showcase-intro", 0)),
                    window,
                    cx,
                );
                let before = view.page().unwrap().read_page_snapshot().unwrap();
                assert!(!view.insert_picked_image_for_request(
                    None, false, b"\x89PNG\r\n\x1a\n", "", window, cx,
                ).unwrap());
                assert_eq!(view.page().unwrap().read_page_snapshot().unwrap(), before);
                assert!(view.insert_picked_image_for_request(
                    None, false, &bytes, "", window, cx,
                ).unwrap());
                let snapshot = view.page().unwrap().read_page_snapshot().unwrap();
                let image = snapshot.root.iter().flat_map(BlockNode::walk).find(|block| {
                    matches!(&block.content, BlockContent::Image { source_id, .. } if source_id == &source)
                }).expect("picked image");
                assert!(matches!(image.content, BlockContent::Image { width: None, height: None, .. }));
                assert_eq!(view.state.blobs[&source].as_slice(), bytes);
            }).unwrap();
        });
    }

    #[test]
    fn local_date_formatter_matches_0275_formats_and_crosses_midnight() {
        // 2026-11-26T16:30:00Z = 1795710600000 ms; at UTC+08:00 (+480 min) -> 2026-11-27 00:30 local!
        let ts = 1_795_710_600_000_i64;
        assert_eq!(
            format_keyboard_toolbar_local_date(ts, 480, KeyboardToolbarDateKind::Today),
            "2026-11-27"
        );
        assert_eq!(
            format_keyboard_toolbar_local_date(ts, 480, KeyboardToolbarDateKind::Tomorrow),
            "2026-11-28"
        );
        assert_eq!(
            format_keyboard_toolbar_local_date(ts, 480, KeyboardToolbarDateKind::Yesterday),
            "2026-11-26"
        );
        assert_eq!(
            format_keyboard_toolbar_local_date(ts, 480, KeyboardToolbarDateKind::Now),
            "11-27 00:30"
        );
    }
}
