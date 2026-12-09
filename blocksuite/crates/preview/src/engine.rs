#[cfg(any(feature = "math", feature = "pdf"))]
use std::collections::HashMap;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
use std::sync::Arc;

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    feature = "typst"
))]
use crate::cache::FastKeyHasher;
pub use crate::cache::PreviewCacheKey;
use crate::cache::{CacheLimits, PinnedPixelCache};
use crate::error::PreviewError;
use crate::font_pool::FontPool;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    all(feature = "typst", feature = "svg-text")
))]
use crate::svg_raster::RasterOptions;
#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    feature = "math",
    all(feature = "typst", feature = "svg-text"),
    feature = "pdf"
))]
use crate::svg_raster::RgbaImageBuffer;
#[cfg(feature = "svg-raster")]
use crate::svg_raster::SvgRasterizer;

#[cfg(feature = "math")]
use crate::math::{
    MathDisplayMode, MathRenderOptions, MathRgbaOutput, MathSvgOutput, render_latex_svg,
};
#[cfg(feature = "mermaid")]
use crate::mermaid::{MermaidOptions, MermaidRenderer};
#[cfg(feature = "pdf")]
use crate::pdf::{HayroPdfRenderer, PdfPageRenderer, PdfRenderRequest};
#[cfg(feature = "typst")]
use crate::typst_world::{InMemoryTypstWorld, TypstSvgOutput};

#[cfg(all(feature = "mermaid", feature = "svg-text"))]
fn mermaid_cache_key(
    allow_missing_glyphs: bool,
    options: &MermaidOptions,
    font_generation: u64,
    scale_factor: f32,
    source: &str,
) -> PreviewCacheKey {
    let theme_tag: u64 = match options.theme {
        None => 0,
        Some(crate::mermaid::MermaidTheme::Light) => 1,
        Some(crate::mermaid::MermaidTheme::Dark) => 2,
    };
    let packed_flags = u64::from(u8::from(allow_missing_glyphs))
        | (theme_tag << 8)
        | (u64::from(options.today.month) << 16)
        | (u64::from(options.today.day) << 24)
        | (u64::from(options.timezone_offset_minutes as u16) << 32);
    let packed_year_scale =
        u64::from(options.today.year as u32) | (u64::from(canon_f32(scale_factor)) << 32);

    let mut hasher = FastKeyHasher::new(b"preview:v1:mermaid");
    hasher.update_u64(packed_flags);
    hasher.update_u64(font_generation);
    hasher.update_u64(packed_year_scale);
    hasher.update_u64(canon_f64(options.viewbox_padding));
    match options.diagram_id.as_deref() {
        None => hasher.update_u64(0),
        Some(id) => {
            hasher.update_u64(1);
            hasher.update_bytes(id.as_bytes());
        }
    }
    hasher.update_bytes(source.as_bytes());
    PreviewCacheKey::from_digest(hasher.finish())
}

#[cfg(all(feature = "typst", feature = "svg-text"))]
fn typst_rgba_cache_key(
    doc_source_hash: [u8; 32],
    today: crate::PreviewDate,
    font_generation: u64,
    typst_inputs_generation: u64,
    page_index: usize,
    scale_factor: f32,
) -> PreviewCacheKey {
    let packed_date = u64::from(today.year as u32)
        | (u64::from(today.month) << 32)
        | (u64::from(today.day) << 40);
    let mut hasher = FastKeyHasher::new(b"preview:v1:typst");
    hasher.update_bytes(&doc_source_hash);
    hasher.update_u64(packed_date);
    hasher.update_u64(font_generation);
    hasher.update_u64(typst_inputs_generation);
    hasher.update_u64(page_index as u64);
    hasher.update_u64(u64::from(canon_f32(scale_factor)));
    PreviewCacheKey::from_digest(hasher.finish())
}

#[cfg(feature = "math")]
fn latex_rgba_cache_key(
    font_generation: u64,
    options: &MathRenderOptions,
    scale_factor: f32,
    latex: &str,
) -> PreviewCacheKey {
    let mode_tag: u64 = match options.mode {
        MathDisplayMode::Inline => 0,
        MathDisplayMode::Display => 1,
    };
    let packed_mode_scale = mode_tag | (u64::from(canon_f32(scale_factor)) << 32);
    let mut hasher = FastKeyHasher::new(b"preview:v1:math");
    hasher.update_u64(font_generation);
    hasher.update_u64(packed_mode_scale);
    hasher.update_u64(canon_f64(options.font_size_pt));
    hasher.update_u64(canon_f64(options.padding_pt));
    hasher.update_bytes(options.color_css.as_bytes());
    hasher.update_bytes(latex.as_bytes());
    PreviewCacheKey::from_digest(hasher.finish())
}

#[cfg(any(
    all(feature = "mermaid", feature = "svg-text"),
    all(feature = "typst", feature = "svg-text"),
    feature = "math"
))]
fn canon_f32(value: f32) -> u32 {
    (value + 0.0).to_bits()
}

#[cfg(any(all(feature = "mermaid", feature = "svg-text"), feature = "math"))]
fn canon_f64(value: f64) -> u64 {
    (value + 0.0).to_bits()
}

#[cfg(feature = "typst")]
fn hash_typst_source(source: &str) -> [u8; 32] {
    let mut hasher = FastKeyHasher::new(b"preview:v1:typst-src");
    hasher.update_bytes(source.as_bytes());
    hasher.finish()
}

#[cfg(feature = "typst")]
struct CachedTypstDocument {
    source_hash: [u8; 32],
    today: crate::PreviewDate,
    font_generation: u64,
    inputs_generation: u64,
    document: Arc<typst_layout::PagedDocument>,
}

/// Stateful offline preview engine retaining registered fonts, pixel cache,
/// in-memory Typst files/packages, and parsed PDF handles across calls.
pub struct PreviewEngine {
    font_pool: FontPool,
    font_generation: u64,
    #[cfg(feature = "svg-raster")]
    rasterizer: SvgRasterizer,
    cache: PinnedPixelCache<PreviewCacheKey>,
    #[cfg(feature = "math")]
    latex_metrics: HashMap<PreviewCacheKey, (f64, f64, f64)>,
    #[cfg(feature = "typst")]
    typst_files: Vec<(String, Vec<u8>)>,
    #[cfg(feature = "typst")]
    typst_package_files: Vec<(String, String, String, String, Vec<u8>)>,
    #[cfg(feature = "typst")]
    typst_inputs_generation: u64,
    #[cfg(feature = "typst")]
    typst_world: Option<InMemoryTypstWorld>,
    #[cfg(feature = "typst")]
    last_typst_doc: Option<CachedTypstDocument>,
    #[cfg(feature = "pdf")]
    pdf_docs: HashMap<u32, HayroPdfRenderer>,
    #[cfg(feature = "pdf")]
    next_pdf_handle: u32,
}

impl Default for PreviewEngine {
    fn default() -> Self {
        Self::new(CacheLimits::MOBILE_DEFAULT)
    }
}

impl PreviewEngine {
    /// Creates an empty preview engine with the given pixel cache limits.
    pub fn new(limits: CacheLimits) -> Self {
        let font_pool = FontPool::new();
        #[cfg(feature = "svg-raster")]
        let rasterizer = SvgRasterizer::new(&font_pool);
        Self {
            font_pool,
            font_generation: 0,
            #[cfg(feature = "svg-raster")]
            rasterizer,
            cache: PinnedPixelCache::new(limits),
            #[cfg(feature = "math")]
            latex_metrics: HashMap::new(),
            #[cfg(feature = "typst")]
            typst_files: Vec::new(),
            #[cfg(feature = "typst")]
            typst_package_files: Vec::new(),
            #[cfg(feature = "typst")]
            typst_inputs_generation: 0,
            #[cfg(feature = "typst")]
            typst_world: None,
            #[cfg(feature = "typst")]
            last_typst_doc: None,
            #[cfg(feature = "pdf")]
            pdf_docs: HashMap::new(),
            #[cfg(feature = "pdf")]
            next_pdf_handle: 1,
        }
    }

    /// Registers a font byte buffer into the persistent [`FontPool`].
    ///
    /// Increments `font_generation` and clears cached pixel buffers from the
    /// previous generation so stale bitmaps are freed immediately.
    pub fn register_font(&mut self, bytes: impl Into<Vec<u8>>) -> Result<usize, PreviewError> {
        let added = self.font_pool.register_font_bytes(bytes)?;
        self.font_generation = self.font_generation.wrapping_add(1);
        self.cache.clear();
        #[cfg(feature = "math")]
        {
            self.latex_metrics.clear();
        }
        #[cfg(feature = "svg-raster")]
        {
            self.rasterizer = SvgRasterizer::new(&self.font_pool);
        }
        #[cfg(feature = "typst")]
        {
            self.typst_world = None;
            self.last_typst_doc = None;
        }
        Ok(added)
    }

    /// Returns the monotonically increasing font registration generation counter.
    pub fn font_generation(&self) -> u64 {
        self.font_generation
    }

    /// Returns the total number of registered font faces.
    pub fn font_face_count(&self) -> usize {
        self.font_pool.face_count()
    }

    /// Returns a shared reference to the engine's [`FontPool`].
    pub fn font_pool(&self) -> &FontPool {
        &self.font_pool
    }

    /// Returns a mutable reference to the engine's [`PinnedPixelCache`].
    pub fn cache_mut(&mut self) -> &mut PinnedPixelCache<PreviewCacheKey> {
        &mut self.cache
    }

    /// Registers an in-memory Typst file accessible via `#include` or `#import`.
    #[cfg(feature = "typst")]
    pub fn register_typst_file(
        &mut self,
        path: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), PreviewError> {
        let path_str = path.into();
        let data = bytes.into();
        if let Some(world) = self.typst_world.as_mut() {
            world.insert_file(&path_str, data.clone())?;
        }
        self.typst_files.push((path_str, data));
        self.typst_inputs_generation = self.typst_inputs_generation.wrapping_add(1);
        self.last_typst_doc = None;
        Ok(())
    }

    /// Registers an in-memory Typst package file (for example `@preview/demo:0.1.0`).
    #[cfg(feature = "typst")]
    pub fn register_typst_package_file(
        &mut self,
        namespace: impl Into<String>,
        name: impl Into<String>,
        version: impl Into<String>,
        path: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), PreviewError> {
        let ns = namespace.into();
        let pkg_name = name.into();
        let ver = version.into();
        let file_path = path.into();
        let data = bytes.into();
        let spec = parse_package_spec(&ns, &pkg_name, &ver)?;
        if let Some(world) = self.typst_world.as_mut() {
            world.insert_package_file(spec, &file_path, data.clone())?;
        }
        self.typst_package_files
            .push((ns, pkg_name, ver, file_path, data));
        self.typst_inputs_generation = self.typst_inputs_generation.wrapping_add(1);
        self.last_typst_doc = None;
        Ok(())
    }

    /// Renders a Mermaid diagram to `resvg`-safe SVG using registered font metrics.
    #[cfg(feature = "mermaid")]
    pub fn render_mermaid_svg(
        &self,
        source: &str,
        options: &MermaidOptions,
    ) -> Result<String, PreviewError> {
        MermaidRenderer::new().render_svg_with_fonts(source, options, &self.font_pool)
    }

    /// Renders a Mermaid diagram to RGBA8 pixels using registered fonts and pixel cache.
    ///
    /// Fails with [`PreviewError::MissingGlyphFont`] when any non-ignorable glyph in
    /// the SVG `<text>` elements is uncovered by the registered [`FontPool`].
    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    pub fn render_mermaid_rgba(
        &mut self,
        source: &str,
        options: &MermaidOptions,
        scale_factor: f32,
    ) -> Result<Arc<RgbaImageBuffer>, PreviewError> {
        self.render_mermaid_rgba_internal(source, options, scale_factor, false)
    }

    /// Renders a Mermaid diagram to RGBA8 pixels in lenient mode, allowing missing
    /// glyphs to fall back when the host has no additional script fonts to register.
    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    pub fn render_mermaid_rgba_lenient(
        &mut self,
        source: &str,
        options: &MermaidOptions,
        scale_factor: f32,
    ) -> Result<Arc<RgbaImageBuffer>, PreviewError> {
        self.render_mermaid_rgba_internal(source, options, scale_factor, true)
    }

    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    fn render_mermaid_rgba_internal(
        &mut self,
        source: &str,
        options: &MermaidOptions,
        scale_factor: f32,
        allow_missing_glyphs: bool,
    ) -> Result<Arc<RgbaImageBuffer>, PreviewError> {
        let key = mermaid_cache_key(
            allow_missing_glyphs,
            options,
            self.font_generation,
            scale_factor,
            source,
        );
        if let Some(cached) = self.cache.get(&key) {
            return Ok(cached);
        }
        let svg = MermaidRenderer::new().render_svg_with_fonts(source, options, &self.font_pool)?;
        let raster_opts = RasterOptions {
            allow_missing_glyphs,
            ..RasterOptions::with_scale(scale_factor)
        };
        let buf = Arc::new(self.rasterizer.rasterize_with_options(&svg, raster_opts)?);
        self.cache.insert(key, Arc::clone(&buf));
        Ok(buf)
    }

    /// Renders a LaTeX formula to pure-`<path>` SVG using registered fonts.
    #[cfg(feature = "math")]
    pub fn render_latex_svg(
        &self,
        latex: &str,
        options: &MathRenderOptions,
    ) -> Result<MathSvgOutput, PreviewError> {
        render_latex_svg(latex, options, &self.font_pool)
    }

    /// Renders a LaTeX formula to a shared RGBA8 pixel buffer with baseline metrics,
    /// reusing the engine's pixel cache when available.
    #[cfg(feature = "math")]
    pub fn render_latex_rgba_arc(
        &mut self,
        latex: &str,
        options: &MathRenderOptions,
        scale_factor: f32,
    ) -> Result<(f64, f64, f64, Arc<RgbaImageBuffer>), PreviewError> {
        let key = latex_rgba_cache_key(self.font_generation, options, scale_factor, latex);
        if let Some(image) = self.cache.get(&key)
            && let Some(&(width_pt, ascent_pt, descent_pt)) = self.latex_metrics.get(&key)
        {
            return Ok((width_pt, ascent_pt, descent_pt, image));
        }
        let svg_out = render_latex_svg(latex, options, &self.font_pool)?;
        let image = Arc::new(
            self.rasterizer
                .rasterize_with_options(&svg_out.svg, RasterOptions::with_scale(scale_factor))?,
        );
        let metrics = (svg_out.width_pt, svg_out.ascent_pt, svg_out.descent_pt);
        self.cache.insert(key, Arc::clone(&image));
        if self.latex_metrics.len() >= self.cache.len() {
            self.latex_metrics.retain(|k, _| self.cache.contains_key(k));
        }
        if self.cache.contains_key(&key) {
            self.latex_metrics.insert(key, metrics);
        }
        Ok((metrics.0, metrics.1, metrics.2, image))
    }

    /// Renders a LaTeX formula to RGBA8 pixels with baseline metrics.
    #[cfg(feature = "math")]
    pub fn render_latex_rgba(
        &mut self,
        latex: &str,
        options: &MathRenderOptions,
        scale_factor: f32,
    ) -> Result<MathRgbaOutput, PreviewError> {
        let (width_pt, ascent_pt, descent_pt, image) =
            self.render_latex_rgba_arc(latex, options, scale_factor)?;
        Ok(MathRgbaOutput {
            width_pt,
            ascent_pt,
            descent_pt,
            image: (*image).clone(),
        })
    }

    /// Compiles a native Typst document and returns all rendered pages.
    #[cfg(feature = "typst")]
    pub fn compile_typst_pages(
        &mut self,
        source: &str,
        today: crate::PreviewDate,
    ) -> Result<Vec<TypstSvgOutput>, PreviewError> {
        let document = self.compile_or_reuse_typst_document(source, today)?;
        Ok(InMemoryTypstWorld::render_document_pages_svg(&document))
    }

    /// Compiles a native Typst document and renders only `page_index` to SVG,
    /// returning `(page_count, page_svg)`.
    #[cfg(feature = "typst")]
    pub fn compile_typst_page_svg_with_count(
        &mut self,
        source: &str,
        today: crate::PreviewDate,
        page_index: usize,
    ) -> Result<(usize, TypstSvgOutput), PreviewError> {
        let document = self.compile_or_reuse_typst_document(source, today)?;
        let page_count = document.pages().len();
        let page = InMemoryTypstWorld::render_document_page_svg(&document, page_index)?;
        Ok((page_count, page))
    }

    /// Compiles a native Typst document and rasterizes `page_index` to RGBA8.
    ///
    /// Consecutive page renders for the same source, date, font generation, and
    /// registered virtual inputs reuse the cached compiled `PagedDocument` and
    /// cached pixel tiles.
    #[cfg(all(feature = "typst", feature = "svg-text"))]
    pub fn compile_typst_page_rgba(
        &mut self,
        source: &str,
        today: crate::PreviewDate,
        page_index: usize,
        scale_factor: f32,
    ) -> Result<Arc<RgbaImageBuffer>, PreviewError> {
        let source_hash = hash_typst_source(source);
        let key = typst_rgba_cache_key(
            source_hash,
            today,
            self.font_generation,
            self.typst_inputs_generation,
            page_index,
            scale_factor,
        );
        if let Some(cached) = self.cache.get(&key) {
            return Ok(cached);
        }
        let document = self.compile_or_reuse_typst_document_hashed(source, source_hash, today)?;
        let page = InMemoryTypstWorld::render_document_page_svg(&document, page_index)?;
        let image = Arc::new(
            self.rasterizer
                .rasterize_with_options(&page.svg, RasterOptions::with_scale(scale_factor))?,
        );
        self.cache.insert(key, Arc::clone(&image));
        Ok(image)
    }

    /// Parses and caches a PDF document, returning a handle for fast page flipping.
    #[cfg(feature = "pdf")]
    pub fn load_pdf(&mut self, pdf_bytes: impl Into<Vec<u8>>) -> Result<u32, PreviewError> {
        let renderer = HayroPdfRenderer::from_bytes(pdf_bytes)?;
        let handle = self.next_pdf_handle;
        self.next_pdf_handle = self.next_pdf_handle.wrapping_add(1).max(1);
        self.pdf_docs.insert(handle, renderer);
        Ok(handle)
    }

    /// Parses and caches a PDF document under a handle that the caller chose.
    ///
    /// Rejects a handle that is already loaded, so one handle never refers to two documents.
    #[cfg(feature = "pdf")]
    pub fn load_pdf_with_handle(
        &mut self,
        handle: u32,
        pdf_bytes: impl Into<Vec<u8>>,
    ) -> Result<(), PreviewError> {
        if self.pdf_docs.contains_key(&handle) {
            return Err(PreviewError::Pdf(format!(
                "pdf handle {handle} is already loaded"
            )));
        }
        let renderer = HayroPdfRenderer::from_bytes(pdf_bytes)?;
        self.pdf_docs.insert(handle, renderer);
        Ok(())
    }

    /// Removes a previously loaded PDF document handle from memory.
    #[cfg(feature = "pdf")]
    pub fn unload_pdf(&mut self, handle: u32) -> bool {
        self.pdf_docs.remove(&handle).is_some()
    }

    /// Returns the page count for a cached PDF handle.
    #[cfg(feature = "pdf")]
    pub fn pdf_page_count(&self, handle: u32) -> Result<usize, PreviewError> {
        let doc = self
            .pdf_docs
            .get(&handle)
            .ok_or_else(|| PreviewError::Pdf(format!("unknown pdf handle {handle}")))?;
        Ok(doc.page_count())
    }

    /// Renders a single page of a cached PDF document handle to RGBA8.
    #[cfg(feature = "pdf")]
    pub fn render_pdf_page(
        &self,
        handle: u32,
        request: PdfRenderRequest,
    ) -> Result<(usize, RgbaImageBuffer), PreviewError> {
        let doc = self
            .pdf_docs
            .get(&handle)
            .ok_or_else(|| PreviewError::Pdf(format!("unknown pdf handle {handle}")))?;
        let page_count = doc.page_count();
        let buffer = doc.render_page(request)?;
        Ok((page_count, buffer))
    }

    #[cfg(feature = "typst")]
    fn compile_or_reuse_typst_document(
        &mut self,
        source: &str,
        today: crate::PreviewDate,
    ) -> Result<Arc<typst_layout::PagedDocument>, PreviewError> {
        let source_hash = hash_typst_source(source);
        self.compile_or_reuse_typst_document_hashed(source, source_hash, today)
    }

    #[cfg(feature = "typst")]
    fn compile_or_reuse_typst_document_hashed(
        &mut self,
        source: &str,
        source_hash: [u8; 32],
        today: crate::PreviewDate,
    ) -> Result<Arc<typst_layout::PagedDocument>, PreviewError> {
        if let Some(cached) = self.last_typst_doc.as_ref()
            && cached.source_hash == source_hash
            && cached.today == today
            && cached.font_generation == self.font_generation
            && cached.inputs_generation == self.typst_inputs_generation
        {
            return Ok(Arc::clone(&cached.document));
        }

        let world = self.ensure_typst_world()?;
        world.set_today(Some(today));
        let document = world.compile_document(source)?;
        self.last_typst_doc = Some(CachedTypstDocument {
            source_hash,
            today,
            font_generation: self.font_generation,
            inputs_generation: self.typst_inputs_generation,
            document: Arc::clone(&document),
        });
        Ok(document)
    }

    #[cfg(feature = "typst")]
    fn ensure_typst_world(&mut self) -> Result<&mut InMemoryTypstWorld, PreviewError> {
        if self.typst_world.is_none() {
            let mut world = InMemoryTypstWorld::new(&self.font_pool);
            for (path, bytes) in &self.typst_files {
                world.insert_file(path, bytes.clone())?;
            }
            for (ns, name, ver, path, bytes) in &self.typst_package_files {
                let spec = parse_package_spec(ns, name, ver)?;
                world.insert_package_file(spec, path, bytes.clone())?;
            }
            self.typst_world = Some(world);
        }
        self.typst_world
            .as_mut()
            .ok_or_else(|| PreviewError::Typst("typst world unavailable".to_string()))
    }
}

#[cfg(feature = "typst")]
fn parse_package_spec(
    namespace: &str,
    name: &str,
    version: &str,
) -> Result<typst::syntax::package::PackageSpec, PreviewError> {
    let parsed_version: typst::syntax::package::PackageVersion =
        version.parse().map_err(|err| {
            PreviewError::Typst(format!("invalid package version '{version}': {err}"))
        })?;
    Ok(typst::syntax::package::PackageSpec {
        namespace: namespace.into(),
        name: name.into(),
        version: parsed_version,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(any(
        all(feature = "mermaid", feature = "svg-text"),
        feature = "math",
        feature = "typst"
    ))]
    use super::*;
    #[cfg(feature = "typst")]
    use crate::PreviewDate;
    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    use crate::test_support::build_test_cjk_ttf;

    #[cfg(all(feature = "mermaid", feature = "typst", feature = "svg-text"))]
    #[test]
    fn persistent_engine_supports_multi_font_cjk_mermaid_and_typst_packages() {
        let mut engine = PreviewEngine::default();
        let first_latin = typst_assets::fonts().next().expect("typst bundled font");
        assert!(engine.register_font(first_latin.to_vec()).unwrap() >= 1);
        assert!(engine.register_font(build_test_cjk_ttf()).unwrap() >= 1);

        // 1. CJK Mermaid 2x RGBA rendering and cache reuse.
        let opts = MermaidOptions {
            today: PreviewDate::new(2026, 3, 10),
            timezone_offset_minutes: 480,
            ..MermaidOptions::default()
        };
        let img = engine
            .render_mermaid_rgba("flowchart LR\n  A[中文] --> B[通过]", &opts, 2.0)
            .unwrap();
        assert!(img.width_px > 0 && img.height_px > 0);
        assert!(img.count_non_transparent_pixels() > 100);
        let cached = engine
            .render_mermaid_rgba("flowchart LR\n  A[中文] --> B[通过]", &opts, 2.0)
            .unwrap();
        assert!(Arc::ptr_eq(&img, &cached));

        // 2. Multi-font + in-memory @preview package + multi-page Typst compilation & doc reuse.
        engine
            .register_typst_package_file(
                "preview",
                "demo",
                "0.1.0",
                "typst.toml",
                b"[package]\nname = \"demo\"\nversion = \"0.1.0\"\nentrypoint = \"lib.typ\"\n",
            )
            .unwrap();
        engine
            .register_typst_package_file(
                "preview",
                "demo",
                "0.1.0",
                "lib.typ",
                b"#let badge(t) = [Package: #t]",
            )
            .unwrap();

        let source = r#"
#import "@preview/demo:0.1.0": badge
#set page(width: 140pt, height: 60pt, margin: 4pt)
#badge[Page 1 中文]
#pagebreak()
#badge[Page 2 测试]
"#;
        let date = PreviewDate::new(2026, 3, 10);
        let pages = engine.compile_typst_pages(source, date).unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages[0].svg.contains("<svg") && pages[1].svg.contains("<svg"));
        assert_ne!(pages[0].svg, pages[1].svg);

        // Consecutive page RGBA renders reuse the cached compiled PagedDocument.
        let doc_before = Arc::clone(&engine.last_typst_doc.as_ref().unwrap().document);
        let p0 = engine
            .compile_typst_page_rgba(source, date, 0, 2.0)
            .unwrap();
        let p1 = engine
            .compile_typst_page_rgba(source, date, 1, 2.0)
            .unwrap();
        let doc_after = Arc::clone(&engine.last_typst_doc.as_ref().unwrap().document);
        assert!(Arc::ptr_eq(&doc_before, &doc_after));
        assert_ne!(p0.sha256(), p1.sha256());
    }

    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    #[test]
    fn register_font_signals_missing_cjk_and_invalidates_mermaid_pixel_cache() {
        let mut engine = PreviewEngine::default();
        let mut fonts = typst_assets::fonts();
        let latin_1 = fonts.next().expect("font 1").to_vec();
        let latin_2 = fonts.next().expect("font 2").to_vec();
        engine.register_font(latin_1).unwrap();
        let gen_after_1 = engine.font_generation();

        let opts = MermaidOptions::default();

        // (a) Latin-only FontPool must return MissingGlyphFont on CJK Mermaid text
        // instead of silently rendering .notdef boxes, then succeed once CJK font is added.
        let cjk_src = "flowchart LR\n  A[中文测试] --> B[Done]";
        let missing = engine.render_mermaid_rgba(cjk_src, &opts, 2.0);
        assert!(matches!(missing, Err(PreviewError::MissingGlyphFont(_))));

        // (b) Pure-Latin Mermaid caches an Arc, and registering a second font bumps
        // font_generation so re-rendering does not return the stale cached Arc.
        let latin_src = "flowchart LR\n  A[Start] --> B[Done]";
        let first = engine.render_mermaid_rgba(latin_src, &opts, 2.0).unwrap();
        engine.register_font(latin_2).unwrap();
        assert!(engine.font_generation() > gen_after_1);
        let second = engine.render_mermaid_rgba(latin_src, &opts, 2.0).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));

        // Now register the CJK font and verify the CJK diagram succeeds with visible ink.
        engine.register_font(build_test_cjk_ttf()).unwrap();
        let cjk_ok = engine.render_mermaid_rgba(cjk_src, &opts, 2.0).unwrap();
        assert!(cjk_ok.count_non_transparent_pixels() > 100);
    }

    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    #[test]
    fn mermaid_options_all_fields_participate_in_pixel_cache_key() {
        let mut engine = PreviewEngine::default();
        engine
            .register_font(typst_assets::fonts().next().expect("font").to_vec())
            .unwrap();
        let src = "flowchart LR\n  A[Start] --> B[Done]";

        let tight = MermaidOptions {
            viewbox_padding: 0.0,
            ..MermaidOptions::default()
        };
        let wide = MermaidOptions {
            viewbox_padding: 64.0,
            ..MermaidOptions::default()
        };
        let a = engine.render_mermaid_rgba(src, &tight, 2.0).unwrap();
        let b = engine.render_mermaid_rgba(src, &wide, 2.0).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
        let a_hit = engine.render_mermaid_rgba(src, &tight, 2.0).unwrap();
        assert!(Arc::ptr_eq(&a, &a_hit));

        let id_a = MermaidOptions {
            diagram_id: Some("diag-a".to_string()),
            ..MermaidOptions::default()
        };
        let id_b = MermaidOptions {
            diagram_id: Some("diag-b".to_string()),
            ..MermaidOptions::default()
        };
        let img_id_a = engine.render_mermaid_rgba(src, &id_a, 2.0).unwrap();
        let img_id_b = engine.render_mermaid_rgba(src, &id_b, 2.0).unwrap();
        assert!(!Arc::ptr_eq(&img_id_a, &img_id_b));
    }

    #[cfg(all(feature = "mermaid", feature = "svg-text"))]
    #[test]
    fn variation_selector_default_ignorable_passes_and_lenient_mode_falls_back() {
        let mut engine = PreviewEngine::default();
        let latin = typst_assets::fonts().next().expect("typst bundled font");
        engine.register_font(latin.to_vec()).unwrap();
        assert!(engine.font_pool().has_glyph('\u{00A9}'));
        assert!(!engine.font_pool().has_glyph('\u{FE0F}'));

        let opts = MermaidOptions::default();
        let plain = engine.render_mermaid_rgba(
            "flowchart LR\n  A[Copyright \u{00A9} 2026] --> B[Done]",
            &opts,
            2.0,
        );
        let with_vs16 = engine.render_mermaid_rgba(
            "flowchart LR\n  A[Copyright \u{00A9}\u{FE0F} 2026] --> B[Done]",
            &opts,
            2.0,
        );
        assert!(plain.is_ok(), "plain copyright failed: {plain:?}");
        assert!(
            with_vs16.is_ok(),
            "copyright + U+FE0F variation selector must not fail: {with_vs16:?}"
        );

        // Uncovered CJK fails in strict mode, succeeds in lenient mode under a distinct cache key.
        let cjk = "flowchart LR\n  A[中文] --> B[Done]";
        assert!(matches!(
            engine.render_mermaid_rgba(cjk, &opts, 2.0),
            Err(PreviewError::MissingGlyphFont(_))
        ));
        let lenient = engine
            .render_mermaid_rgba_lenient(cjk, &opts, 2.0)
            .expect("lenient mode must render available glyphs");
        assert!(lenient.count_non_transparent_pixels() > 0);
    }

    #[cfg(all(
        feature = "mermaid",
        feature = "math",
        feature = "typst",
        feature = "svg-text"
    ))]
    #[test]
    fn preview_cache_key_separates_domains_prevents_concat_collisions_and_normalizes_neg_zero() {
        let m_opts = MermaidOptions {
            diagram_id: Some("ab".to_string()),
            viewbox_padding: 0.0,
            ..MermaidOptions::default()
        };
        let m_opts_split = MermaidOptions {
            diagram_id: Some("a".to_string()),
            viewbox_padding: 0.0,
            ..MermaidOptions::default()
        };
        let m_opts_none = MermaidOptions {
            diagram_id: None,
            viewbox_padding: 0.0,
            ..MermaidOptions::default()
        };
        let m_opts_empty = MermaidOptions {
            diagram_id: Some(String::new()),
            viewbox_padding: 0.0,
            ..MermaidOptions::default()
        };
        let m_opts_neg_zero = MermaidOptions {
            diagram_id: Some("ab".to_string()),
            viewbox_padding: -0.0,
            ..MermaidOptions::default()
        };

        let k_mermaid = mermaid_cache_key(false, &m_opts, 0, 1.0, "c");
        let k_mermaid_split = mermaid_cache_key(false, &m_opts_split, 0, 1.0, "bc");
        assert_ne!(k_mermaid, k_mermaid_split);
        assert_ne!(
            mermaid_cache_key(false, &m_opts_none, 0, 1.0, "a"),
            mermaid_cache_key(false, &m_opts_empty, 0, 1.0, "a")
        );
        assert_eq!(
            mermaid_cache_key(false, &m_opts, 0, 0.0, "c"),
            mermaid_cache_key(false, &m_opts_neg_zero, 0, -0.0, "c")
        );

        let math_a = MathRenderOptions {
            color_css: "#00a".to_string(),
            padding_pt: 0.0,
            ..MathRenderOptions::default()
        };
        let math_b = MathRenderOptions {
            color_css: "#00".to_string(),
            padding_pt: 0.0,
            ..MathRenderOptions::default()
        };
        let math_neg_zero = MathRenderOptions {
            color_css: "#00a".to_string(),
            padding_pt: -0.0,
            ..MathRenderOptions::default()
        };
        let k_latex = latex_rgba_cache_key(0, &math_a, 1.0, "bc");
        let k_latex_split = latex_rgba_cache_key(0, &math_b, 1.0, "abc");
        assert_ne!(k_latex, k_latex_split);
        assert_eq!(
            latex_rgba_cache_key(0, &math_a, 0.0, "bc"),
            latex_rgba_cache_key(0, &math_neg_zero, -0.0, "bc")
        );

        let doc_hash = hash_typst_source("c");
        let k_typst = typst_rgba_cache_key(doc_hash, PreviewDate::DEFAULT, 0, 0, 0, 1.0);
        assert_eq!(
            typst_rgba_cache_key(doc_hash, PreviewDate::DEFAULT, 0, 0, 0, 0.0),
            typst_rgba_cache_key(doc_hash, PreviewDate::DEFAULT, 0, 0, 0, -0.0)
        );
        assert_ne!(k_mermaid, k_latex);
        assert_ne!(k_mermaid, k_typst);
        assert_ne!(k_latex, k_typst);
        assert_eq!(k_mermaid.as_bytes().len(), 32);

        // Single-bit flip avalanche across all 4 output 64-bit lanes (multi-block + tail).
        let base_payload = vec![0x5Au8; 197];
        let mut base_hasher = FastKeyHasher::new(b"preview:v1:avalanche");
        base_hasher.update_bytes(&base_payload);
        let base_digest = base_hasher.finish();
        for flip_pos in [0usize, 8, 16, 24, 63, 128, 196] {
            let mut mutated = base_payload.clone();
            mutated[flip_pos] ^= 1 << (flip_pos % 8);
            let mut h = FastKeyHasher::new(b"preview:v1:avalanche");
            h.update_bytes(&mutated);
            let digest = h.finish();
            let mut total_diff_bits = 0u32;
            for lane in 0..4 {
                let a =
                    u64::from_le_bytes(base_digest[lane * 8..(lane + 1) * 8].try_into().unwrap());
                let b = u64::from_le_bytes(digest[lane * 8..(lane + 1) * 8].try_into().unwrap());
                assert_ne!(
                    a, b,
                    "flip at byte {flip_pos} must diffuse into lane {lane}"
                );
                total_diff_bits += (a ^ b).count_ones();
            }
            assert!(
                total_diff_bits >= 64,
                "expected strong 256-bit avalanche for flip at {flip_pos}, got {total_diff_bits} bits"
            );
        }
    }

    #[cfg(feature = "math")]
    #[test]
    fn render_latex_rgba_caches_bytes_and_bounds_latex_metrics_across_eviction_clear_and_fonts() {
        let mut engine = PreviewEngine::new(CacheLimits {
            max_entries: 2,
            max_bytes: 4 * 1024 * 1024,
        });
        let opts = MathRenderOptions {
            mode: MathDisplayMode::Display,
            font_size_pt: 18.0,
            padding_pt: 2.0,
            color_css: "#111111".to_string(),
        };

        // Cold miss vs warm hit: exact byte-for-byte equivalence and shared Arc reuse.
        let cold = engine
            .render_latex_rgba(r"\frac{a+b}{c}", &opts, 2.0)
            .unwrap();
        let warm = engine
            .render_latex_rgba(r"\frac{a+b}{c}", &opts, 2.0)
            .unwrap();
        assert_eq!(cold, warm);
        assert_eq!(engine.cache.len(), 1);
        assert_eq!(engine.latex_metrics.len(), 1);

        let (w1, a1, d1, arc1) = engine
            .render_latex_rgba_arc(r"\frac{a+b}{c}", &opts, 2.0)
            .unwrap();
        let (w2, a2, d2, arc2) = engine
            .render_latex_rgba_arc(r"\frac{a+b}{c}", &opts, 2.0)
            .unwrap();
        assert_eq!((w1, a1, d1), (w2, a2, d2));
        assert!(Arc::ptr_eq(&arc1, &arc2));
        assert_eq!(cold.image, *arc1);

        // LRU eviction under max_entries = 2 keeps latex_metrics.len() <= cache.len().
        for formula in [r"x^2 + y^2", r"\sum_{i=1}^{n} i", r"\int_0^1 x\,dx"] {
            let _ = engine.render_latex_rgba_arc(formula, &opts, 2.0).unwrap();
            assert!(engine.latex_metrics.len() <= engine.cache.len());
            assert!(engine.cache.len() <= 2);
        }

        // External cache_mut().clear() must prune stale metrics on subsequent render.
        engine.cache_mut().clear();
        assert_eq!(engine.cache.len(), 0);
        let _ = engine
            .render_latex_rgba_arc(r"E = mc^2", &opts, 2.0)
            .unwrap();
        assert_eq!(engine.cache.len(), 1);
        assert!(engine.latex_metrics.len() <= engine.cache.len());

        // register_font clears latex_metrics and invalidates the cached Arc.
        let (_, _, _, before_font) = engine
            .render_latex_rgba_arc(r"E = mc^2", &opts, 2.0)
            .unwrap();
        let latin = typst_assets::fonts().next().expect("typst bundled font");
        engine.register_font(latin.to_vec()).unwrap();
        assert_eq!(engine.latex_metrics.len(), 0);
        assert_eq!(engine.cache.len(), 0);
        let (_, _, _, after_font) = engine
            .render_latex_rgba_arc(r"E = mc^2", &opts, 2.0)
            .unwrap();
        assert!(!Arc::ptr_eq(&before_font, &after_font));

        // Oversized budget skip must not leak into latex_metrics.
        let mut tiny = PreviewEngine::new(CacheLimits {
            max_entries: 4,
            max_bytes: 16,
        });
        let skipped = tiny
            .render_latex_rgba(r"\sqrt{x^2 + 1}", &opts, 2.0)
            .unwrap();
        assert!(skipped.image.byte_len() > 16);
        assert_eq!(tiny.cache.len(), 0);
        assert_eq!(tiny.latex_metrics.len(), 0);
    }

    #[cfg(all(feature = "typst", feature = "svg-text"))]
    #[test]
    fn compile_typst_page_rgba_reuses_cache_and_invalidates_on_inputs_and_font_changes() {
        let mut engine = PreviewEngine::default();
        let mut fonts = typst_assets::fonts();
        let font_a = fonts.next().expect("font a").to_vec();
        let font_b = fonts.next().expect("font b").to_vec();
        engine.register_font(font_a).unwrap();
        engine
            .register_typst_file("snippet.typ", b"#let label = [Version A]")
            .unwrap();

        let source = r#"
#import "snippet.typ": label
#set page(width: 140pt, height: 60pt, margin: 4pt)
#label - Page 1
#pagebreak()
#label - Page 2
"#;
        let date = PreviewDate::new(2026, 3, 10);

        // Single-page SVG helper matches full compile_typst_pages byte-for-byte.
        let all_pages = engine.compile_typst_pages(source, date).unwrap();
        assert_eq!(all_pages.len(), 2);
        for (idx, expected) in all_pages.iter().enumerate() {
            let (count, single) = engine
                .compile_typst_page_svg_with_count(source, date, idx)
                .unwrap();
            assert_eq!(count, 2);
            assert_eq!(single, *expected);
        }
        assert!(matches!(
            engine.compile_typst_page_svg_with_count(source, date, 2),
            Err(PreviewError::PageOutOfRange {
                index: 2,
                page_count: 2
            })
        ));

        // Repeated RGBA render hits pixel cache with the same Arc.
        let p0_cold = engine
            .compile_typst_page_rgba(source, date, 0, 2.0)
            .unwrap();
        let p0_hit = engine
            .compile_typst_page_rgba(source, date, 0, 2.0)
            .unwrap();
        assert!(Arc::ptr_eq(&p0_cold, &p0_hit));

        // Updating virtual Typst input bumps typst_inputs_generation and invalidates pixel cache.
        engine
            .register_typst_file("snippet.typ", b"#let label = [Version B]")
            .unwrap();
        let p0_updated = engine
            .compile_typst_page_rgba(source, date, 0, 2.0)
            .unwrap();
        assert!(!Arc::ptr_eq(&p0_cold, &p0_updated));
        assert_ne!(p0_cold.sha256(), p0_updated.sha256());

        // Registering a new font bumps font_generation and invalidates pixel cache.
        engine.register_font(font_b).unwrap();
        let p0_after_font = engine
            .compile_typst_page_rgba(source, date, 0, 2.0)
            .unwrap();
        assert!(!Arc::ptr_eq(&p0_updated, &p0_after_font));
    }
}
