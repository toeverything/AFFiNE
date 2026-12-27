//! WebAssembly (`wasm32`) worker-backed preview providers (`WasmMathPreviewProvider` +
//! `WasmPdfPageProvider`) bridging Dedicated Web Workers (`math-worker.js`, `pdf-worker.js`)
//! to `blocksuite-editor`'s preview cache and automatic GPUI window repaint, and the browser
//! audio client to `AudioPlaybackHost` (`audio.rs`).

mod audio;
mod media_picker;

pub(crate) use audio::install_audio_playback_host;
#[cfg(feature = "standalone-web")]
#[allow(unused_imports)]
pub use media_picker::deliver_picked_pdf;
pub(crate) use media_picker::*;
#[allow(unused_imports)]
pub use media_picker::{
    deliver_picked_attachment_for, deliver_picked_image_for, finish_picked_media,
    report_oversized_picked_media,
};

use std::{
    collections::{HashMap, HashSet, VecDeque},
    hash::Hash,
    sync::{Arc, Mutex, OnceLock, RwLock},
};

use ui::Hsla;
use wasm_bindgen::prelude::*;

use crate::{
    block_flow::{
        CodePreviewKind, CodePreviewProvider, CodePreviewResult, CodePreviewSlot,
        MAX_SINGLE_PDF_PAGE_RGBA_BYTES, MathPreviewProvider, MathRenderResult, MathRenderSlot,
        PdfAsyncPageResult, PdfPageCount, PdfPageProvider, PdfPreviewPage,
        bump_latex_formula_revision, bump_preview_revision, fast_pdf_content_hash, hsla_to_css_hex,
        register_code_preview_provider, register_math_preview_provider, register_pdf_page_provider,
        rgba_pixels_to_render_image,
    },
    doc_panel::{WAKEUP_DIAGRAM_OR_MATH, WAKEUP_PDF, notify_preview_wakeup_kind},
    theme::PlaygroundTheme,
    wasm_state::pdf::{CountStep, PageStep, WasmPdfState, WorkerPlan},
};

const MAX_MATH_CACHE_ENTRIES: usize = 1024;
const MAX_PDF_STAGED_BYTES: usize = MAX_SINGLE_PDF_PAGE_RGBA_BYTES;
const MAX_CODE_PREVIEW_CACHE_ENTRIES: usize = 128;

type MathKey = (String, bool, u32, String, u32);
type CodePreviewKey = (CodePreviewKind, String, PlaygroundTheme, u32);
type FifoCache<K, V> = (HashMap<K, V>, VecDeque<K>);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = requestMath, catch)]
    fn js_request_math(
        latex: &str,
        display: bool,
        font_size_pt: f32,
        color_css: &str,
        dpr: f32,
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = isPdfOpen)]
    fn js_is_pdf_open(doc_id: u32) -> bool;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = openPdf, catch)]
    fn js_open_pdf(doc_id: u32, bytes: &[u8]) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = requestPdfPage, catch)]
    fn js_request_pdf_page(doc_id: u32, page_index: usize, scale: f32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = closePdf)]
    fn js_close_pdf(doc_id: u32);

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = restartPdfWorker)]
    fn js_restart_pdf_worker();

    #[wasm_bindgen(js_namespace = ["window", "__playgroundPreview"], js_name = requestCodePreview, catch)]
    fn js_request_code_preview(
        kind: &str,
        source: &str,
        dark: bool,
        dpr: f32,
    ) -> Result<(), JsValue>;
}

fn resolve_pdf_key(cache_key: &str, bytes: &[u8]) -> String {
    let hash = fast_pdf_content_hash(bytes);
    if !cache_key.is_empty() {
        return format!("{cache_key}:{}:{hash:016x}", bytes.len());
    }
    format!("{}:{hash:016x}", bytes.len())
}

fn fifo_insert<K: Clone + Eq + Hash, V>(
    map: &mut HashMap<K, V>,
    order: &mut VecDeque<K>,
    cap: usize,
    key: K,
    val: V,
) {
    if !map.contains_key(&key) {
        while map.len() >= cap {
            let Some(oldest) = order.pop_front() else {
                break;
            };
            map.remove(&oldest);
        }
        order.push_back(key.clone());
    }
    map.insert(key, val);
}

fn math_cache() -> &'static RwLock<FifoCache<MathKey, MathRenderResult>> {
    static CACHE: OnceLock<RwLock<FifoCache<MathKey, MathRenderResult>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new((HashMap::new(), VecDeque::new())))
}

fn math_in_flight() -> &'static RwLock<HashSet<MathKey>> {
    static SET: OnceLock<RwLock<HashSet<MathKey>>> = OnceLock::new();
    SET.get_or_init(|| RwLock::new(HashSet::new()))
}

fn pdf_state() -> &'static Mutex<WasmPdfState> {
    static STATE: OnceLock<Mutex<WasmPdfState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WasmPdfState::new(MAX_PDF_STAGED_BYTES)))
}

fn code_preview_cache() -> &'static RwLock<FifoCache<CodePreviewKey, CodePreviewResult>> {
    static CACHE: OnceLock<RwLock<FifoCache<CodePreviewKey, CodePreviewResult>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new((HashMap::new(), VecDeque::new())))
}

fn code_preview_in_flight() -> &'static RwLock<HashSet<CodePreviewKey>> {
    static SET: OnceLock<RwLock<HashSet<CodePreviewKey>>> = OnceLock::new();
    SET.get_or_init(|| RwLock::new(HashSet::new()))
}

struct WasmCodePreviewProvider;

impl CodePreviewProvider for WasmCodePreviewProvider {
    fn supports(&self, kind: CodePreviewKind) -> bool {
        matches!(kind, CodePreviewKind::Mermaid | CodePreviewKind::Typst)
    }

    fn render_code_preview(
        &self,
        kind: CodePreviewKind,
        source: &str,
        theme: PlaygroundTheme,
        dpr: f32,
    ) -> CodePreviewResult {
        if kind == CodePreviewKind::Html {
            return CodePreviewResult::Pending;
        }
        let key: CodePreviewKey = (kind, source.to_string(), theme, dpr.to_bits());
        if let Ok(guard) = code_preview_cache().read()
            && let Some(hit) = guard.0.get(&key)
        {
            return hit.clone();
        }
        let should_request = code_preview_in_flight()
            .write()
            .map(|mut set| set.insert(key.clone()))
            .unwrap_or(false);
        let kind_str = match kind {
            CodePreviewKind::Mermaid => "mermaid",
            CodePreviewKind::Typst => "typst",
            CodePreviewKind::Html => "html",
        };
        if should_request
            && js_request_code_preview(kind_str, source, theme == PlaygroundTheme::Dark, dpr)
                .is_err()
        {
            if let Ok(mut set) = code_preview_in_flight().write() {
                set.remove(&key);
            }
        }
        CodePreviewResult::Pending
    }
}

struct WasmMathPreviewProvider;

impl MathPreviewProvider for WasmMathPreviewProvider {
    fn render_math(
        &self,
        latex: &str,
        display: bool,
        font_size_pt: f32,
        color: Hsla,
        dpr: f32,
    ) -> MathRenderResult {
        let color_css = hsla_to_css_hex(color);
        let key: MathKey = (
            latex.to_string(),
            display,
            font_size_pt.to_bits(),
            color_css.clone(),
            dpr.to_bits(),
        );
        if let Ok(guard) = math_cache().read()
            && let Some(hit) = guard.0.get(&key)
        {
            return hit.clone();
        }
        let should_request = math_in_flight()
            .write()
            .map(|mut set| set.insert(key.clone()))
            .unwrap_or(false);
        if should_request && js_request_math(latex, display, font_size_pt, &color_css, dpr).is_err()
        {
            if let Ok(mut set) = math_in_flight().write() {
                set.remove(&key);
            }
        }
        MathRenderResult::Pending
    }
}

fn lock_pdf_state() -> std::sync::MutexGuard<'static, WasmPdfState> {
    pdf_state().lock().unwrap_or_else(|p| p.into_inner())
}

/// Sends the bridge calls of a state change. Runs without the state lock, because a bridge
/// call can deliver a result synchronously.
fn send_worker_plan(plan: &WorkerPlan) {
    if plan.restart {
        js_restart_pdf_worker();
    }
    for &doc_id in &plan.close {
        js_close_pdf(doc_id);
    }
}

struct WasmPdfPageProvider;

impl PdfPageProvider for WasmPdfPageProvider {
    fn page_count(&self, cache_key: &str, bytes: &[u8]) -> PdfPageCount {
        let pdf_key = resolve_pdf_key(cache_key, bytes);
        let step = lock_pdf_state().query_or_open(&pdf_key, bytes.len());
        match step {
            CountStep::Known(status) => status,
            CountStep::Open { doc_id, plan } => {
                send_worker_plan(&plan);
                if js_open_pdf(doc_id, bytes).is_err() {
                    lock_pdf_state().cancel_open(doc_id);
                    return PdfPageCount::Invalid;
                }
                PdfPageCount::Pending
            }
        }
    }

    fn render_pdf_page(
        &self,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> Option<PdfPreviewPage> {
        match self.request_pdf_page_async(cache_key, bytes, page_index, scale) {
            PdfAsyncPageResult::Ready(page) => Some(page),
            PdfAsyncPageResult::Pending | PdfAsyncPageResult::Failed => None,
        }
    }

    fn request_pdf_page_async(
        &self,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> PdfAsyncPageResult {
        self.request_pdf_page_scoped(0, cache_key, bytes, page_index, scale)
    }

    fn request_pdf_page_scoped(
        &self,
        scope_id: u64,
        cache_key: &str,
        bytes: &[u8],
        page_index: usize,
        scale: f32,
    ) -> PdfAsyncPageResult {
        let pdf_key = resolve_pdf_key(cache_key, bytes);
        let step = lock_pdf_state().take_staged_or_begin_page(
            scope_id,
            &pdf_key,
            bytes.len(),
            page_index,
            scale,
        );
        let (doc_id, plan) = match step {
            PageStep::Staged(Ok(page)) => return PdfAsyncPageResult::Ready(page),
            PageStep::Staged(Err(())) => return PdfAsyncPageResult::Failed,
            PageStep::Pending => return PdfAsyncPageResult::Pending,
            PageStep::Render { doc_id, plan } => (doc_id, plan),
        };
        send_worker_plan(&plan);
        // The worker loses its documents when it restarts after an error.
        let reopen = !plan.open && !js_is_pdf_open(doc_id);
        let opened = !(plan.open || reopen) || js_open_pdf(doc_id, bytes).is_ok();
        let sent = opened && js_request_pdf_page(doc_id, page_index, scale).is_ok();
        let mut state = lock_pdf_state();
        if reopen && opened {
            state.note_reopen(doc_id);
        }
        if !sent {
            state.cancel_page_request(scope_id, &pdf_key, page_index, scale);
            if plan.open && !opened {
                state.cancel_open(doc_id);
            }
            return PdfAsyncPageResult::Failed;
        }
        PdfAsyncPageResult::Pending
    }
}

/// Installs the providers once for a Web host that exposes the worker bridge.
pub(crate) fn install_worker_previews() -> bool {
    if !js_sys::Reflect::get(&js_sys::global(), &"__playgroundPreview".into())
        .is_ok_and(|bridge| bridge.is_object())
    {
        return false;
    }
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        register_math_preview_provider(Some(Arc::new(WasmMathPreviewProvider)));
        register_pdf_page_provider(Some(Arc::new(WasmPdfPageProvider)));
        register_code_preview_provider(Some(Arc::new(WasmCodePreviewProvider)));
    });
    true
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn deliver_code_preview(
    kind: String,
    source: String,
    dark: bool,
    dpr: f32,
    width_pt: f32,
    height_pt: f32,
    width_px: u32,
    height_px: u32,
    rgba: &[u8],
) {
    let Some(kind_enum) = (match kind.as_str() {
        "mermaid" => Some(CodePreviewKind::Mermaid),
        "typst" => Some(CodePreviewKind::Typst),
        _ => None,
    }) else {
        return;
    };
    let theme = if dark {
        PlaygroundTheme::Dark
    } else {
        PlaygroundTheme::Light
    };
    let key: CodePreviewKey = (kind_enum, source, theme, dpr.to_bits());
    if let Ok(mut set) = code_preview_in_flight().write() {
        set.remove(&key);
    }
    let result = match rgba_pixels_to_render_image(width_px, height_px, rgba) {
        Some(image) => CodePreviewResult::Ready(CodePreviewSlot {
            image,
            width_pt,
            height_pt,
        }),
        None => CodePreviewResult::Error("empty preview bitmap".into()),
    };
    let source_for_rev = key.1.clone();
    if let Ok(mut guard) = code_preview_cache().write() {
        let (map, order) = &mut *guard;
        fifo_insert(map, order, MAX_CODE_PREVIEW_CACHE_ENTRIES, key, result);
    }
    crate::block_flow::bump_code_preview_revision(kind_enum, &source_for_rev);
    notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
}

#[wasm_bindgen]
pub fn deliver_code_preview_error(
    kind: String,
    source: String,
    dark: bool,
    dpr: f32,
    message: String,
) {
    let Some(kind_enum) = (match kind.as_str() {
        "mermaid" => Some(CodePreviewKind::Mermaid),
        "typst" => Some(CodePreviewKind::Typst),
        _ => None,
    }) else {
        return;
    };
    let theme = if dark {
        PlaygroundTheme::Dark
    } else {
        PlaygroundTheme::Light
    };
    let key: CodePreviewKey = (kind_enum, source, theme, dpr.to_bits());
    if let Ok(mut set) = code_preview_in_flight().write() {
        set.remove(&key);
    }
    let source_for_rev = key.1.clone();
    if let Ok(mut guard) = code_preview_cache().write() {
        let (map, order) = &mut *guard;
        fifo_insert(
            map,
            order,
            MAX_CODE_PREVIEW_CACHE_ENTRIES,
            key,
            CodePreviewResult::Error(message),
        );
    }
    crate::block_flow::bump_code_preview_revision(kind_enum, &source_for_rev);
    notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
}

/// Callback invoked by `preview-workers.js` when a RaTeX math formula finishes rasterizing.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn deliver_math_preview(
    latex: String,
    display: bool,
    font_size_pt: f32,
    color_css: String,
    dpr: f32,
    width_pt: f32,
    ascent_pt: f32,
    descent_pt: f32,
    width_px: u32,
    height_px: u32,
    rgba: &[u8],
) {
    let latex_for_rev = latex.clone();
    let key: MathKey = (
        latex,
        display,
        font_size_pt.to_bits(),
        color_css,
        dpr.to_bits(),
    );
    if let Ok(mut set) = math_in_flight().write() {
        set.remove(&key);
    }
    let result = match rgba_pixels_to_render_image(width_px, height_px, rgba) {
        Some(image) => MathRenderResult::Ready(MathRenderSlot {
            image,
            width_pt,
            ascent_pt,
            descent_pt,
        }),
        None => MathRenderResult::Error,
    };
    if let Ok(mut guard) = math_cache().write() {
        let (map, order) = &mut *guard;
        fifo_insert(map, order, MAX_MATH_CACHE_ENTRIES, key, result);
    }
    bump_latex_formula_revision(&latex_for_rev);
    notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
}

/// Callback invoked by `preview-workers.js` when RaTeX reports a definitive syntax/parse error
/// or the worker fails to initialize.
#[wasm_bindgen]
pub fn deliver_math_error(
    latex: String,
    display: bool,
    font_size_pt: f32,
    color_css: String,
    dpr: f32,
) {
    let latex_for_rev = latex.clone();
    let key: MathKey = (
        latex,
        display,
        font_size_pt.to_bits(),
        color_css,
        dpr.to_bits(),
    );
    if let Ok(mut set) = math_in_flight().write() {
        set.remove(&key);
    }
    if let Ok(mut guard) = math_cache().write() {
        let (map, order) = &mut *guard;
        fifo_insert(
            map,
            order,
            MAX_MATH_CACHE_ENTRIES,
            key,
            MathRenderResult::Error,
        );
    }
    bump_latex_formula_revision(&latex_for_rev);
    notify_preview_wakeup_kind(WAKEUP_DIAGRAM_OR_MATH);
}

fn wake_after_pdf_delivery(wake: bool) {
    if wake {
        bump_preview_revision();
        notify_preview_wakeup_kind(WAKEUP_PDF);
    }
}

/// Callback invoked by `preview-workers.js` when the worker opened the PDF session `doc_id`.
#[wasm_bindgen]
pub fn deliver_pdf_open(doc_id: u32, page_count: usize) {
    let (wake, close) = lock_pdf_state().deliver_open(doc_id, page_count);
    send_worker_plan(&WorkerPlan {
        close: close.into_iter().collect(),
        ..WorkerPlan::default()
    });
    wake_after_pdf_delivery(wake);
}

/// Callback invoked by `preview-workers.js` when the worker could not parse the PDF of session
/// `doc_id`.
#[wasm_bindgen]
pub fn deliver_pdf_open_error(doc_id: u32) {
    let (wake, close) = lock_pdf_state().deliver_open_error(doc_id);
    send_worker_plan(&WorkerPlan {
        close: close.into_iter().collect(),
        ..WorkerPlan::default()
    });
    wake_after_pdf_delivery(wake);
}

/// Callback invoked by `preview-workers.js` when a single PDF page rasterization fails,
/// isolating failure to scopes waiting on that exact `(doc_id, page_index, scale)` request.
#[wasm_bindgen]
pub fn deliver_pdf_page_error(doc_id: u32, page_index: usize, scale: f32) {
    let wake = lock_pdf_state().deliver_page_error(doc_id, page_index, scale);
    wake_after_pdf_delivery(wake);
}

pub(crate) fn prune_wasm_pdf_jobs_for_source(
    scope_id: u64,
    source_id: &str,
    keep_keys: &HashSet<(usize, u32)>,
) -> Vec<Arc<ui::RenderImage>> {
    lock_pdf_state().prune_source(scope_id, source_id, keep_keys)
}

pub(crate) fn clear_wasm_pdf_scope(scope_id: u64) -> Vec<Arc<ui::RenderImage>> {
    let (retired, closed) = lock_pdf_state().clear_scope(scope_id);
    send_worker_plan(&WorkerPlan {
        close: closed,
        ..WorkerPlan::default()
    });
    retired
}

/// Callback invoked by `preview-workers.js` with one rasterized page of session `doc_id`.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn deliver_pdf_page(
    doc_id: u32,
    page_index: usize,
    page_count: usize,
    scale: f32,
    width_px: u32,
    height_px: u32,
    rgba: &[u8],
) {
    let wake = lock_pdf_state().deliver_page_ready(
        doc_id, page_index, page_count, scale, width_px, height_px, rgba,
    );
    wake_after_pdf_delivery(wake);
}
