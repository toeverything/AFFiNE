use std::sync::Arc;
#[cfg(feature = "mermaid")]
use std::sync::OnceLock;

#[cfg(feature = "svg-text")]
use usvg::fontdb::{Database, Source};

use crate::error::PreviewError;

/// Explicit in-memory font registry for deterministic preview rendering.
///
/// This pool never scans host system fonts. Callers register application
/// font bytes explicitly so Linux, macOS, iOS, Android, and WebAssembly
/// produce identical glyph selection and pixel output.
#[derive(Clone, Default)]
pub struct FontPool {
    blobs: Vec<Arc<[u8]>>,
    face_count: usize,
    families: Vec<String>,
    covered_ranges: Vec<(u32, u32)>,
    sans_serif: Option<String>,
    serif: Option<String>,
    monospace: Option<String>,
    math: Option<String>,
    #[cfg(feature = "svg-text")]
    db: Arc<Database>,
    #[cfg(feature = "mermaid")]
    mermaid_measurer: Arc<OnceLock<Arc<crate::mermaid::FontPoolWidthMeasurer>>>,
}

impl std::fmt::Debug for FontPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontPool")
            .field("blob_count", &self.blobs.len())
            .field("face_count", &self.face_count)
            .field("sans_serif", &self.sans_serif)
            .field("serif", &self.serif)
            .field("monospace", &self.monospace)
            .field("math", &self.math)
            .finish()
    }
}

impl FontPool {
    /// Creates an empty font pool with no system fonts loaded.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a single TrueType, OpenType, or font collection byte buffer.
    pub fn register_font_bytes(
        &mut self,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<usize, PreviewError> {
        let data: Vec<u8> = bytes.into();
        let face_count = ttf_parser::fonts_in_collection(&data).unwrap_or(1) as usize;
        let mut parsed_faces = 0usize;
        let mut discovered_families = Vec::new();
        let mut new_ranges = Vec::new();

        for index in 0..face_count {
            if let Ok(face) = ttf_parser::Face::parse(&data, index as u32)
                && face_has_renderable_glyph_table(&face)
            {
                parsed_faces += 1;
                if let Some(family) = extract_family_name(&face)
                    && !discovered_families.contains(&family)
                {
                    discovered_families.push(family);
                }
                collect_face_codepoint_ranges(&face, 0, &mut new_ranges);
            }
        }

        if parsed_faces == 0 {
            return Err(PreviewError::InvalidFont(
                "no valid TrueType or OpenType face found".to_string(),
            ));
        }

        let arc_bytes: Arc<[u8]> = Arc::from(data);
        #[cfg(feature = "svg-text")]
        let added = {
            let db = Arc::make_mut(&mut self.db);
            let before = db.len();
            db.load_font_source(Source::Binary(Arc::new(SharedFontBytes(Arc::clone(
                &arc_bytes,
            )))));
            let added = db.len().saturating_sub(before);
            if added == 0 {
                return Err(PreviewError::InvalidFont(
                    "fontdb rejected all faces in buffer".to_string(),
                ));
            }
            added
        };
        #[cfg(not(feature = "svg-text"))]
        let added = parsed_faces;

        self.face_count += added;
        self.blobs.push(arc_bytes);
        #[cfg(feature = "mermaid")]
        {
            self.mermaid_measurer = Arc::new(OnceLock::new());
        }
        merge_range_slices(&mut self.covered_ranges, new_ranges);
        for family in discovered_families {
            if !self.families.contains(&family) {
                self.families.push(family);
            }
        }

        self.sync_generic_families();
        Ok(added)
    }

    /// Sets the default sans-serif family name used for generic CSS queries.
    pub fn set_sans_serif_family(&mut self, family: impl Into<String>) {
        self.sans_serif = Some(family.into());
        self.sync_generic_families();
    }

    /// Sets the default serif family name used for generic CSS queries.
    pub fn set_serif_family(&mut self, family: impl Into<String>) {
        self.serif = Some(family.into());
        self.sync_generic_families();
    }

    /// Sets the default monospace family name used for generic CSS queries.
    pub fn set_monospace_family(&mut self, family: impl Into<String>) {
        self.monospace = Some(family.into());
        self.sync_generic_families();
    }

    /// Sets the preferred math font family name.
    pub fn set_math_family(&mut self, family: impl Into<String>) {
        self.math = Some(family.into());
    }

    /// Returns the shared in-memory `fontdb::Database`.
    #[cfg(feature = "svg-text")]
    pub fn database(&self) -> Arc<Database> {
        Arc::clone(&self.db)
    }

    /// Returns all registered raw font byte buffers in registration order.
    pub fn font_blobs(&self) -> &[Arc<[u8]>] {
        &self.blobs
    }

    /// Returns registered family names in registration order.
    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// Returns the configured default sans-serif family name, if any.
    pub fn sans_serif_family(&self) -> Option<&str> {
        self.sans_serif
            .as_deref()
            .or_else(|| self.families.first().map(String::as_str))
    }

    /// Returns the configured default serif family name, if any.
    pub fn serif_family(&self) -> Option<&str> {
        self.serif.as_deref().or_else(|| self.sans_serif_family())
    }

    /// Returns the configured default monospace family name, if any.
    pub fn monospace_family(&self) -> Option<&str> {
        self.monospace
            .as_deref()
            .or_else(|| self.sans_serif_family())
    }

    /// Returns the configured math family name, if any.
    pub fn math_family(&self) -> Option<&str> {
        self.math.as_deref()
    }

    /// Returns the number of loaded font faces.
    pub fn face_count(&self) -> usize {
        self.face_count
    }

    /// Returns true when no font faces are registered.
    pub fn is_empty(&self) -> bool {
        self.face_count == 0
    }

    /// Returns the cached Mermaid width measurer for this font pool.
    #[cfg(feature = "mermaid")]
    pub(crate) fn cached_mermaid_measurer(&self) -> Arc<crate::mermaid::FontPoolWidthMeasurer> {
        Arc::clone(
            self.mermaid_measurer
                .get_or_init(|| Arc::new(crate::mermaid::FontPoolWidthMeasurer::new(self))),
        )
    }

    /// Returns true when at least one registered font face contains a glyph for `ch`.
    ///
    /// Uses the precomputed sorted scalar-range table built during registration (`O(log R)`).
    pub fn has_glyph(&self, ch: char) -> bool {
        ranges_contain(&self.covered_ranges, ch as u32)
    }

    #[cfg(feature = "svg-text")]
    fn sync_generic_families(&mut self) {
        let Some(fallback) = self
            .sans_serif
            .clone()
            .or_else(|| self.families.first().cloned())
        else {
            return;
        };
        let serif = self.serif.clone().unwrap_or_else(|| fallback.clone());
        let mono = self.monospace.clone().unwrap_or_else(|| fallback.clone());

        let db = Arc::make_mut(&mut self.db);
        db.set_sans_serif_family(&fallback);
        db.set_serif_family(&serif);
        db.set_monospace_family(&mono);
        db.set_cursive_family(&fallback);
        db.set_fantasy_family(&fallback);
    }

    #[cfg(not(feature = "svg-text"))]
    fn sync_generic_families(&mut self) {}
}

#[cfg(any(feature = "svg-text", feature = "typst"))]
pub(crate) struct SharedFontBytes(pub(crate) Arc<[u8]>);

#[cfg(any(feature = "svg-text", feature = "typst"))]
impl AsRef<[u8]> for SharedFontBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn face_has_renderable_glyph_table(face: &ttf_parser::Face<'_>) -> bool {
    let t = face.tables();
    // Exclude Apple `hvgl`-only hyper-variable faces (`PingFangUI.ttc` on macOS 15+ / iOS 18+),
    // which expose Unicode `cmap` entries with zero standard vector or bitmap glyph tables so
    // `usvg` and `typst` would otherwise treat CJK codepoints as covered while drawing nothing.
    t.glyf.is_some()
        || t.cff.is_some()
        || t.cff2.is_some()
        || t.colr.is_some()
        || t.svg.is_some()
        || t.sbix.is_some()
        || t.cbdt.is_some()
}

pub(crate) fn ranges_contain(ranges: &[(u32, u32)], cp: u32) -> bool {
    ranges
        .binary_search_by(|&(start, end)| {
            if cp < start {
                std::cmp::Ordering::Greater
            } else if cp > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

#[cfg(feature = "mermaid")]
pub(crate) fn face_non_ascii_ranges(face: &ttf_parser::Face<'_>) -> Arc<[(u32, u32)]> {
    let mut ranges = Vec::new();
    collect_face_codepoint_ranges(face, 128, &mut ranges);
    coalesce_ranges(&mut ranges);
    Arc::from(ranges)
}

fn collect_face_codepoint_ranges(
    face: &ttf_parser::Face<'_>,
    min_cp: u32,
    out: &mut Vec<(u32, u32)>,
) {
    let Some(cmap) = face.tables().cmap else {
        return;
    };
    for subtable in cmap.subtables {
        if !subtable.is_unicode() {
            continue;
        }
        let mut run: Option<(u32, u32)> = None;
        subtable.codepoints(|cp| {
            if cp >= min_cp && char::from_u32(cp).is_some() && subtable.glyph_index(cp).is_some() {
                match &mut run {
                    Some((_, end)) if cp == end.saturating_add(1) => *end = cp,
                    Some(prev) => {
                        out.push(*prev);
                        *prev = (cp, cp);
                    }
                    None => run = Some((cp, cp)),
                }
            }
        });
        if let Some(last) = run {
            out.push(last);
        }
    }
    // Format 4 lookup can map its end marker to a glyph.
    if min_cp <= 0xFFFF && face.glyph_index('\u{FFFF}').is_some() {
        out.push((0xFFFF, 0xFFFF));
    }
}

fn coalesce_ranges(ranges: &mut Vec<(u32, u32)>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable_by_key(|&(s, _)| s);
    let mut write = 0usize;
    for read in 1..ranges.len() {
        let (s, e) = ranges[read];
        if s <= ranges[write].1.saturating_add(1) {
            ranges[write].1 = ranges[write].1.max(e);
        } else {
            write += 1;
            ranges[write] = (s, e);
        }
    }
    ranges.truncate(write + 1);
}

fn merge_range_slices(dst: &mut Vec<(u32, u32)>, src: Vec<(u32, u32)>) {
    dst.extend(src);
    coalesce_ranges(dst);
}

fn extract_family_name(face: &ttf_parser::Face<'_>) -> Option<String> {
    let mut fallback = None;
    for name in face.names() {
        let is_typographic = name.name_id == ttf_parser::name_id::TYPOGRAPHIC_FAMILY;
        let is_family = name.name_id == ttf_parser::name_id::FAMILY;
        if !is_typographic && !is_family {
            continue;
        }
        if let Some(text) = name.to_string() {
            if is_typographic {
                return Some(text);
            }
            if fallback.is_none() {
                fallback = Some(text);
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge_codepoint_ranges(ranges: &mut Vec<(u32, u32)>, points: Vec<u32>) {
        merge_range_slices(ranges, points.into_iter().map(|cp| (cp, cp)).collect());
    }

    #[test]
    fn empty_pool_loads_zero_system_fonts() {
        let pool = FontPool::new();
        assert!(pool.is_empty());
        assert_eq!(pool.face_count(), 0);
        assert!(pool.font_blobs().is_empty());
        assert!(pool.families().is_empty());
    }

    #[test]
    fn invalid_font_bytes_are_rejected() {
        let mut pool = FontPool::new();
        let err = pool
            .register_font_bytes(b"not-a-font".to_vec())
            .unwrap_err();
        assert!(matches!(err, PreviewError::InvalidFont(_)));
        assert!(pool.is_empty());
    }

    #[test]
    fn registers_valid_font_bytes_and_populates_generic_families() {
        let font_bytes = typst_assets::fonts().next().expect("typst bundled font");
        let mut pool = FontPool::new();
        let added = pool.register_font_bytes(font_bytes.to_vec()).unwrap();
        assert!(added >= 1);
        assert_eq!(pool.face_count(), added);
        assert_eq!(pool.font_blobs().len(), 1);
        assert!(pool.sans_serif_family().is_some());

        #[cfg(feature = "svg-text")]
        {
            let db = pool.database();
            let sans = db.query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::SansSerif],
                ..Default::default()
            });
            assert!(sans.is_some());
        }
    }

    #[test]
    fn ranges_contain_and_merge_handle_empty_overlaps_and_boundaries() {
        assert!(!ranges_contain(&[], 0));
        assert!(!ranges_contain(&[], 0x4E2D));

        let mut ranges = Vec::new();
        merge_codepoint_ranges(&mut ranges, Vec::new());
        assert!(ranges.is_empty());

        merge_codepoint_ranges(&mut ranges, vec![300, 128, 129, 129, 500, 502]);
        assert_eq!(ranges, vec![(128, 129), (300, 300), (500, 500), (502, 502)]);

        // Merge overlapping, adjacent, and u32::MAX boundary codepoints.
        merge_codepoint_ranges(&mut ranges, vec![130, 131, 501, 299, 301, u32::MAX]);
        assert_eq!(
            ranges,
            vec![(128, 131), (299, 301), (500, 502), (u32::MAX, u32::MAX)]
        );

        for (cp, expected) in [
            (0, false),
            (127, false),
            (128, true),
            (130, true),
            (131, true),
            (132, false),
            (298, false),
            (299, true),
            (301, true),
            (302, false),
            (499, false),
            (500, true),
            (502, true),
            (503, false),
            (u32::MAX - 1, false),
            (u32::MAX, true),
        ] {
            assert_eq!(
                ranges_contain(&ranges, cp),
                expected,
                "unexpected containment result for codepoint {cp:#x}"
            );
        }
    }

    #[test]
    fn registered_ranges_match_all_unicode_scalars_in_a_multisubtable_font() {
        let mut bytes = typst_assets::fonts()
            .next()
            .expect("typst bundled font")
            .to_vec();
        let table_count = u16::from_be_bytes(bytes[4..6].try_into().unwrap()) as usize;
        let cmap_record = (12..12 + 16 * table_count)
            .step_by(16)
            .find(|&idx| &bytes[idx..idx + 4] == b"cmap")
            .expect("font has a cmap");
        let format4: [u16; 16] = [
            4, 32, 0, 4, 4, 1, 0, 0x41, 0xFFFF, 0, 0x41, 0xFFFF, 0xFFC0, 2, 0, 0,
        ];
        let groups: [[u32; 3]; 3] = [[0x41, 0x42, 0], [0xD800, 0xD800, 1], [0x10000, 0x10001, 1]];
        let mut cmap = Vec::new();
        // Two Windows Unicode records. Format 4 starts at byte 20, Format 12 at byte 52.
        for word in [0_u16, 2, 3, 1, 0, 20, 3, 10, 0, 52]
            .into_iter()
            .chain(format4)
        {
            cmap.extend(word.to_be_bytes());
        }
        for word in [12_u32 << 16, 52, 0, 3]
            .into_iter()
            .chain(groups.into_iter().flatten())
        {
            cmap.extend(word.to_be_bytes());
        }
        let offset = bytes.len() as u32;
        bytes[cmap_record + 8..cmap_record + 12].copy_from_slice(&offset.to_be_bytes());
        bytes[cmap_record + 12..cmap_record + 16]
            .copy_from_slice(&(cmap.len() as u32).to_be_bytes());
        bytes.extend(cmap);

        let face = ttf_parser::Face::parse(&bytes, 0).expect("font parses with the new cmap");
        let mut pool = FontPool::new();
        assert_eq!(pool.register_font_bytes(bytes.clone()).unwrap(), 1);
        assert_eq!(pool.covered_ranges, [(0x41, 0x42), (0xFFFF, 0x10001)]);
        for cp in 0..=0x10FFFF {
            let expected = char::from_u32(cp)
                .and_then(|ch| face.glyph_index(ch))
                .is_some();
            assert_eq!(
                ranges_contain(&pool.covered_ranges, cp),
                expected,
                "U+{cp:04X}"
            );
        }
    }

    #[cfg(feature = "mermaid")]
    #[test]
    fn face_non_ascii_ranges_matches_unicode_cmap_glyph_index_exactly() {
        let inter_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/ui/tokens/fonts/inter/Inter-VariableFont_slnt,wght.ttf");
        let inter_bytes = std::fs::read(&inter_path).expect("tracked Inter font must exist");
        let cjk_bytes = crate::test_support::build_test_cjk_ttf();

        for (name, bytes) in [
            ("inter_variable", inter_bytes.as_slice()),
            ("synth_cjk", cjk_bytes.as_slice()),
        ] {
            let face = ttf_parser::Face::parse(bytes, 0).expect("valid font face");
            let ranges = face_non_ascii_ranges(&face);
            assert!(!ranges.is_empty(), "{name} must have non-ASCII coverage");
            assert!(
                ranges.iter().all(|&(s, e)| s >= 128 && s <= e),
                "{name} ranges must exclude ASCII and stay ordered"
            );
            for w in ranges.windows(2) {
                assert!(
                    w[0].1 + 1 < w[1].0,
                    "{name} ranges must be strictly sorted and merged: {w:?}"
                );
            }
            for cp in 0x0080_u32..=0xFFFF_u32 {
                if let Some(ch) = char::from_u32(cp) {
                    assert_eq!(
                        ranges_contain(&ranges, cp),
                        face.glyph_index(ch).is_some(),
                        "{name} mismatch at U+{cp:04X}"
                    );
                }
            }
            for cp in [0x10000_u32, 0x1F600, 0x20000, 0x10FFFF] {
                let ch = char::from_u32(cp).expect("valid scalar");
                assert_eq!(
                    ranges_contain(&ranges, cp),
                    face.glyph_index(ch).is_some(),
                    "{name} SMP mismatch at U+{cp:04X}"
                );
            }
        }
    }

    #[cfg(feature = "mermaid")]
    #[test]
    fn mermaid_measurer_cache_isolates_clones_and_preserves_state_on_invalid_register() {
        let mut fonts = typst_assets::fonts();
        let first_font = fonts.next().expect("first bundled font");
        let second_font = crate::test_support::build_test_cjk_ttf();

        let mut pool_a = FontPool::new();
        pool_a
            .register_font_bytes(first_font.to_vec())
            .expect("first font must register");
        let measurer_a = pool_a.cached_mermaid_measurer();

        let mut pool_b = pool_a.clone();
        assert!(
            Arc::ptr_eq(&measurer_a, &pool_b.cached_mermaid_measurer()),
            "cloning FontPool must share the warm cached measurer"
        );

        let err = pool_b
            .register_font_bytes(b"corrupt-font-bytes".to_vec())
            .unwrap_err();
        assert!(matches!(err, PreviewError::InvalidFont(_)));
        assert!(
            Arc::ptr_eq(&measurer_a, &pool_b.cached_mermaid_measurer()),
            "failed registration must not invalidate the cached measurer"
        );
        assert!(
            Arc::ptr_eq(&measurer_a, &pool_a.cached_mermaid_measurer()),
            "failed registration on clone must not affect the original pool"
        );

        pool_b
            .register_font_bytes(second_font)
            .expect("second font must register");
        let measurer_b = pool_b.cached_mermaid_measurer();
        assert!(
            !Arc::ptr_eq(&measurer_a, &measurer_b),
            "successful registration must allocate a fresh measurer for the mutated pool"
        );
        assert!(
            Arc::ptr_eq(&measurer_a, &pool_a.cached_mermaid_measurer()),
            "successful registration on clone must keep the original clone isolated"
        );
    }
}
