//! Embedded `affine:attachment` PDF preview refresh. `viewer` keeps the multi-scale
//! byte-bounded `CenterPeek` page and thumbnail raster caches.

mod viewer;

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use blocksuite_playground_doc::read::BlockContent;
use ui::{Context, ImageId, RenderImage};

use crate::{
    PlaygroundView,
    block_flow::{
        EmbeddedPdfDocument, PdfAsyncPageResult, PdfPreviewPage, can_render_pdf_pages,
        clamp_pdf_raster_scale, rgba_pixels_to_render_image,
    },
    overlays::{
        PdfViewerStatus, compute_pdf_thumbnail_layout, current_page_for_scroll, visible_page_range,
    },
};

use super::sessions::{
    PDF_CARD_RASTER_SCALE, PDF_THUMB_RASTER_SCALE, PdfContent, PdfDelivered, SharedPdfLookup,
};

/// Quantize `CenterPeek` zoom (`[0.5, 3.0]`) into a discrete raster tier (`tier / 4.0` in `[1.0, 3.5]`)
/// so zooming up to `300%` re-rasterizes crisp high-DPI pages without unbounded intermediate tiers.
pub(crate) fn pdf_viewer_scale_tier(zoom: f32) -> (u16, f32) {
    let raw = (1.5 * zoom).clamp(1.0, 3.5);
    let tier = (raw * 4.0).round() as u16;
    (tier, f32::from(tier) / 4.0)
}

fn invalid_pdf_sentinel() -> Option<PdfPreviewPage> {
    let image = rgba_pixels_to_render_image(1, 1, &[0, 0, 0, 0])?;
    Some(PdfPreviewPage {
        page_index: 0,
        page_count: 0,
        image,
        width_pt: 1.0,
        height_pt: 1.0,
    })
}

impl super::PdfViewerOverlay {
    /// Exact `(page, scale bits)` jobs that embedded cards wait on for `source_id`. `None` while
    /// a card waits for the document itself to open, because the provider then delivers the
    /// first page at a scale only it knows, so nothing of `source_id` may be pruned.
    pub(super) fn pending_embed_job_keys(&self, source_id: &str) -> Option<HashSet<(usize, u32)>> {
        let doc_sizes = self.doc_sessions.doc(source_id).map(|d| d.page_sizes());
        let mut waiting = self
            .pending_previews
            .iter()
            .filter(|(_, src, _, _)| src == source_id)
            .peekable();
        if doc_sizes.is_none() && waiting.peek().is_some() {
            return None;
        }
        let keys = waiting
            .map(|(_, _, embed_idx, _)| {
                let pt = doc_sizes
                    .and_then(|s| s.get(*embed_idx).copied())
                    .or_else(|| self.page_sizes.get(embed_idx).copied())
                    .unwrap_or(super::PDF_DEFAULT_PAGE_PT);
                let eff = clamp_pdf_raster_scale(pt.0, pt.1, PDF_CARD_RASTER_SCALE);
                (*embed_idx, eff.to_bits())
            })
            .collect();
        Some(keys)
    }
}

impl PlaygroundView {
    fn is_pdf_image_referenced(&self, id: ImageId) -> bool {
        self.pdf_previews.values().any(|p| p.image.id == id)
            || self
                .pdf_viewer
                .pages
                .values()
                .any(|(p, _)| p.image.id == id)
            || self.pdf_viewer.thumbs.values().any(|p| p.image.id == id)
    }

    pub(super) fn retire_pdf_image_if_unreferenced(&mut self, img: Arc<RenderImage>) {
        if !self.is_pdf_image_referenced(img.id) {
            self.images.retire_render_image(img);
        }
    }

    pub(super) fn lookup_viewer_page(&self, page_idx: usize, tier: u16) -> Option<PdfPreviewPage> {
        if let Some((page, _)) = self.pdf_viewer.pages.get(&(page_idx, tier)) {
            return Some(page.clone());
        }
        self.pdf_viewer
            .pages
            .iter()
            .filter(|((idx, _), _)| *idx == page_idx)
            .min_by_key(|((_, k_tier), _)| k_tier.abs_diff(tier))
            .map(|(_, (page, _))| page.clone())
    }

    /// Shows `preview` on the card `block_id`, drawn from `content`, under the preview key
    /// `(source_id, key_page, content hash)`.
    fn set_pdf_card_preview(
        &mut self,
        block_id: &str,
        source_id: &str,
        key_page: usize,
        content: PdfContent,
        preview: PdfPreviewPage,
    ) {
        self.pdf_preview_keys.insert(
            block_id.to_string(),
            (source_id.to_string(), key_page, content.hash()),
        );
        self.pdf_viewer
            .doc_sessions
            .cards
            .insert(block_id.to_string(), content);
        if let Some(prev) = self.pdf_previews.insert(block_id.to_string(), preview) {
            self.retire_pdf_image_if_unreferenced(prev.image);
        }
        self.pdf_viewer.preview_rev = self.pdf_viewer.preview_rev.wrapping_add(1);
    }

    /// Requests page `page_idx` of `doc` (the session of `source_id`) for the card `block_id`
    /// and applies a page that is ready. Returns the content when the page failed.
    fn request_pdf_card_page(
        &mut self,
        block_id: &str,
        source_id: &str,
        doc: &EmbeddedPdfDocument,
        page_idx: usize,
        delivered: &mut Option<PdfDelivered>,
    ) -> Option<PdfContent> {
        let content = self.pdf_viewer.doc_sessions.content(source_id).cloned()?;
        let pending_key = (
            block_id.to_string(),
            source_id.to_string(),
            page_idx,
            content.hash(),
        );
        match self.request_shared_pdf_page(
            doc,
            source_id,
            page_idx,
            PDF_CARD_RASTER_SCALE,
            delivered,
        ) {
            PdfAsyncPageResult::Ready(preview) => {
                self.pdf_viewer.pending_previews.remove(&pending_key);
                let actual_idx = preview.page_index;
                self.pdf_page_indices
                    .insert(block_id.to_string(), actual_idx);
                self.set_pdf_card_preview(block_id, source_id, actual_idx, content, preview);
            }
            PdfAsyncPageResult::Pending => {
                self.pdf_viewer.pending_previews.insert(pending_key);
            }
            PdfAsyncPageResult::Failed => {
                self.pdf_viewer.pending_previews.remove(&pending_key);
                return Some(content);
            }
        }
        None
    }

    pub(crate) fn step_attachment_pdf_page(
        &mut self,
        block_id: &str,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        let Some(source_id) = self.snapshot.as_ref().and_then(|snap| {
            snap.block(block_id).and_then(|node| match &node.content {
                BlockContent::Attachment { source_id, .. } if !source_id.is_empty() => {
                    Some(source_id.clone())
                }
                _ => None,
            })
        }) else {
            return;
        };
        let SharedPdfLookup::Ready(doc) = self.resolve_shared_pdf_doc(&source_id) else {
            return;
        };
        let total = doc.page_count();
        if total == 0 {
            return;
        }
        let current = self.pdf_page_indices.get(block_id).copied().unwrap_or(0) as i64;
        let next = (current + i64::from(delta)).clamp(0, (total - 1) as i64) as usize;
        self.pdf_page_indices.insert(block_id.to_string(), next);
        let _ = self.request_pdf_card_page(block_id, &source_id, &doc, next, &mut None);
        cx.notify();
    }

    /// Collect all embedded PDF attachment `(block_id, source_id)` pairs in the active snapshot.
    pub(crate) fn active_pdf_attachments(&self) -> Vec<(String, String)> {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return Vec::new();
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Vec::new();
        };
        if snapshot
            .root_content_summary()
            .is_some_and(|summary| summary.embedded_pdf_blocks == 0)
        {
            return Vec::new();
        }
        #[cfg(test)]
        ACTIVE_PDF_SCANS.set(ACTIVE_PDF_SCANS.get() + 1);
        let mut out = Vec::new();
        for node in root.walk() {
            if let BlockContent::Attachment {
                name,
                mime_type,
                source_id,
                embed: true,
                ..
            } = &node.content
                && !source_id.is_empty()
                && blocksuite_playground_doc::read::is_pdf_attachment(name, mime_type)
            {
                out.push((node.id.clone(), source_id.clone()));
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn active_pdf_scan_count() -> usize {
        ACTIVE_PDF_SCANS.get()
    }

    /// Refresh cached PDF attachment previews off the UI thread, retiring superseded GPU
    /// textures when a block switches to `Card view`, is deleted, or updates its `sourceId`.
    /// A card whose preview is fresh costs one pointer check: no hash, no session, no provider.
    pub(crate) fn refresh_pdf_previews(&mut self, pdf_attachments: &[(String, String)]) {
        let idle = pdf_attachments.is_empty()
            && self.pdf_preview_keys.is_empty()
            && self.pdf_previews.is_empty()
            && self.pdf_page_indices.is_empty()
            && self.pdf_viewer.doc_sessions.cards.is_empty()
            && self.pdf_viewer.doc_sessions.failed.is_empty()
            && self.pdf_viewer.pending_previews.is_empty();
        let mut dropped_pending_sources: HashSet<String> = HashSet::new();
        if idle {
            // No card and no tombstone: only an abandoned opening session can be left.
            let viewer_source = self
                .pdf_viewer
                .state
                .as_ref()
                .map(|st| st.source_id.as_str());
            dropped_pending_sources.extend(
                self.pdf_viewer
                    .doc_sessions
                    .drop_abandoned_opening(|src| viewer_source == Some(src)),
            );
        } else {
            let active_pdf_map: HashMap<&str, &str> = pdf_attachments
                .iter()
                .map(|(block_id, source_id)| (block_id.as_str(), source_id.as_str()))
                .collect();

            let to_remove: Vec<String> = self
                .pdf_preview_keys
                .iter()
                .filter_map(|(block_id, (cached_source, _, _))| {
                    let Some(&current_source) = active_pdf_map.get(block_id.as_str()) else {
                        return Some(block_id.clone());
                    };
                    if current_source != cached_source.as_str() {
                        return Some(block_id.clone());
                    }
                    let Some(shown) = self.pdf_viewer.doc_sessions.cards.get_mut(block_id) else {
                        return Some(block_id.clone());
                    };
                    match self.state.blobs.get(current_source) {
                        Some(bytes) if !shown.adopt(bytes) => Some(block_id.clone()),
                        _ => None,
                    }
                })
                .collect();
            for block_id in to_remove {
                if let Some(prev) = self.pdf_previews.remove(&block_id) {
                    self.retire_pdf_image_if_unreferenced(prev.image);
                }
                self.pdf_preview_keys.remove(&block_id);
                self.pdf_page_indices.remove(&block_id);
                self.pdf_viewer.preview_rev = self.pdf_viewer.preview_rev.wrapping_add(1);
            }
            let orphan_blocks: Vec<String> = self
                .pdf_previews
                .keys()
                .filter(|id| !active_pdf_map.contains_key(id.as_str()))
                .cloned()
                .collect();
            for id in orphan_blocks {
                if let Some(prev) = self.pdf_previews.remove(&id) {
                    self.retire_pdf_image_if_unreferenced(prev.image);
                }
                self.pdf_viewer.preview_rev = self.pdf_viewer.preview_rev.wrapping_add(1);
            }
            self.pdf_page_indices
                .retain(|block_id, _| active_pdf_map.contains_key(block_id.as_str()));
            let keys = &self.pdf_preview_keys;
            self.pdf_viewer
                .doc_sessions
                .cards
                .retain(|block_id, _| keys.contains_key(block_id));
            // A card waits only for the source it shows now, and only for its current bytes.
            let sessions = &self.pdf_viewer.doc_sessions;
            self.pdf_viewer
                .pending_previews
                .retain(|(block_id, src, _, hash)| {
                    let keep = active_pdf_map.get(block_id.as_str()) == Some(&src.as_str())
                        && sessions.content(src).is_none_or(|c| c.hash() == *hash);
                    if !keep {
                        dropped_pending_sources.insert(src.clone());
                    }
                    keep
                });
            let viewer_source = self
                .pdf_viewer
                .state
                .as_ref()
                .map(|st| st.source_id.as_str());
            let shown: HashSet<&str> = active_pdf_map
                .values()
                .copied()
                .chain(viewer_source)
                .collect();
            self.pdf_viewer
                .doc_sessions
                .failed
                .retain(|src, _| shown.contains(src.as_str()));
            let abandoned = self
                .pdf_viewer
                .doc_sessions
                .drop_abandoned_opening(|src| shown.contains(src));
            dropped_pending_sources.extend(abandoned);
        }
        for src in dropped_pending_sources {
            if self
                .pdf_viewer
                .state
                .as_ref()
                .is_some_and(|st| st.source_id == src)
            {
                continue;
            }
            let Some(keep_embed) = self.pdf_viewer.pending_embed_job_keys(&src) else {
                continue;
            };
            #[cfg(not(target_arch = "wasm32"))]
            let retired = {
                crate::block_flow::prune_native_pdf_jobs_to_exact_keys(
                    self.pdf_viewer.scope_id,
                    &src,
                    &keep_embed,
                );
                crate::block_flow::retain_staged_native_pdf_previews_for_source(
                    self.pdf_viewer.scope_id,
                    &src,
                    &keep_embed,
                )
            };
            #[cfg(target_family = "wasm")]
            let retired = crate::wasm_preview::prune_wasm_pdf_jobs_for_source(
                self.pdf_viewer.scope_id,
                &src,
                &keep_embed,
            );
            for img in retired {
                self.retire_pdf_image_if_unreferenced(img);
            }
        }
        if !can_render_pdf_pages() {
            return;
        }
        // A pass can free sessions after an earlier card had to wait for one, so it runs again
        // while a waiting card can open. Each extra pass opens a document, so the cards bound it.
        for _ in 0..=pdf_attachments.len() {
            self.refresh_pdf_cards(pdf_attachments);
            if !self.retry_blocked_pdf_cards() {
                break;
            }
        }
    }

    /// Drop the shown page and a failed parse of the embedded PDF card `block_id`, then render
    /// it again from its blob (`Reload` in the attachment `More` menu).
    pub(crate) fn reload_pdf_preview(&mut self, block_id: &str, source_id: &str) {
        if let Some(prev) = self.pdf_previews.remove(block_id) {
            self.retire_pdf_image_if_unreferenced(prev.image);
        }
        self.pdf_preview_keys.remove(block_id);
        self.pdf_viewer.doc_sessions.failed.remove(source_id);
        self.pdf_viewer.preview_rev = self.pdf_viewer.preview_rev.wrapping_add(1);
        let attachments = self.active_pdf_attachments();
        self.refresh_pdf_previews(&attachments);
    }

    fn refresh_pdf_cards(&mut self, pdf_attachments: &[(String, String)]) {
        let mut delivered: Option<PdfDelivered> = None;
        for (block_id, source_id) in pdf_attachments {
            let page_idx = self.pdf_page_indices.get(block_id).copied().unwrap_or(0);
            let Some(bytes) = self.state.blobs.get(source_id).cloned() else {
                continue;
            };
            let fresh = self.pdf_previews.contains_key(block_id)
                && self
                    .pdf_preview_keys
                    .get(block_id)
                    .is_some_and(|(s, p, _)| s == source_id && *p == page_idx)
                && self
                    .pdf_viewer
                    .doc_sessions
                    .cards
                    .get(block_id)
                    .is_some_and(|content| content.is(&bytes));
            if fresh {
                continue;
            }
            let content = match self.resolve_shared_pdf_doc(source_id) {
                SharedPdfLookup::Ready(doc) => {
                    match self.request_pdf_card_page(
                        block_id,
                        source_id,
                        &doc,
                        page_idx,
                        &mut delivered,
                    ) {
                        Some(failed) => failed,
                        None => continue,
                    }
                }
                SharedPdfLookup::Invalid => self
                    .pdf_viewer
                    .doc_sessions
                    .failed
                    .get(source_id)
                    .cloned()
                    .unwrap_or_else(|| PdfContent::new(&bytes)),
                SharedPdfLookup::Pending => {
                    // A card that waits for its document to open keeps the first page the
                    // provider delivers with it.
                    if let Some(content) = self.pdf_viewer.doc_sessions.content(source_id) {
                        let pending = (
                            block_id.clone(),
                            source_id.clone(),
                            page_idx,
                            content.hash(),
                        );
                        self.pdf_viewer.pending_previews.insert(pending);
                    }
                    continue;
                }
                SharedPdfLookup::MissingBlob => continue,
            };
            if let Some(sentinel) = invalid_pdf_sentinel() {
                self.set_pdf_card_preview(block_id, source_id, page_idx, content, sentinel);
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static ACTIVE_PDF_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use blocksuite_playground_doc::schema::BlockSpec;

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundOptions,
        block_flow::{PdfPageCount, PdfPageProvider, PdfPreviewPage, register_pdf_page_provider},
        overlays::tests_pdf_viewer::{ResetPdfProvider, open},
    };

    struct FailingPdfProvider {
        opens: Arc<AtomicUsize>,
    }

    impl PdfPageProvider for FailingPdfProvider {
        fn page_count(&self, _cache_key: &str, _bytes: &[u8]) -> PdfPageCount {
            self.opens.fetch_add(1, Ordering::Relaxed);
            PdfPageCount::Invalid
        }

        fn render_pdf_page(
            &self,
            _cache_key: &str,
            _bytes: &[u8],
            _page_index: usize,
            _scale: f32,
        ) -> Option<PdfPreviewPage> {
            None
        }
    }

    fn doc_with_pdf_card(source_id: &str, bytes: Arc<Vec<u8>>) -> DocState {
        let mut state = DocState::new("pdf-failed-tombstone-test", 44).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "PDF Tombstone", 1)
            .unwrap();
        state.blobs.insert(source_id.to_string(), bytes);
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "PDF Tombstone".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "b-bad",
            BlockSpec::Attachment {
                name: "broken.pdf".into(),
                size: 16,
                mime_type: "application/pdf".into(),
                source_id: source_id.to_string(),
                caption: String::new(),
                embed: true,
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        state
    }

    #[test]
    fn failed_tombstone_stays_while_shown_without_retry_and_clears_when_removed() {
        let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = ResetPdfProvider;
        let opens = Arc::new(AtomicUsize::new(0));
        register_pdf_page_provider(Some(Arc::new(FailingPdfProvider {
            opens: Arc::clone(&opens),
        })));

        let broken = Arc::new(b"%PDF-broken-payload".to_vec());
        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|v, cx| {
            v.set_document(doc_with_pdf_card("blob-bad", Arc::clone(&broken)), cx);
        });
        assert_eq!(opens.load(Ordering::Relaxed), 1);
        assert!(session.view(|v, _| v.pdf_viewer.doc_sessions.failed.contains_key("blob-bad")));

        // While the broken source remains shown, repeated refreshes and lookups do not retry.
        session.view(|v, _| {
            let attachments = v.active_pdf_attachments();
            v.refresh_pdf_previews(&attachments);
            let _ = v.resolve_shared_pdf_doc("blob-bad");
            assert!(v.pdf_viewer.doc_sessions.failed.contains_key("blob-bad"));
        });
        assert_eq!(opens.load(Ordering::Relaxed), 1);

        // Once removed from `shown`, the tombstone and its byte reference are released at once.
        session.view(|v, _| {
            v.refresh_pdf_previews(&[]);
            assert!(!v.pdf_viewer.doc_sessions.failed.contains_key("blob-bad"));
            assert!(!v.pdf_viewer.doc_sessions.cards.contains_key("b-bad"));
            v.state.blobs.remove("blob-bad");
        });
        assert_eq!(
            Arc::strong_count(&broken),
            1,
            "the cleared tombstone holds no byte reference"
        );
    }
}
