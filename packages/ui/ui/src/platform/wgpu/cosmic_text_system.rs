use super::fast::reduced_shaper::{ReducedShaper, Run};
use crate::collections::HashMap;
use crate::{
    Bounds, DevicePixels, FallbackFontClass, Font, FontFallbacks, FontFeatures, FontId,
    FontMetrics, FontRun, GlyphId, IsZero as _, LineLayout, MissingGlyph, MissingGlyphSink, Pixels,
    PlatformTextSystem, RenderGlyphParams, SUBPIXEL_VARIANTS_X, SUBPIXEL_VARIANTS_Y, ShapedGlyph,
    ShapedRun, SharedString, Size, TextRenderingMode, point, size,
};
use anyhow::{Context as _, Ok, Result};
use cosmic_text::{
    Attrs, AttrsList, Ellipsize, Family, Font as CosmicTextFont,
    FontFeatures as CosmicFontFeatures, FontSystem, LayoutLine, ShapeBuffer, ShapeLine, Stretch,
    Style, Weight,
};

use itertools::Itertools;
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::{borrow::Cow, ops::Range, sync::Arc};
use swash::{
    scale::{Render, ScaleContext, Source, StrikeWith},
    zeno::{Format, Vector},
};
use unicode_segmentation::UnicodeSegmentation;

pub struct CosmicTextSystem(RwLock<CosmicTextSystemState>);

#[cfg(test)]
#[test]
fn font_metrics_enclose_the_noto_arabic_font_box() {
    const NOTO_ARABIC: &[u8] =
        include_bytes!("../../../../tokens/fonts/noto/NotoSansArabic-Regular.ttf");
    let system = CosmicTextSystem::new_without_system_fonts("Noto Sans Arabic");
    system.add_fonts(vec![Cow::Borrowed(NOTO_ARABIC)]).unwrap();
    let id = {
        let mut state = system.0.write();
        let face = state
            .font_system
            .db()
            .faces()
            .find(|face| {
                face.families
                    .iter()
                    .any(|(name, _)| name == "Noto Sans Arabic")
            })
            .unwrap()
            .id;
        state
            .font_id_for_cosmic_id(face, Weight::NORMAL, false)
            .unwrap()
    };
    let metrics = system.font_metrics(id);
    let font = swash::FontRef::from_index(NOTO_ARABIC, 0).unwrap();
    let head = font.table(swash::tag_from_bytes(b"head")).unwrap();
    let top = f32::from(i16::from_be_bytes(head[38..40].try_into().unwrap()));
    let bottom = f32::from(i16::from_be_bytes(head[42..44].try_into().unwrap()));
    assert!(top < 0.0, "test font must extend below its baseline");
    assert!(metrics.bounding_box.origin.y <= top);
    assert!(metrics.bounding_box.bottom() >= bottom);
    let state = system.0.read();
    let loaded = state.loaded_font(id);
    let max_width = loaded
        .font
        .as_swash()
        .metrics(&loaded.normalized_coords)
        .max_width;
    assert_eq!(metrics.bounding_box.origin.x, 0.0);
    assert_eq!(metrics.bounding_box.size.width, max_width);
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: SharedString,
    features: FontFeatures,
    fallbacks: Option<FontFallbacks>,
}

impl FontKey {
    fn new(family: SharedString, features: FontFeatures, fallbacks: Option<FontFallbacks>) -> Self {
        Self {
            family,
            features,
            fallbacks,
        }
    }
}

const WGHT_TAG: swash::Tag = swash::tag_from_bytes(b"wght");

const SLNT_TAG: swash::Tag = swash::tag_from_bytes(b"slnt");

fn variation_coords(
    font: &CosmicTextFont,
    weight: Weight,
    slanted: bool,
) -> SmallVec<[swash::NormalizedCoord; 4]> {
    let variations = font.as_swash().variations();
    let slnt = variations.find_by_tag(SLNT_TAG);
    let angle = slnt.map_or(0.0, |axis| if slanted { axis.min_value() } else { 0.0 });
    variations
        .normalized_coords([("wght", weight.0 as f32), ("slnt", angle)])
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LoadedFontKey {
    database_id: cosmic_text::fontdb::ID,
    font: FontKey,
    weight: u16,
    slanted: bool,
}

struct CosmicTextSystemState {
    font_system: FontSystem,
    /// `None` with the system fonts, which are too many to read all their character maps.
    reduced_shaper: Option<ReducedShaper>,
    scratch: ShapeBuffer,
    layout_scratch: Vec<LayoutLine>,
    shape_line_scratch: Option<ShapeLine>,
    attrs_scratch: AttrsList,
    swash_scale_context: ScaleContext,
    pending_glyph_images: HashMap<RenderGlyphParams, swash::scale::image::Image>,
    /// Contains all already loaded fonts, including all faces. Indexed by `FontId`.
    loaded_fonts: Vec<LoadedFont>,
    loaded_font_ids_by_key: HashMap<LoadedFontKey, FontId>,
    /// Caches the `FontId`s associated with a specific family to avoid iterating the font database
    /// for every font face in a family.
    font_ids_by_family_cache: HashMap<FontKey, SmallVec<[FontId; 4]>>,
    system_font_fallback: String,
    missing_glyph_sink: Option<Arc<dyn MissingGlyphSink>>,
}

struct LoadedFont {
    font: Arc<CosmicTextFont>,
    charmap: swash::proxy::CharmapProxy,
    primary_family_name: Option<SharedString>,
    stretch: Stretch,
    style: Style,
    weight: Weight,
    // Cosmic shaping applies weight. Keep that instance's coordinates to preserve
    // kerning and add only the advance difference introduced by slant.
    upright_coords: Option<SmallVec<[swash::NormalizedCoord; 4]>>,
    normalized_coords: SmallVec<[swash::NormalizedCoord; 4]>,
    features: CosmicFontFeatures,
    is_known_emoji_font: bool,
    /// resolved at load time so `layout_line` shares one chain across faces.
    user_fallback_chain: Arc<[(FontId, SharedString)]>,
}

impl LoadedFont {
    fn attributes<'a>(&'a self, font_id: FontId, family_name: &'a str) -> Attrs<'a> {
        Attrs::new()
            .metadata(font_id.0)
            .family(Family::Name(family_name))
            .stretch(self.stretch)
            .style(self.style)
            .weight(self.weight)
            .font_features(self.features.clone())
    }
}

impl CosmicTextSystem {
    /// Returns the selected face's weight and style, which may differ from the request.
    pub fn font_weight_and_style(
        &self,
        font_id: FontId,
    ) -> Result<(crate::FontWeight, crate::FontStyle)> {
        let state = self.0.read();
        let font = state
            .loaded_fonts
            .get(font_id.0)
            .context("invalid font ID")?;
        let style = match font.style {
            cosmic_text::Style::Normal if font.upright_coords.is_some() => {
                crate::FontStyle::Oblique
            }
            cosmic_text::Style::Normal => crate::FontStyle::Normal,
            cosmic_text::Style::Italic => crate::FontStyle::Italic,
            cosmic_text::Style::Oblique => crate::FontStyle::Oblique,
        };
        Ok((crate::FontWeight(font.weight.0 as f32), style))
    }

    /// Builds reports for unresolved source indices after an outer text system
    /// has applied its own fallback.
    pub fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        self.0
            .read()
            .missing_glyphs(text, font_runs, missing_text_indices)
    }

    #[cfg(any(target_family = "wasm", test))]
    pub(crate) fn direct_layout_context<R>(
        &self,
        font_runs: &[FontRun],
        font_size: Pixels,
        f: impl FnOnce(&dyn Fn(&str) -> bool, SmallVec<[(Pixels, Pixels); 4]>) -> Option<R>,
    ) -> Option<R> {
        let mut guard = self.0.write();
        let st = &mut *guard;
        let covered = st
            .reduced_shaper
            .as_mut()?
            .ensure_covered(&mut st.font_system);
        let size_px = f32::from(font_size);
        let mut metrics = SmallVec::<[(Pixels, Pixels); 4]>::new();
        for run in font_runs {
            let loaded = st.loaded_fonts.get(run.font_id.0)?;
            let query = cosmic_text::fontdb::Query {
                families: &[Family::Name(loaded.primary_family_name.as_ref()?)],
                weight: loaded.weight,
                stretch: loaded.stretch,
                style: loaded.style,
            };
            if !loaded.user_fallback_chain.is_empty()
                || st.font_system.db().query(&query) != Some(loaded.font.id())
            {
                return None;
            }
            let m = loaded.font.metrics();
            let (a, d) = (
                m.ascent / m.units_per_em as f32,
                -m.descent / m.units_per_em as f32,
            );
            metrics.push((crate::px(size_px * a), crate::px(size_px * d)));
        }
        let is_missing = |tail: &str| super::fast::reduced_shaper::is_missing_in_all(covered, tail);
        f(&is_missing, metrics)
    }

    pub fn new(system_font_fallback: &str) -> Self {
        let font_system = FontSystem::new();

        Self(RwLock::new(CosmicTextSystemState {
            font_system,
            reduced_shaper: None,
            scratch: ShapeBuffer::default(),
            layout_scratch: Vec::new(),
            shape_line_scratch: None,
            attrs_scratch: AttrsList::new(&Attrs::new()),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_images: HashMap::default(),
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: HashMap::default(),
            font_ids_by_family_cache: HashMap::default(),
            system_font_fallback: system_font_fallback.to_string(),
            missing_glyph_sink: None,
        }))
    }

    pub fn new_without_system_fonts(system_font_fallback: &str) -> Self {
        let font_system = FontSystem::new_with_locale_and_db(
            "en-US".to_string(),
            cosmic_text::fontdb::Database::new(),
        );

        Self(RwLock::new(CosmicTextSystemState {
            font_system,
            reduced_shaper: Some(ReducedShaper::default()),
            scratch: ShapeBuffer::default(),
            layout_scratch: Vec::new(),
            shape_line_scratch: None,
            attrs_scratch: AttrsList::new(&Attrs::new()),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_images: HashMap::default(),
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: HashMap::default(),
            font_ids_by_family_cache: HashMap::default(),
            system_font_fallback: system_font_fallback.to_string(),
            missing_glyph_sink: None,
        }))
    }
}

impl PlatformTextSystem for CosmicTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.write().add_fonts(fonts)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.write().missing_glyph_sink = sink;
    }

    fn all_font_names(&self) -> Vec<String> {
        let mut result = self
            .0
            .read()
            .font_system
            .db()
            .faces()
            .filter_map(|face| face.families.first().map(|family| family.0.clone()))
            .collect_vec();
        result.sort_unstable();
        result.dedup();
        result
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let mut state = self.0.write();
        let key = FontKey::new(
            font.family.clone(),
            font.features.clone(),
            font.fallbacks.clone(),
        );
        let candidates = if let Some(font_ids) = state.font_ids_by_family_cache.get(&key) {
            font_ids.as_slice()
        } else {
            let font_ids =
                state.load_family(&font.family, &font.features, font.fallbacks.as_ref())?;
            state.font_ids_by_family_cache.insert(key.clone(), font_ids);
            state.font_ids_by_family_cache[&key].as_ref()
        };

        let ix = find_best_match(font, candidates, &state)?;
        let base_id = candidates[ix];
        let requested_weight = Weight(font.weight.0.round().clamp(1.0, 1000.0) as u16);

        state.resolve_variations(base_id, &key, requested_weight, font.style)
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.write().prewarm_fonts(font_ids);
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let state = self.0.read();
        let loaded = state.loaded_font(font_id);
        let font = loaded.font.as_swash();
        let metrics = font.metrics(&loaded.normalized_coords);
        let mut min_y = -metrics.descent;
        let mut max_y = metrics.ascent;
        // Expand only the vertical bounds. Horizontal layout uses the advance width.
        if let Some(&[y1, y2, _, _, y3, y4]) = font
            .table(swash::tag_from_bytes(b"head"))
            .and_then(|head| head.get(38..44))
        {
            min_y = min_y.min(f32::from(i16::from_be_bytes([y1, y2])));
            max_y = max_y.max(f32::from(i16::from_be_bytes([y3, y4])));
        }

        FontMetrics {
            units_per_em: metrics.units_per_em as u32,
            ascent: metrics.ascent,
            descent: -metrics.descent,
            line_gap: metrics.leading,
            underline_position: metrics.underline_offset,
            underline_thickness: metrics.stroke_size,
            cap_height: metrics.cap_height,
            x_height: metrics.x_height,
            bounding_box: Bounds {
                origin: point(0.0, min_y),
                size: size(metrics.max_width, max_y - min_y),
            },
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let lock = self.0.read();
        let loaded = lock.loaded_font(font_id);
        let glyph_metrics = loaded
            .font
            .as_swash()
            .glyph_metrics(&loaded.normalized_coords);
        let glyph_id = glyph_id.0 as u16;
        Ok(Bounds {
            origin: point(0.0, 0.0),
            size: size(
                glyph_metrics.advance_width(glyph_id),
                glyph_metrics.advance_height(glyph_id),
            ),
        })
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.0.read().advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.0.write().raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.write().rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.layout_line_with_direction(text, font_size, runs, crate::BaseDirection::Ltr)
    }

    fn layout_line_with_direction(
        &self,
        text: &str,
        font_size: Pixels,
        runs: &[FontRun],
        base_direction: crate::BaseDirection,
    ) -> LineLayout {
        let mut state = self.0.write();
        if let Some(mark) = crate::bidi_direction_override_mark(text, base_direction) {
            let mark_len = mark.len_utf8();
            let mut prefixed = String::with_capacity(mark_len + text.len());
            prefixed.push(mark);
            prefixed.push_str(text);
            let mut prefixed_runs = runs.to_vec();
            if let Some(first) = prefixed_runs.first_mut() {
                first.len += mark_len;
            }
            let mut layout = state.layout_line(&prefixed, font_size, &prefixed_runs);
            crate::strip_leading_direction_mark(&mut layout, mark_len, text.len());
            layout.apply_bidi_levels(text, base_direction);
            return layout;
        }
        let mut layout = state.layout_line(text, font_size, runs);
        layout.apply_bidi_levels(text, base_direction);
        layout
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        TextRenderingMode::Subpixel
    }
}

impl CosmicTextSystemState {
    fn loaded_font(&self, font_id: FontId) -> &LoadedFont {
        &self.loaded_fonts[font_id.0]
    }

    fn resolve_variations(
        &mut self,
        base_id: FontId,
        font_key: &FontKey,
        requested_weight: Weight,
        style: crate::FontStyle,
    ) -> Result<FontId> {
        let base = &self.loaded_fonts[base_id.0];
        let axes = base.font.as_swash().variations();
        let requested_weight = if axes.find_by_tag(WGHT_TAG).is_some() {
            requested_weight
        } else {
            base.weight
        };
        let slanted = style != crate::FontStyle::Normal
            && axes.find_by_tag(SLNT_TAG).is_some()
            && base.style == Style::Normal;
        if base.weight == requested_weight && base.upright_coords.is_some() == slanted {
            return Ok(base_id);
        }
        let database_id = base.font.id();
        let key = LoadedFontKey {
            database_id,
            font: font_key.clone(),
            weight: requested_weight.0,
            slanted,
        };
        if let Some(&font_id) = self.loaded_font_ids_by_key.get(&key) {
            return Ok(font_id);
        }

        let font = self
            .font_system
            .get_font(database_id, requested_weight)
            .context("Could not load variable font weight")?;
        let normalized_coords = variation_coords(&font, requested_weight, slanted);

        let font_id = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(LoadedFont {
            upright_coords: slanted.then(|| variation_coords(&font, requested_weight, false)),
            charmap: swash::proxy::CharmapProxy::from_font(&font.as_swash()),
            font,
            weight: requested_weight,
            primary_family_name: base.primary_family_name.clone(),
            stretch: base.stretch,
            style: base.style,
            normalized_coords,
            features: base.features.clone(),
            is_known_emoji_font: base.is_known_emoji_font,
            user_fallback_chain: Arc::clone(&base.user_fallback_chain),
        });
        self.loaded_font_ids_by_key.insert(key, font_id);
        Ok(font_id)
    }

    fn prewarm_fonts(&mut self, font_ids: &[FontId]) {
        for &font_id in font_ids {
            let loaded = &self.loaded_fonts[font_id.0];
            let Some(family) = &loaded.primary_family_name else {
                continue;
            };
            let primary_attributes = loaded.attributes(font_id, family);
            self.font_system.get_font_matches(&primary_attributes);

            for (fallback_id, fallback_name) in &*loaded.user_fallback_chain {
                let fallback_attributes = loaded.attributes(*fallback_id, fallback_name);
                self.font_system.get_font_matches(&fallback_attributes);
            }
        }
    }
    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.font_ids_by_family_cache.clear();
        if let Some(reduced) = &mut self.reduced_shaper {
            reduced.clear();
        }
        let db = self.font_system.db_mut();
        for bytes in fonts {
            db.load_font_source(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        }
        Ok(())
    }
    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
        fallbacks: Option<&FontFallbacks>,
    ) -> Result<SmallVec<[FontId; 4]>> {
        let loaded_font_key = FontKey::new(
            SharedString::from(name.to_owned()),
            features.clone(),
            fallbacks.cloned(),
        );

        // recurse with `fallbacks = None` so a fallback family cannot pull in
        // another chain. missing fallback families are dropped so a typo in
        // settings still lets the primary family load.
        let user_fallback_chain: Arc<[(FontId, SharedString)]> = match fallbacks {
            Some(fallbacks) if !fallbacks.fallback_list().is_empty() => {
                let mut chain: Vec<(FontId, SharedString)> = Vec::new();
                for fallback_name in fallbacks.fallback_list() {
                    let fb_key = FontKey::new(
                        SharedString::from(fallback_name.clone()),
                        features.clone(),
                        None,
                    );
                    let fb_ids = if let Some(cached) = self.font_ids_by_family_cache.get(&fb_key) {
                        cached.clone()
                    } else {
                        let loaded = self.load_family(fallback_name, features, None)?;
                        self.font_ids_by_family_cache
                            .insert(fb_key.clone(), loaded.clone());
                        loaded
                    };
                    let Some(&fb_id) = fb_ids.first() else {
                        continue;
                    };
                    if let Some(family) = &self.loaded_fonts[fb_id.0].primary_family_name {
                        chain.push((fb_id, family.clone()));
                    }
                }
                Arc::from(chain)
            }
            _ => Arc::from(Vec::new()),
        };

        let name = crate::font_name_with_fallbacks(name, &self.system_font_fallback);

        let families = self
            .font_system
            .db()
            .faces()
            .filter(|face| face.families.iter().any(|family| *name == family.0))
            .map(|face| {
                (
                    face.id,
                    face.post_script_name.clone(),
                    face.weight,
                    face.families
                        .first()
                        .map(|f| SharedString::from(f.0.clone())),
                    face.stretch,
                    face.style,
                )
            })
            .collect::<SmallVec<[_; 4]>>();

        let cosmic_features = cosmic_font_features(features)?;

        let mut loaded_font_ids = SmallVec::new();
        for (database_id, postscript_name, face_weight, primary_family_name, stretch, style) in
            families
        {
            let key = LoadedFontKey {
                database_id,
                font: loaded_font_key.clone(),
                weight: face_weight.0,
                slanted: false,
            };
            if let Some(&font_id) = self.loaded_font_ids_by_key.get(&key) {
                self.loaded_fonts[font_id.0].user_fallback_chain = Arc::clone(&user_fallback_chain);
                loaded_font_ids.push(font_id);
                continue;
            }

            let font = self
                .font_system
                .get_font(database_id, face_weight)
                .context("Could not load font")?;

            // HACK: To let the storybook run and render Windows caption icons. We should actually do better font fallback.
            let allowed_bad_font_names = [
                "SegoeFluentIcons", // NOTE: Segoe fluent icons postscript name is inconsistent
                "Segoe Fluent Icons",
            ];

            // This only decides whether a face can be a primary font. The
            // editor measures layout with the width of 'm' and would panic
            // without it.
            //
            // Don't remove the face from the font database. Arabic, Devanagari
            // and emoji fonts often have no Latin glyphs, and they are exactly
            // what cosmic-text falls back to when the primary font lacks a
            // glyph.
            let charmap = swash::proxy::CharmapProxy::from_font(&font.as_swash());
            if charmap.materialize(&font.as_swash()).map('m') == 0
                && !allowed_bad_font_names.contains(&postscript_name.as_str())
                && !crate::platform::wgpu::fast::emoji_fonts::may_load_without_m(&postscript_name)
            {
                continue;
            };

            let normalized_coords = variation_coords(&font, face_weight, false);
            let font_id = FontId(self.loaded_fonts.len());
            loaded_font_ids.push(font_id);
            self.loaded_fonts.push(LoadedFont {
                font,
                charmap,
                weight: face_weight,
                primary_family_name,
                stretch,
                style,
                upright_coords: None,
                normalized_coords,
                features: cosmic_features.clone(),
                is_known_emoji_font: check_is_known_emoji_font(&postscript_name),
                user_fallback_chain: Arc::clone(&user_fallback_chain),
            });
            self.loaded_font_ids_by_key.insert(key, font_id);
        }

        Ok(loaded_font_ids)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let loaded = self.loaded_font(font_id);
        let glyph_metrics = loaded
            .font
            .as_swash()
            .glyph_metrics(&loaded.normalized_coords);
        Ok(Size {
            width: glyph_metrics.advance_width(glyph_id.0 as u16),
            height: glyph_metrics.advance_height(glyph_id.0 as u16),
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let loaded = self.loaded_font(font_id);
        let glyph_id = loaded.charmap.materialize(&loaded.font.as_swash()).map(ch);
        if glyph_id == 0 {
            None
        } else {
            Some(GlyphId(glyph_id.into()))
        }
    }

    fn raster_bounds(&mut self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let image = self.render_glyph_image(params)?;
        if image.placement.width == 0 || image.placement.height == 0 {
            return Ok(Bounds::default());
        }
        // Pad non-empty glyph tiles with a 1px transparent gutter on every side so bilinear
        // sampling under zoomed/rotated transforms never clips edge coverage or bleeds into
        // adjacent atlas tiles.
        let bounds = Bounds {
            origin: point(
                (image.placement.left - 1).into(),
                (-image.placement.top - 1).into(),
            ),
            size: size(
                (image.placement.width + 2).into(),
                (image.placement.height + 2).into(),
            ),
        };
        self.pending_glyph_images.insert(params.clone(), image);
        Ok(bounds)
    }
    fn rasterize_glyph(
        &mut self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        }

        let mut image = match self.pending_glyph_images.remove(params) {
            Some(image) => image,
            None => self.render_glyph_image(params)?,
        };
        let bitmap_size = glyph_bounds.size;
        let src_w = image.placement.width as usize;
        let src_h = image.placement.height as usize;
        let pad_bitmap = |src: &[u8], src_bpp: usize, dst_bpp: usize| -> Vec<u8> {
            let dst_w = bitmap_size.width.0 as usize;
            let dst_h = bitmap_size.height.0 as usize;
            let mut out = vec![0u8; dst_w * dst_h * dst_bpp];
            let copy_w = src_w.min(dst_w.saturating_sub(2));
            let copy_h = src_h.min(dst_h.saturating_sub(2));
            for y in 0..copy_h {
                let src_off = y * src_w * src_bpp;
                let dst_off = ((y + 1) * dst_w + 1) * dst_bpp;
                let src_row = &src[src_off..src_off + copy_w * src_bpp];
                let dst_row = &mut out[dst_off..dst_off + copy_w * dst_bpp];
                if src_bpp == dst_bpp {
                    dst_row.copy_from_slice(src_row);
                } else {
                    for (pixel, &alpha) in dst_row.chunks_exact_mut(4).zip(src_row) {
                        pixel.fill(alpha);
                    }
                }
            }
            out
        };
        match image.content {
            swash::scale::image::Content::Color | swash::scale::image::Content::SubpixelMask => {
                // Convert from RGBA to BGRA.
                for pixel in image.data.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                Ok((bitmap_size, pad_bitmap(&image.data, 4, 4)))
            }
            swash::scale::image::Content::Mask => {
                let bpp = if params.subpixel_rendering { 4 } else { 1 };
                Ok((bitmap_size, pad_bitmap(&image.data, 1, bpp)))
            }
        }
    }

    fn render_glyph_image(
        &mut self,
        params: &RenderGlyphParams,
    ) -> Result<swash::scale::image::Image> {
        let loaded_font = &self.loaded_fonts[params.font_id.0];
        let font_ref = loaded_font.font.as_swash();
        let pixel_size = f32::from(params.font_size);

        let subpixel_offset = Vector::new(
            params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
            params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
        );

        let mut scaler = self
            .swash_scale_context
            .builder(font_ref)
            .size(pixel_size * params.scale_factor)
            .hint(params.subpixel_rendering)
            .normalized_coords(&loaded_font.normalized_coords)
            .build();

        let sources: &[Source] = if params.is_emoji {
            &[
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline,
            ]
        } else {
            &[Source::Bitmap(StrikeWith::ExactSize), Source::Outline]
        };

        let mut renderer = Render::new(sources);
        if params.subpixel_rendering {
            // There seems to be a bug in Swash where the B and R values are swapped.
            renderer
                .format(Format::subpixel_bgra())
                .offset(subpixel_offset);
        } else {
            renderer.format(Format::Alpha).offset(subpixel_offset);
        }

        let glyph_id: u16 = params.glyph_id.0.try_into()?;
        renderer
            .render(&mut scaler, glyph_id)
            .with_context(|| format!("unable to render glyph via swash for {params:?}"))
    }

    /// This is used when cosmic_text has chosen a fallback font instead of using the requested
    /// font, typically to handle some unicode characters. When this happens, `loaded_fonts` may not
    /// yet have an entry for this fallback font, and so one is added.
    ///
    /// Note that callers shouldn't use this `FontId` somewhere that will retrieve the corresponding
    /// `LoadedFont.features`, as it will have an arbitrarily chosen or empty value. The only
    /// current use of this field is for the *input* of `layout_line`, and so it's fine to use
    /// `font_id_for_cosmic_id` when computing the *output* of `layout_line`.
    fn font_id_for_cosmic_id(
        &mut self,
        id: cosmic_text::fontdb::ID,
        requested_weight: Weight,
        wants_slant: bool,
    ) -> Result<FontId> {
        let font = self
            .font_system
            .get_font(id, requested_weight)
            .context("failed to load fallback font")?;
        let face = self
            .font_system
            .db()
            .face(id)
            .context("missing fallback font face")?;
        let axes = font.as_swash().variations();
        let effective_weight = if axes.find_by_tag(WGHT_TAG).is_some() {
            requested_weight
        } else {
            face.weight
        };
        let slanted =
            wants_slant && face.style == Style::Normal && axes.find_by_tag(SLNT_TAG).is_some();
        if let Some(ix) = self.loaded_fonts.iter().position(|loaded| {
            loaded.font.id() == id
                && loaded.weight == effective_weight
                && loaded.upright_coords.is_some() == slanted
        }) {
            return Ok(FontId(ix));
        }
        let normalized_coords = variation_coords(&font, effective_weight, slanted);
        let font_id = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(LoadedFont {
            upright_coords: slanted.then(|| variation_coords(&font, effective_weight, false)),
            charmap: swash::proxy::CharmapProxy::from_font(&font.as_swash()),
            font,
            weight: effective_weight,
            primary_family_name: face
                .families
                .first()
                .map(|f| SharedString::from(f.0.clone())),
            stretch: face.stretch,
            style: face.style,
            normalized_coords,
            features: CosmicFontFeatures::new(),
            is_known_emoji_font: check_is_known_emoji_font(&face.post_script_name),
            user_fallback_chain: Arc::from(Vec::new()),
        });

        Ok(font_id)
    }
    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        if contains_paragraph_separator(text) {
            self.layout_line_with_separators(text, font_size, font_runs)
        } else {
            self.layout_line_no_separators(text, font_size, font_runs)
        }
    }

    fn layout_line_with_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        let mut layout = LineLayout {
            font_size,
            len: text.len(),
            ..Default::default()
        };
        let mut paragraph_start = 0;

        for (separator_start, separator) in text
            .char_indices()
            .filter(|(_, character)| is_paragraph_separator(*character))
        {
            let separator_end = separator_start + separator.len_utf8();
            self.shape_segment(
                text,
                paragraph_start..separator_start,
                font_size,
                font_runs,
                &mut layout,
            );
            self.shape_segment(
                text,
                separator_start..separator_end,
                font_size,
                font_runs,
                &mut layout,
            );
            paragraph_start = separator_end;
        }

        self.shape_segment(
            text,
            paragraph_start..text.len(),
            font_size,
            font_runs,
            &mut layout,
        );

        layout
    }

    fn shape_segment(
        &mut self,
        text: &str,
        range: Range<usize>,
        font_size: Pixels,
        font_runs: &[FontRun],
        layout: &mut LineLayout,
    ) {
        if range.is_empty() {
            return;
        }

        let segment_font_runs = clip_font_runs(font_runs, range.clone());
        let segment =
            self.layout_line_no_separators(&text[range.clone()], font_size, &segment_font_runs);

        let mut segment_runs = segment.runs;
        for run in &mut segment_runs {
            for glyph in &mut run.glyphs {
                glyph.index += range.start;
                glyph.position.x += layout.width;
            }
        }

        for mut run in segment_runs {
            if let Some(same_run) = layout
                .runs
                .last_mut()
                .filter(|last| last.font_id == run.font_id)
            {
                same_run.glyphs.append(&mut run.glyphs);
            } else {
                layout.runs.push(run);
            }
        }

        layout.width += segment.width;
        layout.ascent = layout.ascent.max(segment.ascent);
        layout.descent = layout.descent.max(segment.descent);
    }

    fn layout_line_no_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        // Keep the glyph buffer for the next nonempty line.
        if text.is_empty() {
            return LineLayout {
                font_size,
                ..Default::default()
            };
        }
        self.attrs_scratch.clear_spans();
        let mut offs = 0;
        for run in font_runs {
            let run_end = offs + run.len;
            let loaded = &self.loaded_fonts[run.font_id.0];
            let Some(family) = &loaded.primary_family_name else {
                offs = run_end;
                continue;
            };
            let primary_attrs = loaded.attributes(run.font_id, family);
            // fallback fonts never take ASCII (`pick_covering_slot`), so an
            // ASCII run is one primary span.
            if loaded.user_fallback_chain.is_empty()
                || text.get(offs..run_end).is_some_and(str::is_ascii)
            {
                self.attrs_scratch.add_span(offs..run_end, &primary_attrs);
            } else {
                let chain = &loaded.user_fallback_chain;
                let mut fallback_attrs: SmallVec<[Option<Attrs<'_>>; 4]> =
                    chain.iter().map(|_| None).collect();
                let covers = |id, ch| charmap_covers(&self.loaded_fonts, id, ch);
                for span in compute_run_spans(
                    text,
                    offs,
                    run.len,
                    run.font_id,
                    &loaded.user_fallback_chain,
                    &covers,
                ) {
                    let attrs = match span.slot {
                        None => &primary_attrs,
                        Some(ix) => &*fallback_attrs[ix]
                            .get_or_insert_with(|| loaded.attributes(chain[ix].0, &chain[ix].1)),
                    };
                    self.attrs_scratch.add_span(span.start..span.end, attrs);
                }
            }
            offs = run_end;
        }

        let shaping = cosmic_text::Shaping::Advanced;
        let attrs = &self.attrs_scratch;
        let build = |line: Option<ShapeLine>, fonts: &mut FontSystem| match line {
            Some(mut line) => {
                line.build(fonts, text, attrs, shaping, 4);
                line
            }
            None => ShapeLine::new(fonts, text, attrs, shaping, 4),
        };
        let mut scratch = self.shape_line_scratch.take();
        let mut exact = false;
        if !text.is_ascii()
            && let Some(reduced) = &mut self.reduced_shaper
            && let Some(runs) = reducible_runs(text, font_runs, &self.loaded_fonts)
            && let Some(fonts) = reduced.font_system(&mut self.font_system, &runs)
        {
            let line = build(scratch, fonts);
            exact = reduced.is_exact(&line, text, &runs);
            scratch = Some(line);
        }
        let line = match scratch {
            Some(line) if exact => line,
            scratch => build(scratch, &mut self.font_system),
        };
        let mut layout_lines = std::mem::take(&mut self.layout_scratch);
        line.layout_to_buffer(
            &mut self.scratch,
            f32::from(font_size),
            None, // We do our own wrapping
            // `Wrap::None` drops a leading LTR span in RTL lines in cosmic-text 0.19.0.
            // `Wrap::Word` with no width limit keeps a single line without wrapping.
            cosmic_text::Wrap::Word,
            Ellipsize::None,
            None,
            &mut layout_lines,
            None,
            cosmic_text::Hinting::Disabled,
        );
        let rtl = line.rtl;
        self.shape_line_scratch = Some(line);

        let Some(layout) = layout_lines.first_mut() else {
            self.layout_scratch = layout_lines;
            return LineLayout {
                font_size,
                len: text.len(),
                ..Default::default()
            };
        };

        let missing_glyphs = self.missing_glyph_sink.as_ref().map(|_| {
            self.missing_glyphs(
                text,
                font_runs,
                layout
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.glyph_id == 0)
                    .map(|glyph| glyph.start),
            )
        });

        // Resolve fallback IDs before the glyph metrics borrow the loaded fonts.
        layout.glyphs.retain_mut(|glyph| {
            let loaded = &self.loaded_fonts[glyph.metadata];
            if loaded.font.id() == glyph.font_id {
                return true;
            }
            match self.font_id_for_cosmic_id(
                glyph.font_id,
                loaded.weight,
                loaded.upright_coords.is_some(),
            ) {
                std::result::Result::Ok(id) => {
                    glyph.metadata = id.0;
                    true
                }
                Err(error) => {
                    log::warn!(
                        "failed to resolve cosmic font id {:?}: {error:#}",
                        glyph.font_id
                    );
                    false
                }
            }
        });

        let mut runs: Vec<ShapedRun> = Vec::with_capacity(1);
        let mut advance_shift = 0.0;
        let mut metrics: Option<(_, swash::GlyphMetrics<'_>, swash::GlyphMetrics<'_>)> = None;
        for glyph in &layout.glyphs {
            let font_id = FontId(glyph.metadata);
            let loaded_font = &self.loaded_fonts[font_id.0];
            let is_emoji = loaded_font.is_known_emoji_font;

            // HACK: Prevent crash caused by variation selectors.
            if glyph.glyph_id == 3 && is_emoji {
                continue;
            }

            let advance_delta = loaded_font.upright_coords.as_ref().map_or(0.0, |upright| {
                let key = (font_id, glyph.font_size.to_bits());
                if metrics.as_ref().is_none_or(|(cached, _, _)| *cached != key) {
                    let font = loaded_font.font.as_swash();
                    metrics = Some((
                        key,
                        font.glyph_metrics(upright).scale(glyph.font_size),
                        font.glyph_metrics(&loaded_font.normalized_coords)
                            .scale(glyph.font_size),
                    ));
                }
                metrics.as_ref().map_or(0.0, |(_, upright, varied)| {
                    varied.advance_width(glyph.glyph_id) - upright.advance_width(glyph.glyph_id)
                })
            });
            let shift = if rtl {
                -advance_shift - advance_delta
            } else {
                advance_shift
            };
            advance_shift += advance_delta;
            let shaped_glyph = ShapedGlyph {
                id: GlyphId(glyph.glyph_id as u32),
                position: point(
                    (glyph.x + shift + glyph.x_offset * f32::from(font_size)).into(),
                    (glyph.y - glyph.y_offset * f32::from(font_size)).into(),
                ),
                index: glyph.start,
                is_emoji,
            };

            if let Some(last_run) = runs.last_mut().filter(|last_run| {
                last_run.font_id == font_id && last_run.bidi_level == glyph.level.number()
            }) {
                last_run.glyphs.push(shaped_glyph);
            } else {
                let mut glyphs = Vec::with_capacity(if runs.is_empty() {
                    layout.glyphs.len()
                } else {
                    4
                });
                glyphs.push(shaped_glyph);
                runs.push(ShapedRun {
                    font_id,
                    glyphs,
                    bidi_level: glyph.level.number(),
                });
            }
        }

        // Cosmic emits RTL glyphs from right to left. Reverse into visual left-to-right order
        // so zero-width glyphs stay before the visible glyph that shares their x coordinate.
        if rtl {
            runs.reverse();
            for run in &mut runs {
                run.glyphs.reverse();
                for glyph in &mut run.glyphs {
                    glyph.position.x += crate::px(advance_shift);
                }
            }
        }
        if let Some((sink, missing_glyphs)) = self.missing_glyph_sink.as_ref().zip(missing_glyphs) {
            sink.report(missing_glyphs);
        }

        let result = LineLayout {
            font_size,
            width: (layout.w + advance_shift).into(),
            ascent: layout.max_ascent.into(),
            descent: layout.max_descent.into(),
            runs,
            len: text.len(),
            base_direction: if rtl {
                crate::BaseDirection::Rtl
            } else {
                crate::BaseDirection::Ltr
            },
        };
        self.layout_scratch = layout_lines;
        result
    }

    fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        let mut missing_text_indices = missing_text_indices.into_iter().peekable();
        if missing_text_indices.peek().is_none() {
            return Vec::new();
        }
        let mut missing_text_indices = missing_text_indices.collect::<Vec<_>>();
        missing_text_indices.sort_unstable();
        missing_text_indices.dedup();

        let mut font_run_index = 0;
        let mut font_run_end = font_runs.first().map_or(0, |font_run| font_run.len);
        let mut missing_glyphs = Vec::new();
        let mut missing_index = 0;
        for (grapheme_start, grapheme) in text.grapheme_indices(true) {
            let grapheme_end = grapheme_start + grapheme.len();
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_start)
            {
                missing_index += 1;
            }
            let Some(&text_index) = missing_text_indices.get(missing_index) else {
                break;
            };
            if text_index >= grapheme_end {
                continue;
            }

            while font_run_end <= text_index && font_run_index + 1 < font_runs.len() {
                font_run_index += 1;
                let Some(font_run) = font_runs.get(font_run_index) else {
                    break;
                };
                font_run_end += font_run.len;
            }
            let font_class = self.fallback_font_class(
                font_runs
                    .get(font_run_index)
                    .or_else(|| font_runs.last())
                    .map(|font_run| font_run.font_id),
            );
            missing_glyphs.push(MissingGlyph::new(grapheme.into(), font_class));
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_end)
            {
                missing_index += 1;
            }
        }
        missing_glyphs
    }

    fn fallback_font_class(&self, font_id: Option<FontId>) -> FallbackFontClass {
        let Some(font_id) = font_id else {
            return FallbackFontClass::Proportional;
        };
        let loaded_font = self.loaded_font(font_id);
        let is_monospace = self
            .font_system
            .db()
            .face(loaded_font.font.id())
            .is_some_and(|face| face.monospaced);
        if is_monospace {
            FallbackFontClass::Monospace
        } else {
            FallbackFontClass::Proportional
        }
    }
}

#[inline(always)]
fn is_paragraph_separator(character: char) -> bool {
    unicode_bidi::bidi_class(character) == unicode_bidi::BidiClass::B
}

fn contains_paragraph_separator(text: &str) -> bool {
    if text
        .bytes()
        .any(|byte| matches!(byte, b'\n' | b'\r' | 0x1c | 0x1d | 0x1e))
    {
        return true;
    }

    !text.is_ascii() && text.chars().any(is_paragraph_separator)
}

fn clip_font_runs(font_runs: &[FontRun], range: Range<usize>) -> SmallVec<[FontRun; 4]> {
    let mut clipped = SmallVec::new();
    let mut offs = 0;
    for run in font_runs {
        let run_start = offs;
        offs += run.len;
        if offs <= range.start {
            continue;
        }
        if run_start >= range.end {
            break;
        }
        let start = run_start.max(range.start);
        let end = offs.min(range.end);
        if start < end {
            clipped.push(FontRun {
                len: end - start,
                font_id: run.font_id,
            });
        }
    }
    clipped
}

#[cfg(all(feature = "font-kit", target_os = "linux"))]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    let candidate_properties = candidates
        .iter()
        .map(|font_id| {
            let database_id = state.loaded_font(*font_id).font.id();
            let face_info = state
                .font_system
                .db()
                .face(database_id)
                .context("font face not found in database")?;
            Ok(face_info_into_properties(face_info))
        })
        .collect::<Result<SmallVec<[_; 4]>>>()?;

    let ix =
        font_kit::matching::find_best_match(&candidate_properties, &font_into_properties(font))
            .context("requested font family contains no font matching the other parameters")?;

    Ok(ix)
}

#[cfg(not(all(feature = "font-kit", target_os = "linux")))]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    if candidates.is_empty() {
        anyhow::bail!("requested font family contains no font matching the other parameters");
    }
    if candidates.len() == 1 {
        return Ok(0);
    }

    let target_weight = font.weight.0;
    let target_italic = matches!(
        font.style,
        crate::FontStyle::Italic | crate::FontStyle::Oblique
    );

    let mut best_index = 0;
    let mut best_score = u32::MAX;

    for (index, font_id) in candidates.iter().enumerate() {
        let database_id = state.loaded_font(*font_id).font.id();
        let face_info = state
            .font_system
            .db()
            .face(database_id)
            .context("font face not found in database")?;

        let is_italic = matches!(
            face_info.style,
            cosmic_text::Style::Italic | cosmic_text::Style::Oblique
        );
        let style_penalty: u32 = if is_italic == target_italic { 0 } else { 1000 };
        let weight_diff = (face_info.weight.0 as i32 - target_weight as i32).unsigned_abs();
        let score = style_penalty + weight_diff;

        if score < best_score {
            best_score = score;
            best_index = index;
        }
    }

    Ok(best_index)
}

/// one contiguous slice of a `FontRun` that maps to a single slot. `slot` is
/// `None` for the primary font and `Some(ix)` for `fallback_chain[ix]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RunSpan {
    start: usize,
    end: usize,
    slot: Option<usize>,
    font_id: FontId,
}

/// walks `text[run_offset..run_offset + run_len]` and groups codepoints into
/// spans. inheriting codepoints stay in the current span so shaping clusters
/// like emoji zwj sequences and combining marks are not torn apart.
fn compute_run_spans(
    text: &str,
    run_offset: usize,
    run_len: usize,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
    covers: &impl Fn(FontId, char) -> bool,
) -> SmallVec<[RunSpan; 4]> {
    let mut spans = SmallVec::new();
    let run_end = run_offset + run_len;
    if run_end <= run_offset {
        return spans;
    }
    if fallback_chain.is_empty() {
        spans.push(RunSpan {
            start: run_offset,
            end: run_end,
            slot: None,
            font_id: primary,
        });
        return spans;
    }
    let run_text = &text[run_offset..run_end];
    let mut span_start = run_offset;
    let mut span_slot: Option<usize> = None;
    let mut span_font_id = primary;
    for (grapheme_idx, grapheme) in run_text.grapheme_indices(true) {
        let abs = run_offset + grapheme_idx;
        let ch = grapheme.chars().next().unwrap_or('\0');
        let next_slot = pick_covering_slot(ch, span_slot, primary, fallback_chain, covers);
        if next_slot == span_slot {
            continue;
        }
        if abs > span_start {
            spans.push(RunSpan {
                start: span_start,
                end: abs,
                slot: span_slot,
                font_id: span_font_id,
            });
        }
        span_start = abs;
        span_slot = next_slot;
        span_font_id = slot_font_id(next_slot, primary, fallback_chain);
    }
    if span_start < run_end {
        spans.push(RunSpan {
            start: span_start,
            end: run_end,
            slot: span_slot,
            font_id: span_font_id,
        });
    }
    spans
}

fn slot_font_id(
    slot: Option<usize>,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
) -> FontId {
    match slot {
        None => primary,
        Some(ix) => fallback_chain[ix].0,
    }
}

fn pick_covering_slot(
    ch: char,
    current: Option<usize>,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
    covers: &impl Fn(FontId, char) -> bool,
) -> Option<usize> {
    if (ch as u32) <= 0x7F {
        return None;
    }
    if covers(primary, ch) {
        return None;
    }
    let current_id = slot_font_id(current, primary, fallback_chain);
    if covers(current_id, ch) {
        return current;
    }

    fallback_chain
        .iter()
        .position(|(fb_id, _)| covers(*fb_id, ch))
}

/// The runs of the line, or `None` when a run needs its own fallback fonts.
fn reducible_runs<'a>(
    text: &'a str,
    font_runs: &[FontRun],
    loaded_fonts: &'a [LoadedFont],
) -> Option<SmallVec<[Run<'a>; 4]>> {
    let mut start = 0;
    (font_runs.iter())
        .map(|run| {
            let loaded = &loaded_fonts[run.font_id.0];
            let run_text = text.get(start..start + run.len)?;
            start += run.len;
            let family = loaded.primary_family_name.as_ref()?;
            (loaded.user_fallback_chain.is_empty()).then_some((run_text, family, &*loaded.font))
        })
        .collect()
}

fn charmap_covers(loaded_fonts: &[LoadedFont], id: FontId, ch: char) -> bool {
    loaded_fonts
        .get(id.0)
        .is_some_and(|loaded| loaded.charmap.materialize(&loaded.font.as_swash()).map(ch) != 0)
}

fn cosmic_font_features(features: &FontFeatures) -> Result<CosmicFontFeatures> {
    let mut result = CosmicFontFeatures::new();
    for feature in features.0.iter() {
        let name_bytes: [u8; 4] = feature
            .0
            .as_bytes()
            .try_into()
            .context("Incorrect feature flag format")?;

        let tag = cosmic_text::FeatureTag::new(&name_bytes);

        result.set(tag, feature.1);
    }
    Ok(result)
}

#[cfg(all(feature = "font-kit", target_os = "linux"))]
fn font_into_properties(font: &crate::Font) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match font.style {
            crate::FontStyle::Normal => font_kit::properties::Style::Normal,
            crate::FontStyle::Italic => font_kit::properties::Style::Italic,
            crate::FontStyle::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(font.weight.0),
        stretch: Default::default(),
    }
}

#[cfg(all(feature = "font-kit", target_os = "linux"))]
fn face_info_into_properties(
    face_info: &cosmic_text::fontdb::FaceInfo,
) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match face_info.style {
            cosmic_text::Style::Normal => font_kit::properties::Style::Normal,
            cosmic_text::Style::Italic => font_kit::properties::Style::Italic,
            cosmic_text::Style::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(face_info.weight.0.into()),
        stretch: match face_info.stretch {
            cosmic_text::Stretch::Condensed => font_kit::properties::Stretch::CONDENSED,
            cosmic_text::Stretch::Expanded => font_kit::properties::Stretch::EXPANDED,
            cosmic_text::Stretch::ExtraCondensed => font_kit::properties::Stretch::EXTRA_CONDENSED,
            cosmic_text::Stretch::ExtraExpanded => font_kit::properties::Stretch::EXTRA_EXPANDED,
            cosmic_text::Stretch::Normal => font_kit::properties::Stretch::NORMAL,
            cosmic_text::Stretch::SemiCondensed => font_kit::properties::Stretch::SEMI_CONDENSED,
            cosmic_text::Stretch::SemiExpanded => font_kit::properties::Stretch::SEMI_EXPANDED,
            cosmic_text::Stretch::UltraCondensed => font_kit::properties::Stretch::ULTRA_CONDENSED,
            cosmic_text::Stretch::UltraExpanded => font_kit::properties::Stretch::ULTRA_EXPANDED,
        },
    }
}

pub(crate) fn check_is_known_emoji_font(postscript_name: &str) -> bool {
    // TODO: Include other common emoji fonts
    postscript_name == "NotoColorEmoji"
}
