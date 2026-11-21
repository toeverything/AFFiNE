use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::{Context, Window};

#[cfg(target_arch = "wasm32")]
use crate::block_flow::EmbedCardState;
use crate::{
    ImageResizeDrag, PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout},
};

use super::{
    AttachmentToolbarAction, BlockMenuAction, DocEdit, ImageResizeSide, ImageToolbarAction,
    OverlayEvent, find_parent,
};

fn sniff_image_mime_and_ext(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        ("image/png", "png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", "jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", "gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("image/webp", "webp")
    } else if bytes.starts_with(b"BM") {
        ("image/bmp", "bmp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        ("image/tiff", "tiff")
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        ("image/x-icon", "ico")
    } else if bytes.len() >= 12 && &bytes[4..12] == b"ftypavif" {
        ("image/avif", "avif")
    } else {
        ("image/png", "png")
    }
}

impl PlaygroundView {
    fn active_mode_readonly(&self) -> bool {
        (self.mode == PlaygroundMode::Page && self.page_readonly)
            || (self.mode == PlaygroundMode::Edgeless && self.edgeless_readonly)
    }

    pub(super) fn toolbar_can_download(&self, attachment: Option<&BlockNode>) -> bool {
        match attachment.map(|node| &node.content) {
            Some(BlockContent::Attachment { source_id, .. }) => self.can_download_blob(source_id),
            _ => self.images.can_deliver_downloads(),
        }
    }

    /// Reset whole-block selection state (`block_selection`, anchor/focus, and return-caret state)
    /// without firing extra platform input notifications when a higher-level handler already owns them.
    pub(crate) fn clear_block_selection_fields(&mut self) {
        self.editor.block_selection.clear();
        self.editor.block_selection_anchor = None;
        self.editor.block_selection_focus = None;
        self.keep_keyboard_on_block_selection = false;
        self.block_selection_return_caret = None;
    }

    /// Scroll a code block sideways so the caret at world x `caret_x` stays in view.
    pub(crate) fn reveal_code_caret(&mut self, block_id: &str, caret_x: f32) {
        let Some(layout) = self.flow_layout() else {
            return;
        };
        if let Some(block) = layout.block(block_id)
            && let Some(code) = block.body.code_scroll
        {
            self.overlays
                .reveal_code_x(block_id, caret_x - block.x - code.area.x, code);
        }
    }

    pub(crate) fn sync_embeds_shielded(&mut self) {
        let embeds_shielded = self.doc_panel_tab.is_some()
            || self.overlays.slash_menu().is_some()
            || self.overlays.linked_doc_menu().is_some()
            || self.overlays.equation_editor().is_some()
            || self.overlays.bookmark_prompt().is_some()
            || self.overlays.code_more_menu().is_some()
            || self.overlays.context_menu().is_some()
            || self.overlays.active_text_field().is_some()
            || self.overlays.dragged_block().is_some()
            || self.image_resize_drag.is_some()
            || self.scrollbar_drag.is_some()
            || self.editor.dragging
            || self.touch_selection_menu_open
            || self.pdf_viewer.is_open();
        if self.flow.embeds_shielded != embeds_shielded {
            self.flow.embeds_shielded = embeds_shielded;
            self.env_rev += 1;
            #[cfg(target_arch = "wasm32")]
            crate::wasm_preview::sync_embed_shield(embeds_shielded);
        }
    }

    /// Block id of the currently focused or selected code block, if any, so its
    /// touch docked toolbar stays visible while editing or inspecting it (hidden while
    /// editing a caption in place).
    pub(crate) fn focused_code_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.caption_editor.is_some() {
            return None;
        }
        self.editor
            .selection
            .as_ref()
            .and_then(|sel| layout.block(&sel.focus.block_id))
            .filter(|b| matches!(b.body.kind, FlowKind::Code))
            .or_else(|| {
                self.editor
                    .block_selection
                    .iter()
                    .find_map(|id| layout.block(id))
                    .filter(|b| matches!(b.body.kind, FlowKind::Code))
            })
            .map(|b| b.block_id.as_str())
    }

    /// Block id of a singly selected `affine:image` block in Page mode, if any.
    pub(crate) fn selected_image_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Image))
            .map(|b| b.block_id.as_str())
    }

    pub(crate) fn cancel_image_resize_drag(&mut self) {
        if self.image_resize_drag.take().is_some()
            || self.flow.image_resize_preview.take().is_some()
        {
            self.flow.image_resize_preview = None;
            self.env_rev += 1;
        }
    }

    pub(crate) fn update_image_resize_drag(
        &mut self,
        mx: f32,
        pressed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        const MIN_IMAGE_WIDTH: f32 = 50.0;
        let Some(drag) = self.image_resize_drag.as_mut() else {
            return false;
        };
        if !pressed {
            self.cancel_image_resize_drag();
            cx.notify();
            return false;
        }
        let dx = mx - drag.start_x;
        if dx.abs() >= 1.0 {
            drag.moved = true;
        }
        let delta_w = match (drag.align, drag.side) {
            (blocksuite_playground_doc::read::TextAlign::Center, ImageResizeSide::Right) => {
                2.0 * dx
            }
            (blocksuite_playground_doc::read::TextAlign::Center, ImageResizeSide::Left) => {
                -2.0 * dx
            }
            (_, ImageResizeSide::Right) => dx,
            (_, ImageResizeSide::Left) => -dx,
        };
        let min_w = MIN_IMAGE_WIDTH.min(drag.max_w);
        let new_w = (drag.start_w + delta_w).clamp(min_w, drag.max_w).round();
        let new_h = (new_w * drag.aspect).round().max(1.0);
        if (new_w, new_h) != (drag.preview_w, drag.preview_h) {
            drag.preview_w = new_w;
            drag.preview_h = new_h;
            self.flow.image_resize_preview = Some((drag.block_id.clone(), new_w, new_h));
            self.env_rev += 1;
            cx.notify();
        }
        true
    }

    pub(crate) fn finish_image_resize_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.image_resize_drag.take() else {
            return;
        };
        self.flow.image_resize_preview = None;
        self.env_rev += 1;
        let unchanged = (drag.preview_w - drag.start_w.round()).abs() < 0.5
            && (drag.preview_h - drag.start_h.round()).abs() < 0.5;
        if !drag.moved || unchanged || self.active_mode_readonly() {
            cx.notify();
            return;
        }
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let c = page
                .set_image_size(
                    &drag.block_id,
                    f64::from(drag.preview_w),
                    f64::from(drag.preview_h),
                    now,
                )
                .ok()
                .flatten();
            if c.is_some()
                && let Some(before) = before
            {
                let _ = page.set_undo_selection_snapshot(before);
            }
            let _ = page.stop_capturing();
            c
        });
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.editor.reveal = false;
        self.set_block_selection(vec![drag.block_id], false, window, cx);
    }

    fn convert_image_to_card_view(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        use blocksuite_playground_doc::{DocError, schema::BlockSpec};

        if self.active_mode_readonly() {
            return Ok(());
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let Some((parent, slot)) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, block_id))
        else {
            return Ok(());
        };
        let (source_id, caption) = match &parent.children[slot].content {
            BlockContent::Image {
                source_id, caption, ..
            } if !source_id.is_empty() => (source_id.clone(), caption.clone()),
            _ => return Ok(()),
        };
        let Some(bytes) = self.state.blobs.get(&source_id) else {
            return Ok(());
        };
        let (mime_type, ext) = sniff_image_mime_and_ext(bytes);
        let (size, mime_type) = (bytes.len() as i64, mime_type.to_string());
        let name = format!("image.{ext}");
        let parent_id = parent.id.clone();
        let fresh = self.fresh_block_id();
        let spec = BlockSpec::Attachment {
            name,
            size,
            mime_type,
            source_id,
            embed: false,
            caption,
        };
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
            page.delete_block_subtree(&parent_id, block_id, now)?;
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.editor.reveal = false;
        self.set_block_selection(vec![fresh], false, window, cx);
        Ok(())
    }

    /// Non-mutating check that `request_id` still matches the active, writable origin page & anchor.
    pub(crate) fn is_media_pick_request_valid(&self, request_id: u64) -> bool {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return false;
        }
        self.pending_media_pick.as_ref().is_some_and(|p| {
            p.request_id == request_id
                && p.page_id == self.page_id
                && self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&p.anchor.0))
                    .is_some()
        })
    }

    /// Validate that `request_id` (or an untagged direct/programmatic delivery) is permitted to
    /// store blobs and mutate the active document. Rejects stale/cross-page requests and deleted
    /// origin anchors before any blob write or fallback to unrelated blocks.
    pub(super) fn validate_media_pick_delivery(
        &mut self,
        request_id: Option<u64>,
        ignore_pending: bool,
        allow_note_fallback: bool,
    ) -> bool {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            if !ignore_pending {
                self.pending_media_pick = None;
            }
            return false;
        }
        if let Some(req_id) = request_id {
            let Some(ref pending) = self.pending_media_pick else {
                return false;
            };
            if pending.request_id != req_id {
                return false;
            }
            if pending.page_id != self.page_id
                || self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&pending.anchor.0))
                    .is_none()
            {
                self.pending_media_pick = None;
                return false;
            }
            return true;
        }
        if !ignore_pending && let Some(ref pending) = self.pending_media_pick {
            if pending.page_id != self.page_id
                || self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&pending.anchor.0))
                    .is_none()
            {
                self.pending_media_pick = None;
                return false;
            }
            return true;
        }
        self.editor.selection.is_some()
            || (allow_note_fallback && self.first_note_child_id().is_some())
    }

    pub(crate) fn first_note_child_id(&self) -> Option<String> {
        let root = self.snapshot.as_ref()?.root.as_ref()?;
        let note = root
            .children
            .iter()
            .find(|c| matches!(c.content, BlockContent::Note { .. }))?;
        note.children.first().map(|c| c.id.clone())
    }

    /// Insert a picked `affine:image` or `affine:attachment` block at the active `pending_media_pick`
    /// anchor (chaining `anchor -> fresh` under the same `request_id` so multi-file selections
    /// preserve exact order `[f1, f2, ...]`), or at the current caret / first note block for
    /// untagged programmatic deliveries (`ignore_pending = true` leaves `pending_media_pick` untouched).
    pub(super) fn commit_picked_media_block(
        &mut self,
        spec: blocksuite_playground_doc::schema::BlockSpec,
        ignore_pending: bool,
        allow_note_fallback: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if !ignore_pending && let Some(pending) = self.pending_media_pick.clone() {
            let (anchor_id, remove_empty) = pending.anchor;
            if self
                .snapshot
                .as_ref()
                .and_then(|s| s.block(&anchor_id))
                .is_none()
            {
                self.pending_media_pick = None;
                return Ok(());
            }
            if let Some(fresh) =
                self.insert_sibling_after_block(&anchor_id, spec, false, remove_empty, window, cx)?
            {
                if remove_empty || self.editor.selection.is_none() {
                    self.set_block_selection(vec![fresh.clone()], false, window, cx);
                }
                self.pending_media_pick = Some(crate::view_room::PendingMediaPick {
                    request_id: pending.request_id,
                    page_id: self.page_id.clone(),
                    anchor: (fresh, false),
                });
            }
            return Ok(());
        }
        if self.editor.selection.is_some() {
            let _ = self.insert_sibling_block(spec, false, false, window, cx)?;
            return Ok(());
        }
        if !allow_note_fallback {
            return Ok(());
        }
        let Some(anchor_id) = self.first_note_child_id() else {
            return Ok(());
        };
        let _ = self.insert_sibling_after_block(&anchor_id, spec, false, false, window, cx)?;
        Ok(())
    }

    /// Stores and uploads an arbitrary file blob under its base64url SHA-256 `sourceId` and inserts
    /// an `affine:attachment` card (`embed: true` for valid PDFs, `false` for general attachments).
    pub fn insert_picked_attachment_bytes(
        &mut self,
        bytes: &[u8],
        name: &str,
        mime_type: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        self.insert_picked_attachment_for_request(None, false, bytes, name, mime_type, window, cx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_picked_attachment_for_request(
        &mut self,
        request_id: Option<u64>,
        ignore_pending: bool,
        bytes: &[u8],
        name: &str,
        mime_type: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        use blocksuite_playground_doc::schema::BlockSpec;

        if !self.validate_media_pick_delivery(request_id, ignore_pending, true) || bytes.is_empty()
        {
            return Ok(());
        }
        if bytes.len() > 64 * 1024 * 1024 {
            self.show_timed_context_toast("Attachment exceeds 64 MB limit", cx);
            return Ok(());
        }
        let trimmed_name = name.trim();
        let trimmed_mime = mime_type.trim();
        let is_pdf = bytes.len() >= 5
            && bytes.starts_with(b"%PDF-")
            && (trimmed_mime.eq_ignore_ascii_case("application/pdf")
                || trimmed_name.to_ascii_lowercase().ends_with(".pdf"));
        let resolved_name = if trimmed_name.is_empty() {
            if is_pdf {
                "document.pdf".to_string()
            } else {
                "attachment".to_string()
            }
        } else {
            trimmed_name.to_string()
        };
        let resolved_mime = if is_pdf {
            "application/pdf".to_string()
        } else if trimmed_mime.is_empty() {
            "application/octet-stream".to_string()
        } else {
            trimmed_mime.to_string()
        };
        let source_id = super::sha256_base64url(bytes);
        let shared_bytes = std::sync::Arc::new(bytes.to_vec());
        self.state
            .blobs
            .insert(source_id.clone(), shared_bytes.clone());
        self.queue_blob_upload(source_id.clone(), shared_bytes, cx);
        let spec = BlockSpec::Attachment {
            name: resolved_name,
            size: bytes.len() as i64,
            mime_type: resolved_mime,
            source_id,
            embed: is_pdf,
            caption: String::new(),
        };
        self.commit_picked_media_block(spec, ignore_pending, true, window, cx)
    }

    /// Stores and uploads a PDF blob under its base64url SHA-256 `sourceId` and inserts an
    /// embedded `affine:attachment` block (`embed: true`) so Hayro renders its pages in-document.
    pub fn insert_picked_pdf_bytes(
        &mut self,
        bytes: &[u8],
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if bytes.len() < 5 || bytes.len() > 64 * 1024 * 1024 || !bytes.starts_with(b"%PDF-") {
            return Ok(());
        }
        let pdf_name = if name.trim().is_empty() {
            "document.pdf"
        } else {
            name.trim()
        };
        self.insert_picked_attachment_for_request(
            None,
            true,
            bytes,
            pdf_name,
            "application/pdf",
            window,
            cx,
        )
    }

    /// Handle code-block preview toggling, image selection/resize/toolbar, and external embed
    /// block selection / URL open. Returns `true` when the event was consumed.
    pub(super) fn handle_embed_and_code_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use blocksuite_playground_doc::read::{ExternalEmbedKind, TextAlign};

        match event {
            OverlayEvent::SelectImageBlock(block_id) => {
                self.finish_inline_targets(
                    super::InlineTargetEnd::CommitPreedit,
                    Some(window),
                    Some(cx),
                );
                self.editor_focus.focus(window, cx);
                self.set_block_selection(vec![block_id.clone()], false, window, cx);
                true
            }
            OverlayEvent::ImageResizeStart {
                block_id,
                side,
                start_x,
            } => {
                if self.active_mode_readonly() {
                    return true;
                }
                let Some(layout) = self.flow_layout() else {
                    return true;
                };
                let Some(flow_block) = layout
                    .block(block_id)
                    .filter(|b| b.body.is_resizable_image())
                else {
                    return true;
                };
                let Some(img_box) = flow_block.body.image_box() else {
                    return true;
                };
                let (align, intrinsic_aspect) = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(block_id))
                    .map(|n| match &n.content {
                        BlockContent::Image {
                            text_align,
                            source_id,
                            ..
                        } => {
                            let ia = match self.images.get(source_id) {
                                Some(crate::block_flow::ImageSlot::Ready(img)) => {
                                    let sz = img.size(0);
                                    let iw = i32::from(sz.width).max(1) as f32;
                                    let ih = i32::from(sz.height).max(1) as f32;
                                    Some(ih / iw)
                                }
                                _ => None,
                            };
                            (text_align.unwrap_or(TextAlign::Center), ia)
                        }
                        _ => (TextAlign::Center, None),
                    })
                    .unwrap_or((TextAlign::Center, None));
                if (align == TextAlign::Left && *side == ImageResizeSide::Left)
                    || (align == TextAlign::Right && *side == ImageResizeSide::Right)
                {
                    return true;
                }
                let start_w = img_box.w.max(1.0);
                let start_h = img_box.h.max(1.0);
                let aspect = intrinsic_aspect.unwrap_or(start_h / start_w).max(1e-4);
                self.image_resize_drag = Some(ImageResizeDrag {
                    block_id: block_id.clone(),
                    side: *side,
                    start_x: *start_x,
                    start_w,
                    start_h,
                    max_w: flow_block.body.width.max(50.0),
                    aspect,
                    align,
                    preview_w: start_w,
                    preview_h: start_h,
                    moved: false,
                    via_touch: false,
                });
                self.flow.image_resize_preview = Some((block_id.clone(), start_w, start_h));
                self.env_rev += 1;
                self.set_block_selection(vec![block_id.clone()], false, window, cx);
                true
            }
            OverlayEvent::AttachmentToolbarAction {
                block_id,
                action: AttachmentToolbarAction::Rename,
            } => {
                if !self.active_mode_readonly()
                    && let Some(BlockContent::Attachment { name, .. }) = self
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.block(block_id))
                        .map(|n| &n.content)
                {
                    self.overlays.open_attachment_name_prompt(
                        block_id.clone(),
                        name.clone(),
                        self.now_ms(cx),
                    );
                    self.editor_focus.focus(window, cx);
                    cx.notify();
                }
                true
            }
            OverlayEvent::AttachmentToolbarAction {
                block_id,
                action: AttachmentToolbarAction::Download,
            } => {
                self.download_media_block(block_id, cx);
                true
            }
            OverlayEvent::ImageToolbarAction { block_id, action } => {
                match action {
                    ImageToolbarAction::Download => {
                        self.download_media_block(block_id, cx);
                    }
                    ImageToolbarAction::Caption => {
                        self.dispatch_overlay(
                            OverlayEvent::EditCaption {
                                block_id: block_id.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                    ImageToolbarAction::Align(align) => {
                        let cur_align = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.block(block_id))
                            .and_then(|n| match &n.content {
                                BlockContent::Image { text_align, .. } => *text_align,
                                _ => None,
                            })
                            .unwrap_or(TextAlign::Center);
                        if cur_align == *align {
                            return true;
                        }
                        let _ = self.run_overlay_edit(
                            DocEdit::SetProp {
                                block_id: block_id.clone(),
                                key: "prop:textAlign",
                                value: y_octo::Any::String(align.as_str().to_string()),
                            },
                            window,
                            cx,
                        );
                    }
                    ImageToolbarAction::CopyAsMarkdown => {
                        self.copy_media_block_markdown(block_id, cx)
                    }
                    ImageToolbarAction::CopyLinkToBlock => self.copy_media_block_link(block_id, cx),
                    ImageToolbarAction::Copy => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Copy,
                            window,
                            cx,
                        );
                    }
                    ImageToolbarAction::Duplicate => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Duplicate,
                            window,
                            cx,
                        );
                    }
                    ImageToolbarAction::TurnIntoCardView => {
                        let _ = self.convert_image_to_card_view(block_id, window, cx);
                    }
                    ImageToolbarAction::Delete => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Delete,
                            window,
                            cx,
                        );
                    }
                }
                true
            }
            OverlayEvent::ToggleCodePreview(block_id) => {
                let supported = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(block_id))
                    .and_then(|n| match &n.content {
                        BlockContent::Code { language, .. } => {
                            crate::block_flow::CodePreviewKind::from_language(language)
                        }
                        _ => None,
                    })
                    .is_some_and(crate::block_flow::code_preview_supported);
                if !supported {
                    return true;
                }
                let id = block_id.clone();
                if !self.flow.code_preview_blocks.remove(&id) {
                    self.flow.code_preview_blocks.insert(id);
                }
                self.env_rev += 1;
                cx.notify();
                true
            }
            OverlayEvent::ExternalEmbedInteract { block_id, activate } => {
                self.finish_inline_targets(
                    super::InlineTargetEnd::CommitPreedit,
                    Some(window),
                    Some(cx),
                );
                self.set_block_selection(vec![block_id.clone()], false, window, cx);

                if let Some(node) = self.snapshot.as_ref().and_then(|s| s.block(block_id))
                    && let BlockContent::ExternalEmbed { kind, url, .. } = &node.content
                {
                    let url = url.trim();
                    if *kind == ExternalEmbedKind::Iframe
                        && url.is_empty()
                        && !self.active_mode_readonly()
                    {
                        self.focus_iframe_url_prompt(block_id.clone(), window, cx);
                    } else if *activate && *kind == ExternalEmbedKind::Html {
                        #[cfg(target_arch = "wasm32")]
                        {
                            let current = self
                                .flow
                                .embed_states
                                .get(block_id)
                                .copied()
                                .unwrap_or_default();
                            let next = if current == EmbedCardState::Active {
                                EmbedCardState::Idle
                            } else {
                                EmbedCardState::Active
                            };
                            self.flow.embed_states.insert(block_id.clone(), next);
                            self.env_rev += 1;
                        }
                    } else if *activate
                        && (url.starts_with("https://") || url.starts_with("http://"))
                    {
                        self.last_opened_link_url = Some(url.to_string());
                        cx.open_url(url);
                    }
                }
                cx.notify();
                true
            }
            OverlayEvent::JumpToSurfaceRef { reference } => {
                let target_bounds = self
                    .snapshot
                    .as_deref()
                    .and_then(|snap| crate::block_flow::surface_ref_target_bounds(snap, reference));
                self.set_mode(crate::PlaygroundMode::Edgeless, window, cx);
                if let Some((x, y, w, h)) = target_bounds {
                    let (_, canvas_size) = self.canvas_rect(window);
                    let vp_size = ui::size(
                        canvas_size.width.max(ui::px(1.0)),
                        canvas_size.height.max(ui::px(1.0)),
                    );
                    self.edgeless.camera_initialized = true;
                    self.edgeless_camera_transition = None;
                    self.edgeless.camera.fit_to_bounds(
                        crate::edgeless::WorldRect { x, y, w, h },
                        vp_size,
                        64.0,
                    );
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, ExternalEmbedKind},
        schema::BlockSpec,
    };

    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
        overlays::{
            OverlayEvent,
            tests::{Session, element, open_with_options},
        },
        room_client::DocState,
    };

    fn open_empty_iframe(
        mode: PlaygroundMode,
        page_readonly: bool,
        edgeless_readonly: bool,
    ) -> Session {
        let session = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                mode,
                theme: PlaygroundTheme::Light,
                page_readonly,
                edgeless_readonly,
                ..Default::default()
            },
        );
        let mut state = DocState::new("iframe-readonly-matrix", 73).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Iframe Matrix", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            for (id, spec, parent) in [
                (
                    "root",
                    BlockSpec::Page {
                        title: "Iframe Matrix".into(),
                    },
                    None,
                ),
                (
                    "n",
                    BlockSpec::Note {
                        xywh: Some("[0,0,800,600]".into()),
                    },
                    Some("root"),
                ),
                (
                    "iframe",
                    BlockSpec::ExternalEmbed {
                        kind: ExternalEmbedKind::Iframe,
                        url: String::new(),
                        title: None,
                        description: None,
                        html: None,
                        caption: String::new(),
                    },
                    Some("n"),
                ),
            ] {
                page.add_block(id, spec, parent, None, 2).unwrap();
            }
        }
        session.view(|v, cx| v.set_document(state, cx));
        session.settle();
        if mode == PlaygroundMode::Edgeless {
            let started = session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| v.edgeless_begin_inline_edit("n", w, cx))
                    .unwrap()
            });
            assert_eq!(started, !edgeless_readonly);
            session.settle();
        }
        session
    }

    fn iframe_url(session: &Session) -> String {
        session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            match &snap.block("iframe").unwrap().content {
                BlockContent::ExternalEmbed { kind, url, .. } => {
                    assert_eq!(*kind, ExternalEmbedKind::Iframe);
                    url.clone()
                }
                other => panic!("unexpected block content: {other:?}"),
            }
        })
    }

    #[test]
    fn empty_iframe_url_prompt_and_writeback_follow_active_mode_readonly_matrix() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            for (page_readonly, edgeless_readonly) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let expected_writable = match mode {
                    PlaygroundMode::Page => !page_readonly,
                    PlaygroundMode::Edgeless => !edgeless_readonly,
                };
                let case = format!(
                    "{mode:?} page_readonly={page_readonly} edgeless_readonly={edgeless_readonly}"
                );
                let session = open_empty_iframe(mode, page_readonly, edgeless_readonly);
                let written_before = session.written();
                let frame = session.settle();
                if mode == PlaygroundMode::Page || !edgeless_readonly {
                    assert!(
                        frame
                            .elements
                            .contains_key("page.block.iframe.embed_shield"),
                        "{case}: embed shield must be rendered"
                    );
                    session.click(&frame, "page.block.iframe.embed_shield");
                } else {
                    session.overlay(OverlayEvent::ExternalEmbedInteract {
                        block_id: "iframe".into(),
                        activate: false,
                    });
                }
                let after_click = session.settle();
                assert_eq!(
                    session.view(|v, _| v.overlays().bookmark_prompt().is_some()),
                    expected_writable,
                    "{case}: prompt open state must match active mode writability"
                );
                assert_eq!(
                    after_click.elements.contains_key("overlay.bookmark_prompt"),
                    expected_writable,
                    "{case}: rendered prompt must match active mode writability"
                );
                assert_eq!(
                    session.written(),
                    written_before,
                    "{case}: clicking empty iframe writes nothing"
                );

                if expected_writable {
                    let input_bounds =
                        element(&after_click, "overlay.bookmark_prompt.input").bounds;
                    assert!(input_bounds.width > 0.0 && input_bounds.height > 0.0);
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                ui::EntityInputHandler::replace_text_in_range(
                                    v,
                                    None,
                                    "https://example.com/embed",
                                    w,
                                    cx,
                                );
                            })
                            .unwrap();
                    });
                    session.click(&session.settle(), "overlay.bookmark_prompt.apply");
                    session.settle();
                    assert_eq!(
                        iframe_url(&session),
                        "https://example.com/embed",
                        "{case}: writable submit must persist iframe url"
                    );
                    assert!(
                        session.view(|v, _| v.overlays().bookmark_prompt().is_none()),
                        "{case}: prompt closes after apply"
                    );

                    // Undo back to empty URL, reopen prompt while writable, then lock active mode
                    // before applying and verify writeback is still blocked.
                    session.undo();
                    session.settle();
                    assert_eq!(iframe_url(&session), "");
                    session.click(&session.settle(), "page.block.iframe.embed_shield");
                    assert!(session.view(|v, _| v.overlays().bookmark_prompt().is_some()));
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                ui::EntityInputHandler::replace_text_in_range(
                                    v,
                                    None,
                                    "https://example.com/blocked",
                                    w,
                                    cx,
                                );
                                match mode {
                                    PlaygroundMode::Page => v.set_page_readonly(true, cx),
                                    PlaygroundMode::Edgeless => {
                                        v.set_edgeless_readonly(true, w, cx)
                                    }
                                }
                            })
                            .unwrap();
                    });
                    let written_locked = session.written();
                    session.overlay(OverlayEvent::BookmarkApply);
                    session.settle();
                    assert_eq!(
                        session.written(),
                        written_locked,
                        "{case}: writeback must remain blocked when active mode becomes readonly"
                    );
                    assert_eq!(iframe_url(&session), "");
                } else {
                    // Direct event dispatch in readonly active mode also keeps prompt closed and
                    // performs zero writes.
                    session.overlay(OverlayEvent::ExternalEmbedInteract {
                        block_id: "iframe".into(),
                        activate: false,
                    });
                    session.settle();
                    assert!(session.view(|v, _| v.overlays().bookmark_prompt().is_none()));
                    assert_eq!(session.written(), written_before);
                    assert_eq!(iframe_url(&session), "");
                }
            }
        }
    }
}
