mod font_fallbacks;
mod font_features;
mod line;
mod line_layout;
mod line_wrapper;

pub use font_fallbacks::*;
pub use font_features::*;
pub use line::*;
pub use line_layout::*;
pub use line_wrapper::*;
use serde::{Deserialize, Serialize};

use crate::collections::{FxHashMap, FxHashSet};
use crate::{
    Bounds, DevicePixels, Hsla, Pixels, PlatformTextSystem, Point, Result, SharedString, Size,
    StrikethroughStyle, TextRenderingMode, UnderlineStyle, px,
};
use anyhow::Context as _;
use core::fmt;
use derive_more::{Add, Deref, FromStr, Sub};
use itertools::Itertools;
use parking_lot::{Mutex, RwLock, RwLockUpgradableReadGuard};
use smallvec::{SmallVec, smallvec};
use std::{
    borrow::Cow,
    cell::Cell,
    cmp,
    collections::VecDeque,
    fmt::{Debug, Display, Formatter},
    hash::{Hash, Hasher},
    ops::{Deref, DerefMut, Range},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

/// An opaque identifier for a specific font.
#[derive(Hash, PartialEq, Eq, Clone, Copy, Debug)]
#[repr(C)]
pub struct FontId(pub usize);

/// A font resolved for one text system and one version of its font set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedFont {
    id: FontId,
    system_id: u64,
    generation: usize,
}

/// An opaque identifier for a specific font family.
#[derive(Hash, PartialEq, Eq, Clone, Copy, Debug)]
pub struct FontFamilyId(pub usize);

/// Number of subpixel glyph variants along the X axis.
pub const SUBPIXEL_VARIANTS_X: u8 = 4;

/// Number of subpixel glyph variants along the Y axis.
pub const SUBPIXEL_VARIANTS_Y: u8 = 1;

// Leave enough room below the underline for its stroke while keeping it below the baseline.
const UNDERLINE_DESCENT_OFFSET_FACTOR: f32 = 0.618;

/// Returns the vertical offset used to paint an underline within a line.
pub fn underline_y_offset(line_height: Pixels, ascent: Pixels, descent: Pixels) -> Pixels {
    let padding_top = (line_height - ascent - descent) / 2.;
    padding_top + ascent + descent * UNDERLINE_DESCENT_OFFSET_FACTOR
}

const MAX_REPORTED_MISSING_GLYPHS: usize = 1024;

/// The spacing behavior required of a fallback font.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FallbackFontClass {
    /// A proportionally spaced fallback font.
    Proportional,
    /// A fixed-width fallback font.
    Monospace,
}

/// A grapheme cluster that could not be represented by any available font.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MissingGlyph {
    grapheme: SharedString,
    font_class: FallbackFontClass,
}

impl MissingGlyph {
    /// Creates a missing-glyph report.
    pub fn new(grapheme: SharedString, font_class: FallbackFontClass) -> Self {
        Self {
            grapheme,
            font_class,
        }
    }

    /// Returns the unresolved grapheme cluster.
    pub fn grapheme(&self) -> &str {
        &self.grapheme
    }

    /// Returns the spacing behavior required of a fallback font.
    pub fn font_class(&self) -> FallbackFontClass {
        self.font_class
    }
}

/// Accepts missing glyphs detected by a platform text system.
pub trait MissingGlyphSink: Send + Sync {
    /// Reports grapheme clusters that exhausted font fallback.
    fn report(&self, missing_glyphs: Vec<MissingGlyph>);
}

#[derive(Default)]
struct MissingGlyphState {
    reported: FxHashSet<MissingGlyph>,
    reported_order: VecDeque<MissingGlyph>,
    generation: usize,
}

impl MissingGlyphState {
    fn reset(&mut self, generation: usize) {
        self.reported.clear();
        self.reported_order.clear();
        self.generation = generation;
    }
}

struct QueuedMissingGlyph {
    generation: usize,
    missing_glyph: MissingGlyph,
}

/// Collects missing-glyph reports without invoking application code during layout.
struct MissingGlyphReporter {
    generation: Arc<AtomicUsize>,
    sender: async_channel::Sender<QueuedMissingGlyph>,
}

impl MissingGlyphSink for MissingGlyphReporter {
    fn report(&self, missing_glyphs: Vec<MissingGlyph>) {
        if self.sender.is_closed() {
            return;
        }

        let generation = self.generation.load(Ordering::Acquire);
        // Repetitions within a line must not fill the queue before its other
        // missing glyphs. Cross-report deduplication belongs to the receiver.
        for missing_glyph in missing_glyphs.into_iter().unique() {
            let queued = QueuedMissingGlyph {
                generation,
                missing_glyph,
            };
            if self.sender.try_send(queued).is_err() {
                break;
            }
        }
    }
}

impl MissingGlyphReporter {
    fn reset(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

/// Receives batches of grapheme clusters that exhausted font fallback.
pub(crate) struct MissingGlyphReceiver {
    state: MissingGlyphState,
    generation: Arc<AtomicUsize>,
    receiver: async_channel::Receiver<QueuedMissingGlyph>,
}

impl MissingGlyphReceiver {
    /// Waits until at least one new missing glyph has been observed.
    ///
    /// # Errors
    ///
    /// Returns [`async_channel::RecvError`] if the reporting channel is closed.
    pub(crate) async fn recv(
        &mut self,
    ) -> std::result::Result<Vec<MissingGlyph>, async_channel::RecvError> {
        loop {
            let queued = self.receiver.recv().await?;
            let mut missing_glyphs = Vec::new();
            for queued in std::iter::once(queued)
                .chain(std::iter::from_fn(|| self.receiver.try_recv().ok()))
                .take(MAX_REPORTED_MISSING_GLYPHS)
            {
                let generation = self.generation.load(Ordering::Acquire);
                if self.state.generation != generation {
                    self.state.reset(generation);
                    missing_glyphs.clear();
                }
                if queued.generation != generation
                    || !self.state.reported.insert(queued.missing_glyph.clone())
                {
                    continue;
                }
                self.state
                    .reported_order
                    .push_back(queued.missing_glyph.clone());
                missing_glyphs.push(queued.missing_glyph);
                if self.state.reported.len() > MAX_REPORTED_MISSING_GLYPHS
                    && let Some(expired) = self.state.reported_order.pop_front()
                {
                    self.state.reported.remove(&expired);
                }
            }
            if !missing_glyphs.is_empty() {
                return Ok(missing_glyphs);
            }
            // A producer can keep refilling the queue with already-reported
            // glyphs. Bound work per poll even when every report is filtered out.
            let mut yielded = false;
            std::future::poll_fn(|cx| {
                if std::mem::replace(&mut yielded, true) {
                    std::task::Poll::Ready(())
                } else {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                }
            })
            .await;
        }
    }
}

impl Drop for MissingGlyphReceiver {
    fn drop(&mut self) {
        self.receiver.close();
        while self.receiver.try_recv().is_ok() {}
    }
}

static NEXT_TEXT_SYSTEM_ID: AtomicU64 = AtomicU64::new(1);

/// The GPUI text rendering sub system.
pub struct TextSystem {
    id: u64,
    pub(crate) platform_text_system: Arc<dyn PlatformTextSystem>,
    pub(crate) font_ids_by_font: RwLock<FxHashMap<Font, CachedFont>>,
    font_metrics: RwLock<FxHashMap<FontId, FontMetrics>>,
    raster_bounds: RwLock<FxHashMap<RenderGlyphParams, Bounds<DevicePixels>>>,
    wrapper_pool: Mutex<FxHashMap<FontIdWithSize, Vec<CharWidthCache>>>,
    pub(crate) fallback_font_stack: SmallVec<[Font; 2]>,
    font_generation: Arc<AtomicUsize>,
    missing_glyph_reporter: Arc<MissingGlyphReporter>,
    missing_glyph_receiver: Mutex<Option<MissingGlyphReceiver>>,
}

#[derive(Clone)]
pub(crate) enum CachedFont {
    Direct(FontId),
    Fallback(FontId),
    Missing(Arc<anyhow::Error>),
}

impl TextSystem {
    /// Create a new TextSystem with the given platform text system.
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>) -> Self {
        let (sender, receiver) = async_channel::bounded(MAX_REPORTED_MISSING_GLYPHS);
        let missing_glyph_generation = Arc::<AtomicUsize>::default();
        TextSystem {
            id: NEXT_TEXT_SYSTEM_ID.fetch_add(1, Ordering::Relaxed),
            platform_text_system,
            font_metrics: RwLock::default(),
            raster_bounds: RwLock::default(),
            font_ids_by_font: RwLock::default(),
            wrapper_pool: Mutex::default(),
            fallback_font_stack: smallvec![
                // TODO: Remove this when Linux have implemented setting fallbacks.
                font(".ZedMono"),
                font(".ZedSans"),
                font("Helvetica"),
                font("Segoe UI"),     // Windows
                font("Ubuntu"),       // Gnome (Ubuntu)
                font("Adwaita Sans"), // Gnome 47
                font("Cantarell"),    // Gnome
                font("Noto Sans"),    // KDE
                font("DejaVu Sans"),
                font("Arial"), // macOS, Windows
            ],
            font_generation: Arc::default(),
            missing_glyph_reporter: Arc::new(MissingGlyphReporter {
                generation: missing_glyph_generation.clone(),
                sender,
            }),
            missing_glyph_receiver: Mutex::new(Some(MissingGlyphReceiver {
                state: MissingGlyphState::default(),
                generation: missing_glyph_generation,
                receiver,
            })),
        }
    }

    /// Get sorted, unique font family names available to the platform text system.
    ///
    /// Includes fonts registered with [`Self::add_fonts`].
    pub fn all_font_names(&self) -> Vec<String> {
        let mut names = self.platform_text_system.all_font_names();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Get font families and their full font names for search.
    ///
    /// A family can occur more than once when it has multiple font faces.
    pub fn font_families_with_full_names(&self) -> Vec<(String, Option<String>)> {
        self.platform_text_system.font_families_with_full_names()
    }

    /// Add a font's data to the text system.
    ///
    /// Cached font resolution and line layouts are invalidated after installation.
    /// Layouts already in progress may complete against the previous font set.
    pub fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.platform_text_system.add_fonts(fonts)?;
        self.font_ids_by_font.write().clear();
        self.missing_glyph_reporter.reset();
        self.font_generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Returns a counter that increments whenever [`Self::add_fonts`] updates the font set.
    pub fn font_generation(&self) -> usize {
        self.font_generation.load(Ordering::Acquire)
    }

    /// Returns the text system identity and the current font generation.
    pub fn font_cache_key(&self) -> (u64, usize) {
        (self.id, self.font_generation())
    }

    /// Resolves the specified font, falling back to the default font stack if
    /// the font fails to load.
    ///
    /// # Panics
    ///
    /// Panics if the font and none of the fallbacks can be resolved.
    pub fn resolve_font(&self, font: &Font) -> FontId {
        crate::fast::text::resolve_font(self, font)
    }

    /// Resolve a font for reuse while the font set for this text system stays unchanged.
    pub fn resolve_font_handle(&self, font: &Font) -> Option<ResolvedFont> {
        let (system_id, generation) = self.font_cache_key();
        let id = self.resolve_font(font);
        (self.font_cache_key() == (system_id, generation)).then_some(ResolvedFont {
            id,
            system_id,
            generation,
        })
    }

    /// Prewarm any system font caches needed to shape text.
    ///
    /// This may be expensive, so callers should generally invoke it on a
    /// background executor. Missing entries are still populated on demand by
    /// the normal shaping path.
    pub fn prewarm_fonts(&self, fonts: &[Font]) {
        let mut font_ids = SmallVec::<[FontId; 8]>::new();
        for font in fonts {
            let font_id = self.resolve_font(font);
            if !font_ids.contains(&font_id) {
                font_ids.push(font_id);
            }
        }
        self.platform_text_system.prewarm_fonts(&font_ids);
    }

    /// Get the bounding box for the given font and font size.
    /// A font's bounding box is the smallest rectangle that could enclose all glyphs
    /// in the font. superimposed over one another.
    pub fn bounding_box(&self, font_id: FontId, font_size: Pixels) -> Bounds<Pixels> {
        self.read_metrics(font_id, |metrics| metrics.bounding_box(font_size))
    }

    /// Get the typographic bounds for the given character, in the given font and size.
    pub fn typographic_bounds(
        &self,
        font_id: FontId,
        font_size: Pixels,
        character: char,
    ) -> Result<Bounds<Pixels>> {
        let glyph_id = self
            .platform_text_system
            .glyph_for_char(font_id, character)
            .with_context(|| format!("glyph not found for character '{character}'"))?;
        let bounds = self
            .platform_text_system
            .typographic_bounds(font_id, glyph_id)?;
        Ok(self.read_metrics(font_id, |metrics| {
            (bounds / metrics.units_per_em as f32 * font_size.0).map(px)
        }))
    }

    /// Get the advance width for the given character, in the given font and size.
    pub fn advance(&self, font_id: FontId, font_size: Pixels, ch: char) -> Result<Size<Pixels>> {
        let glyph_id = self
            .platform_text_system
            .glyph_for_char(font_id, ch)
            .with_context(|| format!("glyph not found for character '{ch}'"))?;
        let result = self.platform_text_system.advance(font_id, glyph_id)?
            / self.units_per_em(font_id) as f32;

        Ok(result * font_size)
    }

    // Consider removing this?
    /// Returns the shaped layout width of for the given character, in the given font and size.
    pub fn layout_width(&self, font_id: FontId, font_size: Pixels, ch: char) -> Pixels {
        let mut buf = [0; 4];
        let s = ch.encode_utf8(&mut buf);
        let runs = [FontRun {
            len: s.len(),
            font_id,
        }];
        self.platform_text_system
            .layout_line(s, font_size, &runs)
            .width
    }

    /// Returns the width of an `em`.
    ///
    /// Uses the width of the `m` character in the given font and size.
    pub fn em_width(&self, font_id: FontId, font_size: Pixels) -> Result<Pixels> {
        crate::fast::em_metrics::em_width(self, font_id, font_size)
    }

    /// Returns the advance width of an `em`.
    ///
    /// Uses the advance width of the `m` character in the given font and size.
    pub fn em_advance(&self, font_id: FontId, font_size: Pixels) -> Result<Pixels> {
        crate::fast::em_metrics::em_advance(self, font_id, font_size)
    }

    /// Get the number of font size units per 'em square',
    /// Per MDN: "an abstract square whose height is the intended distance between
    /// lines of type in the same type size"
    pub fn units_per_em(&self, font_id: FontId) -> u32 {
        self.read_metrics(font_id, |metrics| metrics.units_per_em)
    }

    /// Get the height of a capital letter in the given font and size.
    pub fn cap_height(&self, font_id: FontId, font_size: Pixels) -> Pixels {
        self.read_metrics(font_id, |metrics| metrics.cap_height(font_size))
    }

    /// Get the height of the x character in the given font and size.
    pub fn x_height(&self, font_id: FontId, font_size: Pixels) -> Pixels {
        self.read_metrics(font_id, |metrics| metrics.x_height(font_size))
    }

    /// Get the recommended distance from the baseline for the given font
    pub fn ascent(&self, font_id: FontId, font_size: Pixels) -> Pixels {
        self.read_metrics(font_id, |metrics| metrics.ascent(font_size))
    }

    /// Get the recommended distance below the baseline for the given font,
    /// in single spaced text.
    pub fn descent(&self, font_id: FontId, font_size: Pixels) -> Pixels {
        self.read_metrics(font_id, |metrics| metrics.descent(font_size))
    }

    /// Get the recommended additional space between lines for the given font.
    pub fn line_gap(&self, font_id: FontId, font_size: Pixels) -> Pixels {
        self.read_metrics(font_id, |metrics| metrics.line_gap(font_size))
    }

    /// Get the recommended baseline offset for the given font and line height.
    pub fn baseline_offset(
        &self,
        font_id: FontId,
        font_size: Pixels,
        line_height: Pixels,
    ) -> Pixels {
        let (a, d) = (
            self.ascent(font_id, font_size),
            self.descent(font_id, font_size),
        );
        (line_height - a - d) / 2. + a
    }

    fn read_metrics<T>(&self, font_id: FontId, read: impl FnOnce(&FontMetrics) -> T) -> T {
        let lock = self.font_metrics.upgradable_read();
        if let Some(metrics) = lock.get(&font_id) {
            return read(metrics);
        }
        let mut lock = RwLockUpgradableReadGuard::upgrade(lock);
        read(
            lock.entry(font_id)
                .or_insert_with(|| self.platform_text_system.font_metrics(font_id)),
        )
    }

    /// Returns a handle to a line wrapper, for the given font and font size.
    pub fn line_wrapper(self: &Arc<Self>, font: Font, font_size: Pixels) -> LineWrapperHandle {
        let font_id = self.resolve_font(&font);
        let key = FontIdWithSize { font_id, font_size };
        let widths = self
            .wrapper_pool
            .lock()
            .entry(key)
            .or_default()
            .pop()
            .unwrap_or_default();
        LineWrapperHandle {
            wrapper: Some(LineWrapper::new(font_id, font_size, self.clone(), widths)),
            text_system: self.clone(),
        }
    }

    /// Get the rasterized size and location of a specific, rendered glyph.
    pub(crate) fn raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let raster_bounds = self.raster_bounds.upgradable_read();
        if let Some(&bounds) = raster_bounds.get(params) {
            return Ok(bounds);
        }
        let bounds = self.platform_text_system.glyph_raster_bounds(params)?;
        RwLockUpgradableReadGuard::upgrade(raster_bounds).insert(params.clone(), bounds);
        Ok(bounds)
    }

    pub(crate) fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        let raster_bounds = self.raster_bounds(params)?;
        self.platform_text_system
            .rasterize_glyph(params, raster_bounds)
    }

    /// Returns the dilation level to use for a glyph painted in the given color.
    pub(crate) fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        self.platform_text_system.glyph_dilation_for_color(color)
    }

    /// Returns the text rendering mode recommended by the platform for the given font and size.
    /// The return value will never be [`TextRenderingMode::PlatformDefault`].
    pub(crate) fn recommended_rendering_mode(
        &self,
        font_id: FontId,
        font_size: Pixels,
    ) -> TextRenderingMode {
        self.platform_text_system
            .recommended_rendering_mode(font_id, font_size)
    }

    pub(crate) fn resolve_font_uncached(&self, font: &Font) -> FontId {
        let mut font_error = None;
        let font_id = {
            let mut font_ids = self.font_ids_by_font.upgradable_read();
            if let Some(CachedFont::Direct(font_id) | CachedFont::Fallback(font_id)) =
                font_ids.get(font)
            {
                return *font_id;
            }

            let mut lookup_font = |candidate: &Font| {
                let cached = if let Some(cached) = font_ids.get(candidate) {
                    cached.clone()
                } else {
                    let cached = match self.platform_text_system.font_id(candidate) {
                        Ok(font_id) => CachedFont::Direct(font_id),
                        Err(error) => CachedFont::Missing(Arc::new(error)),
                    };
                    font_ids.with_upgraded(|font_ids| {
                        font_ids.insert(candidate.clone(), cached.clone());
                    });
                    cached
                };
                match cached {
                    CachedFont::Direct(font_id) => Some(font_id),
                    CachedFont::Fallback(_) => None,
                    CachedFont::Missing(error) => {
                        if candidate == font {
                            font_error = Some(error);
                        }
                        None
                    }
                }
            };

            if let Some(font_id) = lookup_font(font) {
                Some(font_id)
            } else {
                let candidate = |family: &str| Font {
                    family: SharedString::from(family.to_owned()),
                    fallbacks: None,
                    ..font.clone()
                };
                let font_id = font
                    .fallbacks
                    .as_ref()
                    .and_then(|fb| {
                        fb.fallback_list()
                            .iter()
                            .find_map(|f| lookup_font(&candidate(f)))
                    })
                    .or_else(|| self.fallback_font_stack.iter().find_map(&mut lookup_font))
                    .or_else(|| {
                        self.platform_text_system
                            .all_font_names()
                            .into_iter()
                            .find_map(|f| lookup_font(&candidate(&f)))
                    });
                if let Some(font_id) = font_id {
                    font_ids.with_upgraded(|m| {
                        m.insert(font.clone(), CachedFont::Fallback(font_id));
                    });
                }
                font_id
            }
        };
        if let Some(error) = font_error {
            log::warn!("failed to load font {font:?}: {error:#}");
        }
        font_id.unwrap_or_else(|| {
            let stack = self
                .fallback_font_stack
                .iter()
                .map(|f| &f.family)
                .join(", ");
            panic!(
                "failed to resolve font '{}' or any of the fallbacks: {stack}",
                font.family
            );
        })
    }
}

/// The GPUI text layout subsystem.
#[derive(Deref)]
pub struct WindowTextSystem {
    pub(crate) line_layout_cache: LineLayoutCache,
    font_runs_buffer: Cell<Vec<FontRun>>,
    #[deref]
    text_system: Arc<TextSystem>,
}

impl WindowTextSystem {
    /// Create a new WindowTextSystem with the given TextSystem.
    pub fn new(text_system: Arc<TextSystem>) -> Self {
        Self {
            line_layout_cache: LineLayoutCache::new(
                text_system.platform_text_system.clone(),
                text_system.font_generation.clone(),
            ),
            font_runs_buffer: Cell::default(),
            text_system,
        }
    }

    pub(crate) fn layout_index(&self) -> LineLayoutIndex {
        self.line_layout_cache.layout_index()
    }

    pub(crate) fn reuse_layouts(&self, index: Range<LineLayoutIndex>) {
        self.line_layout_cache.reuse_layouts(index)
    }

    pub(crate) fn truncate_layouts(&self, index: LineLayoutIndex) {
        self.line_layout_cache.truncate_layouts(index)
    }

    /// Shape the given line, at the given font_size, for painting to the screen.
    /// Subsets of the line can be styled independently with the `runs` parameter.
    ///
    /// Note that this method can only shape a single line of text. It will panic
    /// if the text contains newlines. If you need to shape multiple lines of text,
    /// use [`Self::shape_text`] instead.
    pub fn shape_line(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        force_width: Option<Pixels>,
    ) -> ShapedLine {
        let layout = self.layout_line(&text, font_size, runs, force_width);
        Self::paintable_line(text, layout, runs)
    }

    /// Shape a single line with an explicit UAX #9 paragraph base direction.
    pub fn shape_line_with_direction(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        force_width: Option<Pixels>,
        base_direction: BaseDirection,
    ) -> ShapedLine {
        let layout =
            self.layout_line_with_direction(&text, font_size, runs, force_width, base_direction);
        Self::paintable_line(text, layout, runs)
    }

    /// Shape a single line with an explicit UAX #9 paragraph base direction.
    ///
    /// Allocates a [`SharedString`] only on a line cache miss.
    pub fn shape_line_borrowed_with_direction(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        runs: &[TextRun],
        force_width: Option<Pixels>,
        base_direction: BaseDirection,
    ) -> ShapedLine {
        let font_runs = self.font_runs(runs);
        let (text, layout) = self.line_layout_cache.layout_line_with_text(
            text,
            font_size,
            &font_runs,
            force_width,
            base_direction,
        );
        self.font_runs_buffer.set(font_runs);
        Self::paintable_line(text, layout, runs)
    }

    /// Layout the given line of text with an explicit UAX #9 paragraph base direction.
    pub fn layout_line_with_direction<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[TextRun],
        force_width: Option<Pixels>,
        base_direction: BaseDirection,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let font_runs = self.font_runs(runs);
        let layout = self.line_layout_cache.layout_line_with_direction(
            text,
            font_size,
            &font_runs,
            force_width,
            base_direction,
        );
        self.font_runs_buffer.set(font_runs);
        layout
    }

    fn push_decoration_run(
        last: Option<&mut DecorationRun>,
        run: &TextRun,
        len: u32,
    ) -> Option<DecorationRun> {
        if let Some(last) = last
            && last.color == run.color
            && last.underline == run.underline
            && last.strikethrough == run.strikethrough
            && last.background_color == run.background_color
        {
            last.len += len;
            return None;
        }
        Some(DecorationRun {
            len,
            color: run.color,
            background_color: run.background_color,
            underline: run.underline,
            strikethrough: run.strikethrough,
        })
    }

    fn count_extra_decoration_runs(first: &TextRun, tail: &[TextRun]) -> usize {
        let mut count = 1;
        let mut last = first;
        for run in tail {
            if last.color != run.color
                || last.underline != run.underline
                || last.strikethrough != run.strikethrough
                || last.background_color != run.background_color
            {
                count += 1;
                last = run;
            }
        }
        count
    }

    fn paintable_line(text: SharedString, layout: Arc<LineLayout>, runs: &[TextRun]) -> ShapedLine {
        debug_assert!(!text.contains('\n'), "text argument cannot have newlines");
        let mut decoration_runs = SmallVec::<[DecorationRun; 1]>::new();
        for (index, run) in runs.iter().enumerate() {
            if let Some(next) =
                Self::push_decoration_run(decoration_runs.last_mut(), run, run.len as u32)
            {
                if decoration_runs.len() == 1 {
                    let extra = Self::count_extra_decoration_runs(run, &runs[index + 1..]);
                    decoration_runs.reserve_exact(extra);
                }
                decoration_runs.push(next);
            }
        }
        ShapedLine {
            layout,
            text,
            decoration_runs,
        }
    }

    /// Shape a single unadorned run using a font resolved by this text system.
    pub fn shape_resolved_line(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        resolved: ResolvedFont,
        color: Hsla,
        letter_spacing_px: f32,
        base_direction: BaseDirection,
    ) -> Option<ShapedLine> {
        if self.font_cache_key() != (resolved.system_id, resolved.generation) {
            return None;
        }
        let run = FontRun {
            len: text.as_str().len(),
            font_id: resolved.id,
        };
        let (text, layout) = self.line_layout_cache.layout_line_with_generation(
            text,
            font_size,
            &[run],
            base_direction,
            resolved.generation,
        )?;
        Some(Self::plain_line(
            text,
            layout,
            run.len,
            color,
            letter_spacing_px,
        ))
    }

    fn plain_line(
        text: SharedString,
        mut layout: Arc<LineLayout>,
        len: usize,
        color: Hsla,
        letter_spacing_px: f32,
    ) -> ShapedLine {
        debug_assert!(
            !text.as_str().contains('\n'),
            "text argument cannot have newlines"
        );
        if letter_spacing_px != 0.0 {
            Arc::make_mut(&mut layout).apply_letter_spacing(crate::px(letter_spacing_px));
        }
        ShapedLine {
            text,
            layout,
            decoration_runs: SmallVec::from_buf([DecorationRun {
                len: len as u32,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }]),
        }
    }

    /// Shape a paintable line with the given pixel tracking per cluster.
    ///
    /// Allocates a [`SharedString`] only on a line cache miss.
    pub fn shape_line_with_spacing(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        runs: &[TextRun],
        letter_spacing_px: f32,
    ) -> ShapedLine {
        if let [run] = runs
            && run.background_color.is_none()
            && run.underline.is_none()
            && run.strikethrough.is_none()
        {
            let font_run = FontRun {
                len: run.len,
                font_id: self.resolve_font(&run.font),
            };
            let (text, layout) = self.line_layout_cache.layout_line_with_text(
                text,
                font_size,
                &[font_run],
                None,
                BaseDirection::Ltr,
            );
            return Self::plain_line(text, layout, run.len, run.color, letter_spacing_px);
        }
        let mut fonts = self.font_runs_buffer.take();
        fonts.clear();
        for run in runs {
            let font_id = self.resolve_font(&run.font);
            if let Some(last) = fonts.last_mut()
                && last.font_id == font_id
            {
                last.len += run.len;
            } else {
                fonts.push(FontRun {
                    len: run.len,
                    font_id,
                });
            }
        }
        let (text, layout) = self.line_layout_cache.layout_line_with_text(
            text,
            font_size,
            &fonts,
            None,
            BaseDirection::Ltr,
        );
        self.font_runs_buffer.set(fonts);
        let mut line = Self::paintable_line(text, layout, runs);
        if letter_spacing_px != 0.0 {
            Arc::make_mut(&mut line.layout).apply_letter_spacing(crate::px(letter_spacing_px));
        }
        line
    }

    /// Shape a multi line string of text, at the given font_size, for painting to the screen.
    /// Subsets of the text can be styled independently with the `runs` parameter.
    /// If `wrap_width` is provided, the line breaks will be adjusted to fit within the given width.
    pub fn shape_text(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        wrap_width: Option<Pixels>,
        line_clamp: Option<usize>,
    ) -> Result<SmallVec<[WrappedLine; 1]>> {
        self.shape_text_with_direction(
            text,
            font_size,
            runs,
            wrap_width,
            line_clamp,
            crate::BaseDirection::Ltr,
        )
    }

    /// Shape a multi line string of text with an explicit UAX #9 paragraph base direction.
    pub fn shape_text_with_direction(
        &self,
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        wrap_width: Option<Pixels>,
        line_clamp: Option<usize>,
        base_direction: crate::BaseDirection,
    ) -> Result<SmallVec<[WrappedLine; 1]>> {
        let mut runs = runs.iter().filter(|run| run.len > 0).cloned().peekable();
        let mut font_runs = self.font_runs_buffer.take();

        let mut lines = SmallVec::new();
        let max_wrap_lines = line_clamp;
        let mut wrapped_lines = 0;

        let mut process_line = |line_text: SharedString, line_start, line_end| {
            font_runs.clear();

            let mut decoration_runs = crate::fast::text::decoration_runs();
            let mut run_start = line_start;
            while run_start < line_end {
                let Some(run) = runs.peek_mut() else {
                    log::warn!("`TextRun`s do not cover the entire to be shaped text");
                    break;
                };

                let run_len_within_line = cmp::min(line_end - run_start, run.len);
                let next = Self::push_decoration_run(
                    decoration_runs.last_mut(),
                    run,
                    run_len_within_line as u32,
                );
                let decoration_changed = next.is_some();
                decoration_runs.extend(next);

                let font_id = self.resolve_font(&run.font);
                if let Some(font_run) = font_runs.last_mut()
                    && font_id == font_run.font_id
                    && !decoration_changed
                {
                    font_run.len += run_len_within_line;
                } else {
                    font_runs.push(FontRun {
                        len: run_len_within_line,
                        font_id,
                    });
                }

                // Preserve the remainder of the run for the next line
                run.len -= run_len_within_line;
                if run.len == 0 {
                    runs.next();
                }
                run_start += run_len_within_line;
            }

            let layout = self.line_layout_cache.layout_wrapped_line_with_direction(
                &line_text,
                font_size,
                &font_runs,
                wrap_width,
                max_wrap_lines.map(|max| max.saturating_sub(wrapped_lines)),
                base_direction,
            );
            wrapped_lines += if !layout.visual_rows.is_empty() {
                layout.visual_rows.len().saturating_sub(1)
            } else {
                layout.wrap_boundaries.len()
            };

            lines.push(WrappedLine {
                layout,
                decoration_runs,
                text: line_text,
            });

            // Skip `\n` character.
            if let Some(run) = runs.peek_mut() {
                run.len -= 1;
                if run.len == 0 {
                    runs.next();
                }
            }
        };

        let mut split_lines = text.split('\n');

        // Special case single lines to prevent allocating a sharedstring
        if let Some(first_line) = split_lines.next()
            && let Some(second_line) = split_lines.next()
        {
            let mut emit =
                |s: &str, start| process_line(SharedString::new(s), start, start + s.len());
            let mut line_start = 0;
            emit(first_line, line_start);
            line_start += first_line.len() + '\n'.len_utf8();
            emit(second_line, line_start);
            for line_text in split_lines {
                line_start += line_text.len() + '\n'.len_utf8();
                emit(line_text, line_start);
            }
        } else {
            let end = text.len();
            process_line(text, 0, end);
        }

        self.font_runs_buffer.set(font_runs);

        Ok(lines)
    }

    pub(crate) fn finish_frame(&self) {
        self.line_layout_cache.finish_frame()
    }

    /// Layout the given line of text, at the given font_size.
    /// Subsets of the line can be styled independently with the `runs` parameter.
    /// Generally, you should prefer to use [`Self::shape_line`] instead, which
    /// can be painted directly.
    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[TextRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let font_runs = self.font_runs(runs);
        let layout = self
            .line_layout_cache
            .layout_line(text, font_size, &font_runs, force_width);
        self.font_runs_buffer.set(font_runs);
        layout
    }

    fn font_runs(&self, runs: &[TextRun]) -> Vec<FontRun> {
        let mut last_run = None::<&TextRun>;
        let mut font_runs = self.font_runs_buffer.take();
        font_runs.clear();
        for run in runs {
            let same = last_run.is_some_and(|l| {
                l.color == run.color
                    && l.underline == run.underline
                    && l.strikethrough == run.strikethrough
            });
            if !same {
                last_run = Some(run);
            }
            let font_id = self.resolve_font(&run.font);
            if let Some(fr) = font_runs.last_mut()
                && font_id == fr.font_id
                && same
            {
                fr.len += run.len;
            } else {
                font_runs.push(FontRun {
                    len: run.len,
                    font_id,
                });
            }
        }
        font_runs
    }

    /// Returns the shaped layout width of for the given character, in the given font and size.
    pub fn layout_width(&self, font_id: FontId, font_size: Pixels, ch: char) -> Pixels {
        let mut buf = [0; 4];
        let s = ch.encode_utf8(&mut buf);
        let runs = [FontRun {
            len: s.len(),
            font_id,
        }];
        self.line_layout_cache
            .layout_line(s, font_size, &runs, None)
            .width
    }
}

#[derive(Hash, Eq, PartialEq)]
struct FontIdWithSize {
    font_id: FontId,
    font_size: Pixels,
}

/// A handle into the text system, which can be used to compute the wrapped layout of text
pub struct LineWrapperHandle {
    wrapper: Option<LineWrapper>,
    text_system: Arc<TextSystem>,
}

impl Drop for LineWrapperHandle {
    fn drop(&mut self) {
        let w = self.wrapper.take().unwrap();
        let key = FontIdWithSize {
            font_id: w.font_id,
            font_size: w.font_size,
        };
        self.text_system
            .wrapper_pool
            .lock()
            .get_mut(&key)
            .unwrap()
            .push(w.into_char_widths());
    }
}

impl Deref for LineWrapperHandle {
    type Target = LineWrapper;

    fn deref(&self) -> &Self::Target {
        self.wrapper.as_ref().unwrap()
    }
}

impl DerefMut for LineWrapperHandle {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.wrapper.as_mut().unwrap()
    }
}

/// The degree of blackness or stroke thickness of a font. This value ranges from 100.0 to 900.0,
/// with 400.0 as normal.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize, Add, Sub, FromStr)]
#[serde(transparent)]
pub struct FontWeight(pub f32);

impl Display for FontWeight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<f32> for FontWeight {
    fn from(weight: f32) -> Self {
        FontWeight(weight)
    }
}

impl Default for FontWeight {
    #[inline]
    fn default() -> FontWeight {
        FontWeight::NORMAL
    }
}

impl Hash for FontWeight {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u32(u32::from_be_bytes(self.0.to_be_bytes()));
    }
}

impl Eq for FontWeight {}

impl FontWeight {
    /// Thin weight (100), the thinnest value.
    pub const THIN: FontWeight = FontWeight(100.0);
    /// Extra light weight (200).
    pub const EXTRA_LIGHT: FontWeight = FontWeight(200.0);
    /// Light weight (300).
    pub const LIGHT: FontWeight = FontWeight(300.0);
    /// Normal (400).
    pub const NORMAL: FontWeight = FontWeight(400.0);
    /// Medium weight (500, higher than normal).
    pub const MEDIUM: FontWeight = FontWeight(500.0);
    /// Semibold weight (600).
    pub const SEMIBOLD: FontWeight = FontWeight(600.0);
    /// Bold weight (700).
    pub const BOLD: FontWeight = FontWeight(700.0);
    /// Extra-bold weight (800).
    pub const EXTRA_BOLD: FontWeight = FontWeight(800.0);
    /// Black weight (900), the thickest value.
    pub const BLACK: FontWeight = FontWeight(900.0);

    /// All of the font weights, in order from thinnest to thickest.
    pub const ALL: [FontWeight; 9] = [
        Self::THIN,
        Self::EXTRA_LIGHT,
        Self::LIGHT,
        Self::NORMAL,
        Self::MEDIUM,
        Self::SEMIBOLD,
        Self::BOLD,
        Self::EXTRA_BOLD,
        Self::BLACK,
    ];
}

/// Allows italic or oblique faces to be selected.
#[derive(Clone, Copy, Eq, PartialEq, Debug, Hash, Default, Serialize, Deserialize)]
pub enum FontStyle {
    /// A face that is neither italic not obliqued.
    #[default]
    Normal,
    /// A form that is generally cursive in nature.
    Italic,
    /// A typically-sloped version of the regular face.
    Oblique,
}

impl Display for FontStyle {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        Debug::fmt(self, f)
    }
}

/// A styled run of text, for use in [`crate::TextLayout`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TextRun {
    /// A number of utf8 bytes
    pub len: usize,
    /// The font to use for this run.
    pub font: Font,
    /// The color
    pub color: Hsla,
    /// The background color (if any)
    pub background_color: Option<Hsla>,
    /// The underline style (if any)
    pub underline: Option<UnderlineStyle>,
    /// The strikethrough style (if any)
    pub strikethrough: Option<StrikethroughStyle>,
}

#[cfg(all(target_os = "macos", test))]
impl TextRun {
    fn with_len(&self, len: usize) -> Self {
        let mut this = self.clone();
        this.len = len;
        this
    }
}

/// An identifier for a specific glyph, as returned by [`WindowTextSystem::layout_line`].
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[repr(C)]
pub struct GlyphId(pub u32);

/// Parameters for rendering a glyph, used as cache keys for raster bounds.
///
/// This struct identifies a specific glyph rendering configuration including
/// font, size, subpixel positioning, and scale factor. It's used to look up
/// cached raster bounds and sprite atlas entries.
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs)]
pub struct RenderGlyphParams {
    pub font_id: FontId,
    pub glyph_id: GlyphId,
    pub font_size: Pixels,
    pub subpixel_variant: Point<u8>,
    pub scale_factor: f32,
    pub is_emoji: bool,
    pub subpixel_rendering: bool,
    pub dilation: u8,
}

impl Eq for RenderGlyphParams {}

impl Hash for RenderGlyphParams {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.font_id.0.hash(state);
        self.glyph_id.0.hash(state);
        self.font_size.0.to_bits().hash(state);
        self.subpixel_variant.hash(state);
        self.scale_factor.to_bits().hash(state);
        self.is_emoji.hash(state);
        self.subpixel_rendering.hash(state);
        self.dilation.hash(state);
    }
}

/// The configuration details for identifying a specific font.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Font {
    /// The font family name.
    ///
    /// The special name ".SystemUIFont" is used to identify the system UI font, which varies based on platform.
    pub family: SharedString,

    /// The font features to use.
    pub features: FontFeatures,

    /// The fallbacks fonts to use.
    pub fallbacks: Option<FontFallbacks>,

    /// The font weight.
    pub weight: FontWeight,

    /// The font style.
    pub style: FontStyle,
}

impl Default for Font {
    fn default() -> Self {
        font(".SystemUIFont")
    }
}

/// Get a [`Font`] for a given name.
pub fn font(family: impl Into<SharedString>) -> Font {
    Font {
        family: family.into(),
        features: FontFeatures::default(),
        weight: FontWeight::default(),
        style: FontStyle::default(),
        fallbacks: None,
    }
}

impl Font {
    /// Set this Font to be bold
    pub fn bold(mut self) -> Self {
        self.weight = FontWeight::BOLD;
        self
    }

    /// Set this Font to be italic
    pub fn italic(mut self) -> Self {
        self.style = FontStyle::Italic;
        self
    }
}

/// A struct for storing font metrics.
/// It is used to define the measurements of a typeface.
#[derive(Clone, Copy, Debug)]
pub struct FontMetrics {
    /// The number of font units that make up the "em square",
    /// a scalable grid for determining the size of a typeface.
    pub units_per_em: u32,

    /// The vertical distance from the baseline of the font to the top of the glyph covers.
    pub ascent: f32,

    /// The vertical distance from the baseline of the font to the bottom of the glyph covers.
    pub descent: f32,

    /// The recommended additional space to add between lines of type.
    pub line_gap: f32,

    /// The suggested position of the underline.
    pub underline_position: f32,

    /// The suggested thickness of the underline.
    pub underline_thickness: f32,

    /// The height of a capital letter measured from the baseline of the font.
    pub cap_height: f32,

    /// The height of a lowercase x.
    pub x_height: f32,

    /// The outer limits of the area that the font covers.
    /// Corresponds to the xMin / xMax / yMin / yMax values in the OpenType `head` table
    pub bounding_box: Bounds<f32>,
}

impl FontMetrics {
    /// Returns the vertical distance from the baseline of the font to the top of the glyph covers in pixels.
    pub fn ascent(&self, font_size: Pixels) -> Pixels {
        Pixels((self.ascent / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the vertical distance from the baseline of the font to the bottom of the glyph covers in pixels.
    pub fn descent(&self, font_size: Pixels) -> Pixels {
        Pixels((self.descent / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the recommended additional space to add between lines of type in pixels.
    pub fn line_gap(&self, font_size: Pixels) -> Pixels {
        Pixels((self.line_gap / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the suggested position of the underline in pixels.
    pub fn underline_position(&self, font_size: Pixels) -> Pixels {
        Pixels((self.underline_position / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the suggested thickness of the underline in pixels.
    pub fn underline_thickness(&self, font_size: Pixels) -> Pixels {
        Pixels((self.underline_thickness / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the height of a capital letter measured from the baseline of the font in pixels.
    pub fn cap_height(&self, font_size: Pixels) -> Pixels {
        Pixels((self.cap_height / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the height of a lowercase x in pixels.
    pub fn x_height(&self, font_size: Pixels) -> Pixels {
        Pixels((self.x_height / self.units_per_em as f32) * font_size.0)
    }

    /// Returns the outer limits of the area that the font covers in pixels.
    pub fn bounding_box(&self, font_size: Pixels) -> Bounds<Pixels> {
        (self.bounding_box / self.units_per_em as f32 * font_size.0).map(px)
    }
}

/// Maps well-known virtual font names to their concrete equivalents.
#[allow(unused)]
pub fn font_name_with_fallbacks<'a>(name: &'a str, system: &'a str) -> &'a str {
    // Note: the "Zed Plex" fonts were deprecated as we are not allowed to use "Plex"
    // in a derived font name. They are essentially indistinguishable from IBM Plex/Lilex,
    // and so retained here for backward compatibility.
    match name {
        ".SystemUIFont" => system,
        ".ZedSans" | "Zed Plex Sans" => "IBM Plex Sans",
        ".ZedMono" | "Zed Plex Mono" => "Lilex",
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_font_matches_one_run_and_keeps_spacing_out_of_cached_layouts() {
        let platform = Arc::new(StubTextSystem::new(10));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let window = WindowTextSystem::new(text_system.clone());
        let mut font = font("A");
        font.fallbacks = Some(FontFallbacks(Arc::new(vec!["B".into()])));
        let handle = window.resolve_font_handle(&font).unwrap();
        for text in ["", "中文👩‍🔬", "مرحبا (Hello) — שלום!"] {
            for direction in [BaseDirection::Ltr, BaseDirection::Rtl] {
                let run = [TextRun {
                    len: text.len(),
                    font: font.clone(),
                    ..TextRun::default()
                }];
                let shape = |spacing| {
                    window
                        .shape_resolved_line(
                            LineText::Borrowed(text),
                            px(15.0),
                            handle,
                            run[0].color,
                            spacing,
                            direction,
                        )
                        .unwrap()
                };
                let expected = window.shape_line_borrowed_with_direction(
                    LineText::Borrowed(text),
                    px(15.0),
                    &run,
                    None,
                    direction,
                );
                assert_eq!(expected.decoration_runs.len(), 1);
                let before = platform.layout_calls.load(Ordering::Relaxed);
                let zero = shape(0.0);
                assert!(Arc::ptr_eq(&zero.layout, &expected.layout));
                for spacing in [-1.0, 1.0] {
                    let spaced = shape(spacing);
                    assert_eq!(spaced.ascent, expected.ascent);
                    assert_eq!(spaced.descent, expected.descent);
                    assert_eq!(spaced.decoration_runs[0].len as usize, text.len());
                    assert_eq!(spaced.decoration_runs[0].color, run[0].color);
                    assert!(Arc::ptr_eq(&shape(0.0).layout, &zero.layout));
                }
                window.finish_frame();
                assert!(Arc::ptr_eq(&shape(0.0).layout, &zero.layout));
                assert_eq!(platform.layout_calls.load(Ordering::Relaxed), before);
            }
        }
        let no_runs = window.shape_line_with_spacing(LineText::Borrowed(""), px(15.0), &[], 0.0);
        assert!(no_runs.decoration_runs.is_empty());
        let one_run = [TextRun {
            background_color: Some(crate::black()),
            len: 0,
            font,
            ..TextRun::default()
        }];
        let decorated =
            window.shape_line_with_spacing(LineText::Borrowed(""), px(15.0), &one_run, 0.0);
        assert_eq!(
            decorated.decoration_runs[0].background_color,
            one_run[0].background_color
        );
    }

    #[test]
    fn resolved_font_rejects_other_systems_and_a_previous_font_generation() {
        let platform = Arc::new(StubTextSystem::new(10));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let window = WindowTextSystem::new(text_system.clone());
        let other =
            WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(StubTextSystem::new(10)))));
        let run = [TextRun {
            len: 3,
            font: font("A"),
            ..TextRun::default()
        }];
        let handle = window.resolve_font_handle(&run[0].font).unwrap();
        let shape = |ts: &WindowTextSystem| {
            ts.shape_resolved_line(
                LineText::Borrowed("abc"),
                px(15.0),
                handle,
                run[0].color,
                0.0,
                BaseDirection::Ltr,
            )
        };
        assert!(shape(&other).is_none());
        let platform_for_hook = platform.clone();
        let text_for_hook = text_system.clone();
        *platform.on_layout.lock() = Some(Box::new(move || {
            text_for_hook.add_fonts(Vec::new()).unwrap();
            platform_for_hook.glyph_step.store(20, Ordering::Relaxed);
        }));
        assert_eq!(shape(&window).unwrap().width(), px(30.0));
        assert!(shape(&window).is_none());
        let fallback =
            window.shape_line_with_spacing(LineText::Borrowed("abc"), px(15.0), &run, 0.0);
        assert_eq!(fallback.width(), px(60.0));
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn paintable_line_reserves_exact_capacity_and_preserves_decoration_runs() {
        let plain = TextRun {
            len: 1,
            ..TextRun::default()
        };
        let decorated = TextRun {
            background_color: Some(crate::black()),
            ..plain.clone()
        };
        let mut same_decoration = vec![plain.clone(); 10];
        same_decoration[1].font = crate::font("Serif");
        let mut two_decorations = same_decoration.clone();
        two_decorations[5..].fill(decorated.clone());
        let three_decorations = vec![
            plain.clone(),
            decorated.clone(),
            TextRun {
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    ..UnderlineStyle::default()
                }),
                len: 0,
                ..decorated
            },
        ];
        let background_change = vec![
            three_decorations[1].clone(),
            plain.clone(),
            three_decorations[1].clone(),
        ];
        let strikethrough_change = vec![
            plain.clone(),
            three_decorations[1].clone(),
            TextRun {
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                }),
                ..three_decorations[1].clone()
            },
        ];
        let varied_decorations = (0..20)
            .map(|index| TextRun {
                color: crate::rgb(0x112233 + index).into(),
                ..plain.clone()
            })
            .collect();
        for (runs, expected_count) in [
            (vec![], 0),
            (vec![plain], 1),
            (same_decoration, 1),
            (two_decorations, 2),
            (three_decorations, 3),
            (background_change, 3),
            (strikethrough_change, 3),
            (varied_decorations, 20),
        ] {
            let mut expected = Vec::new();
            for run in &runs {
                let next =
                    WindowTextSystem::push_decoration_run(expected.last_mut(), run, run.len as u32);
                expected.extend(next);
            }
            let len = runs.iter().map(|run| run.len).sum();
            let line = WindowTextSystem::paintable_line(
                "x".repeat(len).into(),
                Arc::new(LineLayout {
                    len,
                    ..LineLayout::default()
                }),
                &runs,
            );
            assert_eq!(expected.len(), expected_count);
            assert_eq!(line.decoration_runs.len(), expected_count);
            assert_eq!(line.decoration_runs.capacity(), expected_count.max(1));
            assert_eq!(line.decoration_runs.spilled(), expected_count > 1);
            for (actual, expected) in line.decoration_runs.iter().zip(expected) {
                assert_eq!(actual.len, expected.len);
                assert_eq!(actual.color, expected.color);
                assert_eq!(actual.background_color, expected.background_color);
                assert_eq!(actual.underline, expected.underline);
                assert_eq!(actual.strikethrough, expected.strikethrough);
            }
        }
    }

    struct StubTextSystem {
        layout_calls: AtomicUsize,
        font_id_calls: AtomicUsize,
        font_id_offset: AtomicUsize,
        glyph_step: AtomicUsize,
        char_glyph_ids: bool,
        on_layout: Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>,
    }

    impl StubTextSystem {
        fn new(glyph_step: usize) -> Self {
            Self {
                layout_calls: AtomicUsize::new(0),
                font_id_calls: AtomicUsize::new(0),
                font_id_offset: AtomicUsize::new(0),
                glyph_step: AtomicUsize::new(glyph_step),
                char_glyph_ids: false,
                on_layout: Mutex::new(None),
            }
        }

        fn with_char_glyph_ids(glyph_step: usize) -> Self {
            Self {
                char_glyph_ids: true,
                ..Self::new(glyph_step)
            }
        }
    }

    impl PlatformTextSystem for StubTextSystem {
        fn add_fonts(&self, _: Vec<Cow<'static, [u8]>>) -> Result<()> {
            Ok(())
        }
        fn all_font_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn font_id(&self, font: &Font) -> Result<FontId> {
            self.font_id_calls.fetch_add(1, Ordering::Relaxed);
            let offset = self.font_id_offset.load(Ordering::Relaxed);
            Ok(FontId(offset + usize::from(font.family.as_ref() != "A")))
        }
        fn font_metrics(&self, _: FontId) -> FontMetrics {
            FontMetrics {
                units_per_em: 1000,
                ascent: 800.0,
                descent: -200.0,
                line_gap: 0.0,
                underline_position: -100.0,
                underline_thickness: 50.0,
                cap_height: 700.0,
                x_height: 500.0,
                bounding_box: Bounds::default(),
            }
        }
        fn typographic_bounds(&self, _: FontId, _: GlyphId) -> Result<Bounds<f32>> {
            Ok(Bounds::default())
        }
        fn advance(&self, _: FontId, _: GlyphId) -> Result<Size<f32>> {
            Ok(Size::default())
        }
        fn glyph_for_char(&self, _: FontId, _: char) -> Option<GlyphId> {
            Some(GlyphId(0))
        }
        fn glyph_raster_bounds(&self, _: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
            Ok(Bounds::default())
        }
        fn rasterize_glyph(
            &self,
            _: &RenderGlyphParams,
            _: Bounds<DevicePixels>,
        ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
            Ok((Size::default(), Vec::new()))
        }
        fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
            self.layout_calls.fetch_add(1, Ordering::Relaxed);
            let step = self.glyph_step.load(Ordering::Relaxed) as f32;
            if let Some(hook) = self.on_layout.lock().take() {
                hook();
            }
            let font_id = runs.first().map_or(FontId(0), |run| run.font_id);
            let glyphs = text
                .char_indices()
                .enumerate()
                .map(|(ix, (byte_ix, ch))| ShapedGlyph {
                    id: GlyphId(if self.char_glyph_ids {
                        ch as u32
                    } else {
                        ix as u32
                    }),
                    position: Point::new(px(ix as f32 * step), px(0.0)),
                    index: byte_ix,
                    is_emoji: false,
                })
                .collect::<Vec<_>>();
            let width = px(glyphs.len() as f32 * step);
            LineLayout {
                font_size,
                width,
                ascent: px(12.0),
                descent: px(3.0),
                runs: vec![ShapedRun {
                    font_id,
                    glyphs,
                    bidi_level: 0,
                }],
                len: text.len(),
                base_direction: BaseDirection::Ltr,
            }
        }
        fn recommended_rendering_mode(&self, _: FontId, _: Pixels) -> TextRenderingMode {
            TextRenderingMode::Subpixel
        }
    }

    #[test]
    fn shape_line_borrowed_reuses_cached_text_isolates_keys_and_applies_spacing() {
        let platform = Arc::new(StubTextSystem::new(10));
        let ts = WindowTextSystem::new(Arc::new(TextSystem::new(platform.clone())));
        let long_zh = String::from("这是一段用于验证缓存命中复用的中文文本");
        assert!(long_zh.len() > 23);
        let run_a = [TextRun {
            len: long_zh.len(),
            font: font("A"),
            ..TextRun::default()
        }];
        let run_b = [TextRun {
            len: long_zh.len(),
            font: font("B"),
            ..TextRun::default()
        }];

        // A miss populates the cache. Hits in current_frame and previous_frame reuse the same SharedString.
        let first =
            ts.shape_line_with_spacing(LineText::Borrowed(long_zh.as_str()), px(15.0), &run_a, 0.0);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);

        let cur_hit =
            ts.shape_line_with_spacing(LineText::Borrowed(long_zh.as_str()), px(15.0), &run_a, 0.0);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);
        assert_eq!(cur_hit.text.as_ptr(), first.text.as_ptr());
        assert!(Arc::ptr_eq(&cur_hit.layout, &first.layout));

        ts.finish_frame();
        let prev_hit =
            ts.shape_line_with_spacing(LineText::Borrowed(long_zh.as_str()), px(15.0), &run_a, 0.0);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);
        assert_eq!(prev_hit.text.as_ptr(), first.text.as_ptr());
        assert!(Arc::ptr_eq(&prev_hit.layout, &first.layout));

        // Adjacent runs with one font merge into one FontRun while keeping two decoration runs.
        let split_at = long_zh.char_indices().nth(3).unwrap().0;
        let colored_runs = [
            TextRun {
                len: split_at,
                font: font("A"),
                color: crate::red(),
                ..TextRun::default()
            },
            TextRun {
                len: long_zh.len() - split_at,
                font: font("A"),
                color: crate::blue(),
                ..TextRun::default()
            },
        ];
        let merged_hit = ts.shape_line_with_spacing(
            LineText::Borrowed(long_zh.as_str()),
            px(15.0),
            &colored_runs,
            0.0,
        );
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);
        assert_eq!(merged_hit.text.as_ptr(), first.text.as_ptr());
        assert!(Arc::ptr_eq(&merged_hit.layout, &first.layout));
        assert_eq!(merged_hit.decoration_runs.len(), 2);

        // Static text stays static on a miss, and later borrowed lookups reuse it.
        const STATIC_ZH: &str = "静态中文文本常量用于验证无堆分配缓存路径";
        assert!(STATIC_ZH.len() > 23);
        let static_run = [TextRun {
            len: STATIC_ZH.len(),
            font: font("A"),
            ..TextRun::default()
        }];
        let static_miss =
            ts.shape_line_with_spacing(LineText::Static(STATIC_ZH), px(15.0), &static_run, 0.0);
        assert_eq!(static_miss.text.as_ptr(), STATIC_ZH.as_ptr());
        let owned_copy = STATIC_ZH.to_owned();
        let static_hit = ts.shape_line_with_spacing(
            LineText::Borrowed(owned_copy.as_str()),
            px(15.0),
            &static_run,
            0.0,
        );
        assert_eq!(static_hit.text.as_ptr(), STATIC_ZH.as_ptr());
        assert!(Arc::ptr_eq(&static_hit.layout, &static_miss.layout));

        // Cache keys isolate font_size, runs, force_width, and base_direction.
        // Fast text shaping caches unforced layouts, so force_width adds zero platform calls.
        let calls_before = platform.layout_calls.load(Ordering::Relaxed);
        let cases: [(Pixels, &[TextRun], Option<Pixels>, BaseDirection, usize); 4] = [
            (px(18.0), &run_a, None, BaseDirection::Ltr, 1),
            (px(15.0), &run_b, None, BaseDirection::Ltr, 2),
            (px(15.0), &run_a, Some(px(12.0)), BaseDirection::Ltr, 2),
            (px(15.0), &run_a, None, BaseDirection::Rtl, 3),
        ];
        for (size, runs, force_width, direction, expected_calls) in cases {
            let shaped = ts.shape_line_borrowed_with_direction(
                LineText::Borrowed(long_zh.as_str()),
                size,
                runs,
                force_width,
                direction,
            );
            assert!(!Arc::ptr_eq(&shaped.layout, &first.layout));
            assert_eq!(
                platform.layout_calls.load(Ordering::Relaxed),
                calls_before + expected_calls
            );
            if force_width.is_some() {
                assert_ne!(
                    shaped.runs[0].glyphs[1].position.x,
                    first.runs[0].glyphs[1].position.x
                );
            }
            if direction == BaseDirection::Rtl {
                assert_eq!(shaped.layout.base_direction, BaseDirection::Rtl);
            }
        }

        // Letter spacing clones the cached layout after a cache hit instead of adding a cache key.
        let calls_before_spacing = platform.layout_calls.load(Ordering::Relaxed);
        let spaced =
            ts.shape_line_with_spacing(LineText::Borrowed(long_zh.as_str()), px(15.0), &run_a, 2.0);
        assert_eq!(
            platform.layout_calls.load(Ordering::Relaxed),
            calls_before_spacing
        );
        assert_eq!(spaced.text.as_ptr(), first.text.as_ptr());
        assert!(!Arc::ptr_eq(&spaced.layout, &first.layout));
        assert!(spaced.width() > first.width());
    }

    #[test]
    fn shape_line_borrowed_skips_stale_cache_write_on_reentrant_font_generation() {
        let platform = Arc::new(StubTextSystem::new(10));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let ts = WindowTextSystem::new(text_system.clone());
        let text = "这是一段用于验证字体代际切换防污染的中文文本";
        assert!(text.len() > 23);
        let runs = [TextRun {
            len: text.len(),
            font: font("A"),
            ..TextRun::default()
        }];

        let platform_for_hook = platform.clone();
        let text_system_for_hook = text_system.clone();
        *platform.on_layout.lock() = Some(Box::new(move || {
            platform_for_hook.glyph_step.store(20, Ordering::Relaxed);
            text_system_for_hook.add_fonts(Vec::new()).unwrap();
        }));

        let stale = ts.shape_line_with_spacing(LineText::Borrowed(text), px(15.0), &runs, 0.0);
        let expected_old_width = px(text.chars().count() as f32 * 10.0);
        let expected_new_width = px(text.chars().count() as f32 * 20.0);
        assert_eq!(stale.width(), expected_old_width);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);

        // Next lookup misses the cache because the stale in-flight layout did not enter the new generation.
        let fresh = ts.shape_line_with_spacing(LineText::Borrowed(text), px(15.0), &runs, 0.0);
        assert_eq!(fresh.width(), expected_new_width);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 2);
        assert!(!Arc::ptr_eq(&fresh.layout, &stale.layout));

        ts.finish_frame();
        let cached = ts.shape_line_with_spacing(LineText::Borrowed(text), px(15.0), &runs, 0.0);
        assert_eq!(cached.width(), expected_new_width);
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 2);
        assert!(Arc::ptr_eq(&cached.layout, &fresh.layout));
    }

    #[test]
    fn add_fonts_isolates_recent_shapes_number_shaping_and_resolve_font_across_systems() {
        let platform_a = Arc::new(StubTextSystem::with_char_glyph_ids(10));
        let text_a = Arc::new(TextSystem::new(platform_a.clone()));
        let win_a = WindowTextSystem::new(text_a.clone());

        let platform_b = Arc::new(StubTextSystem::with_char_glyph_ids(10));
        let text_b = Arc::new(TextSystem::new(platform_b.clone()));
        let win_b = WindowTextSystem::new(text_b.clone());

        let font_a = font("A");
        let prose = "isolated-recent-shapes-text-for-force-width-reuse";
        let prose_runs = [TextRun {
            len: prose.len(),
            font: font_a.clone(),
            ..TextRun::default()
        }];

        // Prime RecentShapes on text_a.
        let unforced = win_a.shape_line_borrowed_with_direction(
            LineText::Borrowed(prose),
            px(15.0),
            &prose_runs,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(platform_a.layout_calls.load(Ordering::Relaxed), 1);

        // Prime NumberShaping on text_a past CHECKED_FIRST using digits '1' and '2'.
        for i in 0..crate::fast::number_shaping::CHECKED_FIRST {
            let mut digits = String::with_capacity(6);
            for bit in 0..6 {
                digits.push(if (i >> bit) & 1 == 0 { '1' } else { '2' });
            }
            let num_runs = [TextRun {
                len: digits.len(),
                font: font_a.clone(),
                ..TextRun::default()
            }];
            let _ = win_a.shape_line_borrowed_with_direction(
                LineText::Borrowed(digits.as_str()),
                px(15.0),
                &num_runs,
                None,
                BaseDirection::Ltr,
            );
        }
        let calls_after_number_warmup = platform_a.layout_calls.load(Ordering::Relaxed);
        let fast_num_before = "1212121";
        let _ = win_a.shape_line_borrowed_with_direction(
            LineText::Borrowed(fast_num_before),
            px(15.0),
            &[TextRun {
                len: fast_num_before.len(),
                font: font_a.clone(),
                ..TextRun::default()
            }],
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform_a.layout_calls.load(Ordering::Relaxed),
            calls_after_number_warmup,
            "NumberShaping should shape warmed digits with zero platform calls"
        );

        // Prime thread-local resolve_font on text_a and clear the inner map of text_a so a miss
        // calls platform_a.font_id().
        let resolved_a_before = crate::fast::text::resolve_font(&text_a, &font_a);
        assert_eq!(resolved_a_before, FontId(0));
        text_a.font_ids_by_font.write().clear();
        let font_id_calls_a_before = platform_a.font_id_calls.load(Ordering::Relaxed);

        // Prime text_b before mutating it.
        let b_prose = "system-b-line-for-invalidation";
        let b_runs = [TextRun {
            len: b_prose.len(),
            font: font_a.clone(),
            ..TextRun::default()
        }];
        let _ = win_b.shape_line_borrowed_with_direction(
            LineText::Borrowed(b_prose),
            px(15.0),
            &b_runs,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(crate::fast::text::resolve_font(&text_b, &font_a), FontId(0));

        // Mutate text_b only.
        platform_b.font_id_offset.store(10, Ordering::Relaxed);
        platform_b.glyph_step.store(20, Ordering::Relaxed);
        text_b.add_fonts(Vec::new()).unwrap();

        // text_a RecentShapes must stay warm: force_width reuses cached unforced layout with 0 calls.
        let calls_a_before = platform_a.layout_calls.load(Ordering::Relaxed);
        let forced = win_a.shape_line_borrowed_with_direction(
            LineText::Borrowed(prose),
            px(15.0),
            &prose_runs,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform_a.layout_calls.load(Ordering::Relaxed),
            calls_a_before,
            "add_fonts on text_b must not clear RecentShapes on text_a"
        );
        assert_ne!(
            forced.runs[0].glyphs[1].position.x,
            unforced.runs[0].glyphs[1].position.x
        );

        // text_a NumberShaping must stay warm for a fresh uncached number string.
        let fast_num_after = "2121212";
        let shaped_num = win_a.shape_line_borrowed_with_direction(
            LineText::Borrowed(fast_num_after),
            px(15.0),
            &[TextRun {
                len: fast_num_after.len(),
                font: font_a.clone(),
                ..TextRun::default()
            }],
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(shaped_num.width(), px(70.0));
        assert_eq!(
            platform_a.layout_calls.load(Ordering::Relaxed),
            calls_a_before,
            "add_fonts on text_b must not clear NumberShaping on text_a"
        );

        // text_a thread-local resolve_font must stay warm (0 platform_a.font_id calls).
        assert_eq!(
            crate::fast::text::resolve_font(&text_a, &font_a),
            resolved_a_before
        );
        assert_eq!(
            platform_a.font_id_calls.load(Ordering::Relaxed),
            font_id_calls_a_before,
            "add_fonts on text_b must not invalidate resolve_font on text_a"
        );

        // text_b itself must invalidate resolve_font and reshape with the new font metrics.
        assert_eq!(
            crate::fast::text::resolve_font(&text_b, &font_a),
            FontId(10)
        );
        let b_after = win_b.shape_line_borrowed_with_direction(
            LineText::Borrowed(b_prose),
            px(15.0),
            &b_runs,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(b_after.runs[0].font_id, FontId(10));
        assert_eq!(platform_b.layout_calls.load(Ordering::Relaxed), 2);

        // Reentrant add_fonts during text_b layout must not pollute RecentShapes for the new generation.
        let reentrant_text = "system-b-reentrant-recent-shapes-guard";
        let reentrant_runs = [TextRun {
            len: reentrant_text.len(),
            font: font_a,
            ..TextRun::default()
        }];
        let platform_b_hook = platform_b.clone();
        let text_b_hook = text_b.clone();
        *platform_b.on_layout.lock() = Some(Box::new(move || {
            platform_b_hook.glyph_step.store(30, Ordering::Relaxed);
            text_b_hook.add_fonts(Vec::new()).unwrap();
        }));
        let stale_b = win_b.shape_line_borrowed_with_direction(
            LineText::Borrowed(reentrant_text),
            px(15.0),
            &reentrant_runs,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(
            stale_b.width(),
            px(reentrant_text.chars().count() as f32 * 20.0)
        );
        // Next lookup in the new generation must miss RecentShapes and reshape at step 30.
        let calls_b_before_fresh = platform_b.layout_calls.load(Ordering::Relaxed);
        let fresh_b = win_b.shape_line_borrowed_with_direction(
            LineText::Borrowed(reentrant_text),
            px(15.0),
            &reentrant_runs,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform_b.layout_calls.load(Ordering::Relaxed),
            calls_b_before_fresh + 1,
            "reentrant add_fonts must prevent stale layout from entering RecentShapes"
        );
        assert_eq!(
            fresh_b.width(),
            px(reentrant_text.chars().count() as f32 * 30.0)
        );
        // Once shaped in the new generation, force_width reuses it from RecentShapes with 0 calls.
        let forced_b = win_b.shape_line_borrowed_with_direction(
            LineText::Borrowed(reentrant_text),
            px(15.0),
            &reentrant_runs,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform_b.layout_calls.load(Ordering::Relaxed),
            calls_b_before_fresh + 1
        );
        assert_ne!(
            forced_b.runs[0].glyphs[1].position.x,
            fresh_b.runs[0].glyphs[1].position.x
        );
    }

    #[test]
    fn recent_shapes_arc_sharing_carry_over_and_force_width_isolation() {
        let platform = Arc::new(StubTextSystem::new(20));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let win = WindowTextSystem::new(text_system.clone());
        let font = crate::font("SharedArcSans");
        let make_runs = |s: &str| {
            [TextRun {
                len: s.len(),
                font: font.clone(),
                ..TextRun::default()
            }]
        };

        // (a) Dropped plain line is evicted from previous.lines after two finish_frame calls,
        // while still hitting RecentShapes on subsequent lookup with zero platform calls.
        let line_a = "evict-dropped-plain-line";
        let runs_a = make_runs(line_a);
        let first_a = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_a),
            px(15.0),
            &runs_a,
            None,
            BaseDirection::Ltr,
        );
        let first_a_ptr = Arc::as_ptr(&first_a.layout);
        drop(first_a);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(
            win.line_layout_cache.previous_frame_counts(),
            (0, 0),
            "dropped plain line must not stay pinned in previous.lines by RecentShapes"
        );
        let reused_a = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_a),
            px(15.0),
            &runs_a,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(
            Arc::as_ptr(&reused_a.layout),
            first_a_ptr,
            "RecentShapes hit must share the cached Arc<LineLayout>"
        );
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);
        assert_eq!(win.line_layout_cache.shaping.stats().0, 1);
        drop(reused_a);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));

        // (b) Externally held plain line stays in previous.lines across two finish_frame calls.
        let line_b = "externally-held-plain-line";
        let runs_b = make_runs(line_b);
        let held_b = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_b),
            px(15.0),
            &runs_b,
            None,
            BaseDirection::Ltr,
        );
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (1, 0));
        drop(held_b);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));

        // (c) Line held through wrapped_lines survives while wrapped is alive and clears after drop.
        let line_c = "wrapped-held-line-for-carry-over";
        let runs_c = make_runs(line_c);
        let wrapped_c = win
            .shape_text(
                SharedString::from(line_c),
                px(15.0),
                &runs_c,
                Some(px(500.0)),
                None,
            )
            .unwrap();
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (1, 1));
        drop(wrapped_c);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));

        // (d) Externally held line rotated out of two RecentShapes generations (strong_count == 2,
        // no longer in RecentShapes) still stays in previous.lines.
        let line_d = "rotated-out-of-recent-shapes-but-held";
        let runs_d = make_runs(line_d);
        let held_d = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_d),
            px(15.0),
            &runs_d,
            None,
            BaseDirection::Ltr,
        );
        win.finish_frame();
        // Shape > 2 * RECENT_GLYPHS_PER_GENERATION glyphs of distinct filler lines to flush both generations.
        let filler_prefix = "x".repeat(250);
        for i in 0..140_usize {
            let filler = format!("{filler_prefix}-{i:04}");
            let filler_runs = make_runs(&filler);
            let _ = win.shape_line_borrowed_with_direction(
                LineText::Borrowed(&filler),
                px(15.0),
                &filler_runs,
                None,
                BaseDirection::Ltr,
            );
        }
        win.finish_frame();
        win.finish_frame();
        assert_eq!(
            Arc::strong_count(&held_d.layout),
            2,
            "held_d must be referenced only by caller and previous.lines after RecentShapes rotation"
        );
        assert_eq!(
            win.line_layout_cache.previous_frame_counts(),
            (1, 0),
            "held_d must stay in previous.lines even after eviction from RecentShapes"
        );
        drop(held_d);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));

        // (e) force_width isolation: Some(12) -> None -> Some(16) shapes once and never pollutes RecentShapes.
        let calls_before_e = platform.layout_calls.load(Ordering::Relaxed);
        let line_e = "force-width-isolation-line";
        let runs_e = make_runs(line_e);
        let forced_12 = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_e),
            px(15.0),
            &runs_e,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        let unforced = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_e),
            px(15.0),
            &runs_e,
            None,
            BaseDirection::Ltr,
        );
        let forced_16 = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_e),
            px(15.0),
            &runs_e,
            Some(px(16.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform.layout_calls.load(Ordering::Relaxed),
            calls_before_e + 1,
            "all three variants must share one underlying shape call via RecentShapes"
        );
        assert_eq!(forced_12.runs[0].glyphs[1].position.x, px(12.0));
        assert_eq!(unforced.runs[0].glyphs[1].position.x, px(20.0));
        assert_eq!(forced_16.runs[0].glyphs[1].position.x, px(16.0));
        assert!(!Arc::ptr_eq(&forced_12.layout, &unforced.layout));
        assert!(!Arc::ptr_eq(&forced_16.layout, &unforced.layout));
        assert!(!Arc::ptr_eq(&forced_12.layout, &forced_16.layout));
    }

    #[test]
    fn recent_shapes_eviction_skips_force_width_caps_batch_and_respects_font_generation() {
        let platform = Arc::new(StubTextSystem::new(20));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let win = WindowTextSystem::new(text_system.clone());
        let font = crate::font("EvictTestSans");
        let make_runs = |s: &str| {
            [TextRun {
                len: s.len(),
                font: font.clone(),
                ..TextRun::default()
            }]
        };

        // 1. Evicting a forced-width line stores only the unforced base in RecentShapes.
        let line_f = "evict-force-width-only-keeps-unforced";
        let runs_f = make_runs(line_f);
        let forced_12 = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_f),
            px(15.0),
            &runs_f,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(forced_12.runs[0].glyphs[1].position.x, px(12.0));
        assert_eq!(win.line_layout_cache.recent_shapes_counts(), (0, 0));
        drop(forced_12);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));
        assert_eq!(
            win.line_layout_cache.recent_shapes_counts(),
            (1, 0),
            "only the unforced base line enters RecentShapes on eviction"
        );

        let calls_after_evict = platform.layout_calls.load(Ordering::Relaxed);
        let unforced = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_f),
            px(15.0),
            &runs_f,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(
            platform.layout_calls.load(Ordering::Relaxed),
            calls_after_evict
        );
        assert_eq!(unforced.runs[0].glyphs[1].position.x, px(20.0));
        assert_eq!(win.line_layout_cache.recent_shapes_counts(), (0, 0));

        // 2. Evicting a line after add_fonts never writes stale-generation layouts to RecentShapes.
        let line_g = "evict-font-generation-guard";
        let runs_g = make_runs(line_g);
        let stale = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_g),
            px(15.0),
            &runs_g,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(stale.runs[0].glyphs[1].position.x, px(20.0));
        drop(stale);
        win.finish_frame();
        platform.glyph_step.store(30, Ordering::Relaxed);
        text_system.add_fonts(Vec::new()).unwrap();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.previous_frame_counts(), (0, 0));
        assert_eq!(win.line_layout_cache.recent_shapes_counts(), (0, 0));
        let fresh = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_g),
            px(15.0),
            &runs_g,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(fresh.runs[0].glyphs[1].position.x, px(30.0));
        drop(fresh);
        win.finish_frame();
        win.finish_frame();
        assert_eq!(win.line_layout_cache.recent_shapes_counts(), (1, 0));

        // 3. Single-frame eviction caps inserts at one RecentShapes generation budget.
        let prefix = "z".repeat(250);
        for i in 0..160_usize {
            let text = format!("{prefix}-{i:04}");
            let runs = make_runs(&text);
            let _ = win.shape_line_borrowed_with_direction(
                LineText::Borrowed(&text),
                px(15.0),
                &runs,
                None,
                BaseDirection::Ltr,
            );
        }
        assert_eq!(
            win.line_layout_cache.recent_shapes_counts(),
            (1, 0),
            "same-frame shaping must not write or flip RecentShapes"
        );
        win.finish_frame();
        win.finish_frame();
        let (cur, old) = win.line_layout_cache.recent_shapes_counts();
        assert_eq!(old, 0, "single-frame eviction must not rotate RecentShapes");
        assert!(
            cur <= 70 && cur > 0,
            "single-frame eviction must stop once one generation budget fills (got {cur})"
        );
        assert!(
            win.line_layout_cache.recent_shapes_glyphs()
                <= crate::fast::text::RECENT_GLYPHS_PER_GENERATION,
            "RecentShapes current_glyphs must never exceed RECENT_GLYPHS_PER_GENERATION"
        );

        // 4. An oversized single line (16,385 glyphs) is skipped and multi-line boundary
        // crossing never exceeds RECENT_GLYPHS_PER_GENERATION.
        let platform_cap = Arc::new(StubTextSystem::new(10));
        let text_system_cap = Arc::new(TextSystem::new(platform_cap));
        let win_cap = WindowTextSystem::new(text_system_cap);
        let oversized = "q".repeat(crate::fast::text::RECENT_GLYPHS_PER_GENERATION + 1);
        let oversized_runs = make_runs(&oversized);
        let _ = win_cap.shape_line_borrowed_with_direction(
            LineText::Borrowed(&oversized),
            px(15.0),
            &oversized_runs,
            None,
            BaseDirection::Ltr,
        );
        win_cap.finish_frame();
        win_cap.finish_frame();
        assert_eq!(win_cap.line_layout_cache.recent_shapes_counts(), (0, 0));
        assert_eq!(win_cap.line_layout_cache.recent_shapes_glyphs(), 0);

        let chunk_line = "b".repeat(5_000);
        for i in 0..4_usize {
            let text = format!("{chunk_line}-{i}");
            let runs = make_runs(&text);
            let _ = win_cap.shape_line_borrowed_with_direction(
                LineText::Borrowed(&text),
                px(15.0),
                &runs,
                None,
                BaseDirection::Ltr,
            );
        }
        win_cap.finish_frame();
        win_cap.finish_frame();
        assert!(
            win_cap.line_layout_cache.recent_shapes_glyphs()
                <= crate::fast::text::RECENT_GLYPHS_PER_GENERATION
        );
        assert_eq!(win_cap.line_layout_cache.recent_shapes_counts(), (3, 0));
    }

    #[test]
    fn shape_text_skips_stale_wrapped_cache_write_on_reentrant_font_generation() {
        let platform = Arc::new(StubTextSystem::new(10));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let win = WindowTextSystem::new(text_system.clone());
        let runs = [TextRun {
            len: 3,
            font: font("WrapGenSans"),
            ..TextRun::default()
        }];

        let platform_hook = platform.clone();
        let text_system_hook = text_system.clone();
        *platform.on_layout.lock() = Some(Box::new(move || {
            platform_hook.glyph_step.store(20, Ordering::Relaxed);
            text_system_hook.add_fonts(Vec::new()).unwrap();
        }));

        let first = win
            .shape_text(
                SharedString::from("abc"),
                px(15.0),
                &runs,
                Some(px(200.0)),
                None,
            )
            .unwrap();
        assert_eq!(first[0].width(), px(30.0));
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 1);

        let second = win
            .shape_text(
                SharedString::from("abc"),
                px(15.0),
                &runs,
                Some(px(200.0)),
                None,
            )
            .unwrap();
        assert_eq!(second[0].width(), px(60.0));
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 2);

        let third = win
            .shape_text(
                SharedString::from("abc"),
                px(15.0),
                &runs,
                Some(px(200.0)),
                None,
            )
            .unwrap();
        assert_eq!(third[0].width(), px(60.0));
        assert_eq!(platform.layout_calls.load(Ordering::Relaxed), 2);
        assert!(Arc::ptr_eq(&third[0].layout, &second[0].layout));
    }

    #[test]
    fn line_slot_moved_preserves_replay_identity_across_promotion_chunks_and_compaction() {
        let platform = Arc::new(StubTextSystem::new(10));
        let text_system = Arc::new(TextSystem::new(platform.clone()));
        let win = WindowTextSystem::new(text_system);
        let font = font("ReplaySlotSans");
        let make_runs = |s: &str| {
            [TextRun {
                len: s.len(),
                font: font.clone(),
                ..TextRun::default()
            }]
        };

        // (a) F1 records forced line A. F2 promotes A via lookup then replays F1.
        // F3 replays only the second half of F2 and keeps A without external Arc holders.
        let line_a = "replay-promoted-then-reused";
        let runs_a = make_runs(line_a);
        let f1_start = win.layout_index();
        let forced_a_ptr = {
            let shaped = win.shape_line_borrowed_with_direction(
                LineText::Borrowed(line_a),
                px(15.0),
                &runs_a,
                Some(px(12.0)),
                BaseDirection::Ltr,
            );
            Arc::as_ptr(&shaped.layout)
        };
        let f1_end = win.layout_index();
        win.finish_frame();

        let _promoted = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_a),
            px(15.0),
            &runs_a,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        drop(_promoted);
        let f2_mid = win.layout_index();
        win.reuse_layouts(f1_start..f1_end);
        let f2_end = win.layout_index();
        win.finish_frame();

        let calls_before_f3 = platform.layout_calls.load(Ordering::Relaxed);
        win.reuse_layouts(f2_mid..f2_end);
        win.finish_frame();
        let replayed = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(line_a),
            px(15.0),
            &runs_a,
            Some(px(12.0)),
            BaseDirection::Ltr,
        );
        assert_eq!(Arc::as_ptr(&replayed.layout), forced_a_ptr);
        assert_eq!(
            platform.layout_calls.load(Ordering::Relaxed),
            calls_before_f3
        );
        drop(replayed);
        win.finish_frame();
        win.finish_frame();

        // (b) Cross 255/256 chunk boundary, swap, non-swap merge, and sparse compaction before reuse.
        let mut held = Vec::new();
        let mut ptrs = Vec::new();
        let start = win.layout_index();
        for i in 0..300_usize {
            let text = format!("chunk-boundary-line-{i:04}");
            let runs = make_runs(&text);
            let shaped = win.shape_line_borrowed_with_direction(
                LineText::Borrowed(&text),
                px(15.0),
                &runs,
                None,
                BaseDirection::Ltr,
            );
            ptrs.push((text, Arc::as_ptr(&shaped.layout)));
            if i == 0 || i == 255 || i == 256 || i == 299 {
                held.push(shaped);
            }
        }
        let end = win.layout_index();
        win.finish_frame();

        // Drop all unheld lines so sparse compaction runs on previous_frame, while current_frame
        // has fewer entries (non-swap merge path) with duplicate reuse of boundary lines.
        let calls_after_fill = platform.layout_calls.load(Ordering::Relaxed);
        let small_start = win.layout_index();
        for &ix in &[0_usize, 255, 256, 299] {
            let (ref text, ptr) = ptrs[ix];
            let runs = make_runs(text);
            let hit = win.shape_line_borrowed_with_direction(
                LineText::Borrowed(text),
                px(15.0),
                &runs,
                None,
                BaseDirection::Ltr,
            );
            assert_eq!(Arc::as_ptr(&hit.layout), ptr);
        }
        let small_end = win.layout_index();
        win.reuse_layouts(start.clone()..end.clone());
        // Repeat the same range to exercise Moved(new_ix) and duplicate used_lines in non-swap merge.
        win.reuse_layouts(start..end);
        win.truncate_layouts(small_end);
        win.finish_frame();

        // Keep only 4 held lines and add 1 fresh line to force sparse compaction + non-swap merge.
        let extra = "post-compaction-extra-line";
        let extra_runs = make_runs(extra);
        let extra_start = win.layout_index();
        let extra_ptr = Arc::as_ptr(
            &win.shape_line_borrowed_with_direction(
                LineText::Borrowed(extra),
                px(15.0),
                &extra_runs,
                None,
                BaseDirection::Ltr,
            )
            .layout,
        );
        let extra_end = win.layout_index();
        win.finish_frame();

        win.reuse_layouts(extra_start..extra_end);
        win.finish_frame();
        let calls_before_verify = platform.layout_calls.load(Ordering::Relaxed);
        let hit_extra = win.shape_line_borrowed_with_direction(
            LineText::Borrowed(extra),
            px(15.0),
            &extra_runs,
            None,
            BaseDirection::Ltr,
        );
        assert_eq!(Arc::as_ptr(&hit_extra.layout), extra_ptr);
        assert_eq!(
            platform.layout_calls.load(Ordering::Relaxed),
            calls_before_verify
        );
        assert_eq!(calls_before_verify, calls_after_fill + 1);
        let _ = (held, small_start);
    }
}
