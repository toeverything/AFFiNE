//! Multi-scale byte-bounded `CenterPeek` page and thumbnail raster caches.

use std::{collections::HashSet, ops::Range};

use blocksuite_playground_doc::read::BlockContent;

use crate::{
    PlaygroundView,
    block_flow::{
        MAX_SINGLE_PDF_PAGE_RGBA_BYTES, PdfAsyncPageResult, PdfPreviewPage, clamp_pdf_raster_scale,
    },
};

use super::{
    PDF_THUMB_RASTER_SCALE, PdfDelivered, PdfViewerStatus, SharedPdfLookup,
    compute_pdf_thumbnail_layout, current_page_for_scroll, pdf_viewer_scale_tier,
    visible_page_range,
};

const MAX_PDF_VIEWER_CACHED_PAGES: usize = 16;
const MAX_PDF_VIEWER_CACHE_BYTES: usize = 96 * 1024 * 1024;
const MAX_PDF_VIEWER_THUMBS: usize = 32;
const FALLBACK_NEIGHBOR_TIER: u16 = 4;
const FALLBACK_NEIGHBOR_SCALE: f32 = 1.0;

fn estimated_rgba_bytes(page: &PdfPreviewPage, scale: f32) -> usize {
    let px_size = page.image.size(0);
    let w = i32::from(px_size.width).max(0) as usize;
    let h = i32::from(px_size.height).max(0) as usize;
    if w > 0 && h > 0 {
        w.saturating_mul(h).saturating_mul(4)
    } else {
        estimate_dims_rgba_bytes((page.width_pt, page.height_pt), scale)
    }
}

fn estimate_dims_rgba_bytes(dims_pt: (f32, f32), scale: f32) -> usize {
    let s = clamp_pdf_raster_scale(dims_pt.0, dims_pt.1, scale);
    let w = (dims_pt.0.max(1.0) * s).ceil().clamp(1.0, 4096.0) as usize;
    let h = (dims_pt.1.max(1.0) * s).ceil().clamp(1.0, 4096.0) as usize;
    w.saturating_mul(h).saturating_mul(4)
}

impl PlaygroundView {
    /// Non-blocking event-driven refresh of visible (+1 buffer) pages and thumbnails inside the
    /// open `CenterPeek` viewer, strictly enforcing `<= 16` pages AND `<= 96 MiB` RGBA bytes even
    /// at `300%` zoom, and retiring evicted GPU textures via `ImageStore::retire_render_image`.
    /// The viewer state stays in place for the whole refresh, because the document lookup and
    /// the page requests read it.
    pub(crate) fn refresh_pdf_viewer_pages(&mut self) {
        let Some(st) = self.pdf_viewer.state.as_ref() else {
            return;
        };
        let block_still_exists = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.block(&st.block_id))
            .is_some_and(|n| matches!(n.content, BlockContent::Attachment { .. }));
        if !block_still_exists {
            let live = self.live_embedded_pdf_image_ids();
            self.pdf_viewer
                .close_modal_with_live(&mut self.images, &live);
            self.resume_blocked_pdf_previews();
            return;
        }
        let source_id = st.source_id.clone();

        let renderer = match self.resolve_shared_pdf_doc(&source_id) {
            SharedPdfLookup::Ready(doc) => doc,
            lookup => {
                let status = match lookup {
                    SharedPdfLookup::Invalid => PdfViewerStatus::Invalid,
                    _ => PdfViewerStatus::Loading,
                };
                if let Some(st) = self.pdf_viewer.state.as_mut()
                    && st.status != status
                {
                    st.status = status;
                    st.page_count = 0;
                }
                return;
            }
        };
        let total = renderer.page_count();
        if total == 0 {
            if let Some(st) = self.pdf_viewer.state.as_mut() {
                st.status = PdfViewerStatus::Invalid;
            }
            return;
        }
        for (idx, &sz) in renderer.page_sizes().iter().enumerate() {
            self.pdf_viewer.page_sizes.entry(idx).or_insert(sz);
        }
        let Some(st) = self.pdf_viewer.state.as_mut() else {
            return;
        };
        if st.page_count != total || st.status != PdfViewerStatus::Ready {
            st.page_count = total;
            st.status = PdfViewerStatus::Ready;
            st.current_page = st.current_page.min(total - 1);
        }

        let geom = self.pdf_viewer_geometry();
        let Some(st) = self.pdf_viewer.state.as_ref() else {
            return;
        };
        let layout = self.pdf_viewer_layout(&geom, st);
        let Some(st) = self.pdf_viewer.state.as_mut() else {
            return;
        };
        st.scroll_x = st.scroll_x.clamp(0.0, layout.max_scroll_x);
        st.scroll_y = st.scroll_y.clamp(0.0, layout.max_scroll);
        st.current_page = current_page_for_scroll(&layout, st.scroll_y, geom.body_h);
        let (scroll_y, zoom, current_page) = (st.scroll_y, st.zoom, st.current_page);
        let (thumbnails_open, page_count, thumb_scroll_y) =
            (st.thumbnails_open, st.page_count, st.thumb_scroll_y);

        let main_range: Range<usize> = visible_page_range(&layout, scroll_y, geom.body_h, 1);
        let (tier, raster_scale) = pdf_viewer_scale_tier(zoom);
        let default_pt = self.pdf_viewer_default_size();

        let mut candidates: Vec<usize> = vec![current_page];
        let mut others: Vec<usize> = main_range.filter(|&idx| idx != current_page).collect();
        others.sort_by_key(|idx| idx.abs_diff(current_page));
        candidates.extend(others);

        #[cfg(not(target_arch = "wasm32"))]
        {
            let candidate_set: HashSet<usize> = candidates.iter().copied().collect();
            if let Some(keep_embed) = self.pdf_viewer.pending_embed_job_keys(&source_id) {
                crate::block_flow::prune_unstarted_native_pdf_jobs_for_source(
                    self.pdf_viewer.scope_id,
                    &source_id,
                    &candidate_set,
                    &keep_embed,
                    true,
                );
            }
        }

        let mut delivered: Option<PdfDelivered> = None;
        let mut pinned_keys: HashSet<(usize, u16)> = HashSet::with_capacity(candidates.len());
        let mut active_staged_keys: HashSet<(usize, u32)> = HashSet::new();
        let mut budget_used: usize = 0;
        let mut pending_stage_bytes: usize = 0;

        for (pos, page_idx) in candidates.into_iter().enumerate() {
            let is_primary = pos == 0;
            let page_pt = self
                .pdf_viewer
                .page_sizes
                .get(&page_idx)
                .copied()
                .unwrap_or(default_pt);
            let eff_raster_scale = clamp_pdf_raster_scale(page_pt.0, page_pt.1, raster_scale);
            let eff_fallback_scale =
                clamp_pdf_raster_scale(page_pt.0, page_pt.1, FALLBACK_NEIGHBOR_SCALE);

            let mut chosen = Some((tier, eff_raster_scale));
            if !is_primary {
                let cached_high = self
                    .pdf_viewer
                    .pages
                    .get(&(page_idx, tier))
                    .map(|(_, b)| *b);
                let est = cached_high
                    .unwrap_or_else(|| estimate_dims_rgba_bytes(page_pt, eff_raster_scale));
                let stage_need = if cached_high.is_some() { 0 } else { est };
                if pinned_keys.len() >= MAX_PDF_VIEWER_CACHED_PAGES
                    || budget_used.saturating_add(est) > MAX_PDF_VIEWER_CACHE_BYTES
                    || pending_stage_bytes.saturating_add(stage_need)
                        > MAX_SINGLE_PDF_PAGE_RGBA_BYTES
                {
                    let cached_fb = self
                        .pdf_viewer
                        .pages
                        .get(&(page_idx, FALLBACK_NEIGHBOR_TIER))
                        .map(|(_, b)| *b);
                    let est_fb = cached_fb
                        .unwrap_or_else(|| estimate_dims_rgba_bytes(page_pt, eff_fallback_scale));
                    let stage_need_fb = if cached_fb.is_some() { 0 } else { est_fb };
                    if tier != FALLBACK_NEIGHBOR_TIER
                        && pinned_keys.len() < MAX_PDF_VIEWER_CACHED_PAGES
                        && budget_used.saturating_add(est_fb) <= MAX_PDF_VIEWER_CACHE_BYTES
                        && pending_stage_bytes.saturating_add(stage_need_fb)
                            <= MAX_SINGLE_PDF_PAGE_RGBA_BYTES
                    {
                        chosen = Some((FALLBACK_NEIGHBOR_TIER, eff_fallback_scale));
                    } else {
                        chosen = None;
                    }
                }
            }

            let Some((req_tier, req_scale)) = chosen else {
                continue;
            };
            if let Some((_, existing_bytes)) = self.pdf_viewer.pages.get(&(page_idx, req_tier)) {
                pinned_keys.insert((page_idx, req_tier));
                budget_used = budget_used.saturating_add(*existing_bytes);
                continue;
            }
            if self.pdf_viewer.failed_pages.contains(&(page_idx, req_tier)) {
                continue;
            }
            let est_reserve = estimate_dims_rgba_bytes(page_pt, req_scale);
            match self.request_shared_pdf_page(
                &renderer,
                &source_id,
                page_idx,
                req_scale,
                &mut delivered,
            ) {
                PdfAsyncPageResult::Ready(rendered) => {
                    self.pdf_viewer.failed_pages.remove(&(page_idx, req_tier));
                    let bytes = estimated_rgba_bytes(&rendered, req_scale);
                    self.pdf_viewer
                        .page_sizes
                        .insert(page_idx, (rendered.width_pt, rendered.height_pt));
                    if !is_primary && budget_used.saturating_add(bytes) > MAX_PDF_VIEWER_CACHE_BYTES
                    {
                        self.retire_pdf_image_if_unreferenced(rendered.image);
                        continue;
                    }
                    pinned_keys.insert((page_idx, req_tier));
                    self.pdf_viewer.total_page_bytes =
                        self.pdf_viewer.total_page_bytes.saturating_add(bytes);
                    if let Some((prev, prev_b)) = self
                        .pdf_viewer
                        .pages
                        .insert((page_idx, req_tier), (rendered, bytes))
                    {
                        self.pdf_viewer.total_page_bytes =
                            self.pdf_viewer.total_page_bytes.saturating_sub(prev_b);
                        self.retire_pdf_image_if_unreferenced(prev.image);
                    }
                    budget_used = budget_used.saturating_add(bytes);
                }
                PdfAsyncPageResult::Pending => {
                    active_staged_keys.insert((page_idx, req_scale.to_bits()));
                    pinned_keys.insert((page_idx, req_tier));
                    budget_used = budget_used.saturating_add(est_reserve);
                    pending_stage_bytes = pending_stage_bytes.saturating_add(est_reserve);
                }
                PdfAsyncPageResult::Failed => {
                    self.pdf_viewer.failed_pages.insert((page_idx, req_tier));
                }
            }
        }

        if self.pdf_viewer.pages.len() > MAX_PDF_VIEWER_CACHED_PAGES
            || self.pdf_viewer.total_page_bytes > MAX_PDF_VIEWER_CACHE_BYTES
        {
            let mut evictable: Vec<(usize, u16)> = self
                .pdf_viewer
                .pages
                .keys()
                .copied()
                .filter(|k| !pinned_keys.contains(k))
                .collect();
            evictable.sort_by_key(|(idx, k_tier)| {
                (
                    *k_tier == tier,
                    std::cmp::Reverse(idx.abs_diff(current_page)),
                    std::cmp::Reverse(k_tier.abs_diff(tier)),
                )
            });
            for key in evictable {
                if self.pdf_viewer.pages.len() <= MAX_PDF_VIEWER_CACHED_PAGES
                    && self.pdf_viewer.total_page_bytes <= MAX_PDF_VIEWER_CACHE_BYTES
                {
                    break;
                }
                if let Some((removed, bytes)) = self.pdf_viewer.pages.remove(&key) {
                    self.pdf_viewer.total_page_bytes =
                        self.pdf_viewer.total_page_bytes.saturating_sub(bytes);
                    self.retire_pdf_image_if_unreferenced(removed.image);
                }
            }
        }

        if thumbnails_open {
            let thumb_layout = compute_pdf_thumbnail_layout(
                geom.thumb_list_max_h,
                page_count,
                &self.pdf_viewer.page_sizes,
                default_pt,
            );
            let thumb_h = thumb_layout.total_height.min(geom.thumb_list_max_h);
            let thumb_range = visible_page_range(&thumb_layout, thumb_scroll_y, thumb_h, 2);
            for idx in thumb_range.clone() {
                if self.pdf_viewer.thumbs.contains_key(&idx) {
                    continue;
                }
                let thumb_pt = self
                    .pdf_viewer
                    .page_sizes
                    .get(&idx)
                    .copied()
                    .unwrap_or(default_pt);
                let eff_thumb_scale =
                    clamp_pdf_raster_scale(thumb_pt.0, thumb_pt.1, PDF_THUMB_RASTER_SCALE);
                match self.request_shared_pdf_page(
                    &renderer,
                    &source_id,
                    idx,
                    eff_thumb_scale,
                    &mut delivered,
                ) {
                    PdfAsyncPageResult::Ready(rendered) => {
                        self.pdf_viewer
                            .page_sizes
                            .entry(idx)
                            .or_insert((rendered.width_pt, rendered.height_pt));
                        if let Some(prev) = self.pdf_viewer.thumbs.insert(idx, rendered) {
                            self.retire_pdf_image_if_unreferenced(prev.image);
                        }
                    }
                    PdfAsyncPageResult::Pending => {
                        active_staged_keys.insert((idx, eff_thumb_scale.to_bits()));
                    }
                    PdfAsyncPageResult::Failed => {}
                }
            }
            if self.pdf_viewer.thumbs.len() > MAX_PDF_VIEWER_THUMBS {
                let mut evictable: Vec<usize> = self
                    .pdf_viewer
                    .thumbs
                    .keys()
                    .copied()
                    .filter(|idx| !thumb_range.contains(idx))
                    .collect();
                evictable.sort_by_key(|idx| std::cmp::Reverse(idx.abs_diff(current_page)));
                for idx in evictable {
                    if self.pdf_viewer.thumbs.len() <= MAX_PDF_VIEWER_THUMBS {
                        break;
                    }
                    if let Some(removed) = self.pdf_viewer.thumbs.remove(&idx) {
                        self.retire_pdf_image_if_unreferenced(removed.image);
                    }
                }
            }
        }

        active_staged_keys.extend(
            self.pdf_viewer
                .pending_embed_job_keys(&source_id)
                .into_iter()
                .flatten(),
        );
        #[cfg(not(target_arch = "wasm32"))]
        let retired = {
            crate::block_flow::prune_native_pdf_jobs_to_exact_keys(
                self.pdf_viewer.scope_id,
                &source_id,
                &active_staged_keys,
            );
            crate::block_flow::retain_staged_native_pdf_previews_for_source(
                self.pdf_viewer.scope_id,
                &source_id,
                &active_staged_keys,
            )
        };
        #[cfg(target_family = "wasm")]
        let retired = crate::wasm_preview::prune_wasm_pdf_jobs_for_source(
            self.pdf_viewer.scope_id,
            &source_id,
            &active_staged_keys,
        );
        for stale in retired {
            self.retire_pdf_image_if_unreferenced(stale);
        }
    }
}
