//! Narrow preview ports (`MathPreviewProvider`, `PdfPageProvider`) and pure-Rust
//! `blocksuite-preview` (`RaTeX` + `Hayro`) integration for `block_flow`.
//!
//! On all non-`wasm32` targets, `blocksuite-preview` (`math` + `pdf`) is compiled in directly.
//! On `wasm32`, hosts register worker-backed providers via `register_math_preview_provider` /
//! `register_pdf_page_provider` and bump [`bump_preview_revision`] whenever an async worker
//! result lands in cache so [`BlockFlow`] invalidates and repaints automatically.

use std::{
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    sync::{
        Arc, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub use blocksuite_playground_doc::read::node_has_math;
use blocksuite_playground_doc::read::{BlockContent, BlockNode, RichText, database_rich_texts};

#[cfg(not(target_arch = "wasm32"))]
use blocksuite_preview::{
    FontPool, SvgRasterizer,
    math::{MathDisplayMode, MathRenderOptions, render_latex_rgba},
    svg_raster::RgbaImageBuffer,
};
use ui::{Hsla, RenderImage};

use crate::i18n::{self, Key};
#[cfg(not(target_arch = "wasm32"))]
use crate::theme::{bundled_font_bytes, bundled_script_font_bytes};

pub use super::pdf_preview::{
    EmbeddedPdfDocument, MAX_SINGLE_PDF_PAGE_RGBA_BYTES, PdfAsyncPageResult, PdfPageCount,
    PdfPageProvider, PdfParseResult, PdfPreviewPage, PdfStagingMailbox, can_render_pdf_pages,
    clamp_pdf_raster_scale, downsample_rgba_2x_until_cap, fast_pdf_content_hash,
    parse_pdf_document, parse_pdf_document_arc, parse_pdf_document_scoped, parse_pdf_renderer,
    register_pdf_page_provider, render_pdf_page, request_pdf_page_for_ui,
};

/// Rasterized LaTeX formula ready to paint as a GPUI [`RenderImage`].
#[derive(Clone)]
pub struct MathRenderSlot {
    pub image: Arc<RenderImage>,
    pub width_pt: f32,
    pub ascent_pt: f32,
    pub descent_pt: f32,
}

/// Three-state outcome of rendering a LaTeX math expression.
///
/// Distinguishes genuine syntax/parse errors (`Error` -> red `"Error equation"`) from async
/// Web Worker computations still in flight or an unconfigured worker (`Pending` -> clean
/// unframed fallback text, never `"Error equation"`).
#[derive(Clone)]
pub enum MathRenderResult {
    Ready(MathRenderSlot),
    Pending,
    Error,
}

/// Narrow port allowing platform hosts (Web RaTeX math worker) or tests to supply
/// rasterized LaTeX math bitmaps.
pub trait MathPreviewProvider: Send + Sync {
    fn render_math(
        &self,
        latex: &str,
        display: bool,
        font_size_pt: f32,
        color: Hsla,
        dpr: f32,
    ) -> MathRenderResult;
}

static PREVIEW_REVISION: AtomicU64 = AtomicU64::new(0);

fn formula_revisions() -> &'static RwLock<(HashMap<String, u64>, VecDeque<String>)> {
    static REVS: OnceLock<RwLock<(HashMap<String, u64>, VecDeque<String>)>> = OnceLock::new();
    REVS.get_or_init(|| RwLock::new((HashMap::new(), VecDeque::new())))
}

/// Monotonic revision bumped whenever an asynchronous preview result (math or PDF) lands in
/// cache. Views include this in their layout cache key to wake `BlockFlow` passes, while
/// per-block reuse fingerprints read [`latex_formula_revision`] and `pdf_previews` so only
/// blocks referencing the resolved formula or PDF page re-layout.
pub fn preview_revision() -> u64 {
    PREVIEW_REVISION.load(Ordering::Acquire)
}

/// Increment [`preview_revision`] after writing a new preview result into a provider cache.
pub fn bump_preview_revision() -> u64 {
    PREVIEW_REVISION.fetch_add(1, Ordering::AcqRel) + 1
}

/// Whether a block of `snapshot` holds math (see [`node_has_math`]).
pub fn snapshot_has_math(snapshot: &blocksuite_playground_doc::read::PageSnapshot) -> bool {
    if let Some(summary) = snapshot.root_content_summary() {
        return summary.math_blocks > 0;
    }
    #[cfg(test)]
    tests::FULL_MATH_SCANS.set(tests::FULL_MATH_SCANS.get() + 1);
    snapshot
        .root
        .as_ref()
        .is_some_and(|root| root.walk().any(node_has_math))
}

/// Returns [`preview_revision`] when the document has math (`has_math`, see
/// [`snapshot_has_math`]), an `equation_draft`, or `code_preview_blocks`, and `0` otherwise so
/// unrelated background worker completions or provider registrations never invalidate documents
/// without math/diagram blocks.
pub fn document_preview_revision(
    has_math: bool,
    equation_draft: Option<&super::EquationDraft>,
    code_preview_blocks: &std::collections::BTreeSet<String>,
) -> u64 {
    if has_math || equation_draft.is_some() || !code_preview_blocks.is_empty() {
        preview_revision()
    } else {
        0
    }
}

/// Returns the per-formula revision stamp for `latex` (`0` before any async worker delivery).
pub fn latex_formula_revision(latex: &str) -> u64 {
    let trimmed = latex.trim();
    if trimmed.is_empty() {
        return 0;
    }
    formula_revisions()
        .read()
        .ok()
        .and_then(|guard| guard.0.get(trimmed).copied())
        .unwrap_or(0)
}

/// Increments the per-formula revision stamp for `latex` and bumps [`preview_revision`].
pub fn bump_latex_formula_revision(latex: &str) -> u64 {
    let trimmed = latex.trim();
    if !trimmed.is_empty()
        && let Ok(mut guard) = formula_revisions().write()
    {
        let (map, order) = &mut *guard;
        let next = map.get(trimmed).copied().unwrap_or(0).wrapping_add(1);
        if !map.contains_key(trimmed) {
            while map.len() >= 1024 {
                let Some(oldest) = order.pop_front() else {
                    break;
                };
                map.remove(&oldest);
            }
            order.push_back(trimmed.to_string());
        }
        map.insert(trimmed.to_string(), next);
    }
    bump_preview_revision()
}

fn hash_rich_text_inline_latex<H: Hasher>(text: &RichText, hasher: &mut H, touched: &mut bool) {
    for op in &text.delta {
        if let y_octo::TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
            && let Some(y_octo::Any::String(tex)) = attrs.get("latex")
        {
            *touched = true;
            tex.trim().hash(hasher);
            latex_formula_revision(tex).hash(hasher);
        }
    }
}

/// Computes a surgical per-block preview fingerprint so resolving one formula or PDF page
/// re-layouts only blocks referencing that specific formula or attachment (`0` for all other
/// blocks, and unchanged when an unrelated or stale formula finishes).
pub(super) fn node_preview_fingerprint(
    node: &BlockNode,
    draft_for_node: Option<&super::EquationDraft>,
    pdf_previews: Option<&HashMap<String, PdfPreviewPage>>,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut touched = false;

    if let Some(draft) = draft_for_node {
        touched = true;
        match draft {
            super::EquationDraft::Block { latex, .. }
            | super::EquationDraft::Inline { latex, .. } => {
                latex.trim().hash(&mut hasher);
                latex_formula_revision(latex).hash(&mut hasher);
            }
        }
    }

    match &node.content {
        BlockContent::Latex { latex } => {
            touched = true;
            latex.trim().hash(&mut hasher);
            latex_formula_revision(latex).hash(&mut hasher);
        }
        BlockContent::Attachment {
            source_id,
            name,
            mime_type,
            embed: true,
            ..
        } if !source_id.is_empty()
            && blocksuite_playground_doc::read::is_pdf_attachment(name, mime_type) =>
        {
            if let Some(pdf) =
                pdf_previews.and_then(|m| m.get(&node.id).or_else(|| m.get(source_id)))
            {
                touched = true;
                pdf.page_index.hash(&mut hasher);
                pdf.page_count.hash(&mut hasher);
                pdf.width_pt.to_bits().hash(&mut hasher);
                pdf.height_pt.to_bits().hash(&mut hasher);
                (Arc::as_ptr(&pdf.image) as usize).hash(&mut hasher);
            }
        }
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => {
            hash_rich_text_inline_latex(text, &mut hasher, &mut touched);
        }
        BlockContent::Table(table) => {
            for cell in table.cells.values() {
                hash_rich_text_inline_latex(&cell.text, &mut hasher, &mut touched);
            }
        }
        BlockContent::Database(db) => {
            for text in database_rich_texts(db) {
                hash_rich_text_inline_latex(text, &mut hasher, &mut touched);
            }
        }
        _ => {}
    }

    if touched { hasher.finish() } else { 0 }
}

pub(super) fn math_provider_slot() -> &'static RwLock<Option<Arc<dyn MathPreviewProvider>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<dyn MathPreviewProvider>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Register a host/worker [`MathPreviewProvider`] for rasterized LaTeX previews.
pub fn register_math_preview_provider(provider: Option<Arc<dyn MathPreviewProvider>>) {
    if let Ok(mut guard) = math_provider_slot().write() {
        *guard = provider;
    }
    bump_preview_revision();
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn shared_font_pool() -> &'static FontPool {
    static POOL: OnceLock<FontPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let mut pool = FontPool::new();
        for bytes in bundled_font_bytes()
            .into_iter()
            .chain(bundled_script_font_bytes())
        {
            let _ = pool.register_font_bytes(bytes.to_vec());
        }
        pool
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn shared_svg_rasterizer() -> &'static SvgRasterizer {
    static RASTER: OnceLock<SvgRasterizer> = OnceLock::new();
    RASTER.get_or_init(|| SvgRasterizer::new(shared_font_pool()))
}

#[cfg(not(target_arch = "wasm32"))]
fn shared_rasterizer() -> &'static SvgRasterizer {
    shared_svg_rasterizer()
}

/// Convert raw RGBA8 pixels into a GPUI BGRA8 [`RenderImage`].
pub fn rgba_pixels_to_render_image(
    width_px: u32,
    height_px: u32,
    rgba: &[u8],
) -> Option<Arc<RenderImage>> {
    if width_px == 0
        || height_px == 0
        || rgba.len() != (width_px as usize) * (height_px as usize) * 4
    {
        return None;
    }
    let mut bgra = rgba.to_vec();
    for px in bgra.chunks_exact_mut(4) {
        ui::swap_rgba_pa_to_bgra(px);
    }
    let img = image::RgbaImage::from_raw(width_px, height_px, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
}

/// Convert an RGBA8 [`RgbaImageBuffer`] into a GPUI BGRA8 [`RenderImage`].
#[cfg(not(target_arch = "wasm32"))]
pub fn rgba_buffer_to_render_image(buf: &RgbaImageBuffer) -> Option<Arc<RenderImage>> {
    rgba_pixels_to_render_image(buf.width_px, buf.height_px, &buf.pixels)
}

pub fn hsla_to_css_hex(color: Hsla) -> String {
    let rgba: ui::Rgba = color.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(not(target_arch = "wasm32"))]
type MathCacheKey = (String, bool, u32, String, u32);

/// Render and cache a LaTeX math expression through any registered [`MathPreviewProvider`]
/// or (on non-`wasm32` targets) through pure-Rust RaTeX outlines.
pub fn render_math_cached(
    latex: &str,
    display: bool,
    font_size_pt: f32,
    color: Hsla,
    dpr: f32,
) -> MathRenderResult {
    let trimmed = latex.trim();
    if trimmed.is_empty() {
        return MathRenderResult::Pending;
    }
    let norm_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr.clamp(1.0, 4.0)
    } else {
        2.0
    };
    if let Ok(guard) = math_provider_slot().read()
        && let Some(provider) = guard.as_ref()
    {
        return provider.render_math(trimmed, display, font_size_pt, color, norm_dpr);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let color_css = hsla_to_css_hex(color);
        let key = (
            trimmed.to_string(),
            display,
            font_size_pt.to_bits(),
            color_css.clone(),
            norm_dpr.to_bits(),
        );
        static CACHE: OnceLock<
            RwLock<(
                HashMap<MathCacheKey, MathRenderResult>,
                VecDeque<MathCacheKey>,
            )>,
        > = OnceLock::new();
        let cache = CACHE.get_or_init(|| RwLock::new((HashMap::new(), VecDeque::new())));
        if let Ok(guard) = cache.read()
            && let Some(hit) = guard.0.get(&key)
        {
            return hit.clone();
        }

        let options = MathRenderOptions {
            mode: if display {
                MathDisplayMode::Display
            } else {
                MathDisplayMode::Inline
            },
            font_size_pt: f64::from(font_size_pt),
            padding_pt: if display { 4.0 } else { 1.5 },
            color_css,
        };
        let rendered = match render_latex_rgba(
            trimmed,
            &options,
            shared_font_pool(),
            shared_rasterizer(),
            norm_dpr,
        ) {
            Ok(out) => match rgba_buffer_to_render_image(&out.image) {
                Some(image) => MathRenderResult::Ready(MathRenderSlot {
                    image,
                    width_pt: out.width_pt as f32,
                    ascent_pt: out.ascent_pt as f32,
                    descent_pt: out.descent_pt as f32,
                }),
                None => MathRenderResult::Error,
            },
            Err(_) => MathRenderResult::Error,
        };

        if let Ok(mut guard) = cache.write() {
            let (map, order) = &mut *guard;
            if !map.contains_key(&key) {
                while map.len() >= 1024 {
                    let Some(oldest) = order.pop_front() else {
                        break;
                    };
                    map.remove(&oldest);
                }
                order.push_back(key.clone());
            }
            map.insert(key, rendered.clone());
        }
        rendered
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (display, font_size_pt, color, norm_dpr);
        MathRenderResult::Pending
    }
}

impl super::FlowPass<'_> {
    pub(super) fn latex_body(&mut self, latex: &str, width: f32) -> super::BlockBody {
        use super::{
            BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowRect, InlineAlign, InlineStyle, Prim,
        };
        use crate::theme::{FONT_CODE, FONT_SANS, TYPOGRAPHY};

        // Match BlockSuite `latex/src/styles.ts:5-40`: `padding: 10px 24px`, `border-radius: 4px`,
        // transparent at rest with zero permanent background or border (hover tint is drawn in
        // `overlays/paint_page`).
        let pad_x = 24.0;
        let pad_y = 10.0;
        let inner = (width - 2.0 * pad_x).max(1.0);
        let empty = latex.trim().is_empty();
        let locale = self.input.locale;
        if empty {
            let placeholder = Key::EditorEquationPlaceholder.t(locale);
            let style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                self.palette.text_secondary,
            );
            let layout = self.plain_inline(placeholder, style, inner, 20.0, InlineAlign::Center);
            let height = (layout.height() + 2.0 * pad_y).max(40.0);
            let text_y = ((height - layout.height()) / 2.0).floor().max(pad_y);
            return BlockBody {
                kind: FlowKind::Latex,
                deleted_embed_card: false,
                width,
                height,
                margin_top: CARD_BLOCK_MARGIN,
                margin_bottom: CARD_BLOCK_MARGIN,
                plain: ui::SharedString::new_static(placeholder),
                prims: vec![Prim::Text {
                    x: pad_x,
                    y: text_y,
                    layout,
                    clip: Some(FlowRect::new(pad_x, pad_y, inner, height - 2.0 * pad_y)),
                }],
                text: None,
                prefix: None,
                code_scroll: None,
                attachment_controls: None,
                table_cells: Default::default(),
                caption_slot: None,
            };
        }

        let dpr = self.window.scale_factor();
        match render_math_cached(latex, true, 18.0, self.palette.text_primary, dpr) {
            MathRenderResult::Ready(math) => {
                let natural_w = math.width_pt.max(1.0);
                let natural_h = (math.ascent_pt + math.descent_pt).max(18.0);
                let scale = if natural_w > inner {
                    inner / natural_w
                } else {
                    1.0
                };
                let img_w = (natural_w * scale).round().max(1.0);
                let img_h = (natural_h * scale).round().max(1.0);
                let height = (img_h + 2.0 * pad_y).max(40.0);
                let img_x = ((width - img_w) / 2.0).floor().max(pad_x);
                let img_y = ((height - img_h) / 2.0).floor().max(pad_y);
                BlockBody {
                    kind: FlowKind::Latex,
                    deleted_embed_card: false,
                    width,
                    height,
                    margin_top: CARD_BLOCK_MARGIN,
                    margin_bottom: CARD_BLOCK_MARGIN,
                    plain: ui::SharedString::from(latex),
                    prims: vec![Prim::Image {
                        rect: FlowRect::new(img_x, img_y, img_w, img_h),
                        image: math.image,
                        clip: None,
                    }],
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    attachment_controls: None,
                    table_cells: Default::default(),
                    caption_slot: None,
                }
            }
            MathRenderResult::Error => {
                let err_color = self
                    .input
                    .theme
                    .css_var("--affine-v2-text-highlight-fg-red")
                    .or_else(|| self.input.theme.css_var("--affine-error-color"))
                    .unwrap_or_else(|| ui::rgb(0xeb4335).into());
                let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, err_color);
                let error = Key::EditorEquationError.t(locale);
                let layout = self.plain_inline(error, style, inner, 20.0, InlineAlign::Center);
                let height = (layout.height() + 2.0 * pad_y).max(40.0);
                let text_y = ((height - layout.height()) / 2.0).floor().max(pad_y);
                BlockBody {
                    kind: FlowKind::Latex,
                    deleted_embed_card: false,
                    width,
                    height,
                    margin_top: CARD_BLOCK_MARGIN,
                    margin_bottom: CARD_BLOCK_MARGIN,
                    plain: ui::SharedString::new_static(error),
                    prims: vec![Prim::Text {
                        x: pad_x,
                        y: text_y,
                        layout,
                        clip: Some(FlowRect::new(pad_x, pad_y, inner, height - 2.0 * pad_y)),
                    }],
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    attachment_controls: None,
                    table_cells: Default::default(),
                    caption_slot: None,
                }
            }
            MathRenderResult::Pending => {
                // Async worker calculation in progress: keep clean unframed source text with
                // zero box, zero border, and never "Error equation".
                let style = InlineStyle::new(
                    FONT_CODE,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    self.palette.text_secondary,
                );
                let layout = self.plain_inline(latex, style, inner, 20.0, InlineAlign::Center);
                let height = (layout.height() + 2.0 * pad_y).max(40.0);
                let text_y = ((height - layout.height()) / 2.0).floor().max(pad_y);
                BlockBody {
                    kind: FlowKind::Latex,
                    deleted_embed_card: false,
                    width,
                    height,
                    margin_top: CARD_BLOCK_MARGIN,
                    margin_bottom: CARD_BLOCK_MARGIN,
                    plain: ui::SharedString::from(latex),
                    prims: vec![Prim::Text {
                        x: pad_x,
                        y: text_y,
                        layout,
                        clip: Some(FlowRect::new(pad_x, pad_y, inner, height - 2.0 * pad_y)),
                    }],
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    attachment_controls: None,
                    table_cells: Default::default(),
                    caption_slot: None,
                }
            }
        }
    }

    pub(super) fn unknown_body(
        &mut self,
        flavour: &str,
        block_id: &str,
        width: f32,
    ) -> super::BlockBody {
        use super::{
            BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowRect, InlineAlign, InlineStyle, Prim,
            inline::truncate_to_width,
        };
        use crate::theme::{FONT_CODE, FONT_SANS, TYPOGRAPHY};

        let pad = 12.0;
        let inner = (width - 2.0 * pad).max(1.0);
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            500.0,
            self.palette.text_secondary,
        );
        let id_style = InlineStyle::new(
            FONT_CODE,
            TYPOGRAPHY.font_xs_px,
            400.0,
            self.palette.text_secondary,
        );
        let label = i18n::editor_block_unsupported(self.input.locale, &flavour);
        let title = self.plain_inline(&label, title_style, inner, 22.0, InlineAlign::Left);
        let id_text = truncate_to_width(self.window, block_id, &id_style, inner)
            .text
            .to_string();
        let id = self.plain_inline(&id_text, id_style, inner, 20.0, InlineAlign::Left);
        let height = pad + title.height() + id.height() + pad;
        let id_y = pad + title.height();
        BlockBody {
            kind: FlowKind::Unknown,
            deleted_embed_card: false,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: format!("[{label}]").into(),
            prims: vec![
                Prim::Quad {
                    rect: FlowRect::new(0.0, 0.0, width, height),
                    fill: None,
                    border: Some(self.palette.divider),
                    radius: 8.0,
                    dashed: true,
                },
                Prim::Text {
                    x: pad,
                    y: pad,
                    layout: title,
                    clip: None,
                },
                Prim::Text {
                    x: pad,
                    y: id_y,
                    layout: id,
                    clip: None,
                },
            ],
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use blocksuite_playground_doc::read::{
        DatabaseCellValue, DatabaseData, DatabaseRow, PageSnapshot,
    };
    use y_octo::{Any, TextDeltaOp, TextInsert};

    use super::*;

    thread_local! {
        pub(super) static FULL_MATH_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn text(latex: bool) -> RichText {
        let format = latex.then(|| {
            [("latex".to_string(), Any::String("x^2".to_string()))]
                .into_iter()
                .collect()
        });
        RichText {
            plain: " ".to_string(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format,
            }],
        }
    }

    fn node(id: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: id.to_string(),
            flavour: String::new(),
            version: None,
            content,
            props: Default::default(),
            children: Vec::new(),
        }
    }

    fn page_with(content: BlockContent) -> PageSnapshot {
        let mut root = node(
            "root",
            BlockContent::Page {
                title: RichText::default(),
            },
        );
        root.children.push(node("block", content));
        PageSnapshot {
            doc_id: "doc".to_string(),
            surface_ref_registration: Default::default(),
            root: Some(root),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    fn database(title: bool, row_title: bool, cell: bool) -> BlockContent {
        BlockContent::Database(DatabaseData {
            title: text(title),
            rows: vec![DatabaseRow {
                row_id: "row".to_string(),
                title: text(row_title),
                created_at: None,
            }],
            cells: [(
                ("row".to_string(), "col".to_string()),
                DatabaseCellValue::RichText(text(cell)),
            )]
            .into_iter()
            .collect(),
            ..DatabaseData::default()
        })
    }

    #[test]
    fn snapshot_math_detection_and_database_fingerprints_cover_every_rich_text() {
        let cases = [
            (
                "latex block",
                BlockContent::Latex { latex: "x".into() },
                true,
            ),
            ("plain database", database(false, false, false), false),
            ("database title", database(true, false, false), true),
            ("database row title", database(false, true, false), true),
            (
                "database rich-text cell",
                database(false, false, true),
                true,
            ),
        ];
        for (name, content, has_math) in cases {
            let snapshot = page_with(content);
            assert_eq!(snapshot_has_math(&snapshot), has_math, "{name}");
            let block = &snapshot.root.as_ref().expect("root").children[0];
            let fingerprint = node_preview_fingerprint(block, None, None);
            assert_eq!(fingerprint != 0, has_math, "{name} fingerprint");
        }
        let empty = PageSnapshot {
            doc_id: "doc".to_string(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        assert!(!snapshot_has_math(&empty));
    }

    #[test]
    fn document_preview_revision_tracks_preview_results_only_for_math_documents() {
        let none = BTreeSet::new();
        assert_eq!(document_preview_revision(false, None, &none), 0);
        let before = document_preview_revision(true, None, &none);
        bump_preview_revision();
        assert_eq!(document_preview_revision(false, None, &none), 0);
        assert!(document_preview_revision(true, None, &none) > before);
        let previewed = BTreeSet::from(["code".to_string()]);
        assert_ne!(document_preview_revision(false, None, &previewed), 0);
    }

    #[test]
    fn snapshot_has_math_uses_summary_on_10k_doc_and_falls_back_after_clone() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("doc-10k-math", 1).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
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
            1,
        )
        .unwrap();
        for i in 0..10_000 {
            page.add_block(
                format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("line {i}"),
                },
                Some("note"),
                None,
                2,
            )
            .unwrap();
        }
        let snap = page.read_page_snapshot_arc().unwrap();
        assert!(snap.root_content_summary().is_some());
        let before = FULL_MATH_SCANS.get();
        assert!(!snapshot_has_math(&snap));
        assert_eq!(FULL_MATH_SCANS.get(), before);
        drop(snap);

        page.split_text_block(
            "p5000",
            "p5000-split",
            2,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            10,
        )
        .unwrap();
        let after_split = page.read_page_snapshot_arc().unwrap();
        assert!(after_split.root_content_summary().is_some());
        assert!(!snapshot_has_math(&after_split));
        assert_eq!(FULL_MATH_SCANS.get(), before);

        // Mutating a cloned snapshot must fall back to full scan and detect added math.
        let mut cloned = (*after_split).clone();
        assert!(cloned.root_content_summary().is_none());
        cloned
            .root
            .as_mut()
            .unwrap()
            .children
            .push(node("lx", BlockContent::Latex { latex: "x".into() }));
        assert!(snapshot_has_math(&cloned));
        assert_eq!(FULL_MATH_SCANS.get(), before + 1);
    }
}
