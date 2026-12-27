//! Native fonts made once per size and kept, so CoreText's shaping caches survive from line to line.

use crate::collections::HashMap;
use crate::{FontId, Pixels};
use core_foundation::{
    array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef},
    attributed_string::{CFAttributedString, CFAttributedStringCreate},
    base::{CFGetTypeID, CFIndex, CFRange, CFRelease, CFTypeRef, TCFType, kCFAllocatorDefault},
    dictionary::{
        CFDictionaryCreate, CFDictionaryGetValueIfPresent, CFDictionaryRef,
        kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    },
    string::CFString,
};
use core_graphics::{
    base::{CGFloat, CGGlyph},
    geometry::CGPoint,
};
use core_text::{
    font::{CTFont, CTFontRef},
    line::{CTLine, CTLineRef},
    run::CTRunRef,
    string_attributes::kCTFontAttributeName,
};
use font_kit::font::Font as FontKitFont;
use std::{ffi::c_void, ptr, slice};

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTLineGetGlyphRuns(line: CTLineRef) -> CFArrayRef;
    fn CTLineGetTypographicBounds(
        line: CTLineRef,
        ascent: *mut CGFloat,
        descent: *mut CGFloat,
        leading: *mut CGFloat,
    ) -> CGFloat;
    fn CTRunGetAttributes(run: CTRunRef) -> CFDictionaryRef;
    fn CTRunGetGlyphCount(run: CTRunRef) -> CFIndex;
    fn CTRunGetGlyphsPtr(run: CTRunRef) -> *const CGGlyph;
    fn CTRunGetGlyphs(run: CTRunRef, range: CFRange, buffer: *mut CGGlyph);
    fn CTRunGetPositionsPtr(run: CTRunRef) -> *const CGPoint;
    fn CTRunGetPositions(run: CTRunRef, range: CFRange, buffer: *mut CGPoint);
    fn CTRunGetStringIndicesPtr(run: CTRunRef) -> *const CFIndex;
    fn CTRunGetStringIndices(run: CTRunRef, range: CFRange, buffer: *mut CFIndex);
}

/// Immutable `{ kCTFontAttributeName: ct_font }` dictionary retained alongside a sized `CTFont`.
struct FontAttrDict(CFDictionaryRef);

// SAFETY: This immutable dictionary holds an immutable CFString key and an immutable CTFont value.
// Callers only read it, and Drop releases it once.
unsafe impl Send for FontAttrDict {}
unsafe impl Sync for FontAttrDict {}

impl FontAttrDict {
    fn new(font: &CTFont) -> Self {
        let dict = unsafe {
            let keys = [kCTFontAttributeName as *const c_void];
            let vals = [font.as_CFTypeRef()];
            CFDictionaryCreate(
                kCFAllocatorDefault,
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        };
        Self(dict)
    }

    fn as_ref(&self) -> CFDictionaryRef {
        self.0
    }
}

impl Drop for FontAttrDict {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0 as CFTypeRef) };
        }
    }
}

struct SizedFontEntry {
    font: CTFont,
    attrs: FontAttrDict,
    resolved: Option<(FontId, bool)>,
}

/// Each font at each size a line has been laid out at. CoreText keeps the
/// caches it builds for shaping — the advances and glyphs of ASCII among
/// them — on the font object, so a font made afresh for every line built
/// them again for every line.
#[derive(Default)]
pub(crate) struct SizedFonts(HashMap<(FontId, u32), SizedFontEntry>);

impl SizedFonts {
    // Bound cache entries because animated font sizes can grow without limit.
    const MAX_SIZED_FONTS: usize = 1024;

    fn entry_mut(
        &mut self,
        font_id: FontId,
        font: &FontKitFont,
        font_size: Pixels,
    ) -> &mut SizedFontEntry {
        let key = (font_id, f32::from(font_size).to_bits());
        if self.0.len() >= Self::MAX_SIZED_FONTS && !self.0.contains_key(&key) {
            self.0.clear();
        }
        self.0.entry(key).or_insert_with(|| {
            let ct_font = font
                .native_font()
                .clone_with_font_size(f32::from(font_size).into());
            let attrs = FontAttrDict::new(&ct_font);
            SizedFontEntry {
                font: ct_font,
                attrs,
                resolved: None,
            }
        })
    }

    /// The native font for `font`, whose id is `font_id`, at `font_size`, made
    /// once and kept.
    pub(crate) fn get(
        &mut self,
        font_id: FontId,
        font: &FontKitFont,
        font_size: Pixels,
    ) -> &CTFont {
        &self.entry_mut(font_id, font, font_size).font
    }

    /// Returns `(ct_font_ptr, attrs_dict, resolved_font_id_and_emoji)` for single-run layout.
    pub(crate) fn get_single_run(
        &mut self,
        font_id: FontId,
        font: &FontKitFont,
        font_size: Pixels,
    ) -> (usize, CFDictionaryRef, Option<(FontId, bool)>) {
        let entry = self.entry_mut(font_id, font, font_size);
        (
            entry.font.as_CFTypeRef() as usize,
            entry.attrs.as_ref(),
            entry.resolved,
        )
    }

    pub(crate) fn set_resolved(
        &mut self,
        font_id: FontId,
        font_size: Pixels,
        resolved_id: FontId,
        is_emoji: bool,
    ) {
        let key = (font_id, f32::from(font_size).to_bits());
        if let Some(entry) = self.0.get_mut(&key) {
            entry.resolved = Some((resolved_id, is_emoji));
        }
    }

    pub(crate) fn invalidate_resolved(&mut self) {
        for entry in self.0.values_mut() {
            entry.resolved = None;
        }
    }
}

/// Cached vertical metrics per `FontId` to avoid repeated CoreText metric FFI calls.
#[derive(Clone, Copy)]
pub(crate) struct VerticalMetrics {
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    pub(crate) units_per_em: f32,
}

#[derive(Default)]
pub(crate) struct FontVerticalMetrics(Vec<Option<VerticalMetrics>>);

impl FontVerticalMetrics {
    pub(crate) fn get(&mut self, font_id: FontId, font: &FontKitFont) -> VerticalMetrics {
        let idx = font_id.0;
        if let Some(&Some(metrics)) = self.0.get(idx) {
            return metrics;
        }
        if idx >= self.0.len() {
            self.0.resize(idx + 1, None);
        }
        let m = font.metrics();
        let metrics = VerticalMetrics {
            ascent: m.ascent,
            descent: m.descent,
            units_per_em: m.units_per_em as f32,
        };
        self.0[idx] = Some(metrics);
        metrics
    }
}

/// Bounded map from retained `CTFontRef` pointer addresses to packed `(FontId, is_emoji)`.
///
/// Holding a strong `CTFont` reference in each entry guarantees that
/// CoreFoundation does not recycle that pointer address while it stays cached.
#[derive(Default)]
pub(crate) struct NativeFontIds(HashMap<usize, (CTFont, usize)>);

impl NativeFontIds {
    pub(crate) const MAX_ENTRIES: usize = 1024;

    pub(crate) fn get(&self, ptr: usize) -> Option<(FontId, bool)> {
        self.0
            .get(&ptr)
            .map(|(_, packed)| (FontId(*packed >> 1), (*packed & 1) != 0))
    }

    pub(crate) fn insert(&mut self, ptr: usize, font: CTFont, font_id: FontId, is_emoji: bool) {
        if self.0.len() >= Self::MAX_ENTRIES && !self.0.contains_key(&ptr) {
            self.0.clear();
        }
        let packed = (font_id.0 << 1) | usize::from(is_emoji);
        self.0.insert(ptr, (font, packed));
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// Reusable scratch buffers for `CTRun` getters when CoreText returns a null direct pointer.
#[derive(Default)]
pub(crate) struct RunScratch {
    glyphs: Vec<CGGlyph>,
    positions: Vec<CGPoint>,
    indices: Vec<CFIndex>,
}

impl RunScratch {
    /// Returns `(glyphs, positions, string_indices)` slices for `run`, reading CoreText storage
    /// directly when available and copying into reusable scratch buffers otherwise.
    ///
    /// # Safety
    /// `run` must be a valid `CTRunRef` alive for at least the returned borrow.
    pub(crate) unsafe fn read_run(
        &mut self,
        run: CTRunRef,
    ) -> (&[CGGlyph], &[CGPoint], &[CFIndex]) {
        let count = unsafe { CTRunGetGlyphCount(run) };
        if count <= 0 {
            return (&[], &[], &[]);
        }
        let count = count as usize;

        let glyphs = {
            let ptr = unsafe { CTRunGetGlyphsPtr(run) };
            if !ptr.is_null() {
                unsafe { slice::from_raw_parts(ptr, count) }
            } else {
                self.glyphs.clear();
                self.glyphs.reserve(count);
                unsafe {
                    CTRunGetGlyphs(run, CFRange::init(0, 0), self.glyphs.as_mut_ptr());
                    self.glyphs.set_len(count);
                }
                &self.glyphs[..count]
            }
        };

        let positions = {
            let ptr = unsafe { CTRunGetPositionsPtr(run) };
            if !ptr.is_null() {
                unsafe { slice::from_raw_parts(ptr, count) }
            } else {
                self.positions.clear();
                self.positions.reserve(count);
                unsafe {
                    CTRunGetPositions(run, CFRange::init(0, 0), self.positions.as_mut_ptr());
                    self.positions.set_len(count);
                }
                &self.positions[..count]
            }
        };

        let indices = {
            let ptr = unsafe { CTRunGetStringIndicesPtr(run) };
            if !ptr.is_null() {
                unsafe { slice::from_raw_parts(ptr, count) }
            } else {
                self.indices.clear();
                self.indices.reserve(count);
                unsafe {
                    CTRunGetStringIndices(run, CFRange::init(0, 0), self.indices.as_mut_ptr());
                    self.indices.set_len(count);
                }
                &self.indices[..count]
            }
        };

        (glyphs, positions, indices)
    }
}

/// Builds a `CTLine` from an immutable `CFAttributedString` with a cached attribute dictionary.
///
/// # Safety
/// `attrs` must stay a valid `CFDictionaryRef` during this call.
pub(crate) unsafe fn create_single_run_line(text: &str, attrs: CFDictionaryRef) -> CTLine {
    let cf_str = CFString::new(text);
    let astr_ref = unsafe {
        CFAttributedStringCreate(kCFAllocatorDefault, cf_str.as_concrete_TypeRef(), attrs)
    };
    let astr = unsafe { CFAttributedString::wrap_under_create_rule(astr_ref) };
    CTLine::new_with_attributed_string(astr.as_concrete_TypeRef())
}

pub(crate) fn line_width(line: &CTLine) -> CGFloat {
    unsafe {
        CTLineGetTypographicBounds(
            line.as_concrete_TypeRef(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    }
}

pub(crate) fn line_glyph_runs(line: &CTLine) -> (CFArrayRef, usize) {
    unsafe {
        let array = CTLineGetGlyphRuns(line.as_concrete_TypeRef());
        let count = if array.is_null() {
            0
        } else {
            CFArrayGetCount(array).max(0) as usize
        };
        (array, count)
    }
}

/// # Safety
/// `runs` must be a valid `CFArrayRef` of `CTRunRef` with `index < CFArrayGetCount(runs)`.
pub(crate) unsafe fn run_at(runs: CFArrayRef, index: usize) -> CTRunRef {
    unsafe { CFArrayGetValueAtIndex(runs, index as CFIndex) as CTRunRef }
}

/// Returns the borrowed `kCTFontAttributeName` value pointer from `run` without retaining it.
///
/// # Safety
/// `run` must be a valid `CTRunRef`.
pub(crate) unsafe fn run_font_ptr(run: CTRunRef) -> Option<CFTypeRef> {
    let attrs = unsafe { CTRunGetAttributes(run) };
    if attrs.is_null() {
        return None;
    }
    let mut val: *const c_void = ptr::null();
    let present = unsafe {
        CFDictionaryGetValueIfPresent(attrs, kCTFontAttributeName as *const c_void, &mut val)
    };
    (present != 0 && !val.is_null()).then_some(val)
}

/// Retains and downcasts a `CFTypeRef` to `CTFont` if its type ID matches.
///
/// # Safety
/// `val` must be a valid non-null `CFTypeRef`.
pub(crate) unsafe fn downcast_ct_font(val: CFTypeRef) -> Option<CTFont> {
    if unsafe { CFGetTypeID(val) } == CTFont::type_id() {
        Some(unsafe { CTFont::wrap_under_get_rule(val as CTFontRef) })
    } else {
        None
    }
}

/// A glyph drawn at dilation 0 is smoothed only when the user allows smoothing.
///
/// `glyph_dilation_for_color` gives 0 both for dark text and when
/// `AppleFontSmoothing` is 0, but CoreGraphics' own smoothing flag defaults to
/// on and CoreGraphics reads only the persistent value of the preference: an
/// app that turns smoothing off for itself (a launch argument, the argument
/// domain) still got every dark glyph dilated, 10–22 % more ink than the same
/// glyph with smoothing off. With smoothing allowed this keeps CoreGraphics'
/// default, so the usual look does not change.
#[cfg(target_os = "macos")]
pub(crate) fn smooth_undilated(cx: &core_graphics::context::CGContext, allowed: bool) {
    if !allowed {
        cx.set_should_smooth_fonts(false);
    }
}
