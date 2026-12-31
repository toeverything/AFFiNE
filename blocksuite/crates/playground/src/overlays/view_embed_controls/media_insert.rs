use super::*;
use blocksuite_editor::i18n::Key;

/// Match a BMP file header (`BM` + valid DIB header size including 64-byte `OS22XBITMAPHEADER`).
pub(crate) fn is_bmp_header(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"BM") || bytes.len() < 18 {
        return false;
    }
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    matches!(dib_size, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124)
        && bytes.len() >= 14 + dib_size as usize
}

pub(super) fn sniff_image_mime_and_ext(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        ("image/png", "png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", "jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", "gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("image/webp", "webp")
    } else if is_bmp_header(bytes) {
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
    /// Validate that `request_id` (or an untagged direct/programmatic delivery) is permitted to
    /// store blobs and mutate the active document. Rejects stale/cross-page requests and deleted
    /// origin anchors before any blob write or fallback to unrelated blocks.
    pub(in crate::overlays) fn validate_media_pick_delivery(
        &mut self,
        request_id: Option<u64>,
        ignore_pending: bool,
        allow_note_fallback: bool,
    ) -> bool {
        if self.active_mode_readonly() {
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

    /// Insert a picked `affine:image` or `affine:attachment` block at the active `pending_media_pick`
    /// anchor (chaining `anchor -> fresh` under the same `request_id` so multi-file selections
    /// preserve exact order `[f1, f2, ...]`), or at the current caret / first note block for
    /// untagged programmatic deliveries (`ignore_pending = true` leaves `pending_media_pick` untouched).
    pub(in crate::overlays) fn commit_picked_media_block(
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
                    replace: false,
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
        if !self.validate_media_pick_delivery(request_id, ignore_pending, true) || bytes.is_empty()
        {
            return Ok(());
        }
        if bytes.len() > 64 * 1024 * 1024 {
            self.show_timed_context_toast(
                Key::EditorMediaPickerAttachmentTooLarge.t(self.locale),
                cx,
            );
            return Ok(());
        }
        let replacement = if ignore_pending {
            None
        } else {
            self.pending_media_pick.take_if(|pending| pending.replace)
        };
        if let Some(pending) = &replacement
            && !self
                .page_snapshot()
                .and_then(|page| page.block(&pending.anchor.0))
                .is_some_and(|node| matches!(node.content, BlockContent::Attachment { .. }))
        {
            return Ok(());
        }
        let source_id = super::sha256_base64url(bytes);
        let shared_bytes = std::sync::Arc::new(bytes.to_vec());
        self.state
            .blobs
            .insert(source_id.clone(), shared_bytes.clone());
        self.queue_blob_upload(source_id.clone(), shared_bytes, cx);
        let spec = attachment_spec(bytes, name, mime_type, source_id);
        if let Some(pending) = replacement {
            return self.replace_attachment_blob(&pending.anchor.0, spec, window, cx);
        }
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
    pub(in crate::overlays) fn handle_embed_and_code_event(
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
                        let now_ms = self.now_ms(cx);
                        self.overlays.image_lightbox_after_delete(block_id, now_ms);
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
    use super::*;

    #[test]
    fn bmp_header_sniffer_accepts_all_valid_dib_sizes_including_os22x_64_and_rejects_plain_text() {
        let make_bmp = |dib_size: u32, total_len: usize| {
            let mut bytes = vec![0u8; total_len];
            bytes[0..2].copy_from_slice(b"BM");
            if total_len >= 18 {
                bytes[14..18].copy_from_slice(&dib_size.to_le_bytes());
            }
            bytes
        };

        for dib_size in [12u32, 16, 40, 52, 56, 64, 108, 124] {
            let valid = make_bmp(dib_size, 14 + dib_size as usize);
            assert!(is_bmp_header(&valid), "DIB size {dib_size} must be valid");
            assert_eq!(
                sniff_image_mime_and_ext(&valid),
                ("image/bmp", "bmp"),
                "DIB size {dib_size}"
            );

            let truncated = make_bmp(dib_size, 14 + dib_size as usize - 1);
            assert!(
                !is_bmp_header(&truncated),
                "truncated DIB size {dib_size} must be rejected"
            );
            assert_eq!(
                sniff_image_mime_and_ext(&truncated),
                ("image/png", "png"),
                "truncated DIB size {dib_size}"
            );
        }

        for (label, bytes) in [
            ("short BM text", b"BMhello".as_slice()),
            (
                "long BM text",
                b"BMfakebmpdata-plain-text-payload-long-enough-to-exceed-18-bytes",
            ),
            ("invalid DIB 0", &make_bmp(0, 64)),
            ("invalid DIB 20", &make_bmp(20, 64)),
            ("invalid DIB 63", &make_bmp(63, 128)),
            ("invalid DIB 65", &make_bmp(65, 128)),
            ("invalid DIB 256", &make_bmp(256, 300)),
        ] {
            assert!(!is_bmp_header(bytes), "{label} must be rejected");
            assert_eq!(
                sniff_image_mime_and_ext(bytes),
                ("image/png", "png"),
                "{label}"
            );
        }
    }
}
