//! Native fonts made once per size and kept, so CoreText's shaping caches survive from line to line.

use crate::collections::HashMap;
use crate::{FontId, Pixels};
use core_foundation::{
    array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef},
    attributed_string::{CFAttributedString, CFAttributedStringCreate},
    base::{
        CFEqual, CFGetTypeID, CFHash, CFHashCode, CFIndex, CFRange, CFRelease, CFTypeRef, TCFType,
        kCFAllocatorDefault,
    },
    dictionary::{
        CFDictionaryCreate, CFDictionaryGetValueIfPresent, CFDictionaryRef,
        kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    },
    string::{CFString, CFStringRef},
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
use smallvec::SmallVec;
use std::{ffi::c_void, ptr, slice};

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontURLAttribute: CFStringRef;
    fn CTFontCopyAttribute(font: CTFontRef, attribute: CFStringRef) -> CFTypeRef;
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

#[inline]
fn pack_font_id(font_id: FontId, is_emoji: bool) -> usize {
    (font_id.0 << 1) | usize::from(is_emoji)
}

#[inline]
fn unpack_font_id(packed: usize) -> (FontId, bool) {
    (FontId(packed >> 1), (packed & 1) != 0)
}

/// Checks whether CoreText reports a file URL attribute for this font.
pub(crate) fn has_disk_font_url(font: &CTFont) -> bool {
    let url = unsafe { CTFontCopyAttribute(font.as_concrete_TypeRef(), kCTFontURLAttribute) };
    if url.is_null() {
        return false;
    }
    unsafe { CFRelease(url) };
    true
}

/// Result of looking up a borrowed native font pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeFontLookup {
    Pointer(FontId, bool),
    Equivalent(FontId, bool),
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NativeFontCacheStats {
    pub(crate) line_slot_hits: usize,
    pub(crate) ptr_hits: usize,
    pub(crate) equiv_hits: usize,
    pub(crate) cold_misses: usize,
}

/// Holds raw pointers for exact hits and disk-backed fonts for value lookups.
///
/// Each cached entry keeps a strong `CTFont` reference so its address stays valid.
/// `last_static` stores the address of a `CTFont` owned by `by_hash` and clears with it.
#[derive(Default)]
pub(crate) struct NativeFontIds {
    by_ptr: HashMap<usize, (CTFont, usize)>,
    last_static: Option<(usize, usize)>,
    by_hash: HashMap<CFHashCode, SmallVec<[(CTFont, usize); 1]>>,
    by_hash_len: usize,
    #[cfg(test)]
    stats: NativeFontCacheStats,
}

impl NativeFontIds {
    pub(crate) const MAX_ENTRIES: usize = 1024;

    pub(crate) fn get(&self, ptr: usize) -> Option<(FontId, bool)> {
        self.by_ptr
            .get(&ptr)
            .map(|(_, packed)| unpack_font_id(*packed))
    }

    /// Returns the cached font ID and emoji flag for a borrowed `CFTypeRef`.
    ///
    /// Returns `None` on a cache miss, a null pointer, or a non-`CTFont` object.
    ///
    /// # Safety
    /// When non-null, `font_val` must stay a valid `CFTypeRef` during this call.
    pub(crate) unsafe fn lookup(&mut self, font_val: CFTypeRef) -> Option<NativeFontLookup> {
        if font_val.is_null() {
            return None;
        }
        let font_ptr = font_val as usize;
        if let Some(&(_, packed)) = self.by_ptr.get(&font_ptr) {
            #[cfg(test)]
            {
                self.stats.ptr_hits += 1;
            }
            let (font_id, is_emoji) = unpack_font_id(packed);
            return Some(NativeFontLookup::Pointer(font_id, is_emoji));
        }
        if unsafe { CFGetTypeID(font_val) } != CTFont::type_id() {
            return None;
        }
        if let Some((cached_ptr, packed)) = self.last_static
            && (cached_ptr == font_ptr
                || unsafe { CFEqual(cached_ptr as CFTypeRef, font_val) != 0 })
        {
            #[cfg(test)]
            {
                self.stats.equiv_hits += 1;
            }
            let (font_id, is_emoji) = unpack_font_id(packed);
            return Some(NativeFontLookup::Equivalent(font_id, is_emoji));
        }
        let hash = unsafe { CFHash(font_val) };
        if let Some(bucket) = self.by_hash.get(&hash) {
            for (cached_font, packed) in bucket {
                let cached_ref = cached_font.as_CFTypeRef();
                if cached_ref as usize == font_ptr || unsafe { CFEqual(cached_ref, font_val) != 0 }
                {
                    self.last_static = Some((cached_ref as usize, *packed));
                    #[cfg(test)]
                    {
                        self.stats.equiv_hits += 1;
                    }
                    let (font_id, is_emoji) = unpack_font_id(*packed);
                    return Some(NativeFontLookup::Equivalent(font_id, is_emoji));
                }
            }
        }
        None
    }

    fn total_entries(&self) -> usize {
        self.by_ptr.len() + self.by_hash_len
    }

    fn bucket_contains_equal(&self, hash: CFHashCode, font_ref: CFTypeRef) -> bool {
        self.by_hash.get(&hash).is_some_and(|bucket| {
            bucket.iter().any(|(cached, _)| {
                let cached_ref = cached.as_CFTypeRef();
                cached_ref == font_ref || unsafe { CFEqual(cached_ref, font_ref) != 0 }
            })
        })
    }

    pub(crate) fn insert(&mut self, ptr: usize, font: CTFont, font_id: FontId, is_emoji: bool) {
        let packed = pack_font_id(font_id, is_emoji);
        let in_ptr = self.by_ptr.contains_key(&ptr);
        let disk_backed = has_disk_font_url(&font);
        let hash = if disk_backed {
            Some(unsafe { CFHash(font.as_CFTypeRef()) })
        } else {
            None
        };
        let in_hash = hash.is_some_and(|h| self.bucket_contains_equal(h, font.as_CFTypeRef()));
        let added = usize::from(!in_ptr) + usize::from(disk_backed && !in_hash);
        if added > 0 && self.total_entries() + added > Self::MAX_ENTRIES {
            self.clear();
        }
        if let Some(h) = hash {
            let font_ref = font.as_CFTypeRef();
            let bucket = self.by_hash.entry(h).or_default();
            if let Some((cached_font, cached_packed)) = bucket.iter_mut().find(|(cached, _)| {
                let cached_ref = cached.as_CFTypeRef();
                cached_ref == font_ref || unsafe { CFEqual(cached_ref, font_ref) != 0 }
            }) {
                *cached_packed = packed;
                self.last_static = Some((cached_font.as_CFTypeRef() as usize, packed));
            } else {
                let cloned = font.clone();
                let cached_ptr = cloned.as_CFTypeRef() as usize;
                bucket.push((cloned, packed));
                self.by_hash_len += 1;
                self.last_static = Some((cached_ptr, packed));
            }
        }
        self.by_ptr.insert(ptr, (font, packed));
    }

    pub(crate) fn clear(&mut self) {
        self.last_static = None;
        self.by_ptr.clear();
        self.by_hash.clear();
        self.by_hash_len = 0;
    }

    #[cfg(test)]
    pub(crate) fn note_line_slot_hit(&mut self) {
        self.stats.line_slot_hits += 1;
    }

    #[cfg(test)]
    pub(crate) fn note_cold_miss(&mut self) {
        self.stats.cold_misses += 1;
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> NativeFontCacheStats {
        self.stats
    }

    #[cfg(test)]
    pub(crate) fn reset_stats(&mut self) {
        self.stats = NativeFontCacheStats::default();
    }

    #[cfg(test)]
    pub(crate) fn entry_counts(&self) -> (usize, usize) {
        (self.by_ptr.len(), self.by_hash_len)
    }

    #[cfg(test)]
    pub(crate) fn bucket_len(&self, hash: CFHashCode) -> usize {
        self.by_hash.get(&hash).map_or(0, SmallVec::len)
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
