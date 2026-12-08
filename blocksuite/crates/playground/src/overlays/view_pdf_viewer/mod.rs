//! `PlaygroundView` integration for `affine:attachment` floating toolbar (`Card view` / `Embed view`)
//! and the independent `CenterPeek` multi-page virtual-scroll `PDFViewer` modal/sheet.

mod cache;
mod navigation;
mod render;
mod sessions;
#[cfg(test)]
mod tests_sharing;

pub(crate) use render::GRABBER_DISMISS_THRESHOLD_PT;

use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, ImageId, InertialDecay, MouseButton, Window,
    canvas, div, prelude::*, px,
};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{
        FlowKind, FlowLayout, InlineAlign, InlineBaseline, InlineStyle, PdfPreviewPage,
        format_attachment_byte_size, layout_inline,
    },
    image_cache::ImageStore,
    theme::{FONT_SANS, IconPaint, Palette, TYPOGRAPHY},
};

use super::{
    AttachmentToolbarAction, BlockMenuAction, DocEdit, OverlayEvent, PdfViewerEvent,
    PdfViewerState, PdfViewerStatus, scroll_y_for_page,
};
#[cfg(test)]
pub(crate) use cache::pdf_viewer_scale_tier as cache_tier_for_test;
use cache::pdf_viewer_scale_tier;
use sessions::{PdfSessions, SharedPdfLookup};

#[cfg(target_arch = "wasm32")]
fn next_pdf_viewer_scope_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Encapsulated view-layer state and bounded multi-scale texture caches for `CenterPeek` PDF viewer.
pub(crate) struct PdfViewerOverlay {
    pub(super) scope_id: u64,
    pub(crate) preview_rev: u64,
    pub(crate) state: Option<PdfViewerState>,
    pub(super) doc_sessions: PdfSessions,
    pub(super) pages: HashMap<(usize, u16), (PdfPreviewPage, usize)>,
    pub(super) total_page_bytes: usize,
    pub(super) thumbs: HashMap<usize, PdfPreviewPage>,
    pub(super) failed_pages: HashSet<(usize, u16)>,
    pub(crate) page_sizes: HashMap<usize, (f32, f32)>,
    pub(super) pending_previews: HashSet<(String, String, usize, u64)>,
    pub(crate) grabber_drag_start_y: Option<f32>,
    pub(crate) grabber_drag_delta_y: f32,
    pub(crate) pan_drag_last: Option<(f32, f32)>,
    pub(crate) thumb_drag_last: Option<f32>,
    pub(crate) pinch_start_zoom: Option<f32>,
    pub(crate) scroll_fling_x: Option<InertialDecay>,
    pub(crate) scroll_fling_y: Option<InertialDecay>,
    pub(super) zoom_settle_seq: u64,
    pub(super) zoom_debounce_pending: bool,
}

fn allocate_pdf_viewer_scope_id() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::block_flow::register_native_pdf_scope()
    }
    #[cfg(target_arch = "wasm32")]
    {
        next_pdf_viewer_scope_id()
    }
}

impl Default for PdfViewerOverlay {
    fn default() -> Self {
        Self {
            scope_id: allocate_pdf_viewer_scope_id(),
            preview_rev: 0,
            state: None,
            doc_sessions: PdfSessions::default(),
            pages: HashMap::new(),
            total_page_bytes: 0,
            thumbs: HashMap::new(),
            failed_pages: HashSet::new(),
            page_sizes: HashMap::new(),
            pending_previews: HashSet::new(),
            grabber_drag_start_y: None,
            grabber_drag_delta_y: 0.0,
            pan_drag_last: None,
            thumb_drag_last: None,
            pinch_start_zoom: None,
            scroll_fling_x: None,
            scroll_fling_y: None,
            zoom_settle_seq: 0,
            zoom_debounce_pending: false,
        }
    }
}

impl Drop for PdfViewerOverlay {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = crate::block_flow::clear_native_pdf_scope(self.scope_id);
        #[cfg(target_family = "wasm")]
        let _ = crate::wasm_preview::clear_wasm_pdf_scope(self.scope_id);
    }
}

impl PdfViewerOverlay {
    pub(crate) fn is_open(&self) -> bool {
        self.state.is_some()
    }

    pub(super) fn close_modal_with_live(
        &mut self,
        images: &mut ImageStore,
        live_preview_ids: &HashSet<ImageId>,
    ) {
        let _prev_state = self.state.take();
        for (_, (page, _)) in self.pages.drain() {
            if !live_preview_ids.contains(&page.image.id) {
                images.retire_render_image(page.image);
            }
        }
        self.total_page_bytes = 0;
        for (_, thumb) in self.thumbs.drain() {
            if !live_preview_ids.contains(&thumb.image.id) {
                images.retire_render_image(thumb.image);
            }
        }
        if let Some(prev) = _prev_state
            && let Some(keep_embed) = self.pending_embed_job_keys(&prev.source_id)
        {
            #[cfg(not(target_arch = "wasm32"))]
            let retired = {
                crate::block_flow::prune_unstarted_native_pdf_jobs_for_source(
                    self.scope_id,
                    &prev.source_id,
                    &HashSet::new(),
                    &keep_embed,
                    false,
                );
                crate::block_flow::retain_staged_native_pdf_previews_for_source(
                    self.scope_id,
                    &prev.source_id,
                    &keep_embed,
                )
            };
            #[cfg(target_family = "wasm")]
            let retired = crate::wasm_preview::prune_wasm_pdf_jobs_for_source(
                self.scope_id,
                &prev.source_id,
                &keep_embed,
            );
            for staged in retired {
                if !live_preview_ids.contains(&staged.id) {
                    images.retire_render_image(staged);
                }
            }
        }
        self.failed_pages.clear();
        self.page_sizes.clear();
        self.grabber_drag_start_y = None;
        self.grabber_drag_delta_y = 0.0;
        self.pan_drag_last = None;
        self.thumb_drag_last = None;
        self.pinch_start_zoom = None;
        self.scroll_fling_x = None;
        self.scroll_fling_y = None;
        self.zoom_debounce_pending = false;
        self.zoom_settle_seq = self.zoom_settle_seq.wrapping_add(1);
    }

    pub(crate) fn clear(&mut self, images: &mut ImageStore) {
        self.close_modal_with_live(images, &HashSet::new());
        let old_scope = std::mem::replace(&mut self.scope_id, allocate_pdf_viewer_scope_id());
        #[cfg(not(target_arch = "wasm32"))]
        for staged in crate::block_flow::clear_native_pdf_scope(old_scope) {
            images.retire_render_image(staged);
        }
        #[cfg(target_family = "wasm")]
        for staged in crate::wasm_preview::clear_wasm_pdf_scope(old_scope) {
            images.retire_render_image(staged);
        }
        self.doc_sessions.clear();
        self.pending_previews.clear();
    }
}

pub(crate) const PDF_VIEWER_DESKTOP_HEADER_H: f32 = 48.0;
pub(crate) const PDF_VIEWER_PHONE_HEADER_H: f32 = 52.0;
pub(crate) const PDF_VIEWER_PHONE_GRABBER_H: f32 = 15.0;
pub(super) const PDF_VIEWER_SUBBAR_H: f32 = 40.0;
pub(super) const PDF_VIEWER_TOUCH_SUBBAR_H: f32 = 48.0;
pub(super) const PDF_VIEWER_INDICATOR_HEIGHT: f32 = 36.0;
pub(super) const PDF_VIEWER_TOUCH_INDICATOR_H: f32 = 48.0;
pub(super) const PDF_DEFAULT_PAGE_PT: (f32, f32) = (595.0, 842.0);

pub(crate) struct PdfViewerGeometry {
    pub(crate) is_phone: bool,
    pub(crate) touch_ui: bool,
    pub(crate) modal_x: f32,
    pub(crate) modal_y: f32,
    pub(crate) modal_w: f32,
    pub(crate) modal_h: f32,
    pub(crate) body_left: f32,
    pub(crate) body_top: f32,
    pub(crate) subbar_h: f32,
    pub(crate) indicator_h: f32,
    pub(crate) body_w: f32,
    pub(crate) body_h: f32,
    pub(crate) thumb_list_max_h: f32,
}

impl PlaygroundView {
    pub(super) fn live_embedded_pdf_image_ids(&self) -> HashSet<ImageId> {
        self.pdf_previews.values().map(|p| p.image.id).collect()
    }

    /// Close `CenterPeek` PDF viewer if open while preserving GPU textures still referenced by
    /// embedded `affine:attachment` previews on the page.
    pub(crate) fn close_pdf_viewer_preserving_embedded(&mut self) {
        if self.pdf_viewer.is_open()
            || !self.pdf_viewer.pages.is_empty()
            || !self.pdf_viewer.thumbs.is_empty()
        {
            let live = self.live_embedded_pdf_image_ids();
            self.pdf_viewer
                .close_modal_with_live(&mut self.images, &live);
            self.resume_blocked_pdf_previews();
        }
    }

    /// Block id of a singly selected `affine:attachment` block in Page mode, if any.
    pub(super) fn selected_attachment_block_id<'a>(
        &self,
        layout: &'a FlowLayout,
    ) -> Option<&'a str> {
        if self.pdf_viewer.is_open()
            || self.editor.selection.is_some()
            || self.editor.block_selection.len() != 1
        {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Attachment))
            .map(|b| b.block_id.as_str())
    }

    /// Active `CenterPeek` PDF viewer state, if open.
    pub fn pdf_viewer(&self) -> Option<&PdfViewerState> {
        self.pdf_viewer.state.as_ref()
    }

    pub(super) fn render_pdf_viewer_subbar(
        &self,
        geom: &PdfViewerGeometry,
        state: &PdfViewerState,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let measure_w = |text: &str, style: &InlineStyle| -> f32 {
            layout_inline(
                text,
                style,
                10_000.0,
                20.0,
                InlineBaseline::Of(style),
                InlineAlign::Left,
                window,
            )
            .content_width()
        };
        let zoom_pct = format!("{}%", (state.zoom * 100.0).round() as i32);
        let size_str = format_attachment_byte_size(state.size_bytes);
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            palette.text_primary,
        );
        let size_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            400.0,
            palette.text_secondary,
        );
        let zoom_btn_sz = if geom.touch_ui { 44.0_f32 } else { 28.0_f32 };
        let zoom_reset_w = if geom.touch_ui { 52.0_f32 } else { 46.0_f32 };
        let zoom_cluster_w = zoom_btn_sz * 2.0 + zoom_reset_w + 16.0;
        let size_w = measure_w(&size_str, &size_style).ceil();
        let avail_name_w = (geom.body_w - 36.0 - 24.0 - size_w - zoom_cluster_w).max(40.0);
        let fitted_name = if avail_name_w <= 12.0 {
            String::new()
        } else if measure_w(&state.title, &title_style) <= avail_name_w {
            state.title.clone()
        } else {
            let ellipsis = "\u{2026}";
            let mut acc = String::new();
            for ch in state.title.chars() {
                let mut candidate = acc.clone();
                candidate.push(ch);
                candidate.push_str(ellipsis);
                if measure_w(&candidate, &title_style) > avail_name_w {
                    break;
                }
                acc.push(ch);
            }
            format!("{acc}{ellipsis}")
        };
        let header_icon = IconPaint::named("AttachmentIcon");
        let zoom_minus_icon = IconPaint::named("MinusIcon");
        let zoom_plus_icon = IconPaint::named("PlusIcon");
        let icon_color = palette.icon;
        let hover_bg = palette.hover;
        div()
            .id("pdf-viewer-titlebar")
            .flex_none()
            .w_full()
            .h(px(geom.subbar_h))
            .pl(px(16.0))
            .pr(px(if geom.touch_ui { 8.0 } else { 16.0 }))
            .border_b_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .flex()
            .items_center()
            .gap(px(8.0))
            .snapshot("overlay.pdf_viewer.titlebar", Some("overlay.pdf_viewer"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                header_icon.paint(bounds, icon_color, window, cx);
                            },
                        )
                        .w(px(15.0))
                        .h(px(15.0))
                        .flex_none(),
                    )
                    .child(
                        div()
                            .font_family(FONT_SANS)
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .snapshot(
                                "overlay.pdf_viewer.filename",
                                Some("overlay.pdf_viewer.titlebar"),
                            )
                            .snapshot_text(fitted_name.clone())
                            .child(fitted_name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(FONT_SANS)
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .text_color(palette.text_secondary)
                            .child(size_str),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(if geom.touch_ui { 2.0 } else { 4.0 }))
                    .child(
                        div()
                            .id("pdf-viewer-zoom-out")
                            .w(px(zoom_btn_sz))
                            .h(px(zoom_btn_sz))
                            .rounded(px(if geom.touch_ui { 8.0 } else { 6.0 }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.dispatch_overlay(
                                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(-0.25)),
                                    w,
                                    cx,
                                );
                            }))
                            .snapshot(
                                "overlay.pdf_viewer.zoom_out",
                                Some("overlay.pdf_viewer.titlebar"),
                            )
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, cx| {
                                        zoom_minus_icon.paint(bounds, icon_color, window, cx);
                                    },
                                )
                                .w(px(14.0))
                                .h(px(14.0)),
                            ),
                    )
                    .child(
                        div()
                            .id("pdf-viewer-zoom-reset")
                            .w(px(zoom_reset_w))
                            .h(px(zoom_btn_sz))
                            .rounded(px(if geom.touch_ui { 8.0 } else { 6.0 }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .font_family(FONT_SANS)
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.dispatch_overlay(
                                    OverlayEvent::PdfViewer(PdfViewerEvent::ResetZoom),
                                    w,
                                    cx,
                                );
                            }))
                            .snapshot(
                                "overlay.pdf_viewer.zoom_reset",
                                Some("overlay.pdf_viewer.titlebar"),
                            )
                            .snapshot_text(zoom_pct.clone())
                            .child(zoom_pct),
                    )
                    .child(
                        div()
                            .id("pdf-viewer-zoom-in")
                            .w(px(zoom_btn_sz))
                            .h(px(zoom_btn_sz))
                            .rounded(px(if geom.touch_ui { 8.0 } else { 6.0 }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.dispatch_overlay(
                                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(0.25)),
                                    w,
                                    cx,
                                );
                            }))
                            .snapshot(
                                "overlay.pdf_viewer.zoom_in",
                                Some("overlay.pdf_viewer.titlebar"),
                            )
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, cx| {
                                        zoom_plus_icon.paint(bounds, icon_color, window, cx);
                                    },
                                )
                                .w(px(14.0))
                                .h(px(14.0)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn open_pdf_viewer(&mut self, block_id: &str, cx: &mut Context<Self>) {
        self.dismiss_all_database_authoring(None, cx);
        let Some((title, size_bytes, source_id)) = self.snapshot.as_ref().and_then(|snap| {
            snap.block(block_id).and_then(|n| match &n.content {
                BlockContent::Attachment {
                    name,
                    size,
                    source_id,
                    ..
                } if !source_id.is_empty() => {
                    let title = if name.is_empty() {
                        "Untitled.pdf".to_string()
                    } else {
                        name.clone()
                    };
                    Some((title, *size, source_id.clone()))
                }
                _ => None,
            })
        }) else {
            return;
        };

        let existing_preview = self
            .pdf_previews
            .get(block_id)
            .filter(|p| p.page_count > 0)
            .cloned();
        let resolved_doc = match self.resolve_shared_pdf_doc(&source_id) {
            SharedPdfLookup::Ready(doc) => Some(doc),
            SharedPdfLookup::Pending | SharedPdfLookup::MissingBlob => None,
            SharedPdfLookup::Invalid => {
                let live = self.live_embedded_pdf_image_ids();
                self.pdf_viewer
                    .close_modal_with_live(&mut self.images, &live);
                self.pdf_viewer.state = Some(PdfViewerState::new(
                    block_id.to_string(),
                    source_id,
                    title,
                    size_bytes,
                    0,
                    0,
                    PdfViewerStatus::Invalid,
                ));
                cx.notify();
                return;
            }
        };
        let (page_count, status) = if let Some(ref doc) = resolved_doc {
            (doc.page_count(), PdfViewerStatus::Ready)
        } else if let Some(ref p) = existing_preview {
            (p.page_count, PdfViewerStatus::Ready)
        } else {
            (0, PdfViewerStatus::Loading)
        };
        let initial_page = self.pdf_page_indices.get(block_id).copied().unwrap_or(0);

        let live = self.live_embedded_pdf_image_ids();
        self.pdf_viewer
            .close_modal_with_live(&mut self.images, &live);
        if let Some(ref doc) = resolved_doc {
            for (idx, &sz) in doc.page_sizes().iter().enumerate() {
                self.pdf_viewer.page_sizes.insert(idx, sz);
            }
        }
        if let Some(preview) = existing_preview {
            let (tier, _) = pdf_viewer_scale_tier(1.0);
            let px_sz = preview.image.size(0);
            let bytes = (i32::from(px_sz.width).max(1) as usize)
                .saturating_mul(i32::from(px_sz.height).max(1) as usize)
                .saturating_mul(4);
            self.pdf_viewer
                .page_sizes
                .entry(preview.page_index)
                .or_insert((preview.width_pt, preview.height_pt));
            self.pdf_viewer.total_page_bytes = bytes;
            self.pdf_viewer
                .pages
                .insert((preview.page_index, tier), (preview, bytes));
        }

        let mut state = PdfViewerState::new(
            block_id.to_string(),
            source_id,
            title,
            size_bytes,
            page_count,
            initial_page,
            status,
        );
        let geom = self.pdf_viewer_geometry();
        let layout = self.pdf_viewer_layout(&geom, &state);
        state.scroll_y = scroll_y_for_page(&layout, state.current_page, geom.body_h);
        self.pdf_viewer.state = Some(state);
        self.refresh_pdf_viewer_pages();
        cx.notify();
    }

    pub(crate) fn close_pdf_viewer(&mut self, cx: &mut Context<Self>) {
        if self.pdf_viewer.is_open() {
            let live = self.live_embedded_pdf_image_ids();
            self.pdf_viewer
                .close_modal_with_live(&mut self.images, &live);
            self.resume_blocked_pdf_previews();
            cx.notify();
        }
    }

    pub(super) fn handle_attachment_and_pdf_viewer_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::SelectAttachmentBlock(block_id) => {
                self.finish_inline_targets(
                    super::InlineTargetEnd::CommitPreedit,
                    Some(window),
                    Some(cx),
                );
                self.editor_focus.focus(window, cx);
                self.set_block_selection(vec![block_id.clone()], false, window, cx);
                true
            }
            OverlayEvent::AttachmentToolbarAction { block_id, action } => {
                let readonly = self.mode == PlaygroundMode::Page && self.page_readonly;
                match action {
                    AttachmentToolbarAction::CardView if !readonly => {
                        let is_embed = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.block(block_id))
                            .is_some_and(|n| {
                                matches!(n.content, BlockContent::Attachment { embed: true, .. })
                            });
                        if is_embed {
                            let _ = self.run_overlay_edit(
                                DocEdit::SetProp {
                                    block_id: block_id.clone(),
                                    key: "prop:embed",
                                    value: y_octo::Any::False,
                                },
                                window,
                                cx,
                            );
                            self.set_block_selection(vec![block_id.clone()], false, window, cx);
                        }
                    }
                    AttachmentToolbarAction::EmbedView if !readonly => {
                        let is_card = self
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.block(block_id))
                            .is_some_and(|n| {
                                matches!(
                                    n.content,
                                    BlockContent::Attachment {
                                        embed: false,
                                        ref source_id,
                                        ..
                                    } if !source_id.is_empty()
                                )
                            });
                        if is_card {
                            let _ = self.run_overlay_edit(
                                DocEdit::SetProp {
                                    block_id: block_id.clone(),
                                    key: "prop:embed",
                                    value: y_octo::Any::True,
                                },
                                window,
                                cx,
                            );
                            let attachments = self.active_pdf_attachments();
                            self.refresh_pdf_previews(&attachments);
                            self.set_block_selection(vec![block_id.clone()], false, window, cx);
                        }
                    }
                    AttachmentToolbarAction::OpenViewer => self.open_pdf_viewer(block_id, cx),
                    AttachmentToolbarAction::Replace if !readonly => {
                        self.trigger_attachment_replace_picker(block_id.clone(), cx);
                    }
                    AttachmentToolbarAction::Reload => self.reload_attachment(block_id, cx),
                    AttachmentToolbarAction::Caption if !readonly => {
                        self.dispatch_overlay(
                            OverlayEvent::EditCaption {
                                block_id: block_id.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                    AttachmentToolbarAction::CopyAsMarkdown if !readonly => {
                        self.copy_media_block_markdown(block_id, cx);
                    }
                    AttachmentToolbarAction::CopyLinkToBlock if !readonly => {
                        self.copy_media_block_link(block_id, cx);
                    }
                    AttachmentToolbarAction::Copy if !readonly => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Copy,
                            window,
                            cx,
                        );
                    }
                    AttachmentToolbarAction::Duplicate if !readonly => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Duplicate,
                            window,
                            cx,
                        );
                    }
                    AttachmentToolbarAction::Delete if !readonly => {
                        let _ = self.execute_block_menu_action(
                            block_id,
                            BlockMenuAction::Delete,
                            window,
                            cx,
                        );
                    }
                    _ => {}
                }
                true
            }
            OverlayEvent::PdfViewer(ev) => {
                self.dispatch_pdf_viewer_event(ev, cx);
                true
            }
            _ => false,
        }
    }
}
