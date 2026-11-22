//! PDF document parsing, shared `Arc<Vec<u8>>` session handles, up-front page dimension
//! extraction, and synchronous + non-blocking UI-thread page rasterization ports.

use std::{
    any::Any,
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    hash::Hash,
    sync::{Arc, OnceLock, RwLock},
};

#[cfg(not(target_arch = "wasm32"))]
use blocksuite_preview::pdf::{HayroPdfRenderer, PdfPageRenderer, PdfRenderRequest};
use ui::RenderImage;

use super::preview::bump_preview_revision;
#[cfg(not(target_arch = "wasm32"))]
use super::preview::rgba_buffer_to_render_image;

/// Rasterized PDF page preview ready to paint inside an `affine:attachment` block or viewer.
#[derive(Clone)]
pub struct PdfPreviewPage {
    pub page_index: usize,
    pub page_count: usize,
    pub image: Arc<RenderImage>,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// Three-state outcome of querying a PDF's page count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfPageCount {
    Ready(usize),
    Pending,
    Invalid,
}

/// Three-state outcome of parsing an [`EmbeddedPdfDocument`].
pub enum PdfParseResult {
    Ready(EmbeddedPdfDocument),
    Pending,
    Invalid,
}

/// Outcome of opening a PDF for one view.
pub enum PdfOpenResult {
    Ready(PdfOpened),
    Pending,
    Invalid,
}

/// An opened PDF as one view sees it.
pub struct PdfOpened {
    /// Number of pages.
    pub page_count: usize,
    /// One entry per page, or empty when the provider does not report page sizes.
    pub page_sizes: Arc<[(f32, f32)]>,
    /// Keeps the provider's parsed document alive for as long as the caller keeps it.
    pub lease: Option<Arc<dyn Any + Send + Sync>>,
}

/// Non-blocking outcome of requesting a rasterized PDF page from the UI thread.
#[derive(Clone)]
pub enum PdfAsyncPageResult {
    Ready(PdfPreviewPage),
    Pending,
    Failed,
}

/// Fast deterministic 64-bit FNV-1a content fingerprint over `bytes.len()` and up to four
/// 16 KiB slices (`<= 64 KiB` hashed in full), preventing cache-key collisions when tests or
/// sessions replace PDF bytes under the same `source_id`.
pub fn fast_pdf_content_hash(bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x00000100000001b3;
    let mut h = FNV_OFFSET;
    for b in (bytes.len() as u64).to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    let feed = |h: &mut u64, slice: &[u8]| {
        for &b in slice {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(FNV_PRIME);
        }
    };
    const CHUNK: usize = 16 * 1024;
    if bytes.len() <= CHUNK * 4 {
        feed(&mut h, bytes);
    } else {
        let len = bytes.len();
        feed(&mut h, &bytes[..CHUNK]);
        let p1 = len / 3;
        feed(&mut h, &bytes[p1..p1 + CHUNK]);
        let p2 = (len * 2) / 3;
        feed(&mut h, &bytes[p2..p2 + CHUNK]);
        feed(&mut h, &bytes[len - CHUNK..]);
    }
    h
}

/// Narrow port allowing platform hosts (Web PDF worker, native background worker pool)
/// or tests to supply rasterized PDF pages.
pub trait PdfPageProvider: Send + Sync {
    fn page_count(&self, cache_key: &str, bytes: &[u8]) -> PdfPageCount;

    fn render_pdf_page(
        &self,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> Option<PdfPreviewPage>;

    /// Intrinsic `(width_pt, height_pt)` dimensions for every page (`0..page_count`) extracted
    /// from the parsed PDF header without rasterizing pixels.
    fn page_dimensions(&self, _cache_key: &str, _bytes: &[u8]) -> Option<Vec<(f32, f32)>> {
        None
    }

    /// Non-blocking UI-thread page request: returns `Ready` immediately when available
    /// (custom synchronous test mocks or completed background jobs, taking ownership so the
    /// provider retains zero duplicate pixel caches) or `Pending` while an off-thread worker
    /// rasterizes and wakes the view via `notify_preview_wakeup()`.
    fn request_pdf_page_async(
        &self,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> PdfAsyncPageResult {
        match self.render_pdf_page(cache_key, bytes, page_index, scale) {
            Some(page) => PdfAsyncPageResult::Ready(page),
            None => PdfAsyncPageResult::Failed,
        }
    }

    /// View-scoped non-blocking UI-thread page request so independent editor views isolate staging
    /// mailboxes and queue pruning by `scope_id` while keeping `cache_key` equal to `source_id`.
    fn request_pdf_page_scoped(
        &self,
        _scope_id: u64,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> PdfAsyncPageResult {
        self.request_pdf_page_async(cache_key, bytes, page_index, scale)
    }

    /// Opens `bytes` for the view `scope_id`. The UI opens documents only through this method.
    /// The default answers from [`Self::page_count`] and [`Self::page_dimensions`].
    fn open_document(
        &self,
        _scope_id: u64,
        cache_key: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> PdfOpenResult {
        match self.page_count(cache_key, bytes) {
            PdfPageCount::Ready(0) | PdfPageCount::Invalid => PdfOpenResult::Invalid,
            PdfPageCount::Pending => PdfOpenResult::Pending,
            PdfPageCount::Ready(page_count) => PdfOpenResult::Ready(PdfOpened {
                page_count,
                page_sizes: self
                    .page_dimensions(cache_key, bytes)
                    .map_or_else(|| Arc::from([]), Arc::from),
                lease: None,
            }),
        }
    }

    /// Requests one page of an opened document. The UI requests pages only through this method.
    /// The default forwards to [`Self::request_pdf_page_scoped`].
    fn request_page(
        &self,
        doc: &EmbeddedPdfDocument,
        page_index: usize,
        scale: f32,
    ) -> PdfAsyncPageResult {
        self.request_pdf_page_scoped(doc.scope_id, &doc.cache_key, &doc.bytes, page_index, scale)
    }
}

pub(super) fn pdf_provider_slot() -> &'static RwLock<Option<Arc<dyn PdfPageProvider>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<dyn PdfPageProvider>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Register a host/worker [`PdfPageProvider`] for embedded PDF attachment previews.
pub fn register_pdf_page_provider(provider: Option<Arc<dyn PdfPageProvider>>) {
    if let Ok(mut guard) = pdf_provider_slot().write() {
        *guard = provider;
    }
    bump_preview_revision();
}

/// Whether PDF page rasterization is available in this runtime.
pub fn can_render_pdf_pages() -> bool {
    pdf_provider_slot().read().ok().is_some_and(|g| g.is_some())
}

/// Opened PDF handle sharing the `Arc<Vec<u8>>` payload of `DocState.blobs` without a copy.
pub struct EmbeddedPdfDocument {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) renderer: Option<Arc<HayroPdfRenderer>>,
    pub(super) scope_id: u64,
    pub(super) cache_key: String,
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) page_count: usize,
    pub(super) page_sizes: Arc<[(f32, f32)]>,
    /// Keeps the provider's parsed document alive while this handle lives.
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "Web providers hand out no lease")
    )]
    pub(super) lease: Option<Arc<dyn Any + Send + Sync>>,
}

impl EmbeddedPdfDocument {
    /// Total number of pages in this PDF without rasterizing any page.
    pub fn page_count(&self) -> usize {
        self.page_count
    }

    /// Up-front intrinsic `(width_pt, height_pt)` dimensions of all pages when known.
    pub fn page_sizes(&self) -> &[(f32, f32)] {
        &self.page_sizes
    }
}

/// Render a single PDF page synchronously (for direct unit tests and offline CLI probes).
pub fn render_pdf_page(
    doc: &EmbeddedPdfDocument,
    page_index: usize,
    scale: f32,
) -> Option<PdfPreviewPage> {
    if let Ok(guard) = pdf_provider_slot().read()
        && let Some(provider) = guard.as_ref()
    {
        let total = doc.page_count();
        if total == 0 {
            return None;
        }
        let idx = page_index.min(total - 1);
        return provider.render_pdf_page(&doc.cache_key, &doc.bytes, idx, scale);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let renderer = doc.renderer.as_ref()?;
        let page_count = renderer.page_count();
        if page_count == 0 {
            return None;
        }
        let idx = page_index.min(page_count - 1);
        let buf = renderer
            .render_page(PdfRenderRequest::for_page(idx, scale))
            .ok()?;
        let image = rgba_buffer_to_render_image(&buf)?;
        Some(PdfPreviewPage {
            page_index: idx,
            page_count,
            image,
            width_pt: buf.logical_width,
            height_pt: buf.logical_height,
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (doc, page_index, scale);
        None
    }
}

/// Request a single PDF page without blocking the UI thread when backed by an async provider.
pub fn request_pdf_page_for_ui(
    doc: &EmbeddedPdfDocument,
    page_index: usize,
    scale: f32,
) -> PdfAsyncPageResult {
    if let Ok(guard) = pdf_provider_slot().read()
        && let Some(provider) = guard.as_ref()
    {
        let total = doc.page_count();
        if total == 0 {
            return PdfAsyncPageResult::Failed;
        }
        return provider.request_page(doc, page_index.min(total - 1), scale);
    }
    match render_pdf_page(doc, page_index, scale) {
        Some(page) => PdfAsyncPageResult::Ready(page),
        None => PdfAsyncPageResult::Failed,
    }
}

/// Parse an [`EmbeddedPdfDocument`] from an `Arc<Vec<u8>>` without copying the byte buffer.
pub fn parse_pdf_document_arc(cache_key: &str, bytes: Arc<Vec<u8>>) -> PdfParseResult {
    parse_pdf_document_scoped(0, cache_key, bytes)
}

/// Parse a view-scoped [`EmbeddedPdfDocument`] from an `Arc<Vec<u8>>` while keeping `cache_key`
/// equal to the raw `source_id`.
pub fn parse_pdf_document_scoped(
    scope_id: u64,
    cache_key: &str,
    bytes: Arc<Vec<u8>>,
) -> PdfParseResult {
    if !bytes.starts_with(b"%PDF-") {
        return PdfParseResult::Invalid;
    }
    let doc = |page_count, page_sizes, lease| EmbeddedPdfDocument {
        #[cfg(not(target_arch = "wasm32"))]
        renderer: None,
        scope_id,
        cache_key: cache_key.to_string(),
        bytes: Arc::clone(&bytes),
        page_count,
        page_sizes,
        lease,
    };
    if let Ok(guard) = pdf_provider_slot().read()
        && let Some(provider) = guard.as_ref()
    {
        return match provider.open_document(scope_id, cache_key, &bytes) {
            PdfOpenResult::Ready(opened) => {
                PdfParseResult::Ready(doc(opened.page_count, opened.page_sizes, opened.lease))
            }
            PdfOpenResult::Pending => PdfParseResult::Pending,
            PdfOpenResult::Invalid => PdfParseResult::Invalid,
        };
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        match HayroPdfRenderer::from_shared(Arc::clone(&bytes)) {
            Ok(renderer) if renderer.page_count() > 0 => {
                let page_sizes = hayro_page_sizes(&renderer);
                PdfParseResult::Ready(EmbeddedPdfDocument {
                    renderer: Some(Arc::new(renderer)),
                    ..doc(page_sizes.len(), page_sizes, None)
                })
            }
            _ => PdfParseResult::Invalid,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = doc;
        PdfParseResult::Pending
    }
}

/// Intrinsic point size of every page of `renderer`, clamped to at least 1 pt per axis.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn hayro_page_sizes(renderer: &HayroPdfRenderer) -> Arc<[(f32, f32)]> {
    (0..renderer.page_count())
        .map(|idx| {
            renderer
                .page_size(idx)
                .map(|s| (s.width_pt.max(1.0), s.height_pt.max(1.0)))
                .unwrap_or((595.0, 842.0))
        })
        .collect()
}

/// Parse an [`EmbeddedPdfDocument`] with explicit `Pending` vs `Invalid` outcome.
pub fn parse_pdf_document(cache_key: &str, bytes: &[u8]) -> PdfParseResult {
    if !bytes.starts_with(b"%PDF-") {
        return PdfParseResult::Invalid;
    }
    parse_pdf_document_arc(cache_key, Arc::new(bytes.to_vec()))
}

/// Construct an [`EmbeddedPdfDocument`] from raw PDF bytes when immediately ready.
pub fn parse_pdf_renderer(bytes: &[u8]) -> Option<EmbeddedPdfDocument> {
    match parse_pdf_document("", bytes) {
        PdfParseResult::Ready(doc) => Some(doc),
        PdfParseResult::Pending | PdfParseResult::Invalid => None,
    }
}

/// Hard RGBA byte ceiling (`32 MiB`) for both a single rasterized PDF page and the pre-consumption
/// staging mailbox shared by native background workers and Web Workers.
pub const MAX_SINGLE_PDF_PAGE_RGBA_BYTES: usize = 32 * 1024 * 1024;

/// Deterministically clamps `requested_scale` (`<= 4.0`) against `(width_pt, height_pt)` so
/// the rasterized page never exceeds `4096 × 4096` or [`MAX_SINGLE_PDF_PAGE_RGBA_BYTES`] (`32 MiB`),
/// scaling smoothly below `0.25` on giant `/MediaBox` pages (`> 16384 pt`) without panicking.
pub fn clamp_pdf_raster_scale(width_pt: f32, height_pt: f32, requested_scale: f32) -> f32 {
    let w_pt = if width_pt.is_finite() {
        width_pt.max(1.0)
    } else {
        595.0
    };
    let h_pt = if height_pt.is_finite() {
        height_pt.max(1.0)
    } else {
        842.0
    };
    let min_scale = (1.0 / w_pt.max(h_pt)).max(f32::EPSILON);
    let max_axis_scale = (4096.0 / w_pt).min(4096.0 / h_pt).max(min_scale);
    let req = if requested_scale.is_finite() {
        requested_scale
    } else {
        1.0
    };
    let mut s = req.clamp(min_scale, 4.0).min(max_axis_scale).max(min_scale);
    let est_bytes = |scale: f32| -> usize {
        let w = (w_pt * scale).ceil().max(1.0) as usize;
        let h = (h_pt * scale).ceil().max(1.0) as usize;
        w.saturating_mul(h).saturating_mul(4)
    };
    if est_bytes(s) > MAX_SINGLE_PDF_PAGE_RGBA_BYTES {
        let max_pixels = (MAX_SINGLE_PDF_PAGE_RGBA_BYTES / 4) as f32;
        let fit = (max_pixels / (w_pt * h_pt)).sqrt();
        let hi = s.max(min_scale);
        s = ((fit * 256.0).floor() / 256.0).clamp(min_scale, hi);
        while s > min_scale && est_bytes(s) > MAX_SINGLE_PDF_PAGE_RGBA_BYTES {
            s = (s * 0.98).max(min_scale);
        }
    }
    s
}

/// Downsamples an oversized RGBA bitmap by `2×2` box filtering until its byte footprint is at or
/// below `max_bytes`, preserving crisp content within the staging cap when a Web Worker rasterized
/// a giant page before main-thread page dimensions were known.
pub fn downsample_rgba_2x_until_cap(
    mut width: u32,
    mut height: u32,
    rgba: &[u8],
    max_bytes: usize,
) -> (u32, u32, Cow<'_, [u8]>) {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if expected == 0 || rgba.len() < expected || expected <= max_bytes {
        return (width, height, Cow::Borrowed(rgba));
    }
    let mut current: Vec<u8> = rgba[..expected].to_vec();
    while current.len() > max_bytes && (width > 1 || height > 1) {
        let next_w = (width / 2).max(1);
        let next_h = (height / 2).max(1);
        let mut next = vec![0u8; (next_w as usize) * (next_h as usize) * 4];
        let src_stride = (width as usize) * 4;
        for ny in 0..(next_h as usize) {
            let sy0 = (ny * 2).min((height as usize) - 1);
            let sy1 = (sy0 + 1).min((height as usize) - 1);
            for nx in 0..(next_w as usize) {
                let sx0 = (nx * 2).min((width as usize) - 1);
                let sx1 = (sx0 + 1).min((width as usize) - 1);
                let i00 = sy0 * src_stride + sx0 * 4;
                let i10 = sy0 * src_stride + sx1 * 4;
                let i01 = sy1 * src_stride + sx0 * 4;
                let i11 = sy1 * src_stride + sx1 * 4;
                let dst = (ny * (next_w as usize) + nx) * 4;
                for c in 0..4 {
                    let sum = u16::from(current[i00 + c])
                        + u16::from(current[i10 + c])
                        + u16::from(current[i01 + c])
                        + u16::from(current[i11 + c]);
                    next[dst + c] = ((sum + 2) / 4) as u8;
                }
            }
        }
        width = next_w;
        height = next_h;
        current = next;
    }
    (width, height, Cow::Owned(current))
}

/// Take-on-read staging mailbox strictly enforcing `total_bytes <= max_bytes` both before and
/// after UI consumption across native background threads and Web Workers.
pub struct PdfStagingMailbox<K: Eq + Hash + Clone> {
    ready: HashMap<K, (PdfPreviewPage, usize)>,
    order: VecDeque<K>,
    failed: HashSet<K>,
    total_bytes: usize,
    max_bytes: usize,
}

impl<K: Eq + Hash + Clone> Default for PdfStagingMailbox<K> {
    fn default() -> Self {
        Self::with_cap(MAX_SINGLE_PDF_PAGE_RGBA_BYTES)
    }
}

impl<K: Eq + Hash + Clone> PdfStagingMailbox<K> {
    pub fn with_cap(max_bytes: usize) -> Self {
        Self {
            ready: HashMap::new(),
            order: VecDeque::new(),
            failed: HashSet::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn bytes_matching<F: FnMut(&K) -> bool>(&self, mut pred: F) -> usize {
        self.ready
            .iter()
            .filter(|(k, _)| pred(k))
            .map(|(_, (_, b))| *b)
            .sum()
    }

    pub fn take(&mut self, key: &K) -> Option<Result<PdfPreviewPage, ()>> {
        if let Some((page, bytes)) = self.ready.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(bytes);
            self.order.retain(|k| k != key);
            return Some(Ok(page));
        }
        if self.failed.remove(key) {
            return Some(Err(()));
        }
        None
    }

    pub fn stage_ready(&mut self, key: K, page: PdfPreviewPage, bytes: usize) -> bool {
        self.failed.remove(&key);
        if let Some((_, old_bytes)) = self.ready.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
            self.order.retain(|k| k != &key);
        }
        if bytes > self.max_bytes {
            self.stage_failed(key);
            return false;
        }
        while !self.order.is_empty() && self.total_bytes.saturating_add(bytes) > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, b)) = self.ready.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(b);
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.order.push_back(key.clone());
        self.ready.insert(key, (page, bytes));
        true
    }

    pub fn stage_failed(&mut self, key: K) {
        if self.failed.len() >= 128 {
            self.failed.clear();
        }
        self.failed.insert(key);
    }

    pub fn drain_matching<F: FnMut(&K) -> bool>(&mut self, mut pred: F) -> Vec<Arc<RenderImage>> {
        let keys_to_remove: Vec<K> = self.ready.keys().filter(|k| pred(k)).cloned().collect();
        let mut out = Vec::with_capacity(keys_to_remove.len());
        for k in keys_to_remove {
            if let Some((page, bytes)) = self.ready.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(bytes);
                out.push(page.image);
            }
        }
        if !out.is_empty() {
            self.order.retain(|k| self.ready.contains_key(k));
        }
        self.failed.retain(|k| !pred(k));
        out
    }
}
