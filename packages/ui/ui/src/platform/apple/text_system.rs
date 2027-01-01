use crate::collections::{HashMap, HashSet};
use crate::{
    Bounds, DevicePixels, Font, FontFallbacks, FontFeatures, FontId, FontMetrics, FontRun,
    FontStyle, FontWeight, GlyphId, LineLayout, Pixels, PlatformTextSystem, RenderGlyphParams,
    Result, SUBPIXEL_VARIANTS_X, ShapedGlyph, ShapedRun, SharedString, Size, TextRenderingMode,
    point, px, size, swap_rgba_pa_to_bgra,
};
use anyhow::anyhow;
use core_foundation::{
    array::{CFArray, CFArrayRef},
    attributed_string::CFMutableAttributedString,
    base::{CFRange, TCFType},
    number::CFNumber,
    string::CFString,
};
use core_graphics::{
    base::{CGFloat, CGGlyph, kCGImageAlphaPremultipliedLast},
    color_space::CGColorSpace,
    context::{CGContext, CGTextDrawingMode},
    geometry::CGPoint,
};
use core_text::{
    font::{CTFont, CTFontNameSpecifier, CTFontRef, new_from_descriptor},
    font_collection::CTFontCollectionRef,
    font_descriptor::{
        CTFontDescriptor, kCTFontSlantTrait, kCTFontSymbolicTrait, kCTFontWeightTrait,
        kCTFontWidthTrait,
    },
    line::CTLine,
    string_attributes::kCTFontAttributeName,
};
use font_kit::{
    font::Font as FontKitFont,
    handle::Handle,
    metrics::Metrics,
    properties::{Style as FontkitStyle, Weight as FontkitWeight},
    source::SystemSource,
    sources::mem::MemSource,
};
use parking_lot::{RwLock, RwLockUpgradableReadGuard};
use pathfinder_geometry::{
    rect::{RectF, RectI},
    transform2d::Transform2F,
    vector::Vector2F,
};
use smallvec::SmallVec;
use std::{borrow::Cow, char, convert::TryFrom, sync::Arc};

#[cfg(target_os = "macos")]
use {
    crate::{Hsla, Rgba},
    core_foundation::base::CFType,
    std::sync::OnceLock,
};

use crate::platform::apple::open_type::apply_features_and_fallbacks;

#[allow(non_upper_case_globals)]
const kCGImageAlphaOnly: u32 = 7;

const SLNT_AXIS_TAG: i64 = u32::from_be_bytes(*b"slnt") as i64;
const WGHT_AXIS_TAG: i64 = u32::from_be_bytes(*b"wght") as i64;

/// Apple text system using CoreText for font shaping.
pub struct AppleTextSystem(RwLock<AppleTextSystemState>);

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct FontKey {
    font_family: SharedString,
    font_features: FontFeatures,
    pub(crate) font_fallbacks: Option<FontFallbacks>,
}

struct AppleTextSystemState {
    memory_source: MemSource,
    system_source: SystemSource,
    fonts: Vec<FontKitFont>,
    font_selections: HashMap<Font, FontId>,
    font_ids_by_postscript_name: HashMap<(String, Option<i32>, Option<i32>), FontId>,
    font_ids_by_font_key: HashMap<FontKey, SmallVec<[FontId; 4]>>,
    postscript_names_by_font_id: HashMap<FontId, String>,
    sized_fonts: crate::platform::apple::fast::text_system::SizedFonts,
    native_font_ids: crate::platform::apple::fast::text_system::NativeFontIds,
    font_vertical_metrics: crate::platform::apple::fast::text_system::FontVerticalMetrics,
    run_scratch: crate::platform::apple::fast::text_system::RunScratch,
    color_bitmap_fonts: crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts,
}

impl AppleTextSystem {
    /// Create a new AppleTextSystem.
    pub fn new() -> Self {
        Self(RwLock::new(AppleTextSystemState {
            memory_source: MemSource::empty(),
            system_source: SystemSource::new(),
            fonts: Vec::new(),
            font_selections: HashMap::default(),
            font_ids_by_postscript_name: HashMap::default(),
            font_ids_by_font_key: HashMap::default(),
            postscript_names_by_font_id: HashMap::default(),
            sized_fonts: crate::platform::apple::fast::text_system::SizedFonts::default(),
            native_font_ids: crate::platform::apple::fast::text_system::NativeFontIds::default(),
            font_vertical_metrics:
                crate::platform::apple::fast::text_system::FontVerticalMetrics::default(),
            run_scratch: crate::platform::apple::fast::text_system::RunScratch::default(),
            color_bitmap_fonts:
                crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts::default(),
        }))
    }
}

impl Default for AppleTextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformTextSystem for AppleTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.write().add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        let Some(descriptors) = system_font_descriptors() else {
            return Vec::new();
        };
        let mut names: Vec<_> = descriptors
            .into_iter()
            .filter_map(|descriptor| lenient_font_attributes::family_name(&descriptor))
            .collect();
        if let Ok(fonts_in_memory) = self.0.read().memory_source.all_families() {
            names.extend(fonts_in_memory);
        }
        names
    }

    fn font_families_with_full_names(&self) -> Vec<(String, Option<String>)> {
        let Some(descriptors) = system_font_descriptors() else {
            return Vec::new();
        };
        let mut names: Vec<_> = descriptors
            .into_iter()
            .filter_map(|descriptor| {
                let family = lenient_font_attributes::family_name(&descriptor)?;
                let font = new_from_descriptor(&descriptor, 12.0);
                Some((family, full_font_name(&font)))
            })
            .collect();
        let memory_fonts = self.0.read().memory_source.all_fonts().unwrap_or_default();
        names.extend(memory_fonts.into_iter().filter_map(|handle| {
            let font = handle.load().ok()?.native_font();
            let family = font.get_string_by_name_key(CTFontNameSpecifier::Family)?;
            Some((family, full_font_name(&font)))
        }));
        names
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let lock = self.0.upgradable_read();
        if let Some(font_id) = lock.font_selections.get(font) {
            Ok(*font_id)
        } else {
            let mut lock = RwLockUpgradableReadGuard::upgrade(lock);
            let font_key = FontKey {
                font_family: font.family.clone(),
                font_features: font.features.clone(),
                font_fallbacks: font.fallbacks.clone(),
            };
            let candidates = if let Some(font_ids) = lock.font_ids_by_font_key.get(&font_key) {
                font_ids.as_slice()
            } else {
                let font_ids =
                    lock.load_family(&font.family, &font.features, font.fallbacks.as_ref())?;
                lock.font_ids_by_font_key.insert(font_key.clone(), font_ids);
                lock.font_ids_by_font_key[&font_key].as_ref()
            };

            let candidate_properties = candidates
                .iter()
                .map(|font_id| lock.fonts[font_id.0].properties())
                .collect::<SmallVec<[_; 4]>>();

            let ix = font_kit::matching::find_best_match(
                &candidate_properties,
                &font_kit::properties::Properties {
                    style: fontkit_style(font.style),
                    weight: fontkit_weight(font.weight),
                    stretch: Default::default(),
                },
            )?;

            let base_id = candidates[ix];
            let font_id = if let Some(varied_font) =
                apply_font_variations(&lock.fonts[base_id.0], font.weight.0 as f64, font.style)
            {
                let native = varied_font.native_font();
                let lookup_key = font_lookup_key(&native, native.postscript_name());
                if let Some(&existing_id) = lock.font_ids_by_postscript_name.get(&lookup_key) {
                    existing_id
                } else {
                    let state = &mut *lock;
                    let new_id = FontId(state.fonts.len());
                    let postscript_name = lookup_key.0.clone();
                    state.font_ids_by_postscript_name.insert(lookup_key, new_id);
                    state
                        .postscript_names_by_font_id
                        .insert(new_id, postscript_name);
                    state.fonts.push(varied_font);
                    crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts::note(
                        &mut state.color_bitmap_fonts,
                        new_id,
                        &state.fonts[new_id.0],
                    );
                    new_id
                }
            } else {
                base_id
            };
            lock.font_selections.insert(font.clone(), font_id);
            Ok(font_id)
        }
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        font_kit_metrics_to_metrics(self.0.read().fonts[font_id.0].metrics())
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        Ok(bounds_from_rect(
            self.0.read().fonts[font_id.0].typographic_bounds(glyph_id.0)?,
        ))
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.0.read().advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.0.read().raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        glyph_id: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.read().rasterize_glyph(glyph_id, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        self.0.write().layout_line_with_direction(
            text,
            font_size,
            font_runs,
            crate::BaseDirection::Ltr,
        )
    }

    fn layout_line_with_direction(
        &self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
        base_direction: crate::BaseDirection,
    ) -> LineLayout {
        self.0
            .write()
            .layout_line_with_direction(text, font_size, font_runs, base_direction)
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        TextRenderingMode::Grayscale
    }

    #[cfg(target_os = "macos")]
    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        // When font smoothing is enabled, CoreGraphics thickens glyph strokes by an amount that
        // depends on the foreground color's luminance. We replicate the logic used by CoreGraphics
        // to select between the different levels of dilation.
        if !font_smoothing_allowed_by_user() {
            return 0;
        }
        let rgba: Rgba = color.into();
        let luminance = 0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b;
        let level = ((4.0 * luminance) + 0.5).floor() as i32;
        level.clamp(0, 4) as u8
    }
}

#[cfg(target_os = "macos")]
fn font_smoothing_allowed_by_user() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED.get_or_init(|| {
        use core_foundation_sys::preferences::{
            CFPreferencesCopyAppValue, kCFPreferencesCurrentApplication,
        };

        let key = CFString::new("AppleFontSmoothing");
        let value_ref = unsafe {
            CFPreferencesCopyAppValue(key.as_concrete_TypeRef(), kCFPreferencesCurrentApplication)
        };
        if value_ref.is_null() {
            return true;
        }
        let value = unsafe { CFType::wrap_under_create_rule(value_ref) };
        let Some(number) = value.downcast_into::<CFNumber>() else {
            return true;
        };
        // Only an explicit value of `0` means that font smoothing is disabled.
        number.to_i64() != Some(0)
    })
}

impl AppleTextSystemState {
    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        let fonts = fonts
            .into_iter()
            .map(|bytes| match bytes {
                Cow::Borrowed(embedded_font) => {
                    let data_provider = unsafe {
                        core_graphics::data_provider::CGDataProvider::from_slice(embedded_font)
                    };
                    let font = core_graphics::font::CGFont::from_data_provider(data_provider)
                        .map_err(|()| anyhow!("Could not load an embedded font."))?;
                    let font = font_kit::loaders::core_text::Font::from_core_graphics_font(font);
                    Ok(Handle::from_native(&font))
                }
                Cow::Owned(bytes) => Ok(Handle::from_memory(Arc::new(bytes), 0)),
            })
            .collect::<Result<Vec<_>>>()?;
        self.memory_source.add_fonts(fonts.into_iter())?;
        crate::platform::apple::fast::font_fallbacks::forget_cascades(
            &mut self.font_selections,
            &mut self.font_ids_by_font_key,
        );
        self.native_font_ids.clear();
        self.sized_fonts.invalidate_resolved();
        Ok(())
    }

    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
        fallbacks: Option<&FontFallbacks>,
    ) -> Result<SmallVec<[FontId; 4]>> {
        let name = crate::font_name_with_fallbacks(name, ".AppleSystemUIFont");

        let mut font_ids = SmallVec::new();
        let mut postscript_names_seen = HashSet::default();
        let family = self
            .memory_source
            .select_family_by_name(name)
            .or_else(|_| self.system_source.select_family_by_name(name))?;
        for font in family.fonts() {
            let mut font = font.load()?;

            let fast_app_fallbacks =
                crate::platform::apple::fast::font_fallbacks::AppFallbacks::new(
                    &self.memory_source,
                    fallbacks,
                    &font,
                );
            apply_features_and_fallbacks(&mut font, features, fallbacks, &fast_app_fallbacks)?;

            // We've seen a number of panics in production caused by calling font.properties()
            // which unwraps a downcast to CFNumber. This is an attempt to avoid the panic,
            // and to try and identify the incalcitrant font.
            let traits = font.native_font().all_traits();
            if unsafe {
                !(traits
                    .get(kCTFontSymbolicTrait)
                    .downcast::<CFNumber>()
                    .is_some()
                    && traits
                        .get(kCTFontWidthTrait)
                        .downcast::<CFNumber>()
                        .is_some()
                    && traits
                        .get(kCTFontWeightTrait)
                        .downcast::<CFNumber>()
                        .is_some()
                    && traits
                        .get(kCTFontSlantTrait)
                        .downcast::<CFNumber>()
                        .is_some())
            } {
                log::error!(
                    "Failed to read traits for font {:?} (PostScript name {:?})",
                    font.full_name(),
                    font.postscript_name(),
                );
                continue;
            }

            let Some(postscript_name) = font.postscript_name() else {
                log::warn!(
                    "font {:?} in family {:?} has no PostScript name; skipping",
                    font.full_name(),
                    name,
                );
                continue;
            };
            // Dedup is scoped to this single `load_family` call (issue #55472).
            // The same family can be reloaded later under a different `FontKey`
            // (different features/fallbacks); a global check against
            // `font_ids_by_postscript_name` would skip every already-registered
            // font and leave the second call's `font_ids` empty.
            if !postscript_names_seen.insert(postscript_name.clone()) {
                log::warn!(
                    "skipping duplicate font {:?} with PostScript name {:?} \
                     in family {:?}",
                    font.full_name(),
                    postscript_name,
                    name,
                );
                continue;
            }
            let font_id = FontId(self.fonts.len());
            let lookup_key = font_lookup_key(&font.native_font(), postscript_name.clone());
            font_ids.push(font_id);
            if self
                .font_ids_by_postscript_name
                .insert(lookup_key, font_id)
                .is_some()
            {
                self.native_font_ids.clear();
                self.sized_fonts.invalidate_resolved();
            }
            self.postscript_names_by_font_id
                .insert(font_id, postscript_name);
            self.fonts.push(font);
            crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts::note(
                &mut self.color_bitmap_fonts,
                font_id,
                &self.fonts[font_id.0],
            );
        }
        Ok(font_ids)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        Ok(size_from_vector2f(
            self.fonts[font_id.0].advance(glyph_id.0)?,
        ))
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.fonts[font_id.0].glyph_for_char(ch).map(GlyphId)
    }

    fn id_for_native_font(&mut self, requested_font: &CTFont) -> FontId {
        let lookup_key = font_lookup_key(requested_font, requested_font.postscript_name());
        if let Some(font_id) = self.font_ids_by_postscript_name.get(&lookup_key) {
            *font_id
        } else {
            let font_id = FontId(self.fonts.len());
            let postscript_name = lookup_key.0.clone();
            self.font_ids_by_postscript_name.insert(lookup_key, font_id);
            self.postscript_names_by_font_id
                .insert(font_id, postscript_name);
            self.fonts
                .push(unsafe { font_kit::font::Font::from_native_font(requested_font) });
            crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts::note(
                &mut self.color_bitmap_fonts,
                font_id,
                &self.fonts[font_id.0],
            );
            font_id
        }
    }

    fn is_emoji(&self, font_id: FontId) -> bool {
        if crate::platform::apple::fast::color_bitmap_fonts::ColorBitmapFonts::contains(
            &self.color_bitmap_fonts,
            font_id,
        ) {
            return true;
        }
        self.postscript_names_by_font_id
            .get(&font_id)
            .is_some_and(|postscript_name| {
                postscript_name == "AppleColorEmoji" || postscript_name == ".AppleColorEmojiUI"
            })
    }

    fn raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        // CoreText gives the deleted glyph 0xFFFF to bidi controls. Spaces and
        // zero-width glyphs have an empty box, but an emoji font can give a
        // fractional origin that rounds out to a 1x1 box. These glyphs have no ink.
        if params.glyph_id.0 >= u32::from(u16::MAX) {
            return Ok(Bounds::default());
        }
        let font = &self.fonts[params.font_id.0];
        let typographic = font.typographic_bounds(params.glyph_id.0)?;
        if typographic.width() <= 0.0 || typographic.height() <= 0.0 {
            return Ok(Bounds::default());
        }
        let point_size: f32 = params.font_size.into();
        let units_per_em = font.native_font().units_per_em() as f32;
        if !point_size.is_finite()
            || point_size <= 0.0
            || !params.scale_factor.is_finite()
            || params.scale_factor <= 0.0
            || units_per_em <= 0.0
        {
            return Ok(Bounds::default());
        }
        // Scale to device pixels with the origin at the top left.
        let scaled = typographic * (point_size / units_per_em);
        let flipped = RectF::new(
            Vector2F::new(scaled.origin_x(), -scaled.origin_y() - scaled.height()),
            scaled.size(),
        );
        let scale = Transform2F::from_scale(params.scale_factor);
        let bounds = bounds_from_rect_i((scale * flipped).round_out().to_i32());
        if bounds.is_empty() {
            return Ok(Bounds::default());
        }
        // Expand the bounds by 1 pixel on each side to give CG room for anti-aliasing.
        Ok(bounds.dilate(DevicePixels(1)))
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        } else {
            // Add an extra pixel when the subpixel variant isn't zero to make room for anti-aliasing.
            let mut bitmap_size = glyph_bounds.size;
            if params.subpixel_variant.x > 0 {
                bitmap_size.width += DevicePixels(1);
            }
            if params.subpixel_variant.y > 0 {
                bitmap_size.height += DevicePixels(1);
            }
            let bitmap_size = bitmap_size;

            let mut bytes;
            let cx;
            if params.is_emoji {
                bytes = vec![0; bitmap_size.width.0 as usize * 4 * bitmap_size.height.0 as usize];
                cx = CGContext::create_bitmap_context(
                    Some(bytes.as_mut_ptr() as *mut _),
                    bitmap_size.width.0 as usize,
                    bitmap_size.height.0 as usize,
                    8,
                    bitmap_size.width.0 as usize * 4,
                    &CGColorSpace::create_device_rgb(),
                    kCGImageAlphaPremultipliedLast,
                );
            } else {
                bytes = vec![0; bitmap_size.width.0 as usize * bitmap_size.height.0 as usize];
                cx = CGContext::create_bitmap_context(
                    Some(bytes.as_mut_ptr() as *mut _),
                    bitmap_size.width.0 as usize,
                    bitmap_size.height.0 as usize,
                    8,
                    bitmap_size.width.0 as usize,
                    &CGColorSpace::create_device_gray(),
                    kCGImageAlphaOnly,
                );
            }

            // Move the origin to bottom left and account for scaling, this
            // makes drawing text consistent with the font-kit's raster_bounds.
            cx.translate(
                -glyph_bounds.origin.x.0 as CGFloat,
                (glyph_bounds.origin.y.0 + glyph_bounds.size.height.0) as CGFloat,
            );
            cx.scale(
                params.scale_factor as CGFloat,
                params.scale_factor as CGFloat,
            );

            let subpixel_shift = params
                .subpixel_variant
                .map(|v| v as f32 / SUBPIXEL_VARIANTS_X as f32);
            cx.set_text_drawing_mode(CGTextDrawingMode::CGTextFill);
            cx.set_allows_antialiasing(true);
            cx.set_should_antialias(true);
            cx.set_allows_font_subpixel_positioning(true);
            cx.set_should_subpixel_position_fonts(true);
            cx.set_allows_font_subpixel_quantization(false);
            cx.set_should_subpixel_quantize_fonts(false);

            if cfg!(target_os = "macos") && params.dilation > 0 {
                let luminance = params.dilation as f64 * 0.25;
                cx.set_should_smooth_fonts(true);
                cx.set_gray_fill_color(luminance, 1.0);
            } else {
                #[cfg(target_os = "macos")]
                crate::platform::apple::fast::text_system::smooth_undilated(
                    &cx,
                    font_smoothing_allowed_by_user(),
                );
                cx.set_gray_fill_color(0.0, 1.0);
            }
            self.fonts[params.font_id.0]
                .native_font()
                .clone_with_font_size(f32::from(params.font_size) as CGFloat)
                .draw_glyphs(
                    &[params.glyph_id.0 as CGGlyph],
                    &[CGPoint::new(
                        (subpixel_shift.x / params.scale_factor) as CGFloat,
                        (subpixel_shift.y / params.scale_factor) as CGFloat,
                    )],
                    cx,
                );

            if params.is_emoji {
                // Convert from RGBA with premultiplied alpha to BGRA with straight alpha.
                for pixel in bytes.chunks_exact_mut(4) {
                    swap_rgba_pa_to_bgra(pixel);
                }
            }

            Ok((bitmap_size, bytes))
        }
    }

    fn layout_line_with_direction(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
        base_direction: crate::BaseDirection,
    ) -> LineLayout {
        if base_direction != crate::BaseDirection::Rtl && !crate::has_rtl_or_bidi_controls(text) {
            let mut layout = self.layout_line_raw(text, font_size, font_runs);
            layout.base_direction = base_direction;
            return layout;
        }
        if let Some(mark) = crate::bidi_direction_override_mark(text, base_direction) {
            let mark_len = mark.len_utf8();
            let mut prefixed = String::with_capacity(mark_len + text.len());
            prefixed.push(mark);
            prefixed.push_str(text);
            let mut prefixed_runs = font_runs.to_vec();
            if let Some(first) = prefixed_runs.first_mut() {
                first.len += mark_len;
            }
            let mut layout = self.layout_line_raw(&prefixed, font_size, &prefixed_runs);
            crate::strip_leading_direction_mark(&mut layout, mark_len, text.len());
            layout.apply_bidi_levels(text, base_direction);
            return layout;
        }
        let mut layout = self.layout_line_raw(text, font_size, font_runs);
        layout.apply_bidi_levels(text, base_direction);
        layout
    }

    fn layout_line_raw(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        use crate::platform::apple::fast::text_system as fast;

        let mut max_ascent = 0.0f32;
        let mut max_descent = 0.0f32;
        let text_is_ascii = text.is_ascii();
        let mut single_run_cache: Option<(FontId, usize, Option<(FontId, bool)>)> = None;

        let line = if let [run] = font_runs {
            let font = &self.fonts[run.font_id.0];
            let vm = self.font_vertical_metrics.get(run.font_id, font);
            let font_scale = f32::from(font_size) / vm.units_per_em;
            max_ascent = max_ascent.max(vm.ascent * font_scale);
            max_descent = max_descent.max(-vm.descent * font_scale);

            let text_run = &text[..run.len];
            if text_run.is_empty() {
                return LineLayout {
                    runs: Vec::new(),
                    font_size,
                    width: px(0.0),
                    ascent: max_ascent.into(),
                    descent: max_descent.into(),
                    len: text.len(),
                    base_direction: crate::BaseDirection::Ltr,
                };
            }
            let (font_ptr, attrs_ref, resolved) =
                self.sized_fonts
                    .get_single_run(run.font_id, font, font_size);
            single_run_cache = Some((run.font_id, font_ptr, resolved));
            unsafe { fast::create_single_run_line(text_run, attrs_ref) }
        } else {
            // Construct the attributed string, converting UTF8 ranges to UTF16 ranges.
            let mut string = CFMutableAttributedString::new();
            // Restrict to Arabic/Syriac/Thaana/NKo blocks and Arabic presentation forms
            // (excluding U+FE0F emoji variation selectors and CJK compatibility forms).
            let contains_joining_rtl = font_runs.len() > 1
                && !text_is_ascii
                && text.chars().any(|c| {
                    matches!(
                        c,
                        '\u{0600}'..='\u{08FF}'
                            | '\u{FB50}'..='\u{FDFF}'
                            | '\u{FE70}'..='\u{FEFC}'
                    )
                });
            let mut rem_text = text;
            // CoreText merges adjacent runs that end up in equal fonts, including runs of
            // different fonts that fall back to the same one, so every other run that inserts
            // text is set a hair larger to keep ligatures from forming across them. The first
            // run keeps its exact size: SF tracks by its exact point size, and a nudged size
            // draws wider or narrower than AppKit sets the same text.
            //
            // When the text contains contextual-joining RTL scripts (Arabic/Syriac) and adjacent
            // runs share the same `font_id` (decoration-only split), match the preceding run's
            // exact effective size (`prev_nudged`) so contextual letter joining is preserved
            // across highlights/colors.
            let mut break_ligature = false;
            let mut prev_font_id: Option<FontId> = None;
            let mut prev_nudged = false;
            for run in font_runs {
                let text_run;
                (text_run, rem_text) = rem_text.split_at(run.len);

                let utf16_start = string.char_len(); // insert at end of string
                // note: replace_str may silently ignore codepoints it dislikes (e.g., BOM at start of string)
                string.replace_str(&CFString::new(text_run), CFRange::init(utf16_start, 0));
                let utf16_end = string.char_len();

                let length = utf16_end - utf16_start;
                let cf_range = CFRange::init(utf16_start, length);
                let font = &self.fonts[run.font_id.0];

                let vm = self.font_vertical_metrics.get(run.font_id, font);
                let font_scale = f32::from(font_size) / vm.units_per_em;
                max_ascent = max_ascent.max(vm.ascent * font_scale);
                max_descent = max_descent.max(-vm.descent * font_scale);

                let preserve_rtl_joining =
                    contains_joining_rtl && prev_font_id == Some(run.font_id);
                let use_nudged = if preserve_rtl_joining {
                    prev_nudged
                } else {
                    break_ligature
                };
                let run_font_size = if use_nudged {
                    px(f32::from(font_size).next_up())
                } else {
                    font_size
                };
                unsafe {
                    string.set_attribute(
                        cf_range,
                        kCTFontAttributeName,
                        self.sized_fonts.get(run.font_id, font, run_font_size),
                    );
                }
                if length > 0 {
                    prev_nudged = use_nudged;
                    if !preserve_rtl_joining {
                        break_ligature = !use_nudged;
                    }
                    prev_font_id = Some(run.font_id);
                }
            }
            CTLine::new_with_attributed_string(string.as_concrete_TypeRef())
        };

        // Retrieve the glyphs from the shaped line, converting UTF16 offsets to UTF8 offsets.
        let (glyph_runs, run_count) = fast::line_glyph_runs(&line);
        let mut runs = <Vec<ShapedRun>>::with_capacity(run_count);
        let mut utf8_ix = 0usize;
        let mut utf16_ix = 0usize;
        let mut last_fallback_font: Option<(usize, FontId, bool)> = None;
        for run_idx in 0..run_count {
            let run_ref = unsafe { fast::run_at(glyph_runs, run_idx) };
            let Some(font_val) = (unsafe { fast::run_font_ptr(run_ref) }) else {
                continue;
            };
            let font_ptr = font_val as usize;
            let (font_id, is_emoji) = match single_run_cache {
                Some((_, cached_ptr, Some(resolved))) if font_ptr == cached_ptr => resolved,
                _ => {
                    if let Some((prev_ptr, prev_id, prev_emoji)) = last_fallback_font
                        && prev_ptr == font_ptr
                    {
                        #[cfg(test)]
                        self.native_font_ids.note_line_slot_hit();
                        (prev_id, prev_emoji)
                    } else {
                        let is_single_run_input = single_run_cache
                            .is_some_and(|(_, cached_ptr, _)| font_ptr == cached_ptr);
                        let resolved = match unsafe { self.native_font_ids.lookup(font_val) } {
                            Some(fast::NativeFontLookup::Pointer(font_id, is_emoji)) => {
                                (font_id, is_emoji)
                            }
                            Some(fast::NativeFontLookup::Equivalent(font_id, is_emoji)) => {
                                #[cfg(debug_assertions)]
                                if let Some(oracle_font) =
                                    unsafe { fast::downcast_ct_font(font_val) }
                                {
                                    let oracle_key = font_lookup_key(
                                        &oracle_font,
                                        oracle_font.postscript_name(),
                                    );
                                    debug_assert_eq!(
                                        self.font_ids_by_postscript_name.get(&oracle_key),
                                        Some(&font_id),
                                        "equivalent font lookup disagreed with font key"
                                    );
                                    debug_assert_eq!(
                                        self.is_emoji(font_id),
                                        is_emoji,
                                        "equivalent font lookup disagreed with emoji flag"
                                    );
                                }
                                (font_id, is_emoji)
                            }
                            None => {
                                let Some(font) = (unsafe { fast::downcast_ct_font(font_val) })
                                else {
                                    continue;
                                };
                                #[cfg(test)]
                                self.native_font_ids.note_cold_miss();
                                let font_id = self.id_for_native_font(&font);
                                let is_emoji = self.is_emoji(font_id);
                                self.native_font_ids
                                    .insert(font_ptr, font, font_id, is_emoji);
                                (font_id, is_emoji)
                            }
                        };
                        if let Some((input_font_id, cached_ptr, None)) = single_run_cache
                            && font_ptr == cached_ptr
                        {
                            self.sized_fonts.set_resolved(
                                input_font_id,
                                font_size,
                                resolved.0,
                                resolved.1,
                            );
                            single_run_cache = Some((input_font_id, cached_ptr, Some(resolved)));
                        } else if !is_single_run_input {
                            last_fallback_font = Some((font_ptr, resolved.0, resolved.1));
                        }
                        resolved
                    }
                }
            };

            let (run_glyphs, run_positions, run_indices) =
                unsafe { self.run_scratch.read_run(run_ref) };
            if run_glyphs.is_empty() {
                continue;
            }
            let glyphs = match runs.last_mut() {
                Some(run) if run.font_id == font_id => {
                    run.glyphs.reserve(run_glyphs.len());
                    &mut run.glyphs
                }
                _ => {
                    runs.push(ShapedRun {
                        font_id,
                        glyphs: Vec::with_capacity(run_glyphs.len()),
                        bidi_level: 0,
                    });
                    let Some(last) = runs.last_mut() else {
                        continue;
                    };
                    &mut last.glyphs
                }
            };
            let glyph_iter = run_glyphs
                .iter()
                .zip(run_positions.iter())
                .zip(run_indices.iter());
            if text_is_ascii {
                let text_len = text.len();
                glyphs.extend(glyph_iter.map(|((&glyph_id, position), &glyph_utf16_ix)| {
                    let index = usize::try_from(glyph_utf16_ix).unwrap_or(0).min(text_len);
                    ShapedGlyph {
                        id: GlyphId(glyph_id as u32),
                        position: point(position.x as f32, position.y as f32).map(px),
                        index,
                        is_emoji,
                    }
                }));
            } else {
                let bytes = text.as_bytes();
                let text_len = bytes.len();
                let mut utf8 = utf8_ix;
                let mut utf16 = utf16_ix;
                for ((&glyph_id, position), &glyph_utf16_ix) in glyph_iter {
                    let target = usize::try_from(glyph_utf16_ix).unwrap_or(0);
                    if target != utf16 {
                        if target < utf16 {
                            utf8 = 0;
                            utf16 = 0;
                        }
                        while utf16 < target && utf8 < text_len {
                            let b = bytes[utf8];
                            if (0xE0..0xF0).contains(&b) {
                                utf8 += 3;
                                utf16 += 1;
                            } else if b < 0x80 {
                                utf8 += 1;
                                utf16 += 1;
                            } else if b < 0xE0 {
                                utf8 += 2;
                                utf16 += 1;
                            } else {
                                utf8 += 4;
                                utf16 += 2;
                            }
                        }
                        if utf8 > text_len {
                            utf8 = text_len;
                        }
                    }
                    glyphs.push(ShapedGlyph {
                        id: GlyphId(glyph_id as u32),
                        position: point(position.x as f32, position.y as f32).map(px),
                        index: utf8,
                        is_emoji,
                    });
                }
                utf8_ix = utf8;
                utf16_ix = utf16;
            }
        }
        LineLayout {
            runs,
            font_size,
            width: fast::line_width(&line).into(),
            ascent: max_ascent.into(),
            descent: max_descent.into(),
            len: text.len(),
            base_direction: crate::BaseDirection::Ltr,
        }
    }
}

fn font_kit_metrics_to_metrics(metrics: Metrics) -> FontMetrics {
    FontMetrics {
        units_per_em: metrics.units_per_em,
        ascent: metrics.ascent,
        descent: metrics.descent,
        line_gap: metrics.line_gap,
        underline_position: metrics.underline_position,
        underline_thickness: metrics.underline_thickness,
        cap_height: metrics.cap_height,
        x_height: metrics.x_height,
        bounding_box: bounds_from_rect(metrics.bounding_box),
    }
}

fn bounds_from_rect(rect: RectF) -> Bounds<f32> {
    Bounds {
        origin: point(rect.origin_x(), rect.origin_y()),
        size: size(rect.width(), rect.height()),
    }
}

fn bounds_from_rect_i(rect: RectI) -> Bounds<DevicePixels> {
    Bounds {
        origin: point(DevicePixels(rect.origin_x()), DevicePixels(rect.origin_y())),
        size: size(DevicePixels(rect.width()), DevicePixels(rect.height())),
    }
}

// impl From<Vector2I> for Size<DevicePixels> {
//     fn from(value: Vector2I) -> Self {
//         size(value.x().into(), value.y().into())
//     }
// }

// impl From<RectI> for Bounds<i32> {
//     fn from(rect: RectI) -> Self {
//         Bounds {
//             origin: point(rect.origin_x(), rect.origin_y()),
//             size: size(rect.width(), rect.height()),
//         }
//     }
// }

// impl From<Point<u32>> for Vector2I {
//     fn from(size: Point<u32>) -> Self {
//         Vector2I::new(size.x as i32, size.y as i32)
//     }
// }

fn size_from_vector2f(vec: Vector2F) -> Size<f32> {
    size(vec.x(), vec.y())
}

fn font_lookup_key(font: &CTFont, name: String) -> (String, Option<i32>, Option<i32>) {
    let (wght, slnt) = ct_font_variation_axes_tenths(font);
    (name, wght, slnt)
}

fn ct_font_variation_axes_tenths(ct_font: &CTFont) -> (Option<i32>, Option<i32>) {
    unsafe {
        let generated_font = &*ct_font
            .as_concrete_TypeRef()
            .cast::<objc2_core_text::CTFont>();
        let Some(variations) = generated_font.variation() else {
            return (None, None);
        };
        let dict_ref = objc2_core_foundation::CFRetained::as_ptr(&variations).as_ptr()
            as core_foundation_sys::dictionary::CFDictionaryRef;
        let axis_tenths = |tag: i64| -> Option<i32> {
            let key = CFNumber::from(tag);
            let mut val_ptr: *const std::ffi::c_void = std::ptr::null();
            if core_foundation_sys::dictionary::CFDictionaryGetValueIfPresent(
                dict_ref,
                key.as_CFTypeRef(),
                &mut val_ptr,
            ) != 0
                && !val_ptr.is_null()
            {
                let num = CFNumber::wrap_under_get_rule(val_ptr as _);
                let value = num.to_f64().or_else(|| num.to_i64().map(|v| v as f64))?;
                return Some((value * 10.0).round() as i32);
            }
            None
        };
        (axis_tenths(WGHT_AXIS_TAG), axis_tenths(SLNT_AXIS_TAG))
    }
}

fn ct_font_axis_range(ct_font: &CTFont, tag: i64) -> Option<(f64, f64, f64)> {
    unsafe {
        let generated_font = &*ct_font
            .as_concrete_TypeRef()
            .cast::<objc2_core_text::CTFont>();
        let axes = generated_font.variation_axes()?;
        let axes_ref = objc2_core_foundation::CFRetained::as_ptr(&axes).as_ptr()
            as core_foundation_sys::array::CFArrayRef;
        let count = core_foundation_sys::array::CFArrayGetCount(axes_ref);
        let id_key = objc2_core_text::kCTFontVariationAxisIdentifierKey
            as *const objc2_core_foundation::CFString
            as *const std::ffi::c_void;
        let min_key = objc2_core_text::kCTFontVariationAxisMinimumValueKey
            as *const objc2_core_foundation::CFString
            as *const std::ffi::c_void;
        let max_key = objc2_core_text::kCTFontVariationAxisMaximumValueKey
            as *const objc2_core_foundation::CFString
            as *const std::ffi::c_void;
        let def_key = objc2_core_text::kCTFontVariationAxisDefaultValueKey
            as *const objc2_core_foundation::CFString
            as *const std::ffi::c_void;

        let get_f64 = |dict: core_foundation_sys::dictionary::CFDictionaryRef,
                       key: *const std::ffi::c_void|
         -> Option<f64> {
            let mut val_ptr: *const std::ffi::c_void = std::ptr::null();
            if core_foundation_sys::dictionary::CFDictionaryGetValueIfPresent(
                dict,
                key,
                &mut val_ptr,
            ) != 0
                && !val_ptr.is_null()
            {
                let num = CFNumber::wrap_under_get_rule(val_ptr as _);
                num.to_f64().or_else(|| num.to_i64().map(|v| v as f64))
            } else {
                None
            }
        };

        for i in 0..count {
            let dict_ptr = core_foundation_sys::array::CFArrayGetValueAtIndex(axes_ref, i)
                as core_foundation_sys::dictionary::CFDictionaryRef;
            if dict_ptr.is_null() {
                continue;
            }
            let mut id_ptr: *const std::ffi::c_void = std::ptr::null();
            if core_foundation_sys::dictionary::CFDictionaryGetValueIfPresent(
                dict_ptr,
                id_key,
                &mut id_ptr,
            ) != 0
                && !id_ptr.is_null()
            {
                let id_num = CFNumber::wrap_under_get_rule(id_ptr as _);
                if id_num.to_i64() == Some(tag) {
                    let min_v = get_f64(dict_ptr, min_key)?;
                    let max_v = get_f64(dict_ptr, max_key)?;
                    let def_v = get_f64(dict_ptr, def_key)?;
                    return Some((min_v, max_v, def_v));
                }
            }
        }
        None
    }
}

fn apply_font_variations(
    base: &FontKitFont,
    target_weight: f64,
    style: FontStyle,
) -> Option<FontKitFont> {
    let base_ct = base.native_font();
    let (base_wght, base_slnt) = ct_font_variation_axes_tenths(&base_ct);
    let mut axes = Vec::new();
    let mut changed = false;
    for (tag, current_tenths) in [(WGHT_AXIS_TAG, base_wght), (SLNT_AXIS_TAG, base_slnt)] {
        let Some((min, max, default)) = ct_font_axis_range(&base_ct, tag) else {
            continue;
        };
        let current = current_tenths.map_or(default, |n| n as f64 / 10.0);
        let value = if tag == WGHT_AXIS_TAG {
            target_weight.clamp(min, max)
        } else if base_ct.symbolic_traits() & core_text::font_descriptor::kCTFontItalicTrait != 0 {
            current
        } else if style == FontStyle::Normal {
            0.0_f64.clamp(min, max)
        } else {
            min
        };
        changed |= (current - value).abs() > 0.05;
        axes.push((CFNumber::from(tag), CFNumber::from(value)));
    }
    if !changed {
        return None;
    }
    let variations = core_foundation::dictionary::CFDictionary::from_CFType_pairs(&axes);
    unsafe {
        let attr_keys = [objc2_core_text::kCTFontVariationAttribute
            as *const objc2_core_foundation::CFString
            as *const std::ffi::c_void];
        let attr_vals = [variations.as_CFTypeRef()];
        let attrs = core_foundation::dictionary::CFDictionaryCreate(
            core_foundation::base::kCFAllocatorDefault,
            attr_keys.as_ptr() as _,
            attr_vals.as_ptr() as _,
            1,
            &core_foundation::dictionary::kCFTypeDictionaryKeyCallBacks,
            &core_foundation::dictionary::kCFTypeDictionaryValueCallBacks,
        );
        let desc_ref = core_text::font_descriptor::CTFontDescriptorCreateWithAttributes(attrs);
        core_foundation::base::CFRelease(attrs as _);
        let desc = CTFontDescriptor::wrap_under_create_rule(desc_ref);

        let generated_font = &*base_ct
            .as_concrete_TypeRef()
            .cast::<objc2_core_text::CTFont>();
        let generated_desc = &*desc
            .as_concrete_TypeRef()
            .cast::<objc2_core_text::CTFontDescriptor>();
        let new_font =
            generated_font.copy_with_attributes(0.0, std::ptr::null(), Some(generated_desc));
        let new_ct = CTFont::wrap_under_create_rule(
            objc2_core_foundation::CFRetained::into_raw(new_font)
                .as_ptr()
                .cast(),
        );
        Some(FontKitFont::from_native_font(&new_ct))
    }
}

fn fontkit_weight(value: FontWeight) -> FontkitWeight {
    FontkitWeight(value.0)
}

fn fontkit_style(style: FontStyle) -> FontkitStyle {
    match style {
        FontStyle::Normal => FontkitStyle::Normal,
        FontStyle::Italic => FontkitStyle::Italic,
        FontStyle::Oblique => FontkitStyle::Oblique,
    }
}

fn system_font_descriptors() -> Option<CFArray<CTFontDescriptor>> {
    // core-text 21 uses the Get Rule for this call. Use the Create Rule to release the array.
    unsafe extern "C" {
        fn CTFontCollectionCreateMatchingFontDescriptors(
            collection: CTFontCollectionRef,
        ) -> CFArrayRef;
    }
    let collection = core_text::font_collection::create_for_all_families();
    unsafe {
        let array = CTFontCollectionCreateMatchingFontDescriptors(collection.as_concrete_TypeRef());
        (!array.is_null()).then(|| CFArray::wrap_under_create_rule(array))
    }
}

fn full_font_name(font: &CTFont) -> Option<String> {
    unsafe extern "C" {
        fn CTFontCopyFullName(font: CTFontRef) -> core_foundation::string::CFStringRef;
    }
    unsafe {
        let name = CTFontCopyFullName(font.as_concrete_TypeRef());
        (!name.is_null()).then(|| CFString::wrap_under_create_rule(name).to_string())
    }
}

// Some font descriptors omit the family attribute.
mod lenient_font_attributes {
    use core_foundation::{
        base::{CFType, TCFType},
        string::CFString,
    };
    use core_text::font_descriptor::{
        CTFontDescriptor, CTFontDescriptorCopyAttribute, kCTFontFamilyNameAttribute,
    };

    pub fn family_name(descriptor: &CTFontDescriptor) -> Option<String> {
        unsafe {
            let value = CTFontDescriptorCopyAttribute(
                descriptor.as_concrete_TypeRef(),
                kCTFontFamilyNameAttribute,
            );
            let value = (!value.is_null()).then(|| CFType::wrap_under_create_rule(value))?;
            value
                .downcast_into::<CFString>()
                .map(|name| name.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BaseDirection;

    fn test_font(family: &'static str, weight: FontWeight, style: FontStyle) -> Font {
        Font {
            family: family.into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight,
            style,
        }
    }

    fn layout_signature(
        layout: &LineLayout,
    ) -> Vec<(FontId, u8, Vec<(GlyphId, usize, bool, u32, u32)>)> {
        layout
            .runs
            .iter()
            .map(|run| {
                (
                    run.font_id,
                    run.bidi_level,
                    run.glyphs
                        .iter()
                        .map(|g| {
                            (
                                g.id,
                                g.index,
                                g.is_emoji,
                                f32::from(g.position.x).to_bits(),
                                f32::from(g.position.y).to_bits(),
                            )
                        })
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn apple_coretext_ascii_cjk_bidi_and_emoji_layout() -> Result<()> {
        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let font_size = px(15.0);

        // 1. Plain ASCII single run + repeat consistency.
        let ascii = "Hello CoreText 12345!";
        let ascii_runs = [FontRun {
            len: ascii.len(),
            font_id,
        }];
        let first = ts.layout_line(ascii, font_size, &ascii_runs);
        let second = ts.layout_line(ascii, font_size, &ascii_runs);
        assert_eq!(first.len, ascii.len());
        assert_eq!(first.base_direction, BaseDirection::Ltr);
        assert_eq!(layout_signature(&first), layout_signature(&second));
        let ascii_glyphs: Vec<_> = first.runs.iter().flat_map(|r| &r.glyphs).collect();
        assert_eq!(ascii_glyphs.len(), ascii.len());
        for (i, g) in ascii_glyphs.iter().enumerate() {
            assert_eq!(g.index, i);
            assert!(!g.is_emoji);
        }

        // 2. Chinese + digits fallback multi-run + repeat consistency.
        let zh = "Hello 世界 12345 测试";
        let zh_runs = [FontRun {
            len: zh.len(),
            font_id,
        }];
        let zh_first = ts.layout_line(zh, font_size, &zh_runs);
        let zh_second = ts.layout_line(zh, font_size, &zh_runs);
        assert_eq!(layout_signature(&zh_first), layout_signature(&zh_second));
        assert!(zh_first.runs.len() >= 2, "expected CJK fallback run split");
        for glyph in zh_first.runs.iter().flat_map(|r| &r.glyphs) {
            assert!(zh.is_char_boundary(glyph.index));
            assert!(!glyph.is_emoji);
        }

        // 3. Mixed LTR/RTL across Ltr, Rtl, AutoFirstStrong + repeat consistency.
        let cases = [
            ("Hello שלום 123", BaseDirection::Ltr, true),
            ("Hello שלום 123", BaseDirection::Rtl, true),
            ("Hello שלום 123", BaseDirection::AutoFirstStrong, true),
            ("مرحبا world 456", BaseDirection::Ltr, true),
            ("مرحبا world 456", BaseDirection::Rtl, true),
            ("مرحبا world 456", BaseDirection::AutoFirstStrong, true),
        ];
        for (text, dir, expect_rtl_level) in cases {
            let runs = [FontRun {
                len: text.len(),
                font_id,
            }];
            let a = ts.layout_line_with_direction(text, font_size, &runs, dir);
            let b = ts.layout_line_with_direction(text, font_size, &runs, dir);
            assert_eq!(layout_signature(&a), layout_signature(&b));
            let has_odd_level = a.runs.iter().any(|r| r.bidi_level % 2 == 1);
            let has_even_level = a.runs.iter().any(|r| r.bidi_level % 2 == 0);
            assert_eq!(has_odd_level, expect_rtl_level, "dir={dir:?} text={text}");
            assert!(has_even_level, "dir={dir:?} text={text}");
            for glyph in a.runs.iter().flat_map(|r| &r.glyphs) {
                assert!(text.is_char_boundary(glyph.index));
            }
        }

        // 4. Emoji vs non-emoji glyphs.
        let emoji_text = "Hi 😀 ok";
        let emoji_pos = emoji_text
            .find('😀')
            .ok_or_else(|| anyhow!("missing emoji index"))?;
        let emoji_runs = [FontRun {
            len: emoji_text.len(),
            font_id,
        }];
        let emoji_layout = ts.layout_line(emoji_text, font_size, &emoji_runs);
        let mut saw_emoji = false;
        let mut saw_non_emoji = false;
        for glyph in emoji_layout.runs.iter().flat_map(|r| &r.glyphs) {
            if glyph.index == emoji_pos {
                assert!(glyph.is_emoji, "emoji glyph must have is_emoji == true");
                saw_emoji = true;
            } else {
                assert!(
                    !glyph.is_emoji,
                    "non-emoji glyph must have is_emoji == false"
                );
                saw_non_emoji = true;
            }
        }
        assert!(saw_emoji && saw_non_emoji);
        Ok(())
    }

    #[test]
    fn apple_coretext_arabic_multi_run_preserves_joining() -> Result<()> {
        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let text = "مرحبا";
        let split_at = text
            .char_indices()
            .nth(2)
            .ok_or_else(|| anyhow!("missing split point"))?
            .0;
        let single = ts.layout_line(
            text,
            px(16.0),
            &[FontRun {
                len: text.len(),
                font_id,
            }],
        );
        let multi = ts.layout_line(
            text,
            px(16.0),
            &[
                FontRun {
                    len: split_at,
                    font_id,
                },
                FontRun {
                    len: text.len() - split_at,
                    font_id,
                },
            ],
        );
        let single_ids: Vec<GlyphId> = single
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| g.id))
            .collect();
        let multi_ids: Vec<GlyphId> = multi
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| g.id))
            .collect();
        assert!(!single_ids.is_empty());
        assert_eq!(single_ids, multi_ids);
        Ok(())
    }

    #[test]
    fn apple_coretext_variation_axes_distinguish_font_ids() -> Result<()> {
        let ts = AppleTextSystem::new();
        let thin_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::THIN,
            FontStyle::Normal,
        ))?;
        let bold_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::BOLD,
            FontStyle::Normal,
        ))?;
        let italic_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Italic,
        ))?;

        let mut state = ts.0.write();
        let base_font = state.fonts[thin_id.0].clone();
        let vf_thin = apply_font_variations(&base_font, 200.0, FontStyle::Normal)
            .ok_or_else(|| anyhow!("system UI font supports wght variation 200"))?;
        let vf_bold = apply_font_variations(&base_font, 800.0, FontStyle::Normal)
            .ok_or_else(|| anyhow!("system UI font supports wght variation 800"))?;
        let ct_thin = vf_thin.native_font();
        let ct_bold = vf_bold.native_font();
        let (wght_thin, _) = ct_font_variation_axes_tenths(&ct_thin);
        let (wght_bold, _) = ct_font_variation_axes_tenths(&ct_bold);
        assert!(wght_thin.is_some() && wght_bold.is_some());
        assert_ne!(wght_thin, wght_bold);
        let id_thin = state.id_for_native_font(&ct_thin);
        let id_bold = state.id_for_native_font(&ct_bold);
        assert_ne!(id_thin, id_bold);
        assert_ne!(bold_id, italic_id);
        Ok(())
    }

    #[test]
    fn apple_coretext_native_font_ids_eviction_preserves_font_id() -> Result<()> {
        use crate::platform::apple::fast::text_system::{NativeFontIds, NativeFontLookup};

        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let mut state = ts.0.write();
        let base_ct = state.fonts[font_id.0].native_font();
        let expected_id = state.id_for_native_font(&base_ct);

        let first_ct = base_ct.clone_with_font_size(12.0);
        let first_ptr = first_ct.as_CFTypeRef() as usize;
        state
            .native_font_ids
            .insert(first_ptr, first_ct.clone(), expected_id, false);
        assert_eq!(
            state.native_font_ids.get(first_ptr),
            Some((expected_id, false))
        );

        // Fill to exactly MAX_ENTRIES across both layers (each disk font adds 2 entries).
        let distinct_to_fill = NativeFontIds::MAX_ENTRIES / 2 - 1;
        for i in 0..distinct_to_fill {
            let sized = base_ct.clone_with_font_size(13.0 + i as f64 * 0.01);
            let ptr = sized.as_CFTypeRef() as usize;
            state.native_font_ids.insert(ptr, sized, expected_id, false);
        }
        let (ptr_len, hash_len) = state.native_font_ids.entry_counts();
        assert_eq!(ptr_len + hash_len, NativeFontIds::MAX_ENTRIES);
        assert_eq!(
            state.native_font_ids.get(first_ptr),
            Some((expected_id, false))
        );

        // Re-inserting an existing key at capacity must not clear either layer.
        state
            .native_font_ids
            .insert(first_ptr, first_ct.clone(), expected_id, false);
        let (ptr_len_dup, hash_len_dup) = state.native_font_ids.entry_counts();
        assert_eq!(ptr_len_dup + hash_len_dup, NativeFontIds::MAX_ENTRIES);
        assert_eq!(
            state.native_font_ids.get(first_ptr),
            Some((expected_id, false))
        );

        // One more distinct font overflows MAX_ENTRIES and clears both layers plus last_static.
        let overflow = base_ct.clone_with_font_size(99.0);
        let overflow_ptr = overflow.as_CFTypeRef() as usize;
        state
            .native_font_ids
            .insert(overflow_ptr, overflow, expected_id, false);
        assert_eq!(state.native_font_ids.get(first_ptr), None);
        assert_eq!(
            unsafe { state.native_font_ids.lookup(first_ct.as_CFTypeRef()) },
            None
        );
        let (ptr_len_after, hash_len_after) = state.native_font_ids.entry_counts();
        assert_eq!(ptr_len_after + hash_len_after, 2);

        // Re-resolving after eviction still yields the exact FontId.
        let re_resolved = state.id_for_native_font(&first_ct);
        assert_eq!(re_resolved, expected_id);
        state
            .native_font_ids
            .insert(first_ptr, first_ct.clone(), re_resolved, false);
        assert_eq!(
            state.native_font_ids.get(first_ptr),
            Some((expected_id, false))
        );
        assert_eq!(
            unsafe { state.native_font_ids.lookup(first_ct.as_CFTypeRef()) },
            Some(NativeFontLookup::Pointer(expected_id, false))
        );
        Ok(())
    }

    #[test]
    fn apple_coretext_reload_family_invalidates_native_font_ids() -> Result<()> {
        let ts = AppleTextSystem::new();
        let mut state = ts.0.write();
        let first_ids = state.load_family(".SystemUIFont", &FontFeatures::default(), None)?;
        let id_a = *first_ids
            .first()
            .ok_or_else(|| anyhow!("missing system UI font"))?;
        let ct_font = state.fonts[id_a.0].native_font();
        let ptr = ct_font.as_CFTypeRef() as usize;
        state
            .native_font_ids
            .insert(ptr, ct_font.clone(), id_a, false);
        assert_eq!(state.native_font_ids.get(ptr), Some((id_a, false)));
        // Prime single-run resolved cache in SizedFonts for id_a.
        let layout_before = state.layout_line_raw(
            "abc",
            px(15.0),
            &[FontRun {
                len: 3,
                font_id: id_a,
            }],
        );
        assert_eq!(layout_before.runs[0].font_id, id_a);

        let second_ids = state.load_family(".SystemUIFont", &FontFeatures::default(), None)?;
        let id_b = *second_ids
            .first()
            .ok_or_else(|| anyhow!("missing reloaded system UI font"))?;
        assert_ne!(id_a, id_b);
        assert_eq!(state.native_font_ids.get(ptr), None);
        assert_eq!(
            unsafe { state.native_font_ids.lookup(ct_font.as_CFTypeRef()) },
            None
        );
        assert_eq!(state.native_font_ids.entry_counts(), (0, 0));
        assert_eq!(state.id_for_native_font(&ct_font), id_b);
        // Single-run fast path must also re-resolve to id_b after reload.
        let layout_after = state.layout_line_raw(
            "abc",
            px(15.0),
            &[FontRun {
                len: 3,
                font_id: id_a,
            }],
        );
        assert_eq!(layout_after.runs[0].font_id, id_b);
        Ok(())
    }

    fn ct_font_with_variations(base: &CTFont, axes: &[(i64, f64)], size: f64) -> CTFont {
        let pairs: Vec<_> = axes
            .iter()
            .map(|&(tag, value)| (CFNumber::from(tag), CFNumber::from(value)))
            .collect();
        let variations = core_foundation::dictionary::CFDictionary::from_CFType_pairs(&pairs);
        unsafe {
            let attr_keys = [objc2_core_text::kCTFontVariationAttribute
                as *const objc2_core_foundation::CFString
                as *const std::ffi::c_void];
            let attr_vals = [variations.as_CFTypeRef()];
            let attrs = core_foundation::dictionary::CFDictionaryCreate(
                core_foundation::base::kCFAllocatorDefault,
                attr_keys.as_ptr() as _,
                attr_vals.as_ptr() as _,
                1,
                &core_foundation::dictionary::kCFTypeDictionaryKeyCallBacks,
                &core_foundation::dictionary::kCFTypeDictionaryValueCallBacks,
            );
            let desc_ref = core_text::font_descriptor::CTFontDescriptorCreateWithAttributes(attrs);
            core_foundation::base::CFRelease(attrs as _);
            let desc = CTFontDescriptor::wrap_under_create_rule(desc_ref);
            let generated_font = &*base.as_concrete_TypeRef().cast::<objc2_core_text::CTFont>();
            let generated_desc = &*desc
                .as_concrete_TypeRef()
                .cast::<objc2_core_text::CTFontDescriptor>();
            let new_font =
                generated_font.copy_with_attributes(size, std::ptr::null(), Some(generated_desc));
            CTFont::wrap_under_create_rule(
                objc2_core_foundation::CFRetained::into_raw(new_font)
                    .as_ptr()
                    .cast(),
            )
        }
    }

    #[test]
    fn apple_coretext_cross_line_cjk_fallback_hits_equivalent_and_line_slot() -> Result<()> {
        use crate::platform::apple::fast::text_system as fast;
        use core_foundation::base::{CFEqual, CFHash};

        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let font_size = px(15.0);
        let mut state = ts.0.write();

        // First verify CoreText allocates distinct pointers with equal value across two CTLines.
        let primary = state.fonts[font_id.0].clone();
        let (primary_ptr, attrs_ref, _) = state
            .sized_fonts
            .get_single_run(font_id, &primary, font_size);
        let ct_line_a = unsafe { fast::create_single_run_line("你好 123 世界", attrs_ref) };
        let ct_line_b = unsafe { fast::create_single_run_line("世界 456 你好", attrs_ref) };
        let fallback_ct_font = |line: &CTLine| -> Option<CTFont> {
            let (runs, count) = fast::line_glyph_runs(line);
            (0..count).find_map(|idx| unsafe {
                let ptr = fast::run_font_ptr(fast::run_at(runs, idx))?;
                if ptr as usize == primary_ptr {
                    None
                } else {
                    fast::downcast_ct_font(ptr)
                }
            })
        };
        let fb_a = fallback_ct_font(&ct_line_a).ok_or_else(|| anyhow!("missing first CJK run"))?;
        let fb_b = fallback_ct_font(&ct_line_b).ok_or_else(|| anyhow!("missing second CJK run"))?;
        assert_ne!(fb_a.as_CFTypeRef(), fb_b.as_CFTypeRef());
        assert_ne!(
            unsafe { CFEqual(fb_a.as_CFTypeRef(), fb_b.as_CFTypeRef()) },
            0
        );
        assert_eq!(unsafe { CFHash(fb_a.as_CFTypeRef()) }, unsafe {
            CFHash(fb_b.as_CFTypeRef())
        });
        assert!(fast::has_disk_font_url(&fb_a));

        // Prime the primary input font once, then measure two distinct A-B-A CJK lines.
        let _ = state.layout_line_raw("123", font_size, &[FontRun { len: 3, font_id }]);
        state.native_font_ids.reset_stats();
        let (ptr_before, hash_before) = state.native_font_ids.entry_counts();

        let text_a = "你好 123 世界";
        let runs_a = [FontRun {
            len: text_a.len(),
            font_id,
        }];
        let expected_a = layout_line_raw_reference(&mut state, text_a, font_size, &runs_a);
        let actual_a = state.layout_line_raw(text_a, font_size, &runs_a);
        assert_layout_bit_exact("cjk_aba_first", &actual_a, &expected_a);

        let stats_a = state.native_font_ids.stats();
        let (ptr_after_a, hash_after_a) = state.native_font_ids.entry_counts();
        assert_eq!(stats_a.cold_misses, 1, "first CJK line should miss once");
        assert!(
            stats_a.line_slot_hits >= 1,
            "third segment of A-B-A line should hit line-local slot"
        );
        assert_eq!(ptr_after_a, ptr_before + 1);
        assert_eq!(hash_after_a, hash_before + 1);

        let text_b = "世界 456 你好";
        let runs_b = [FontRun {
            len: text_b.len(),
            font_id,
        }];
        let expected_b = layout_line_raw_reference(&mut state, text_b, font_size, &runs_b);
        let actual_b = state.layout_line_raw(text_b, font_size, &runs_b);
        assert_layout_bit_exact("cjk_aba_second", &actual_b, &expected_b);

        let stats_b = state.native_font_ids.stats();
        let (ptr_after_b, hash_after_b) = state.native_font_ids.entry_counts();
        assert_eq!(
            stats_b.cold_misses, 1,
            "second CJK line should resolve without cold misses"
        );
        assert!(
            stats_b.equiv_hits >= 1,
            "second CJK line should hit value-equivalence layer"
        );
        assert!(
            stats_b.line_slot_hits > stats_a.line_slot_hits,
            "second A-B-A line should also hit line-local slot on its third segment"
        );
        assert_eq!(
            ptr_after_b, ptr_after_a,
            "value-equivalence hit must not insert transient CTRun pointers into by_ptr"
        );
        assert_eq!(hash_after_b, hash_after_a);
        Ok(())
    }

    #[test]
    fn apple_coretext_cfhash_collision_multi_slot_bucket_distinguishes_wght_and_opsz() -> Result<()>
    {
        use crate::platform::apple::fast::text_system::{
            NativeFontIds, NativeFontLookup, has_disk_font_url,
        };
        use core_foundation::base::{CFEqual, CFHash};

        const OPSZ_AXIS_TAG: i64 = u32::from_be_bytes(*b"opsz") as i64;

        let ts = AppleTextSystem::new();
        let base_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let mut state = ts.0.write();
        let base_font = state.fonts[base_id.0].clone();
        let base_ct = base_font.native_font();

        let thin_fk = apply_font_variations(&base_font, 200.0, FontStyle::Normal)
            .ok_or_else(|| anyhow!("missing wght=200 system font"))?;
        let bold_fk = apply_font_variations(&base_font, 800.0, FontStyle::Normal)
            .ok_or_else(|| anyhow!("missing wght=800 system font"))?;
        let thin_ct = thin_fk.native_font().clone_with_font_size(16.0);
        let bold_ct = bold_fk.native_font().clone_with_font_size(16.0);
        assert!(has_disk_font_url(&thin_ct));
        assert!(has_disk_font_url(&bold_ct));
        assert_eq!(
            unsafe { CFEqual(thin_ct.as_CFTypeRef(), bold_ct.as_CFTypeRef()) },
            0
        );
        let hash_thin = unsafe { CFHash(thin_ct.as_CFTypeRef()) };
        let hash_bold = unsafe { CFHash(bold_ct.as_CFTypeRef()) };
        assert_eq!(
            hash_thin, hash_bold,
            "expected system UI wght 200 and 800 to share CFHash"
        );

        let id_thin = state.id_for_native_font(&thin_ct);
        let id_bold = state.id_for_native_font(&bold_ct);
        assert_ne!(id_thin, id_bold);

        // Insert under non-matching pointer keys so lookup exercises the by_hash bucket.
        let mut cache = NativeFontIds::default();
        cache.insert(1, thin_ct.clone(), id_thin, false);
        cache.insert(2, bold_ct.clone(), id_bold, false);
        assert_eq!(cache.bucket_len(hash_thin), 2);
        assert_eq!(
            unsafe { cache.lookup(thin_ct.as_CFTypeRef()) },
            Some(NativeFontLookup::Equivalent(id_thin, false))
        );
        assert_eq!(
            unsafe { cache.lookup(bold_ct.as_CFTypeRef()) },
            Some(NativeFontLookup::Equivalent(id_bold, false))
        );
        assert_eq!(
            unsafe { cache.lookup(thin_ct.as_CFTypeRef()) },
            Some(NativeFontLookup::Equivalent(id_thin, false))
        );

        // Also check fixed-opsz variation pairs when the system font exposes an opsz axis.
        if ct_font_axis_range(&base_ct, OPSZ_AXIS_TAG).is_some() {
            let opsz_thin = ct_font_with_variations(
                &base_ct,
                &[(WGHT_AXIS_TAG, 200.0), (OPSZ_AXIS_TAG, 16.0)],
                16.0,
            );
            let opsz_bold = ct_font_with_variations(
                &base_ct,
                &[(WGHT_AXIS_TAG, 800.0), (OPSZ_AXIS_TAG, 16.0)],
                16.0,
            );
            assert!(has_disk_font_url(&opsz_thin));
            assert!(has_disk_font_url(&opsz_bold));
            assert_eq!(
                unsafe { CFEqual(opsz_thin.as_CFTypeRef(), opsz_bold.as_CFTypeRef()) },
                0
            );
            let id_opsz_thin = state.id_for_native_font(&opsz_thin);
            let id_opsz_bold = state.id_for_native_font(&opsz_bold);
            assert_ne!(id_opsz_thin, id_opsz_bold);
            let mut opsz_cache = NativeFontIds::default();
            opsz_cache.insert(1, opsz_thin.clone(), id_opsz_thin, false);
            opsz_cache.insert(2, opsz_bold.clone(), id_opsz_bold, false);
            assert_eq!(
                unsafe { opsz_cache.lookup(opsz_thin.as_CFTypeRef()) },
                Some(NativeFontLookup::Equivalent(id_opsz_thin, false))
            );
            assert_eq!(
                unsafe { opsz_cache.lookup(opsz_bold.as_CFTypeRef()) },
                Some(NativeFontLookup::Equivalent(id_opsz_bold, false))
            );
        }
        Ok(())
    }

    #[test]
    fn apple_coretext_add_fonts_memory_font_skips_value_layer_and_clears_cache() -> Result<()> {
        use crate::platform::apple::fast::text_system::{NativeFontLookup, has_disk_font_url};

        let ts = AppleTextSystem::new();
        let sys_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let mut state = ts.0.write();

        // Prime native_font_ids with a disk font and confirm it occupies both layers.
        let sys_ct = state.fonts[sys_id.0]
            .native_font()
            .clone_with_font_size(14.0);
        let sys_ptr = sys_ct.as_CFTypeRef() as usize;
        state
            .native_font_ids
            .insert(sys_ptr, sys_ct.clone(), sys_id, false);
        assert_eq!(state.native_font_ids.entry_counts(), (1, 1));

        let font_path = {
            use core_foundation::{base::CFTypeRef, string::CFStringRef, url::CFURL};
            #[link(name = "CoreText", kind = "framework")]
            unsafe extern "C" {
                static kCTFontURLAttribute: CFStringRef;
                fn CTFontCopyAttribute(font: CTFontRef, attribute: CFStringRef) -> CFTypeRef;
            }
            let url_ref =
                unsafe { CTFontCopyAttribute(sys_ct.as_concrete_TypeRef(), kCTFontURLAttribute) };
            assert!(!url_ref.is_null(), "system font must report a disk URL");
            let url = unsafe { CFURL::wrap_under_create_rule(url_ref.cast()) };
            url.to_path()
                .ok_or_else(|| anyhow!("missing system font file path"))?
        };
        let font_bytes = std::fs::read(&font_path)?;
        state.add_fonts(vec![Cow::Owned(font_bytes)])?;

        // add_fonts must invalidate native_font_ids across both layers.
        assert_eq!(state.native_font_ids.entry_counts(), (0, 0));
        assert_eq!(state.native_font_ids.get(sys_ptr), None);
        assert_eq!(
            unsafe { state.native_font_ids.lookup(sys_ct.as_CFTypeRef()) },
            None
        );

        let mem_handle = state
            .memory_source
            .all_fonts()?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("missing memory font handle"))?;
        let mem_ct = mem_handle.load()?.native_font().clone_with_font_size(14.0);
        assert!(
            !has_disk_font_url(&mem_ct),
            "memory font must not report a disk URL"
        );

        let mem_id = state.id_for_native_font(&mem_ct);
        let mem_ptr = mem_ct.as_CFTypeRef() as usize;
        state
            .native_font_ids
            .insert(mem_ptr, mem_ct.clone(), mem_id, false);
        assert_eq!(
            state.native_font_ids.entry_counts(),
            (1, 0),
            "memory font must enter only the raw-pointer layer"
        );
        assert_eq!(
            unsafe { state.native_font_ids.lookup(mem_ct.as_CFTypeRef()) },
            Some(NativeFontLookup::Pointer(mem_id, false))
        );
        Ok(())
    }

    #[test]
    fn apple_coretext_emoji_and_cjk_alternating_preserve_font_id_and_emoji_flag() -> Result<()> {
        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let font_size = px(15.0);
        let mut state = ts.0.write();

        let lines = ["你好😀世界🎉测试😀你好", "测试🎉你好😀世界🎉测试"];
        for text in lines {
            let runs = [FontRun {
                len: text.len(),
                font_id,
            }];
            let expected = layout_line_raw_reference(&mut state, text, font_size, &runs);
            let actual = state.layout_line_raw(text, font_size, &runs);
            assert_layout_bit_exact("emoji_cjk_alt", &actual, &expected);

            let mut emoji_font_ids = HashSet::default();
            let mut cjk_font_ids = HashSet::default();
            for run in &actual.runs {
                for glyph in &run.glyphs {
                    let ch = text[glyph.index..].chars().next();
                    if matches!(ch, Some('😀' | '🎉')) {
                        assert!(glyph.is_emoji, "emoji char must keep is_emoji == true");
                        emoji_font_ids.insert(run.font_id);
                    } else {
                        assert!(!glyph.is_emoji, "CJK char must keep is_emoji == false");
                        cjk_font_ids.insert(run.font_id);
                    }
                }
            }
            assert!(!emoji_font_ids.is_empty());
            assert!(!cjk_font_ids.is_empty());
            assert!(emoji_font_ids.is_disjoint(&cjk_font_ids));
        }
        Ok(())
    }

    #[test]
    fn apple_coretext_native_font_ids_rejects_foreign_cf_types_and_null() -> Result<()> {
        let ts = AppleTextSystem::new();
        let font_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let mut state = ts.0.write();
        let ct_font = state.fonts[font_id.0]
            .native_font()
            .clone_with_font_size(14.0);
        let ptr = ct_font.as_CFTypeRef() as usize;
        state.native_font_ids.insert(ptr, ct_font, font_id, false);

        assert_eq!(
            unsafe { state.native_font_ids.lookup(std::ptr::null()) },
            None
        );
        let foreign_str = CFString::new("not-a-ctfont");
        assert_eq!(
            unsafe { state.native_font_ids.lookup(foreign_str.as_CFTypeRef()) },
            None
        );
        let foreign_num = CFNumber::from(42i64);
        assert_eq!(
            unsafe { state.native_font_ids.lookup(foreign_num.as_CFTypeRef()) },
            None
        );
        Ok(())
    }

    fn layout_line_raw_reference(
        state: &mut AppleTextSystemState,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        let mut string = CFMutableAttributedString::new();
        let mut max_ascent = 0.0f32;
        let mut max_descent = 0.0f32;
        let text_is_ascii = text.is_ascii();
        let contains_joining_rtl = font_runs.len() > 1
            && !text_is_ascii
            && text.chars().any(|c| {
                matches!(
                    c,
                    '\u{0600}'..='\u{08FF}'
                        | '\u{FB50}'..='\u{FDFF}'
                        | '\u{FE70}'..='\u{FEFC}'
                )
            });
        let mut rem_text = text;
        let mut break_ligature = false;
        let mut prev_font_id: Option<FontId> = None;
        let mut prev_nudged = false;
        for run in font_runs {
            let text_run;
            (text_run, rem_text) = rem_text.split_at(run.len);
            let utf16_start = string.char_len();
            string.replace_str(&CFString::new(text_run), CFRange::init(utf16_start, 0));
            let utf16_end = string.char_len();
            let length = utf16_end - utf16_start;
            let cf_range = CFRange::init(utf16_start, length);
            let font = &state.fonts[run.font_id.0];
            let font_metrics = font.metrics();
            let font_scale = f32::from(font_size) / font_metrics.units_per_em as f32;
            max_ascent = max_ascent.max(font_metrics.ascent * font_scale);
            max_descent = max_descent.max(-font_metrics.descent * font_scale);
            let preserve_rtl_joining = contains_joining_rtl && prev_font_id == Some(run.font_id);
            let use_nudged = if preserve_rtl_joining {
                prev_nudged
            } else {
                break_ligature
            };
            let run_size = if use_nudged {
                px(f32::from(font_size).next_up())
            } else {
                font_size
            };
            let sized = font
                .native_font()
                .clone_with_font_size(f32::from(run_size).into());
            unsafe {
                string.set_attribute(cf_range, kCTFontAttributeName, &sized);
            }
            if length > 0 {
                prev_nudged = use_nudged;
                if !preserve_rtl_joining {
                    break_ligature = !use_nudged;
                }
                prev_font_id = Some(run.font_id);
            }
        }
        let line = CTLine::new_with_attributed_string(string.as_concrete_TypeRef());
        let glyph_runs = line.glyph_runs();
        let mut runs: Vec<ShapedRun> = Vec::with_capacity(glyph_runs.len() as usize);
        let mut utf8_ix = 0usize;
        let mut utf16_ix = 0usize;
        for run in glyph_runs.into_iter() {
            let Some(attributes) = run.attributes() else {
                continue;
            };
            let Some(font_attr) = (unsafe { attributes.find(kCTFontAttributeName) }) else {
                continue;
            };
            let Some(font) = font_attr.downcast::<CTFont>() else {
                continue;
            };
            let font_id = state.id_for_native_font(&font);
            let is_emoji = state.is_emoji(font_id);
            let glyphs = match runs.last_mut() {
                Some(r) if r.font_id == font_id => &mut r.glyphs,
                _ => {
                    runs.push(ShapedRun {
                        font_id,
                        glyphs: Vec::with_capacity(run.glyph_count().try_into().unwrap_or(0)),
                        bidi_level: 0,
                    });
                    let Some(last) = runs.last_mut() else {
                        continue;
                    };
                    &mut last.glyphs
                }
            };
            for ((&glyph_id, position), &glyph_utf16_ix) in run
                .glyphs()
                .iter()
                .zip(run.positions().iter())
                .zip(run.string_indices().iter())
            {
                let glyph_utf16_ix = usize::try_from(glyph_utf16_ix).unwrap_or(0);
                let index = if text_is_ascii {
                    glyph_utf16_ix.min(text.len())
                } else {
                    if utf16_ix > glyph_utf16_ix {
                        utf8_ix = 0;
                        utf16_ix = 0;
                    }
                    let mut found = false;
                    for (ix, c) in text[utf8_ix..].char_indices() {
                        if utf16_ix >= glyph_utf16_ix {
                            utf8_ix += ix;
                            found = true;
                            break;
                        }
                        utf16_ix += c.len_utf16();
                    }
                    if !found {
                        utf8_ix = text.len();
                    }
                    utf8_ix
                };
                glyphs.push(ShapedGlyph {
                    id: GlyphId(glyph_id as u32),
                    position: point(position.x as f32, position.y as f32).map(px),
                    index,
                    is_emoji,
                });
            }
        }
        let bounds = line.get_typographic_bounds();
        LineLayout {
            runs,
            font_size,
            width: bounds.width.into(),
            ascent: max_ascent.into(),
            descent: max_descent.into(),
            len: text.len(),
            base_direction: BaseDirection::Ltr,
        }
    }

    fn assert_layout_bit_exact(label: &str, actual: &LineLayout, expected: &LineLayout) {
        assert_eq!(actual.len, expected.len, "{label}: len mismatch");
        assert_eq!(
            actual.base_direction, expected.base_direction,
            "{label}: base_direction mismatch"
        );
        assert_eq!(
            f32::from(actual.width).to_bits(),
            f32::from(expected.width).to_bits(),
            "{label}: width mismatch ({:?} vs {:?})",
            actual.width,
            expected.width
        );
        assert_eq!(
            f32::from(actual.ascent).to_bits(),
            f32::from(expected.ascent).to_bits(),
            "{label}: ascent mismatch"
        );
        assert_eq!(
            f32::from(actual.descent).to_bits(),
            f32::from(expected.descent).to_bits(),
            "{label}: descent mismatch"
        );
        assert_eq!(
            layout_signature(actual),
            layout_signature(expected),
            "{label}: runs/glyphs mismatch"
        );
    }

    #[test]
    fn apple_coretext_fast_path_matches_reference_bit_for_bit() -> Result<()> {
        let ts = AppleTextSystem::new();
        let regular_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let bold_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::BOLD,
            FontStyle::Normal,
        ))?;

        let long_ascii = "The quick brown fox jumps over the lazy dog 0123456789! ".repeat(5);
        let long_zh = "这是一段用于测试超过一百二十八个字形的长中文段落内容。".repeat(8);
        let long_emoji = "Hi 😀 👨‍👩‍👧‍👦 👍🏽 🏳️‍🌈 世界 ".repeat(20);

        let single_run_cases: &[(&str, &str)] = &[
            ("empty", ""),
            ("ascii", "Hello CoreText 12345!"),
            ("zh", "这是一段纯中文测试文本，包含全角标点！"),
            ("mixed_cjk", "Hello 世界 12345 测试 mixed"),
            ("emoji_zwj", "Hi 😀 ok 👨‍👩‍👧‍👦 👍🏽 🏳️‍🌈"),
            ("bom_lead", "\u{FEFF}hello"),
            ("bom_mid", "a\u{FEFF}b"),
            ("bom_trail", "hello\u{FEFF}"),
            ("bom_only", "\u{FEFF}"),
            ("ctrl", "a\x00b\x01c\td\u{200B}e"),
            ("ligatures", "fi fl ffi office -> == != =>"),
            ("arabic", "مرحبا بالعالم 123"),
            ("hebrew_mix", "Hello שלום 123 world"),
            ("long_ascii", &long_ascii),
            ("long_zh", &long_zh),
            ("long_emoji", &long_emoji),
        ];

        let mut state = ts.0.write();
        for font_size in [px(14.0), px(15.0), px(24.0)] {
            for &(label, text) in single_run_cases {
                let runs = [FontRun {
                    len: text.len(),
                    font_id: regular_id,
                }];
                let expected = layout_line_raw_reference(&mut state, text, font_size, &runs);
                // Run twice to exercise both cold and warm single-run resolved cache.
                let actual_cold = state.layout_line_raw(text, font_size, &runs);
                let actual_warm = state.layout_line_raw(text, font_size, &runs);
                assert_layout_bit_exact(label, &actual_cold, &expected);
                assert_layout_bit_exact(label, &actual_warm, &expected);
            }

            // Multi-run same font (ligature break)
            let lig = "fi fl ffi";
            let lig_runs = [
                FontRun {
                    len: 1,
                    font_id: regular_id,
                },
                FontRun {
                    len: lig.len() - 1,
                    font_id: regular_id,
                },
            ];
            let expected_lig = layout_line_raw_reference(&mut state, lig, font_size, &lig_runs);
            let actual_lig = state.layout_line_raw(lig, font_size, &lig_runs);
            assert_layout_bit_exact("multi_same_lig", &actual_lig, &expected_lig);

            // Multi-run different fonts
            let rich = "Regular Bold 世界 😀";
            let rich_runs = [
                FontRun {
                    len: 8,
                    font_id: regular_id,
                },
                FontRun {
                    len: 5,
                    font_id: bold_id,
                },
                FontRun {
                    len: rich.len() - 13,
                    font_id: regular_id,
                },
            ];
            let expected_rich = layout_line_raw_reference(&mut state, rich, font_size, &rich_runs);
            let actual_rich = state.layout_line_raw(rich, font_size, &rich_runs);
            assert_layout_bit_exact("multi_diff_fonts", &actual_rich, &expected_rich);

            // Multi-run Arabic joining preservation
            let arabic = "مرحبا";
            let split = arabic
                .char_indices()
                .nth(2)
                .ok_or_else(|| anyhow!("missing split"))?
                .0;
            let ar_runs = [
                FontRun {
                    len: split,
                    font_id: regular_id,
                },
                FontRun {
                    len: arabic.len() - split,
                    font_id: regular_id,
                },
            ];
            let expected_ar = layout_line_raw_reference(&mut state, arabic, font_size, &ar_runs);
            let actual_ar = state.layout_line_raw(arabic, font_size, &ar_runs);
            assert_layout_bit_exact("multi_arabic_join", &actual_ar, &expected_ar);

            // Partial single-run length guard (run.len < text.len()).
            let partial_text = "hello world";
            let partial_runs = [FontRun {
                len: 5,
                font_id: regular_id,
            }];
            let expected_partial =
                layout_line_raw_reference(&mut state, partial_text, font_size, &partial_runs);
            let actual_partial = state.layout_line_raw(partial_text, font_size, &partial_runs);
            assert_layout_bit_exact("partial_single_run", &actual_partial, &expected_partial);
        }
        Ok(())
    }

    #[test]
    fn apple_coretext_layout_line_with_direction_matches_full_bidi_pipeline() -> Result<()> {
        let ts = AppleTextSystem::new();
        let regular_id = ts.font_id(&test_font(
            ".SystemUIFont",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let font_size = px(15.0);
        let cases: &[(&str, &str)] = &[
            ("empty", ""),
            ("ascii", "Hello CoreText 12345!"),
            ("zh", "这是一段纯中文测试文本，包含全角标点！"),
            ("mixed_zh_en", "Hello 世界 2026 测试 mixed"),
            ("arabic", "مرحبا بالعالم 123"),
            ("hebrew", "Hello שלום 123 world"),
            ("bidi_isolate", "a \u{2066}hello\u{2069} b"),
            ("empty_zero_width", "\u{200B}"),
        ];
        let directions = [
            BaseDirection::Ltr,
            BaseDirection::Rtl,
            BaseDirection::AutoFirstStrong,
        ];
        let mut state = ts.0.write();
        for &(label, text) in cases {
            let runs = [FontRun {
                len: text.len(),
                font_id: regular_id,
            }];
            for direction in directions {
                let actual = state.layout_line_with_direction(text, font_size, &runs, direction);
                let mut expected = if let Some(mark) =
                    crate::bidi_direction_override_mark(text, direction)
                {
                    let mark_len = mark.len_utf8();
                    let mut prefixed = String::with_capacity(mark_len + text.len());
                    prefixed.push(mark);
                    prefixed.push_str(text);
                    let mut prefixed_runs = runs.to_vec();
                    prefixed_runs[0].len += mark_len;
                    let mut layout =
                        layout_line_raw_reference(&mut state, &prefixed, font_size, &prefixed_runs);
                    crate::strip_leading_direction_mark(&mut layout, mark_len, text.len());
                    layout
                } else {
                    layout_line_raw_reference(&mut state, text, font_size, &runs)
                };
                expected.apply_bidi_levels(text, direction);
                assert_layout_bit_exact(&format!("{label}_{direction:?}"), &actual, &expected);
                assert!(
                    actual.runs.iter().all(|run| !run.glyphs.is_empty()),
                    "{label}_{direction:?}: produced empty run"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn apple_coretext_native_font_ids_disk_cache_does_not_match_same_hash_memory_font() -> Result<()>
    {
        use core_foundation::{
            base::{CFHash, CFTypeRef},
            string::CFStringRef,
            url::CFURL,
        };

        use crate::platform::apple::fast::text_system::has_disk_font_url;

        #[link(name = "CoreText", kind = "framework")]
        unsafe extern "C" {
            static kCTFontURLAttribute: CFStringRef;
            fn CTFontCopyAttribute(font: CTFontRef, attribute: CFStringRef) -> CFTypeRef;
        }

        let ts = AppleTextSystem::new();
        let disk_a_id = ts.font_id(&test_font(
            "Helvetica",
            FontWeight::NORMAL,
            FontStyle::Normal,
        ))?;
        let disk_c_id = ts.font_id(&test_font("Menlo", FontWeight::NORMAL, FontStyle::Normal))?;
        let mut state = ts.0.write();

        let disk_a = state.fonts[disk_a_id.0]
            .native_font()
            .clone_with_font_size(14.0);
        let disk_c = state.fonts[disk_c_id.0]
            .native_font()
            .clone_with_font_size(18.0);
        assert!(has_disk_font_url(&disk_a), "disk font A must have URL");
        assert!(has_disk_font_url(&disk_c), "disk font C must have URL");

        let font_path = {
            let url_ref =
                unsafe { CTFontCopyAttribute(disk_a.as_concrete_TypeRef(), kCTFontURLAttribute) };
            assert!(!url_ref.is_null(), "disk font A must expose file URL");
            let url = unsafe { CFURL::wrap_under_create_rule(url_ref.cast()) };
            url.to_path()
                .ok_or_else(|| anyhow!("missing disk font A path"))?
        };
        let font_bytes = std::fs::read(&font_path)?;
        state.add_fonts(vec![Cow::Owned(font_bytes)])?;

        let mem_b = state
            .memory_source
            .all_fonts()?
            .into_iter()
            .filter_map(|handle| handle.load().ok())
            .map(|font| font.native_font().clone_with_font_size(14.0))
            .find(|ct| ct.postscript_name() == disk_a.postscript_name())
            .ok_or_else(|| anyhow!("missing matching memory font B"))?;

        assert_ne!(
            disk_a.as_CFTypeRef() as usize,
            mem_b.as_CFTypeRef() as usize,
            "A and B must have distinct pointers"
        );
        assert_eq!(disk_a.postscript_name(), mem_b.postscript_name());
        assert_eq!(disk_a.pt_size().to_bits(), mem_b.pt_size().to_bits());
        assert!(
            !has_disk_font_url(&mem_b),
            "memory font B must not have kCTFontURLAttribute"
        );
        let hash_a = unsafe { CFHash(disk_a.as_CFTypeRef()) };
        let hash_b = unsafe { CFHash(mem_b.as_CFTypeRef()) };
        assert_eq!(
            hash_a, hash_b,
            "A and B must share CFHash so lookup probes the same by_hash bucket"
        );

        state.native_font_ids.clear();
        state.native_font_ids.insert(
            disk_a.as_CFTypeRef() as usize,
            disk_a.clone(),
            disk_a_id,
            false,
        );
        // MRU path: A sits in last_static, B must miss.
        assert_eq!(
            unsafe { state.native_font_ids.lookup(mem_b.as_CFTypeRef()) },
            None,
            "memory font B must not match disk font A via MRU"
        );

        // Evict A from last_static by inserting distinct disk font C, leaving A in by_hash.
        state
            .native_font_ids
            .insert(disk_c.as_CFTypeRef() as usize, disk_c, disk_c_id, false);
        assert_eq!(
            unsafe { state.native_font_ids.lookup(mem_b.as_CFTypeRef()) },
            None,
            "memory font B must not match disk font A via by_hash bucket"
        );
        Ok(())
    }
}
