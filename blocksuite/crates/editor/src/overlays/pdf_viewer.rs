//! Independent `CenterPeek` multi-page PDF viewer state, events, and virtualized scroll layout,
//! matching AFFiNE `0.27.5` `attachment-viewer/pdf/pdf-viewer.tsx` and `viewer.tsx`.

use std::{collections::HashMap, ops::Range};

/// Width of each page thumbnail in the collapsible right-bottom thumbnail strip (`styles.css.ts`).
pub const PDF_THUMBNAIL_WIDTH: f32 = 94.0;
/// Outer width of the floating thumbnail strip container (`styles.css.ts`).
pub const PDF_THUMBNAIL_PANEL_WIDTH: f32 = 120.0;
/// Vertical gap between consecutive pages in the main continuous scroll viewport.
pub const PDF_VIEWER_PAGE_GAP: f32 = 16.0;
/// Top/bottom padding inside the main continuous scroll viewport.
pub const PDF_VIEWER_LIST_PADDING: f32 = 24.0;
/// Vertical gap between consecutive thumbnails in the thumbnail strip.
pub const PDF_THUMBNAIL_GAP: f32 = 12.0;

/// Document parse/load status inside the `CenterPeek` PDF viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfViewerStatus {
    Ready,
    Loading,
    Invalid,
}

/// View-layer state for the independent multi-page `CenterPeek` PDF viewer (zero CRDT writes).
#[derive(Clone, Debug, PartialEq)]
pub struct PdfViewerState {
    pub block_id: String,
    pub source_id: String,
    pub title: String,
    pub size_bytes: i64,
    pub page_count: usize,
    pub current_page: usize,
    pub scroll_x: f32,
    pub scroll_y: f32,
    /// Zoom factor (`1.0` = Fit to viewport, clamped to `[0.5, 3.0]`).
    pub zoom: f32,
    pub thumbnails_open: bool,
    pub thumb_scroll_y: f32,
    pub status: PdfViewerStatus,
}

impl PdfViewerState {
    pub fn new(
        block_id: String,
        source_id: String,
        title: String,
        size_bytes: i64,
        page_count: usize,
        initial_page: usize,
        status: PdfViewerStatus,
    ) -> Self {
        let clamped_page = if page_count == 0 {
            0
        } else {
            initial_page.min(page_count - 1)
        };
        Self {
            block_id,
            source_id,
            title,
            size_bytes,
            page_count,
            current_page: clamped_page,
            scroll_x: 0.0,
            scroll_y: 0.0,
            zoom: 1.0,
            thumbnails_open: false,
            thumb_scroll_y: 0.0,
            status,
        }
    }
}

/// Overlay events routed to the independent `CenterPeek` PDF viewer.
#[derive(Clone, Debug, PartialEq)]
pub enum PdfViewerEvent {
    /// Open the multi-page `CenterPeek` viewer for `block_id`.
    Open { block_id: String },
    /// Close the active `CenterPeek` viewer.
    Close,
    /// Scroll the main continuous page list by `(delta_x, delta_y)` logical pixels.
    Scroll { delta_x: f32, delta_y: f32 },
    /// Scroll the collapsible thumbnail strip by `delta_y` logical pixels.
    ThumbScroll { delta_y: f32 },
    /// Jump directly to `page_index` (0-based) and center it in the viewport.
    JumpToPage(usize),
    /// Toggle the collapsible bottom-right thumbnail navigation strip.
    ToggleThumbnails,
    /// Step zoom factor additively by `delta` (clamped to `[0.5, 3.0]`).
    ZoomDelta(f32),
    /// Scale zoom factor multiplicatively by `factor` (anchored at body center).
    ZoomFactor(f32),
    /// Set continuous zoom factor to `zoom` anchored at window coordinates `(anchor_x, anchor_y)`.
    ZoomToAnchored {
        zoom: f32,
        anchor_x: f32,
        anchor_y: f32,
        debounce_raster: bool,
    },
    /// Multiply continuous zoom factor by `factor` anchored at window coordinates `(anchor_x, anchor_y)`.
    ZoomFactorAnchored {
        factor: f32,
        anchor_x: f32,
        anchor_y: f32,
        debounce_raster: bool,
    },
    /// Reset zoom factor to `1.0` (`100%` Fit).
    ResetZoom,
}

/// Laid-out position and size of one page inside the virtualized PDF viewer scroll area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfPageSlot {
    pub page_index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Full virtualized layout of all pages in the `CenterPeek` PDF viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfViewerLayout {
    pub slots: Vec<PdfPageSlot>,
    pub total_height: f32,
    pub max_scroll: f32,
    pub max_scroll_x: f32,
}

/// Contain-fit `(page_w_pt, page_h_pt)` inside `(avail_w, avail_h)` scaled by `zoom`,
/// strictly preserving exact aspect ratio without single-axis clamping.
pub fn fit_pdf_page_contain(
    avail_w: f32,
    avail_h: f32,
    page_w_pt: f32,
    page_h_pt: f32,
    zoom: f32,
) -> (f32, f32) {
    let w_pt = page_w_pt.max(1.0);
    let h_pt = page_h_pt.max(1.0);
    let fit_scale = (avail_w.max(1.0) / w_pt).min(avail_h.max(1.0) / h_pt);
    let scale = fit_scale * zoom.clamp(0.5, 3.0);
    (
        (w_pt * scale).round().max(1.0),
        (h_pt * scale).round().max(1.0),
    )
}

/// Compute the virtualized vertical layout of `page_count` pages inside `(viewport_w, viewport_h)`.
pub fn compute_pdf_viewer_layout(
    viewport_w: f32,
    viewport_h: f32,
    page_count: usize,
    page_sizes: &HashMap<usize, (f32, f32)>,
    default_size_pt: (f32, f32),
    zoom: f32,
) -> PdfViewerLayout {
    let avail_w = (viewport_w - 40.0).max(80.0);
    let avail_h = (viewport_h - 40.0).max(120.0);
    let mut slots = Vec::with_capacity(page_count);
    let mut y = PDF_VIEWER_LIST_PADDING;
    let mut max_page_w = 0.0_f32;
    for page_index in 0..page_count {
        let (w_pt, h_pt) = page_sizes
            .get(&page_index)
            .copied()
            .unwrap_or(default_size_pt);
        let (w, h) = fit_pdf_page_contain(avail_w, avail_h, w_pt, h_pt, zoom);
        max_page_w = max_page_w.max(w);
        let x = ((viewport_w - w) / 2.0).round().max(12.0);
        slots.push(PdfPageSlot {
            page_index,
            x,
            y,
            w,
            h,
        });
        y += h;
        if page_index + 1 < page_count {
            y += PDF_VIEWER_PAGE_GAP;
        }
    }
    let total_height = (y + PDF_VIEWER_LIST_PADDING).max(viewport_h);
    let max_scroll = (total_height - viewport_h).max(0.0);
    let max_scroll_x = if max_page_w + 24.0 > viewport_w {
        (max_page_w + 24.0 - viewport_w).round()
    } else {
        0.0
    };
    PdfViewerLayout {
        slots,
        total_height,
        max_scroll,
        max_scroll_x,
    }
}

/// Compute the virtualized vertical layout of page thumbnails inside the right-bottom strip.
pub fn compute_pdf_thumbnail_layout(
    strip_viewport_h: f32,
    page_count: usize,
    page_sizes: &HashMap<usize, (f32, f32)>,
    default_size_pt: (f32, f32),
) -> PdfViewerLayout {
    let mut slots = Vec::with_capacity(page_count);
    let mut y = 8.0_f32;
    let x = ((PDF_THUMBNAIL_PANEL_WIDTH - 2.0 - PDF_THUMBNAIL_WIDTH) / 2.0)
        .round()
        .max(4.0);
    for page_index in 0..page_count {
        let (w_pt, h_pt) = page_sizes
            .get(&page_index)
            .copied()
            .unwrap_or(default_size_pt);
        let w_pt = w_pt.max(1.0);
        let h_pt = h_pt.max(1.0);
        let scale = (PDF_THUMBNAIL_WIDTH / w_pt).min((PDF_THUMBNAIL_WIDTH * 1.5) / h_pt);
        let w = (w_pt * scale).round().max(1.0);
        let h = (h_pt * scale).round().max(1.0);
        let centered_x = (x + (PDF_THUMBNAIL_WIDTH - w) / 2.0).round();
        slots.push(PdfPageSlot {
            page_index,
            x: centered_x,
            y,
            w,
            h,
        });
        y += h;
        if page_index + 1 < page_count {
            y += PDF_THUMBNAIL_GAP;
        }
    }
    let total_height = y + 8.0;
    let max_scroll = (total_height - strip_viewport_h.max(1.0)).max(0.0);
    PdfViewerLayout {
        slots,
        total_height,
        max_scroll,
        max_scroll_x: 0.0,
    }
}

/// Return the half-open page range intersecting `[scroll_y, scroll_y + viewport_h]`,
/// expanded by `buffer_pages` before and after for flicker-free virtualized rendering.
pub fn visible_page_range(
    layout: &PdfViewerLayout,
    scroll_y: f32,
    viewport_h: f32,
    buffer_pages: usize,
) -> Range<usize> {
    if layout.slots.is_empty() {
        return 0..0;
    }
    let top = scroll_y;
    let bottom = scroll_y + viewport_h.max(1.0);
    let mut first = None;
    let mut last = 0usize;
    for (idx, slot) in layout.slots.iter().enumerate() {
        if slot.y + slot.h >= top && slot.y <= bottom {
            if first.is_none() {
                first = Some(idx);
            }
            last = idx;
        }
    }
    let start = first.unwrap_or(0).saturating_sub(buffer_pages);
    let end = (last + 1 + buffer_pages).min(layout.slots.len());
    start..end
}

/// Determine the 0-based active page index whose center is closest to the viewport center.
pub fn current_page_for_scroll(layout: &PdfViewerLayout, scroll_y: f32, viewport_h: f32) -> usize {
    if layout.slots.is_empty() {
        return 0;
    }
    let view_mid = scroll_y + viewport_h * 0.5;
    let mut best_idx = 0usize;
    let mut best_dist = f32::MAX;
    for (idx, slot) in layout.slots.iter().enumerate() {
        let slot_mid = slot.y + slot.h * 0.5;
        let dist = (slot_mid - view_mid).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    best_idx
}

/// Compute `scroll_y` that centers `page_index` inside `viewport_h`, clamped to `[0, max_scroll]`.
pub fn scroll_y_for_page(layout: &PdfViewerLayout, page_index: usize, viewport_h: f32) -> f32 {
    let Some(slot) = layout.slots.get(page_index) else {
        return 0.0;
    };
    let target = slot.y + slot.h * 0.5 - viewport_h * 0.5;
    target.clamp(0.0, layout.max_scroll).round()
}
