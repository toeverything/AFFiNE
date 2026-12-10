use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use merman::model::OperationControl;
use merman::model::runtime::RuntimePolicy;
use merman::model::time::CivilDate;
use merman::svg::{
    DeterministicTextMeasurer, MeasurementProfileId, SvgPipeline, TextMeasurementPolicy,
    TextMeasurementProfile, TextMeasurementProfileIdentity, TextMeasurer, TextStyle,
};
use merman::{RenderRequest, Renderer, SvgEnvironment, SvgRequest};

use crate::PreviewDate;
use crate::error::PreviewError;
use crate::font_pool::{FontPool, face_non_ascii_ranges, ranges_contain};
#[cfg(feature = "svg-text")]
use crate::svg_raster::{RasterOptions, RgbaImageBuffer, SvgRasterizer};

const MAX_GLYPH_CACHE_ENTRIES: usize = 16_384;
const MAX_ORDER_CACHE_ENTRIES: usize = 64;
const STACK_MEASURER_SLOTS: usize = 32;

type OrderCacheEntry = (Option<Box<str>>, bool, bool, Arc<[usize]>);

/// Built-in high-contrast Mermaid palette aligned with AFFiNE Light and Dark tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MermaidTheme {
    Light,
    Dark,
}

impl MermaidTheme {
    fn init_directive(self) -> &'static str {
        match self {
            Self::Light => concat!(
                "%%{init: {'look': 'classic', 'theme': 'base', 'themeVariables': {",
                "'darkMode': false, 'background': '#ffffff', ",
                "'mainBkg': '#eef2ff', 'nodeBorder': '#6366f1', ",
                "'textColor': '#141414', 'edgeLabelBackground': '#ffffff', ",
                "'primaryColor': '#eef2ff', 'primaryTextColor': '#141414', ",
                "'primaryBorderColor': '#6366f1', 'lineColor': '#52525b', ",
                "'secondaryColor': '#f4f4f5', 'tertiaryColor': '#fafafa', ",
                "'pie1': '#60a5fa', 'pie2': '#34d399', 'pie3': '#fbbf24', ",
                "'pie4': '#a78bfa', 'pie5': '#f472b6', 'pie6': '#22d3ee', ",
                "'pieOpacity': '0.88', 'pieStrokeColor': '#ffffff', ",
                "'pieTitleTextColor': '#141414', 'pieSectionTextColor': '#141414', ",
                "'pieLegendTextColor': '#141414', 'gridColor': '#d4d4d8', ",
                "'doneTaskBkgColor': '#d1fae5', 'doneTaskBorderColor': '#059669', ",
                "'activeTaskBkgColor': '#dbeafe', 'activeTaskBorderColor': '#2563eb', ",
                "'taskBkgColor': '#eef2ff', 'taskBorderColor': '#6366f1', ",
                "'taskTextColor': '#141414', 'taskTextDarkColor': '#141414', ",
                "'taskTextOutsideColor': '#141414', ",
                "'sectionBkgColor': '#f4f4f5', 'sectionBkgColor2': '#fafafa', ",
                "'altSectionBkgColor': '#ffffff', 'todayLineColor': '#dc2626', ",
                "'git0': '#2563eb', 'git1': '#047857', 'git2': '#b45309', ",
                "'git3': '#7c3aed', 'git4': '#be185d', 'git5': '#0e7490', ",
                "'git6': '#4338ca', 'git7': '#475569', ",
                "'gitBranchLabel0': '#ffffff', 'gitBranchLabel1': '#ffffff', ",
                "'gitBranchLabel2': '#ffffff', 'gitBranchLabel3': '#ffffff', ",
                "'gitBranchLabel4': '#ffffff', 'gitBranchLabel5': '#ffffff', ",
                "'gitBranchLabel6': '#ffffff', 'gitBranchLabel7': '#ffffff', ",
                "'commitLabelColor': '#141414', 'commitLabelBackground': '#f4f4f5', ",
                "'fontFamily': 'Inter, sans-serif'",
                "}}}%%\n"
            ),
            Self::Dark => concat!(
                "%%{init: {'look': 'classic', 'theme': 'base', 'themeVariables': {",
                "'darkMode': true, 'background': '#141414', ",
                "'mainBkg': '#1e2433', 'nodeBorder': '#6366f1', ",
                "'textColor': '#f4f4f5', 'edgeLabelBackground': '#141414', ",
                "'primaryColor': '#1e2433', 'primaryTextColor': '#f4f4f5', ",
                "'primaryBorderColor': '#6366f1', 'lineColor': '#a1a1aa', ",
                "'secondaryColor': '#27272a', 'tertiaryColor': '#1f1f23', ",
                "'pie1': '#1d4ed8', 'pie2': '#047857', 'pie3': '#b45309', ",
                "'pie4': '#6d28d9', 'pie5': '#be185d', 'pie6': '#0e7490', ",
                "'pieOpacity': '0.92', 'pieStrokeColor': '#141414', ",
                "'pieTitleTextColor': '#f4f4f5', 'pieSectionTextColor': '#f4f4f5', ",
                "'pieLegendTextColor': '#f4f4f5', 'gridColor': '#52525b', ",
                "'doneTaskBkgColor': '#065f46', 'doneTaskBorderColor': '#34d399', ",
                "'activeTaskBkgColor': '#1e3a8a', 'activeTaskBorderColor': '#60a5fa', ",
                "'taskBkgColor': '#27272a', 'taskBorderColor': '#6366f1', ",
                "'taskTextColor': '#f4f4f5', 'taskTextDarkColor': '#f4f4f5', ",
                "'taskTextOutsideColor': '#f4f4f5', ",
                "'sectionBkgColor': '#1f1f23', 'sectionBkgColor2': '#18181b', ",
                "'altSectionBkgColor': '#27272a', 'todayLineColor': '#f87171', ",
                "'git0': '#1d4ed8', 'git1': '#047857', 'git2': '#b45309', ",
                "'git3': '#6d28d9', 'git4': '#be185d', 'git5': '#0e7490', ",
                "'git6': '#4338ca', 'git7': '#3f3f46', ",
                "'gitBranchLabel0': '#f4f4f5', 'gitBranchLabel1': '#f4f4f5', ",
                "'gitBranchLabel2': '#f4f4f5', 'gitBranchLabel3': '#f4f4f5', ",
                "'gitBranchLabel4': '#f4f4f5', 'gitBranchLabel5': '#f4f4f5', ",
                "'gitBranchLabel6': '#f4f4f5', 'gitBranchLabel7': '#f4f4f5', ",
                "'commitLabelColor': '#f4f4f5', 'commitLabelBackground': '#27272a', ",
                "'fontFamily': 'Inter, sans-serif'",
                "}}}%%\n"
            ),
        }
    }
}

/// Configuration for deterministic `resvg_safe` Mermaid rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct MermaidOptions {
    /// Explicit calendar date used for Gantt `today` markers.
    pub today: PreviewDate,
    /// Explicit UTC offset in minutes (for example `+480` for UTC+8, `0` for UTC).
    pub timezone_offset_minutes: i16,
    /// Optional stable diagram identifier for scoped SVG ids.
    pub diagram_id: Option<String>,
    /// Extra padding around the computed SVG viewBox in CSS pixels.
    pub viewbox_padding: f64,
    /// Optional built-in AFFiNE Light or Dark theme directive injected ahead of
    /// diagram body (and after YAML front-matter when present) so user `%%{init:...}%%`
    /// directives merge cleanly on top.
    pub theme: Option<MermaidTheme>,
}

impl Default for MermaidOptions {
    fn default() -> Self {
        Self {
            today: PreviewDate::DEFAULT,
            timezone_offset_minutes: 0,
            diagram_id: None,
            viewbox_padding: 8.0,
            theme: None,
        }
    }
}

struct CachedFontFace {
    blob: Arc<[u8]>,
    face_index: u32,
    family_lower: String,
    is_monospace: bool,
    weight: u16,
    italic: bool,
    variation_wght: Option<f32>,
    upem: f64,
    ascii_advances: [Option<u16>; 128],
    covered_non_ascii: Arc<OnceLock<Arc<[(u32, u32)]>>>,
    glyph_cache: Mutex<HashMap<char, Option<u16>>>,
}

impl CachedFontFace {
    #[cold]
    #[inline(never)]
    fn lookup_uncached<'a>(
        &'a self,
        ch: char,
        cache: &mut HashMap<char, Option<u16>>,
        parsed_face: &mut Option<Option<ttf_parser::Face<'a>>>,
    ) -> Option<u16> {
        let parsed = parsed_face.get_or_insert_with(|| {
            let mut face = ttf_parser::Face::parse(&self.blob, self.face_index).ok()?;
            if let Some(w) = self.variation_wght {
                let _ = face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), w);
            }
            Some(face)
        });
        let computed = parsed
            .as_ref()
            .and_then(|f| f.glyph_index(ch).and_then(|g| f.glyph_hor_advance(g)));
        if cache.len() < MAX_GLYPH_CACHE_ENTRIES {
            cache.insert(ch, computed);
        }
        computed
    }

    #[inline]
    fn scaled_advance(&self, adv: u16, font_size: f64, want_bold: bool) -> f64 {
        let scale = [1.0, 1.07][usize::from(want_bold && self.weight < 600)];
        (f64::from(adv) / self.upem) * font_size * scale
    }
}

/// Pure safe-Rust width callback backed by pre-parsed [`FontPool`] faces.
///
/// Plugged into `DeterministicTextMeasurer::default().with_width_callback(...)`
/// so Merman retains full line-wrapping, `<br/>`, line-height, and literal `<T, E>`
/// handling while sizing every candidate string with true registered glyph advances.
pub(crate) struct FontPoolWidthMeasurer {
    faces: Vec<CachedFontFace>,
    order_cache: Mutex<Vec<OrderCacheEntry>>,
    fallback: DeterministicTextMeasurer,
}

impl FontPoolWidthMeasurer {
    pub(crate) fn new(font_pool: &FontPool) -> Self {
        let mut faces = Vec::new();
        let wght_tag = ttf_parser::Tag::from_bytes(b"wght");
        for blob in font_pool.font_blobs() {
            let count = ttf_parser::fonts_in_collection(blob).unwrap_or(1);
            for face_index in 0..count {
                if let Ok(mut face) = ttf_parser::Face::parse(blob, face_index) {
                    let upem = f64::from(face.units_per_em());
                    if upem <= 0.0 {
                        continue;
                    }
                    let family_lower = extract_face_family(&face).to_ascii_lowercase();
                    let is_monospace = face.is_monospaced() || family_lower.contains("mono");
                    let italic = face.is_italic() || face.is_oblique();
                    let covered_non_ascii = Arc::new(OnceLock::new());
                    let has_wght_axis = face.is_variable()
                        && face.variation_axes().into_iter().any(|a| a.tag == wght_tag);
                    let weights: &[Option<u16>] = if has_wght_axis {
                        // Variable fonts store default advances in `hmtx`.
                        // Instantiate regular (400) and bold (700) via HVAR.
                        &[Some(400), Some(700)]
                    } else {
                        &[None]
                    };
                    for &var_w in weights {
                        let (weight, variation_wght) = match var_w {
                            Some(w) => (w, Some(f32::from(w))),
                            None => (face.weight().to_number(), None),
                        };
                        if let Some(w) = variation_wght {
                            let _ = face.set_variation(wght_tag, w);
                        }
                        let mut ascii_advances = [None; 128];
                        for (code, slot) in ascii_advances.iter_mut().enumerate() {
                            if let Some(ch) = char::from_u32(code as u32) {
                                *slot = face
                                    .glyph_index(ch)
                                    .and_then(|gid| face.glyph_hor_advance(gid));
                            }
                        }
                        faces.push(CachedFontFace {
                            blob: Arc::clone(blob),
                            face_index,
                            family_lower: family_lower.clone(),
                            is_monospace,
                            weight,
                            italic,
                            variation_wght,
                            upem,
                            ascii_advances,
                            covered_non_ascii: Arc::clone(&covered_non_ascii),
                            glyph_cache: Mutex::new(HashMap::new()),
                        });
                    }
                }
            }
        }
        Self {
            faces,
            order_cache: Mutex::new(Vec::new()),
            fallback: DeterministicTextMeasurer::default(),
        }
    }

    fn ordered_face_indices(&self, style: &TextStyle, want_bold: bool) -> Arc<[usize]> {
        let family = style.font_family.as_deref();
        let want_italic = is_italic_style(style.font_style.as_deref());
        let mut cache = self.order_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache
            .iter()
            .find(|e| e.0.as_deref() == family && e.1 == want_bold && e.2 == want_italic)
        {
            return Arc::clone(&entry.3);
        }
        let requested: Vec<String> = family
            .unwrap_or("")
            .split(',')
            .map(|part| {
                part.trim()
                    .trim_matches(|c| c == '\'' || c == '"')
                    .to_ascii_lowercase()
            })
            .filter(|s| !s.is_empty())
            .collect();
        let mut indices: Vec<usize> = (0..self.faces.len()).collect();
        indices.sort_by_key(|&idx| {
            let face = &self.faces[idx];
            let family_rank = requested
                .iter()
                .position(|req| face_matches_request(face, req))
                .unwrap_or(requested.len());
            let target_weight: i32 = if want_bold { 700 } else { 400 };
            let weight_diff = (i32::from(face.weight) - target_weight).abs();
            let italic_mismatch = usize::from(face.italic != want_italic);
            (family_rank, italic_mismatch, weight_diff, idx)
        });
        let order: Arc<[usize]> = Arc::from(indices);
        if cache.len() < MAX_ORDER_CACHE_ENTRIES {
            cache.push((
                family.map(Box::from),
                want_bold,
                want_italic,
                Arc::clone(&order),
            ));
        }
        order
    }

    #[inline]
    fn ascii_w(&self, b: u8, order: &[usize], style: &TextStyle, want_bold: bool) -> f64 {
        for &idx in order {
            let face = &self.faces[idx];
            if let Some(adv) = face.ascii_advances[usize::from(b & 0x7F)] {
                return face.scaled_advance(adv, style.font_size, want_bold);
            }
        }
        self.fallback
            .measure(std::str::from_utf8(&[b & 0x7F]).unwrap_or(""), style)
            .width
    }

    fn measure_candidate_width(&self, text: &str, style: &TextStyle) -> f64 {
        if text.is_empty()
            || self.faces.is_empty()
            || !style.font_size.is_finite()
            || style.font_size <= 0.0
        {
            return 0.0;
        }
        let want_bold = is_bold_weight(style.font_weight.as_deref());
        let order = self.ordered_face_indices(style, want_bold);
        if text.is_ascii() {
            let width = text.bytes().fold(0.0_f64, |acc, b| {
                acc + self.ascii_w(b, &order, style, want_bold)
            });
            return (width + (width * 0.04).max(style.font_size * 0.25).max(4.0)).ceil();
        }

        let mut widths = [0.0_f64; STACK_MEASURER_SLOTS];
        let mut pending = [(0_u32, '\0'); STACK_MEASURER_SLOTS];
        let (mut len, mut p_len) = (0_usize, 0_usize);
        for ch in text.chars().filter(|&c| c != '\u{00ad}') {
            if len == STACK_MEASURER_SLOTS {
                return self.measure_non_ascii_heap(text, style, &order, want_bold);
            }
            if ch.is_ascii() {
                widths[len] = self.ascii_w(ch as u8, &order, style, want_bold);
            } else {
                pending[p_len] = (len as u32, ch);
                p_len += 1;
            }
            len += 1;
        }
        if len == 0 {
            return 0.0;
        }
        self.finish_non_ascii(
            style,
            &order,
            want_bold,
            &mut widths[..len],
            &mut pending[..p_len],
        )
    }

    #[cold]
    #[inline(never)]
    fn measure_non_ascii_heap(
        &self,
        text: &str,
        style: &TextStyle,
        order: &[usize],
        want_bold: bool,
    ) -> f64 {
        let (mut widths, mut pending) = (Vec::with_capacity(text.len()), Vec::new());
        for ch in text.chars().filter(|&c| c != '\u{00ad}') {
            if ch.is_ascii() {
                widths.push(self.ascii_w(ch as u8, order, style, want_bold));
            } else {
                if let Ok(idx) = u32::try_from(widths.len()) {
                    pending.push((idx, ch));
                }
                widths.push(0.0);
            }
        }
        self.finish_non_ascii(style, order, want_bold, &mut widths, &mut pending)
    }

    fn finish_non_ascii(
        &self,
        style: &TextStyle,
        order: &[usize],
        want_bold: bool,
        widths: &mut [f64],
        pending: &mut [(u32, char)],
    ) -> f64 {
        let mut unresolved = pending.len();
        for &face_idx in order {
            if unresolved == 0 {
                break;
            }
            let face = &self.faces[face_idx];
            let ranges = face.covered_non_ascii.get_or_init(|| {
                ttf_parser::Face::parse(&face.blob, face.face_index)
                    .map(|f| face_non_ascii_ranges(&f))
                    .unwrap_or_else(|_| Arc::from([]))
            });
            let mut cache_guard = None;
            let mut parsed_face = None;
            for entry in pending.iter_mut() {
                let ch = entry.1;
                if entry.0 == u32::MAX || !ranges_contain(ranges, ch as u32) {
                    continue;
                }
                let cache = cache_guard.get_or_insert_with(|| {
                    face.glyph_cache.lock().unwrap_or_else(|e| e.into_inner())
                });
                let adv = cache
                    .get(&ch)
                    .copied()
                    .unwrap_or_else(|| face.lookup_uncached(ch, cache, &mut parsed_face));
                if let Some(adv) = adv {
                    if let Some(slot) = widths.get_mut(entry.0 as usize) {
                        *slot = face.scaled_advance(adv, style.font_size, want_bold);
                    }
                    entry.0 = u32::MAX;
                    unresolved -= 1;
                }
            }
        }
        if unresolved > 0 {
            let mut buf = [0_u8; 4];
            for &(idx, ch) in pending.iter().filter(|e| e.0 != u32::MAX) {
                if let Some(slot) = widths.get_mut(idx as usize) {
                    *slot = self.fallback.measure(ch.encode_utf8(&mut buf), style).width;
                }
            }
        }
        let width = widths.iter().copied().fold(0.0_f64, |acc, w| acc + w);
        (width + (width * 0.04).max(style.font_size * 0.25).max(4.0)).ceil()
    }
}

fn face_matches_request(face: &CachedFontFace, req: &str) -> bool {
    if face.family_lower == req {
        return true;
    }
    match req {
        "sans-serif" | "system-ui" | "ui-sans-serif" => {
            face.family_lower == "inter" || !face.is_monospace
        }
        "monospace" | "ui-monospace" => face.family_lower == "ibm plex mono" || face.is_monospace,
        _ => false,
    }
}

fn extract_face_family(face: &ttf_parser::Face<'_>) -> String {
    for name in face.names() {
        if name.name_id == ttf_parser::name_id::FAMILY
            && let Some(s) = name.to_string()
            && !s.trim().is_empty()
        {
            return s.trim().to_string();
        }
    }
    String::new()
}

fn is_bold_weight(weight: Option<&str>) -> bool {
    let Some(w) = weight.map(str::trim) else {
        return false;
    };
    if w.eq_ignore_ascii_case("bold") || w.eq_ignore_ascii_case("bolder") {
        return true;
    }
    w.parse::<u16>().is_ok_and(|num| num >= 600)
}

fn is_italic_style(style: Option<&str>) -> bool {
    style.is_some_and(|s| {
        let s = s.trim();
        s.eq_ignore_ascii_case("italic") || s.eq_ignore_ascii_case("oblique")
    })
}

/// Inserts a `%%{init:...}%%` directive after any YAML front-matter block
/// (`---` ... `---` / `...`), or at the start of `source` otherwise.
///
/// Precedence note: because the built-in theme `%%{init:...}%%` is injected
/// *after* YAML front-matter and *before* any user `%%{init:...}%%` directive,
/// user `%%{init:...}%%` directives override the injected theme variables,
/// while YAML front-matter `config.theme` (which precedes the injected init)
/// is overridden when the caller explicitly passes `MermaidOptions::theme = Some(...)`.
/// Callers that want YAML front-matter `config.theme` to win should leave
/// `MermaidOptions::theme` as `None`.
pub(crate) fn inject_theme_after_frontmatter(source: &str, directive: &str) -> String {
    let Some(first_nl) = source.find('\n') else {
        return format!("{directive}{source}");
    };
    let first_line = source[..first_nl].trim_end_matches('\r');
    if first_line != "---" {
        return format!("{directive}{source}");
    }

    let mut offset = first_nl + 1;
    while offset <= source.len() {
        let rest = &source[offset..];
        let (line_raw, next_offset) = match rest.find('\n') {
            Some(nl) => (&rest[..nl], offset + nl + 1),
            None => (rest, source.len() + 1),
        };
        let trimmed = line_raw.trim_end_matches('\r');
        if trimmed == "---" || trimmed == "..." {
            let split_at = next_offset.min(source.len());
            let mut out = String::with_capacity(source.len() + directive.len() + 1);
            out.push_str(&source[..split_at]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(directive);
            out.push_str(&source[split_at..]);
            return out;
        }
        if next_offset > source.len() {
            break;
        }
        offset = next_offset;
    }

    format!("{directive}{source}")
}

fn is_class_diagram_source(source: &str) -> bool {
    let mut in_frontmatter = false;
    for (idx, raw_line) in source.lines().enumerate() {
        let line = raw_line.trim();
        if idx == 0 && line == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if line == "---" || line == "..." {
                in_frontmatter = false;
            }
            continue;
        }
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        return line.starts_with("classDiagram");
    }
    false
}

/// Normalizes nested `~...~` generic type parameters that `merman 0.11.0`'s
/// single-level `parse_generic_types` leaves partially expanded in `classDiagram`
/// SVG text (for example `Map~String, List&lt;int~&gt;` -> `Map&lt;String, List&lt;int&gt;&gt;`),
/// while preserving leading package-private visibility markers (`~field`).
fn normalize_class_svg_nested_generics(svg: String, is_class_diagram: bool) -> String {
    if !is_class_diagram || !svg.contains('~') {
        return svg;
    }
    let mut out = String::with_capacity(svg.len() + 32);
    let mut rest = svg.as_str();
    while let Some(gt) = rest.find('>') {
        // Copy tag up to and including `>`.
        out.push_str(&rest[..=gt]);
        rest = &rest[gt + 1..];
        let next_lt = rest.find('<').unwrap_or(rest.len());
        let text = &rest[..next_lt];
        rest = &rest[next_lt..];
        if !text.contains('~') {
            out.push_str(text);
            continue;
        }
        let decoded = text.replace("&lt;", "<").replace("&gt;", ">");
        let chars: Vec<char> = decoded.chars().collect();
        let mut rebuilt = String::with_capacity(decoded.len());
        let mut depth: usize = 0;
        let mut balanced = true;
        for (i, &ch) in chars.iter().enumerate() {
            match ch {
                '<' => {
                    rebuilt.push('<');
                    depth += 1;
                }
                '>' => {
                    rebuilt.push('>');
                    if depth == 0 {
                        balanced = false;
                    } else {
                        depth -= 1;
                    }
                }
                '~' => {
                    let prev_ident =
                        i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
                    let next_ident = i + 1 < chars.len()
                        && (chars[i + 1].is_alphanumeric() || chars[i + 1] == '_');
                    if prev_ident && next_ident {
                        rebuilt.push('<');
                        depth += 1;
                    } else if depth > 0 {
                        rebuilt.push('>');
                        depth -= 1;
                    } else {
                        rebuilt.push('~');
                        if prev_ident {
                            balanced = false;
                        }
                    }
                }
                other => rebuilt.push(other),
            }
        }
        if balanced && depth == 0 {
            out.push_str(&rebuilt.replace('<', "&lt;").replace('>', "&gt;"));
        } else {
            out.push_str(text);
        }
    }
    out.push_str(rest);
    out
}

/// Ensures dark-theme Gantt grid tick lines stay clearly visible against `#141414`
/// even when `merman` emits dark default `.grid .tick line` strokes.
fn patch_dark_gantt_grid_stroke(svg: String, theme: Option<MermaidTheme>) -> String {
    if theme != Some(MermaidTheme::Dark) || !svg.contains("class=\"grid\"") {
        return svg;
    }
    if let Some(pos) = svg.find("</style>") {
        let mut out = String::with_capacity(svg.len() + 96);
        out.push_str(&svg[..pos]);
        out.push_str("\n.grid .tick line{stroke:#52525b !important;}\n");
        out.push_str(&svg[pos..]);
        return out;
    }
    svg
}

/// Pure-Rust Mermaid renderer that emits `resvg`-safe SVG without `<foreignObject>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MermaidRenderer;

impl MermaidRenderer {
    /// Creates a new deterministic Mermaid renderer.
    pub const fn new() -> Self {
        Self
    }

    /// Renders Mermaid source into a `resvg`-safe SVG string (no `<foreignObject>`).
    pub fn render_svg(
        &self,
        source: &str,
        options: &MermaidOptions,
    ) -> Result<String, PreviewError> {
        self.render_svg_internal(source, options, None)
    }

    /// Renders Mermaid source into a `resvg`-safe SVG string using true glyph
    /// advances from `font_pool` via `DeterministicTextMeasurer::with_width_callback`.
    pub fn render_svg_with_fonts(
        &self,
        source: &str,
        options: &MermaidOptions,
        font_pool: &FontPool,
    ) -> Result<String, PreviewError> {
        let pool_opt = (!font_pool.is_empty()).then_some(font_pool);
        self.render_svg_internal(source, options, pool_opt)
    }

    fn render_svg_internal(
        &self,
        source: &str,
        options: &MermaidOptions,
        font_pool: Option<&FontPool>,
    ) -> Result<String, PreviewError> {
        if source.trim().is_empty() {
            return Err(PreviewError::EmptyInput);
        }

        let is_class_diagram = is_class_diagram_source(source);
        let effective_source = match options.theme {
            Some(theme) => inject_theme_after_frontmatter(source, theme.init_directive()),
            None => source.to_string(),
        };

        let civil_date = CivilDate::new(
            options.today.year,
            u32::from(options.today.month),
            u32::from(options.today.day),
        )
        .ok_or_else(|| {
            PreviewError::Mermaid(format!(
                "invalid calendar date: {:04}-{:02}-{:02}",
                options.today.year, options.today.month, options.today.day
            ))
        })?;

        let runtime = RuntimePolicy::deterministic()
            .try_with_fixed_local_offset_minutes(i32::from(options.timezone_offset_minutes))
            .map_err(|err| PreviewError::Mermaid(err.to_string()))?
            .try_with_fixed_today_at_local_midnight(civil_date)
            .map_err(|err| PreviewError::Mermaid(err.to_string()))?;

        let mut environment = SvgEnvironment::deterministic();
        if let Some(pool) = font_pool {
            let width_measurer = pool.cached_mermaid_measurer();
            let measurer: Arc<dyn TextMeasurer + Send + Sync> =
                DeterministicTextMeasurer::default().with_width_callback(move |text, style| {
                    width_measurer.measure_candidate_width(text, style)
                });
            let profile_id = MeasurementProfileId::new("affine-font-pool")
                .map_err(|err| PreviewError::Mermaid(err.to_string()))?;
            let identity = TextMeasurementProfileIdentity::new(profile_id, "2")
                .map_err(|err| PreviewError::Mermaid(err.to_string()))?;
            let profile = TextMeasurementProfile::new(identity, measurer);
            environment =
                environment.with_text_measurement_policy(TextMeasurementPolicy::uniform(profile));
        }

        let mut svg_request = SvgRequest {
            environment,
            pipeline: Some(SvgPipeline::resvg_safe()),
            ..SvgRequest::default()
        };
        svg_request.options.viewbox_padding = options.viewbox_padding;
        svg_request.options.diagram_id = options.diagram_id.clone();

        let request = RenderRequest::svg(&effective_source, OperationControl::new(), svg_request);
        let renderer = Renderer::new().with_runtime_policy(runtime);
        let output = renderer
            .render_svg_data(request)
            .map_err(|err| PreviewError::Mermaid(err.to_string()))?;

        match output {
            Some(raw_svg) => {
                let svg = normalize_class_svg_nested_generics(
                    patch_dark_gantt_grid_stroke(raw_svg, options.theme),
                    is_class_diagram,
                );
                if svg.contains("<foreignObject") {
                    return Err(PreviewError::Mermaid(
                        "merman emitted forbidden <foreignObject> tag under resvg_safe pipeline"
                            .to_string(),
                    ));
                }
                Ok(svg)
            }
            None => Err(PreviewError::Mermaid(
                "source did not contain a Mermaid diagram".to_string(),
            )),
        }
    }

    /// Renders Mermaid source to `resvg`-safe SVG using `rasterizer.font_pool()`
    /// glyph metrics and rasterizes it into RGBA8 pixels.
    #[cfg(feature = "svg-text")]
    pub fn render_rgba(
        &self,
        source: &str,
        options: &MermaidOptions,
        rasterizer: &SvgRasterizer,
        raster_options: RasterOptions,
    ) -> Result<RgbaImageBuffer, PreviewError> {
        let svg = self.render_svg_with_fonts(source, options, rasterizer.font_pool())?;
        rasterizer.rasterize_with_options(&svg, raster_options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "svg-text")]
    use crate::font_pool::FontPool;
    use crate::test_support::build_test_font_pool;

    struct MermaidCase {
        name: &'static str,
        source: &'static str,
        #[cfg_attr(not(feature = "svg-text"), allow(dead_code))]
        has_cjk: bool,
    }

    const ALL_35_DIAGRAM_FAMILIES: &[(&str, &str)] = &[
        ("flowchart", "flowchart TD\n  A[Start] --> B[End]"),
        ("graph", "graph LR\n  A[Parse] --> B[Emit]"),
        (
            "sequence",
            "sequenceDiagram\n  User->>Host: Request\n  Host-->>User: Reply",
        ),
        (
            "class",
            "classDiagram\n  class Engine {\n    +render()\n  }",
        ),
        ("state", "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Ready"),
        ("er", "erDiagram\n  WORKSPACE ||--o{ DOCUMENT : contains"),
        (
            "gantt",
            "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section Core\n  Build :done, a1, 2026-01-01, 2d",
        ),
        ("pie", "pie title Share\n  \"A\" : 60\n  \"B\" : 40"),
        (
            "gitGraph",
            "gitGraph\n  commit id: \"init\"\n  branch feat\n  checkout feat\n  commit id: \"slim\"",
        ),
        (
            "journey",
            "journey\n  title Flow\n  section Step\n    Open: 5: User",
        ),
        ("mindmap", "mindmap\n  root((App))\n    Editor\n    Preview"),
        (
            "timeline",
            "timeline\n  title History\n  2025 : Start\n  2026 : Ship",
        ),
        (
            "quadrantChart",
            "quadrantChart\n  title Matrix\n  x-axis Low --> High\n  y-axis Low --> High\n  Item: [0.3, 0.8]",
        ),
        (
            "requirementDiagram",
            "requirementDiagram\n  requirement r1 {\n    id: 1\n    text: Fast\n    risk: low\n    verifymethod: test\n  }\n  element e1 {\n    type: mod\n  }\n  e1 - satisfies -> r1",
        ),
        (
            "c4",
            "C4Context\n  Person(u, \"User\")\n  System(s, \"App\")\n  Rel(u, s, \"Uses\")",
        ),
        ("sankey", "sankey-beta\nWasm,Code,60\nWasm,Data,40"),
        (
            "xychart",
            "xychart-beta\n  title \"Time\"\n  x-axis [v1, v2]\n  y-axis \"s\" 0 --> 100\n  bar [80, 40]",
        ),
        ("block", "block-beta\n  columns 2\n  a[\"UI\"] b[\"Core\"]"),
        ("packet", "packet-beta\n  0-7: \"Op\"\n  8-31: \"Len\""),
        ("kanban", "kanban\n  Todo\n    id1[Slim]"),
        (
            "architecture",
            "architecture-beta\n  group web(cloud)[Web]\n  service app(server)[App] in web\n  service worker(server)[Worker] in web\n  app:R --> L:worker",
        ),
        (
            "radar",
            "radar-beta\n  title Metrics\n  axis A, B, C\n  curve c1{80, 90, 85}",
        ),
        (
            "treemap",
            "treemap-beta\n\"Root\"\n  \"UI\": 40\n  \"Core\": 60",
        ),
        ("zenuml", "zenuml\n  @Actor User\n  User->App: open()"),
        ("info", "info"),
        ("ishikawa", "ishikawa\n  Root\n    Branch\n      Leaf"),
        ("agentflow", "agentflow-beta\n  A[Planner] --> B[Builder]"),
        (
            "cynefin",
            "cynefin-beta\n  clear\n    \"Standard\"\n  complicated\n    \"LTO\"",
        ),
        (
            "eventModeling",
            "eventmodeling\ntf 01 ui Shop.Cart\ntf 02 cmd Ordering.AddItem ->> 01 { sku: \"SKU-1\" }",
        ),
        ("railroad", "railroad-beta\n  entry = terminal(\"a\") ;"),
        (
            "swimlane",
            "swimlane-beta LR\n  subgraph Lane[\"Client\"]\n    A[Click] --> B[Render]\n  end",
        ),
        ("treeView", "treeView-beta\n  \"root\"\n    \"child\""),
        (
            "usecase",
            "usecase-beta\n  User --> Login\n  actor User\n  Login[Sign in]",
        ),
        (
            "venn",
            "venn-beta\n  set A[\"Web\"]\n  set B[\"Native\"]\n  union A,B[\"Shared\"]",
        ),
        (
            "wardley",
            "wardley-beta\n  title Map\n  component Core [0.8, 0.7]\n  component Host [0.6, 0.5]\n  Core -> Host",
        ),
    ];

    const CORPUS: &[MermaidCase] = &[
        MermaidCase {
            name: "flowchart",
            source: "flowchart TD\n  A[Start] --> B{Valid?}\n  B -->|Yes| C[Done]\n  B -->|No| D[Retry]",
            has_cjk: false,
        },
        MermaidCase {
            name: "flowchart_cjk",
            source: "flowchart LR\n  A[开始流程] --> B[数据处理]\n  B --> C[结束渲染]",
            has_cjk: true,
        },
        MermaidCase {
            name: "sequence",
            source: "sequenceDiagram\n  participant 用户\n  participant 系统\n  用户->>系统: 发送请求\n  系统-->>用户: 返回预览",
            has_cjk: true,
        },
        MermaidCase {
            name: "class",
            source: "classDiagram\n  class PreviewCache {\n    +usize max_bytes\n    +acquire_pin()\n  }\n  class FontPool {\n    +register_font_bytes()\n  }\n  PreviewCache --> FontPool",
            has_cjk: false,
        },
        MermaidCase {
            name: "state",
            source: "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Rendering: render\n  Rendering --> Cached: ok\n  Cached --> [*]",
            has_cjk: false,
        },
        MermaidCase {
            name: "er",
            source: "erDiagram\n  WORKSPACE ||--o{ DOCUMENT : contains\n  DOCUMENT ||--|{ BLOCK : has",
            has_cjk: false,
        },
        MermaidCase {
            name: "gantt",
            source: "gantt\n  title 发布计划\n  dateFormat YYYY-MM-DD\n  section 预览核\n  光栅底座 :done, a1, 2026-01-01, 2d\n  公式渲染 :active, a2, after a1, 3d",
            has_cjk: true,
        },
        MermaidCase {
            name: "pie",
            source: "pie title 占比分布\n  \"流程图表\" : 45\n  \"数学公式\" : 35\n  \"文档预览\" : 20",
            has_cjk: true,
        },
        MermaidCase {
            name: "gitgraph",
            source: "gitGraph\n  commit id: \"init\"\n  branch preview\n  checkout preview\n  commit id: \"merman\"\n  checkout main\n  merge preview",
            has_cjk: false,
        },
    ];

    #[cfg(feature = "svg-text")]
    fn unclip_nested_svgs(svg: &str) -> String {
        let s = svg
            .replace("overflow: hidden", "overflow: visible")
            .replace("overflow:hidden", "overflow:visible")
            .replace("overflow=\"hidden\"", "overflow=\"visible\"");
        let mut out = String::with_capacity(s.len() + 256);
        for (i, part) in s.split("<svg").enumerate() {
            if i == 0 {
                out.push_str(part);
                continue;
            }
            out.push_str("<svg");
            let head = part.split('>').next().unwrap_or("");
            if i > 1 && !head.contains("overflow") {
                out.push_str(" overflow=\"visible\"");
            }
            out.push_str(part);
        }
        out
    }

    #[cfg(feature = "svg-text")]
    fn count_clipped_pixels(svg: &str, pool: &FontPool) -> usize {
        let r = SvgRasterizer::new(pool);
        let opts = RasterOptions::with_scale(2.0);
        let clipped = r.rasterize_with_options(svg, opts).expect("clipped raster");
        let unclipped = r
            .rasterize_with_options(&unclip_nested_svgs(svg), opts)
            .expect("unclipped raster");
        assert_eq!(clipped.width_px, unclipped.width_px);
        assert_eq!(clipped.height_px, unclipped.height_px);
        clipped
            .pixels
            .chunks_exact(4)
            .zip(unclipped.pixels.chunks_exact(4))
            .filter(|(a, b)| {
                // Ignore small isolated-layer premul AA rounding from `overflow:hidden`
                // compositing over opaque node fills; real clipped glyph ink differs by >> 16.
                a.iter().zip(b.iter()).any(|(&x, &y)| x.abs_diff(y) > 16)
            })
            .count()
    }

    #[test]
    fn renders_all_diagram_families_without_foreign_object_and_deterministically() {
        let pool = build_test_font_pool();
        #[cfg(feature = "svg-text")]
        let rasterizer = SvgRasterizer::new(&pool);
        let renderer = MermaidRenderer::new();
        let opts = MermaidOptions {
            today: PreviewDate::new(2026, 1, 3),
            timezone_offset_minutes: 480,
            diagram_id: Some("test-diagram".to_string()),
            viewbox_padding: 8.0,
            theme: None,
        };

        assert_eq!(ALL_35_DIAGRAM_FAMILIES.len(), 35);
        for &(name, source) in ALL_35_DIAGRAM_FAMILIES {
            let svg = renderer
                .render_svg_with_fonts(source, &opts, &pool)
                .unwrap_or_else(|err| panic!("diagram family {name} failed: {err}"));
            let svg_second = renderer
                .render_svg_with_fonts(source, &opts, &pool)
                .unwrap_or_else(|err| panic!("diagram family {name} second render failed: {err}"));
            assert_eq!(
                svg, svg_second,
                "diagram family {name} was non-deterministic"
            );
            assert!(svg.contains("<svg"), "diagram family {name} missing <svg");
            assert!(
                !svg.contains("<foreignObject"),
                "diagram family {name} emitted forbidden <foreignObject>"
            );
        }

        for case in CORPUS {
            let svg = renderer
                .render_svg_with_fonts(case.source, &opts, &pool)
                .unwrap_or_else(|err| panic!("case {} failed: {err}", case.name));
            let svg_second = renderer
                .render_svg_with_fonts(case.source, &opts, &pool)
                .unwrap_or_else(|err| panic!("case {} second render failed: {err}", case.name));
            assert_eq!(svg, svg_second);
            assert!(!svg.contains("<foreignObject"));
            assert!(svg.contains("<text"));

            #[cfg(feature = "svg-text")]
            {
                let first = rasterizer.rasterize(&svg, 2.0).unwrap();
                let second = rasterizer.rasterize(&svg, 2.0).unwrap();
                assert_eq!(first.sha256(), second.sha256());
                assert!(first.count_non_transparent_pixels() > 100);

                if case.has_cjk {
                    let empty_rasterizer = SvgRasterizer::new(&FontPool::new());
                    assert!(matches!(
                        empty_rasterizer.rasterize(&svg, 2.0),
                        Err(PreviewError::MissingGlyphFont(_))
                    ));
                }
            }
        }
    }

    #[cfg(feature = "svg-text")]
    #[test]
    fn font_pool_width_callback_wraps_long_labels_and_generics_with_zero_clipped_pixels() {
        let inter_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../../packages/frontend/component/src/fonts/inter/Inter-VariableFont_slnt,wght.ttf",
        );
        let inter_bytes = std::fs::read(&inter_path).expect("tracked Inter font must exist");
        let mut pool = FontPool::new();
        pool.register_font_bytes(inter_bytes)
            .expect("Inter font must register");

        let renderer = MermaidRenderer::new();
        let cases = [
            (
                "wrapped_latin",
                "flowchart LR\n  A[This is a fairly long label that needs wrapping inside the node] --> B[Short]\n  B -->|a long edge label that wraps too, please| C[Third node]",
            ),
            (
                "generic_class",
                "classDiagram\n  class PreviewCache {\n    +items Map~String, List~int~~\n    +acquire_pin() Result~T~\n  }\n  class FontPool {\n    +register_font_bytes()\n  }\n  PreviewCache --> FontPool",
            ),
            (
                "state_diagram",
                "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Rendering: render\n  Rendering --> Cached: ok\n  Cached --> [*]",
            ),
        ];

        for (name, src) in cases {
            let svg = renderer
                .render_svg_with_fonts(
                    src,
                    &MermaidOptions {
                        theme: Some(MermaidTheme::Light),
                        ..MermaidOptions::default()
                    },
                    &pool,
                )
                .unwrap_or_else(|e| panic!("{name} failed: {e}"));
            let clipped = count_clipped_pixels(&svg, &pool);
            assert_eq!(
                clipped, 0,
                "{name} must have zero clipped pixels inside nested <svg> boxes"
            );
            if name == "wrapped_latin" {
                let text_lines = svg
                    .matches("<text")
                    .count()
                    .max(svg.matches("<tspan").count());
                assert!(
                    text_lines >= 5,
                    "long wrapped label must wrap into multiple SVG text lines (got {text_lines})"
                );
            }
            if name == "generic_class" {
                assert!(
                    svg.contains("class=\"divider\""),
                    "classic look classDiagram must emit solid divider elements"
                );
                assert!(
                    !svg.contains("stroke:url(#"),
                    "classic look must not emit objectBoundingBox gradient strokes on dividers"
                );
            }
        }
    }

    #[test]
    fn frontmatter_and_user_init_merge_cleanly_with_mermaid_theme() {
        let pool = build_test_font_pool();
        let renderer = MermaidRenderer::new();
        let dark_opts = MermaidOptions {
            theme: Some(MermaidTheme::Dark),
            ..MermaidOptions::default()
        };

        let with_fm = "---\ntitle: Demo Title\n---\nflowchart LR\n  A[Start] --> B[End]";
        let fm_svg = renderer
            .render_svg_with_fonts(with_fm, &dark_opts, &pool)
            .expect("front-matter + Dark theme must render without parse error");
        assert!(fm_svg.contains("Demo Title"));
        assert!(fm_svg.to_ascii_lowercase().contains("#1e2433"));

        let with_non_theme_init =
            "%%{init: {'flowchart': {'curve': 'linear'}}}%%\nflowchart LR\n  A[Start] --> B[End]";
        let init_svg = renderer
            .render_svg_with_fonts(with_non_theme_init, &dark_opts, &pool)
            .expect("non-theme user init + Dark theme must keep dark palette");
        assert!(init_svg.to_ascii_lowercase().contains("#1e2433"));

        let with_custom_pie = "%%{init: {'themeVariables': {'pie1': '#ff00aa'}}}%%\npie title Custom\n  \"A\" : 60\n  \"B\" : 40";
        let pie_svg = renderer
            .render_svg_with_fonts(with_custom_pie, &dark_opts, &pool)
            .expect("user themeVariables override must take precedence");
        assert!(
            pie_svg.contains("#ff00aa") || pie_svg.contains("rgb(255, 0, 170)"),
            "user themeVariables must override base theme"
        );
    }

    #[test]
    fn gantt_today_marker_moves_with_injected_preview_date() {
        let renderer = MermaidRenderer::new();
        let gantt = "gantt\n  title Release\n  dateFormat YYYY-MM-DD\n  section Core\n  Task A :a1, 2026-03-01, 20d\n";
        let early = renderer
            .render_svg(
                gantt,
                &MermaidOptions {
                    today: PreviewDate::new(2026, 3, 2),
                    timezone_offset_minutes: 0,
                    ..MermaidOptions::default()
                },
            )
            .unwrap();
        let late = renderer
            .render_svg(
                gantt,
                &MermaidOptions {
                    today: PreviewDate::new(2026, 3, 18),
                    timezone_offset_minutes: 0,
                    ..MermaidOptions::default()
                },
            )
            .unwrap();

        let extract_today_x = |svg: &str| -> f64 {
            let line_tag = svg
                .split("<line ")
                .skip(1)
                .filter_map(|part| part.split('>').next())
                .find(|attrs| attrs.contains("class=\"today\"") || attrs.contains("todayMarker"))
                .expect("today <line>");
            let x1_pos = line_tag.find("x1=\"").expect("x1");
            let after = &line_tag[x1_pos + 4..];
            let end = after.find('"').expect("closing quote");
            after[..end].parse::<f64>().expect("numeric x1")
        };

        assert!(extract_today_x(&late) > extract_today_x(&early) + 20.0);
    }

    #[cfg(feature = "svg-text")]
    #[test]
    fn distinct_cjk_labels_render_distinct_raster_pixels() {
        let pool = build_test_font_pool();
        let rasterizer = SvgRasterizer::new(&pool);
        let renderer = MermaidRenderer::new();
        let opts = MermaidOptions::default();

        let svg_a = renderer
            .render_svg_with_fonts("flowchart LR\n  A[中文] --> B[开始]", &opts, &pool)
            .unwrap();
        let svg_b = renderer
            .render_svg_with_fonts("flowchart LR\n  A[测试] --> B[结束]", &opts, &pool)
            .unwrap();

        assert_ne!(
            rasterizer.rasterize(&svg_a, 2.0).unwrap().sha256(),
            rasterizer.rasterize(&svg_b, 2.0).unwrap().sha256()
        );
    }

    #[test]
    fn rejects_empty_mermaid_input() {
        let renderer = MermaidRenderer::new();
        assert!(matches!(
            renderer.render_svg("   ", &MermaidOptions::default()),
            Err(PreviewError::EmptyInput)
        ));
    }

    #[test]
    fn elk_layout_produces_distinct_orthogonal_routing_from_dagre() {
        let pool = build_test_font_pool();
        let renderer = MermaidRenderer::new();
        let opts = MermaidOptions {
            today: PreviewDate::new(2026, 1, 3),
            timezone_offset_minutes: 0,
            diagram_id: Some("elk-check".to_string()),
            viewbox_padding: 8.0,
            theme: Some(MermaidTheme::Light),
        };
        let body = concat!(
            "flowchart LR\n",
            "  subgraph Ingress\n",
            "    A[Gateway] --> B[Auth]\n",
            "    A --> C[Router]\n",
            "  end\n",
            "  subgraph Workers\n",
            "    B --> D[Planner]\n",
            "    C --> D\n",
            "    C --> E[Renderer]\n",
            "    D --> F[Cache]\n",
            "    E --> F\n",
            "  end\n",
            "  F --> G[Client]\n",
            "  B --> G\n",
        );
        let dagre_src = format!("---\nconfig:\n  layout: dagre\n---\n{body}");
        let elk_src = format!("---\nconfig:\n  layout: elk\n---\n{body}");

        let dagre_svg = renderer
            .render_svg_with_fonts(&dagre_src, &opts, &pool)
            .expect("dagre flowchart must render");
        let elk_svg = renderer
            .render_svg_with_fonts(&elk_src, &opts, &pool)
            .expect("elk flowchart must render");
        let elk_svg_repeat = renderer
            .render_svg_with_fonts(&elk_src, &opts, &pool)
            .expect("elk flowchart second render must succeed");

        assert!(elk_svg.contains("<svg"), "elk output must be valid SVG");
        assert!(
            !elk_svg.contains("<foreignObject"),
            "elk output must not emit forbidden <foreignObject>"
        );
        assert_eq!(
            elk_svg, elk_svg_repeat,
            "elk layout must be deterministic across repeated renders"
        );
        assert_ne!(
            elk_svg, dagre_svg,
            "layout: elk must route differently from layout: dagre"
        );

        // Extract `d="..."` from directed edge `<path ... marker-end=...>` elements
        // and verify orthogonal geometry: ELK emits axis-aligned M/L segments with
        // optional 90-degree Q corner fillets (both tangents axis-aligned, zero C
        // cubic Beziers), whereas Dagre emits cubic Bezier curves or diagonal edges.
        fn extract_edge_path_ds(svg: &str) -> Vec<&str> {
            let mut ds = Vec::new();
            let mut rest = svg;
            while let Some(pos) = rest.find("<path ") {
                rest = &rest[pos..];
                let Some(end) = rest.find('>') else { break };
                let tag = &rest[..=end];
                rest = &rest[end + 1..];
                if !tag.contains("marker-end=") {
                    continue;
                }
                if let Some(d_pos) = tag.find(" d=\"") {
                    let after = &tag[d_pos + 4..];
                    if let Some(q_end) = after.find('"') {
                        ds.push(&after[..q_end]);
                    }
                }
            }
            ds
        }

        fn is_axis_aligned(a: (f64, f64), b: (f64, f64)) -> bool {
            (b.0 - a.0).abs() <= 1e-2 || (b.1 - a.1).abs() <= 1e-2
        }

        fn is_orthogonal_elk_edge(d: &str) -> bool {
            let mut has_segment = false;
            let mut prev: Option<(f64, f64)> = None;
            let mut chars = d.chars().peekable();
            let mut cmd = '\0';

            let skip_ws_comma = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                while let Some(&c) = it.peek() {
                    if c.is_ascii_whitespace() || c == ',' {
                        it.next();
                    } else {
                        break;
                    }
                }
            };
            let read_num = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| -> Option<f64> {
                skip_ws_comma(it);
                let mut buf = String::new();
                while let Some(&c) = it.peek() {
                    if c.is_ascii_digit()
                        || c == '.'
                        || c == '-'
                        || c == '+'
                        || c == 'e'
                        || c == 'E'
                    {
                        if (c == '-' || c == '+') && !buf.is_empty() && !buf.ends_with(['e', 'E']) {
                            break;
                        }
                        buf.push(c);
                        it.next();
                    } else {
                        break;
                    }
                }
                buf.parse::<f64>().ok()
            };

            loop {
                skip_ws_comma(&mut chars);
                let Some(&peek) = chars.peek() else { break };
                if peek.is_ascii_alphabetic() {
                    cmd = chars.next().unwrap();
                }
                match cmd {
                    'M' | 'L' => {
                        let (Some(x), Some(y)) = (read_num(&mut chars), read_num(&mut chars))
                        else {
                            return false;
                        };
                        if cmd == 'L' {
                            if let Some(p) = prev {
                                has_segment = true;
                                if !is_axis_aligned(p, (x, y)) {
                                    return false;
                                }
                            }
                        }
                        prev = Some((x, y));
                        if cmd == 'M' {
                            cmd = 'L';
                        }
                    }
                    'Q' => {
                        let (Some(cx), Some(cy), Some(x), Some(y)) = (
                            read_num(&mut chars),
                            read_num(&mut chars),
                            read_num(&mut chars),
                            read_num(&mut chars),
                        ) else {
                            return false;
                        };
                        let Some(p) = prev else { return false };
                        let dx1 = (cx - p.0).abs();
                        let dy1 = (cy - p.1).abs();
                        let dx2 = (x - cx).abs();
                        let dy2 = (y - cy).abs();
                        let t1_horiz = dx1 > 1e-2 && dy1 <= 1e-2;
                        let t1_vert = dy1 > 1e-2 && dx1 <= 1e-2;
                        let t2_horiz = dx2 > 1e-2 && dy2 <= 1e-2;
                        let t2_vert = dy2 > 1e-2 && dx2 <= 1e-2;
                        if !((t1_horiz && t2_vert) || (t1_vert && t2_horiz)) {
                            return false;
                        }
                        has_segment = true;
                        prev = Some((x, y));
                    }
                    'H' => {
                        let Some(x) = read_num(&mut chars) else {
                            return false;
                        };
                        if let Some((_, py)) = prev {
                            has_segment = true;
                            prev = Some((x, py));
                        }
                    }
                    'V' => {
                        let Some(y) = read_num(&mut chars) else {
                            return false;
                        };
                        if let Some((px, _)) = prev {
                            has_segment = true;
                            prev = Some((px, y));
                        }
                    }
                    _ => return false,
                }
            }
            has_segment
        }

        let elk_edges = extract_edge_path_ds(&elk_svg);
        let dagre_edges = extract_edge_path_ds(&dagre_svg);
        assert_eq!(
            elk_edges.len(),
            9,
            "expected exactly 9 directed edge paths in ELK SVG"
        );
        assert_eq!(
            dagre_edges.len(),
            9,
            "expected exactly 9 directed edge paths in Dagre SVG"
        );
        for d in &elk_edges {
            assert!(
                is_orthogonal_elk_edge(d),
                "ELK edge path must be orthogonal (axis-aligned M/L with 90-deg Q fillets), got d={d:?}"
            );
        }
        assert!(
            dagre_edges.iter().any(|d| !is_orthogonal_elk_edge(d)),
            "Dagre baseline must contain curved or non-orthogonal edge paths"
        );
    }

    fn sha256_bytes(input: &[u8]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(input);
        hasher.finalize().into()
    }

    fn build_rich_mermaid_font_pool() -> crate::font_pool::FontPool {
        let mut pool = crate::font_pool::FontPool::new();
        let fonts_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/ui/tokens/fonts");
        for rel in [
            "inter/Inter-VariableFont_slnt,wght.ttf",
            "ibm-plex-mono/IBMPlexMono-Regular.ttf",
            "ibm-plex-mono/IBMPlexMono-Bold.ttf",
            "ibm-plex-mono/IBMPlexMono-Italic.ttf",
            "ibm-plex-mono/IBMPlexMono-BoldItalic.ttf",
        ] {
            let bytes = std::fs::read(fonts_root.join(rel))
                .unwrap_or_else(|e| panic!("tracked font {rel} must exist: {e}"));
            pool.register_font_bytes(bytes)
                .unwrap_or_else(|e| panic!("tracked font {rel} must register: {e}"));
        }
        for font_bytes in typst_assets::fonts() {
            let _ = pool.register_font_bytes(font_bytes.to_vec());
        }
        pool.register_font_bytes(crate::test_support::build_test_cjk_ttf())
            .expect("synthesized CJK test font must register");
        pool
    }

    #[test]
    fn cached_measurer_matches_fresh_measurer_sha256_across_cjk_latin_and_variable_weight() {
        let shared_pool = build_rich_mermaid_font_pool();
        let renderer = MermaidRenderer::new();
        let opts = MermaidOptions {
            today: PreviewDate::new(2026, 1, 3),
            timezone_offset_minutes: 480,
            diagram_id: Some("cache-parity".to_string()),
            viewbox_padding: 8.0,
            theme: Some(MermaidTheme::Light),
        };

        let diagrams = [
            "flowchart TD\n  A[<b>Start Pipeline</b>] --> B{<i>Valid Input?</i>}\n  B -->|Yes — Résumé| C[Done 100%]\n  B -->|No| D[Retry]",
            "flowchart LR\n  A[开始流程 — Alpha] --> B[<b>数据处理</b>]\n  B -->|返回预览| C[<i>结束渲染</i>]",
            "sequenceDiagram\n  participant 用户\n  participant Host\n  用户->>Host: 发送请求 — Request\n  Host-->>用户: 返回预览 — Reply",
            "classDiagram\n  class FontPool {\n    +register_font_bytes() usize\n    +has_glyph(ch) bool\n  }\n  class MermaidRenderer {\n    +render_svg_with_fonts() String\n  }\n  MermaidRenderer --> FontPool",
            "gantt\n  title 发布计划 — Release\n  dateFormat YYYY-MM-DD\n  section 预览核\n  光栅底座 :done, a1, 2026-01-01, 2d\n  公式渲染 :active, a2, after a1, 3d",
            "pie title 占比分布 — Share\n  \"流程图表\" : 45\n  \"数学公式\" : 35\n  \"文档预览\" : 20",
        ];

        // Render two full passes on the same FontPool so cached measurer, order_cache, and
        // glyph_cache are exercised across repeated diagrams and compare SHA-256 against a
        // fresh uncached pool per diagram.
        for pass in 0..2 {
            for (idx, src) in diagrams.iter().enumerate() {
                let cached_svg = renderer
                    .render_svg_with_fonts(src, &opts, &shared_pool)
                    .unwrap_or_else(|e| panic!("pass {pass} diagram {idx} failed: {e}"));
                let fresh_pool = build_rich_mermaid_font_pool();
                let fresh_svg = renderer
                    .render_svg_with_fonts(src, &opts, &fresh_pool)
                    .unwrap_or_else(|e| panic!("fresh diagram {idx} failed: {e}"));
                assert_eq!(
                    sha256_bytes(cached_svg.as_bytes()),
                    sha256_bytes(fresh_svg.as_bytes()),
                    "pass {pass} diagram {idx} SVG SHA-256 drifted from fresh measurer"
                );
            }
        }

        // Verify variable-weight faces share covered_non_ascii Arc and keep distinct HVAR advances
        // for non-ASCII glyphs.
        let measurer = shared_pool.cached_mermaid_measurer();
        let inter_faces: Vec<&CachedFontFace> = measurer
            .faces
            .iter()
            .filter(|f| f.family_lower == "inter" && f.variation_wght.is_some())
            .collect();
        assert_eq!(
            inter_faces.len(),
            2,
            "Inter variable font must yield 400 and 700 faces"
        );
        assert!(
            Arc::ptr_eq(
                &inter_faces[0].covered_non_ascii,
                &inter_faces[1].covered_non_ascii
            ),
            "variable weight instances must share one covered_non_ascii Arc"
        );
        let lookup_face_adv = |face: &CachedFontFace, ch: char| -> Option<u16> {
            let mut f = ttf_parser::Face::parse(&face.blob, face.face_index).ok()?;
            if let Some(w) = face.variation_wght {
                let _ = f.set_variation(ttf_parser::Tag::from_bytes(b"wght"), w);
            }
            f.glyph_index(ch).and_then(|g| f.glyph_hor_advance(g))
        };
        let regular_adv = lookup_face_adv(inter_faces[0], 'é').expect("Inter covers U+00E9");
        let bold_adv = lookup_face_adv(inter_faces[1], 'é').expect("Inter bold covers U+00E9");
        assert_ne!(
            regular_adv, bold_adv,
            "HVAR variation_wght must change non-ASCII glyph advance between 400 and 700"
        );

        // Verify order_cache respects its hard capacity cap while returning exact results.
        for i in 0..(MAX_ORDER_CACHE_ENTRIES + 12) {
            let style = TextStyle {
                font_family: Some(format!("CustomFamily{i}, Inter, sans-serif")),
                font_size: 16.0,
                font_weight: Some(if i % 2 == 0 { "700" } else { "400" }.to_string()),
                font_style: Some(if i % 3 == 0 { "italic" } else { "normal" }.to_string()),
            };
            let w = measurer.measure_candidate_width("开始流程 Hello", &style);
            assert!(w > 0.0);
        }
        let order_len = measurer
            .order_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        assert_eq!(order_len, MAX_ORDER_CACHE_ENTRIES);
    }

    #[test]
    fn cloned_font_pool_invalidates_mermaid_measurer_only_on_successful_registration() {
        let mut pool_a = crate::font_pool::FontPool::new();
        for font_bytes in typst_assets::fonts() {
            let _ = pool_a.register_font_bytes(font_bytes.to_vec());
        }
        let renderer = MermaidRenderer::new();
        let opts = MermaidOptions::default();
        let cjk_src = "flowchart LR\n  A[开始流程数据处理结束渲染用户系统发送请求返回预览] --> B[发布计划光栅底座公式占比分布图表数学文档]";

        let measurer_a_before = pool_a.cached_mermaid_measurer();
        let svg_a_before = renderer
            .render_svg_with_fonts(cjk_src, &opts, &pool_a)
            .expect("initial render on pool_a must succeed");
        let mut pool_b = pool_a.clone();
        assert!(Arc::ptr_eq(
            &measurer_a_before,
            &pool_b.cached_mermaid_measurer()
        ));

        // Invalid bytes must leave both pools unchanged.
        assert!(pool_b.register_font_bytes(b"bad-font".to_vec()).is_err());
        assert!(Arc::ptr_eq(
            &measurer_a_before,
            &pool_b.cached_mermaid_measurer()
        ));
        let svg_b_after_err = renderer
            .render_svg_with_fonts(cjk_src, &opts, &pool_b)
            .expect("render after failed register must succeed");
        assert_eq!(
            sha256_bytes(svg_a_before.as_bytes()),
            sha256_bytes(svg_b_after_err.as_bytes())
        );

        // Registering the CJK font on pool_b invalidates only pool_b.
        pool_b
            .register_font_bytes(crate::test_support::build_test_cjk_ttf())
            .expect("CJK font must register on pool_b");
        let measurer_a_after = pool_a.cached_mermaid_measurer();
        let measurer_b_after = pool_b.cached_mermaid_measurer();
        assert!(Arc::ptr_eq(&measurer_a_before, &measurer_a_after));
        assert!(!Arc::ptr_eq(&measurer_a_before, &measurer_b_after));
        assert!(measurer_b_after.faces.len() > measurer_a_after.faces.len());
        let svg_a_after = renderer
            .render_svg_with_fonts(cjk_src, &opts, &pool_a)
            .expect("pool_a render after pool_b mutation must succeed");
        let svg_b_after = renderer
            .render_svg_with_fonts(cjk_src, &opts, &pool_b)
            .expect("pool_b render with CJK font must succeed");

        assert_eq!(
            sha256_bytes(svg_a_before.as_bytes()),
            sha256_bytes(svg_a_after.as_bytes()),
            "pool_a output must remain isolated from pool_b font registration"
        );
        assert_ne!(
            sha256_bytes(svg_a_before.as_bytes()),
            sha256_bytes(svg_b_after.as_bytes()),
            "pool_b must rebuild its measurer and use the newly registered CJK font"
        );
    }

    fn reference_measure_candidate_width(
        measurer: &FontPoolWidthMeasurer,
        text: &str,
        style: &TextStyle,
    ) -> f64 {
        if text.is_empty()
            || measurer.faces.is_empty()
            || !style.font_size.is_finite()
            || style.font_size <= 0.0
        {
            return 0.0;
        }
        let want_bold = is_bold_weight(style.font_weight.as_deref());
        let order = measurer.ordered_face_indices(style, want_bold);
        let mut width = 0.0_f64;
        let mut has_visible_char = false;

        for ch in text.chars() {
            if ch == '\u{00ad}' {
                continue;
            }
            has_visible_char = true;
            let mut measured = None;
            for &face_idx in order.iter() {
                let face = &measurer.faces[face_idx];
                let adv = if (ch as u32) < 128 {
                    face.ascii_advances[ch as usize]
                } else {
                    let ranges = face.covered_non_ascii.get_or_init(|| {
                        ttf_parser::Face::parse(&face.blob, face.face_index)
                            .map(|f| face_non_ascii_ranges(&f))
                            .unwrap_or_else(|_| Arc::from([]))
                    });
                    if ranges_contain(ranges, ch as u32) {
                        let mut f = ttf_parser::Face::parse(&face.blob, face.face_index).ok();
                        if let (Some(parsed), Some(w)) = (f.as_mut(), face.variation_wght) {
                            let _ = parsed.set_variation(ttf_parser::Tag::from_bytes(b"wght"), w);
                        }
                        f.and_then(|parsed| {
                            parsed
                                .glyph_index(ch)
                                .and_then(|g| parsed.glyph_hor_advance(g))
                        })
                    } else {
                        None
                    }
                };
                if let Some(adv) = adv {
                    let bold_scale = if want_bold && face.weight < 600 {
                        1.07
                    } else {
                        1.0
                    };
                    measured = Some((f64::from(adv) / face.upem) * style.font_size * bold_scale);
                    break;
                }
            }
            if let Some(ch_w) = measured {
                width += ch_w;
            } else {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                width += measurer.fallback.measure(s, style).width;
            }
        }

        if !has_visible_char {
            return 0.0;
        }
        let safety_pad = (width * 0.04).max(style.font_size * 0.25).max(4.0);
        (width + safety_pad).ceil()
    }

    fn build_test_ascii_ttf(family: &str, ascii_chars: &[u8], advance: u16) -> Vec<u8> {
        let mut cps: Vec<u16> = ascii_chars.iter().map(|&b| u16::from(b)).collect();
        cps.sort_unstable();
        cps.dedup();
        let num_glyphs = (cps.len() + 1) as u16;

        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        head[4..8].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5_u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
        head[50..52].copy_from_slice(&1_i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800_i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200_i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&num_glyphs.to_be_bytes());

        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
        maxp[6..8].copy_from_slice(&4_u16.to_be_bytes());
        maxp[8..10].copy_from_slice(&1_u16.to_be_bytes());

        let mut os2 = vec![0u8; 78];
        os2[0..2].copy_from_slice(&1_u16.to_be_bytes());
        os2[4..6].copy_from_slice(&400_u16.to_be_bytes());
        os2[6..8].copy_from_slice(&5_u16.to_be_bytes());
        os2[62..64].copy_from_slice(&0x0040_u16.to_be_bytes());
        os2[68..70].copy_from_slice(&800_i16.to_be_bytes());
        os2[70..72].copy_from_slice(&(-200_i16).to_be_bytes());

        let mut storage = Vec::new();
        let mut entries = Vec::new();
        for (id, text) in [
            (1_u16, family),
            (2_u16, "Regular"),
            (4_u16, family),
            (6_u16, family),
        ] {
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            entries.push((id, utf16.len() as u16, storage.len() as u16));
            storage.extend_from_slice(&utf16);
        }
        let mut name = Vec::new();
        let count = entries.len() as u16;
        name.extend_from_slice(&0_u16.to_be_bytes());
        name.extend_from_slice(&count.to_be_bytes());
        name.extend_from_slice(&(6 + count * 12).to_be_bytes());
        for (id, len, off) in entries {
            name.extend_from_slice(&3_u16.to_be_bytes());
            name.extend_from_slice(&1_u16.to_be_bytes());
            name.extend_from_slice(&0x0409_u16.to_be_bytes());
            name.extend_from_slice(&id.to_be_bytes());
            name.extend_from_slice(&len.to_be_bytes());
            name.extend_from_slice(&off.to_be_bytes());
        }
        name.extend_from_slice(&storage);

        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0003_0000_u32.to_be_bytes());

        let seg_count = (cps.len() + 1) as u16;
        let seg_x2 = seg_count * 2;
        let mut search_range = 2_u16;
        let mut entry_sel = 0_u16;
        while search_range * 2 <= seg_x2 {
            search_range *= 2;
            entry_sel += 1;
        }
        let mut sub = Vec::new();
        for v in [
            4_u16,
            16 + seg_x2 * 4,
            0,
            seg_x2,
            search_range,
            entry_sel,
            seg_x2 - search_range,
        ] {
            sub.extend_from_slice(&v.to_be_bytes());
        }
        for &cp in &cps {
            sub.extend_from_slice(&cp.to_be_bytes());
        }
        sub.extend_from_slice(&0xFFFF_u16.to_be_bytes());
        sub.extend_from_slice(&0_u16.to_be_bytes());
        for &cp in &cps {
            sub.extend_from_slice(&cp.to_be_bytes());
        }
        sub.extend_from_slice(&0xFFFF_u16.to_be_bytes());
        for (idx, &cp) in cps.iter().enumerate() {
            let delta = ((idx + 1) as u16).wrapping_sub(cp) as i16;
            sub.extend_from_slice(&delta.to_be_bytes());
        }
        sub.extend_from_slice(&1_i16.to_be_bytes());
        sub.resize(sub.len() + usize::from(seg_count) * 2, 0);
        let mut cmap = Vec::new();
        for v in [0_u16, 1, 3, 1] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
        cmap.extend_from_slice(&12_u32.to_be_bytes());
        cmap.extend_from_slice(&sub);

        let mut hmtx = Vec::with_capacity(usize::from(num_glyphs) * 4);
        for gid in 0..num_glyphs {
            let adv = if gid == 0 {
                500
            } else {
                advance + (gid - 1) * 37
            };
            hmtx.extend_from_slice(&adv.to_be_bytes());
            hmtx.extend_from_slice(&0_i16.to_be_bytes());
        }
        let glyf = vec![0u8; 4];
        let loca = vec![0u8; usize::from(num_glyphs + 1) * 4];

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"OS/2", os2),
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
            (*b"name", name),
            (*b"post", post),
        ];
        tables.sort_by_key(|(t, _)| *t);
        let n = tables.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        out.extend_from_slice(&n.to_be_bytes());
        out.extend_from_slice(&128_u16.to_be_bytes());
        out.extend_from_slice(&3_u16.to_be_bytes());
        out.extend_from_slice(&(n * 16 - 128).to_be_bytes());
        let mut off = 12 + usize::from(n) * 16;
        for (tag, data) in &tables {
            out.extend_from_slice(tag);
            out.extend_from_slice(&0_u32.to_be_bytes());
            out.extend_from_slice(&(off as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            off += (data.len() + 3) & !3;
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        out
    }

    #[test]
    fn batch_measurer_matches_reference_bits_for_shy_ascii_fallback_cjk_and_full_cache() {
        // Build a multi-face pool where FaceA only covers 'A'/'C' and FaceB covers 'B'/'D',
        // plus TestCJK for CJK glyphs, leaving '!' / '?' to DeterministicTextMeasurer.
        let face_a = build_test_ascii_ttf("FaceA", b"AC", 520);
        let face_b = build_test_ascii_ttf("FaceB", b"BD", 680);
        let mut split_pool = crate::font_pool::FontPool::new();
        split_pool
            .register_font_bytes(face_a)
            .expect("FaceA must register");
        split_pool
            .register_font_bytes(face_b)
            .expect("FaceB must register");
        split_pool
            .register_font_bytes(crate::test_support::build_test_cjk_ttf())
            .expect("TestCJK must register");

        let measurer = split_pool.cached_mermaid_measurer();
        let styles = [
            TextStyle {
                font_family: Some("FaceA, FaceB, TestCJK, sans-serif".to_string()),
                font_size: 16.0,
                font_weight: Some("400".to_string()),
                font_style: None,
            },
            TextStyle {
                font_family: Some("FaceA, FaceB, TestCJK, sans-serif".to_string()),
                font_size: 15.5,
                font_weight: Some("700".to_string()),
                font_style: None,
            },
        ];

        // 1. Soft-hyphen-only strings must return exact 0.0 (not safety_pad 4.0).
        for empty_shy in ["\u{00ad}", "\u{00ad}\u{00ad}\u{00ad}"] {
            for style in &styles {
                assert_eq!(
                    measurer.measure_candidate_width(empty_shy, style).to_bits(),
                    0.0_f64.to_bits()
                );
            }
        }

        // 2. Multi-face ASCII fallback, mixed SHY, and cold/warm CJK+ASCII mixed labels.
        let samples = [
            "A",
            "B",
            "ABCD",
            "AB!CD?",
            "A\u{00ad}B\u{00ad}!",
            "开始流程",
            "开始\u{00ad}流程AB!数据处理",
            "开始流程数据处理结束渲染用户系统发送请求返回预览",
            "☺unknown_non_ascii_中!",
            "开始流程数据处理结束渲染用户系统发送请求返回预览开始流程数据处理结束渲染用户系统发送请求返回预览开始流程数据处理结束渲染用户系统发送请求返回预览ABCD!?",
        ];
        for style in &styles {
            for sample in samples {
                let expected = reference_measure_candidate_width(&measurer, sample, style);
                let cold = measurer.measure_candidate_width(sample, style);
                let warm = measurer.measure_candidate_width(sample, style);
                assert_eq!(
                    cold.to_bits(),
                    expected.to_bits(),
                    "cold bit mismatch for {sample:?}"
                );
                assert_eq!(
                    warm.to_bits(),
                    expected.to_bits(),
                    "warm bit mismatch for {sample:?}"
                );
            }
        }

        // 3. Full glyph_cache boundary: saturating MAX_GLYPH_CACHE_ENTRIES must still resolve
        // uncached non-ASCII glyphs in the current string and reuse parsed_face for repeats.
        let rich_pool = build_rich_mermaid_font_pool();
        let rich_measurer = rich_pool.cached_mermaid_measurer();
        for face in &rich_measurer.faces {
            let mut cache = face.glyph_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.clear();
            for offset in 0..MAX_GLYPH_CACHE_ENTRIES {
                if let Some(ch) = char::from_u32(0x10000 + offset as u32) {
                    cache.insert(ch, Some(100));
                }
            }
            assert_eq!(cache.len(), MAX_GLYPH_CACHE_ENTRIES);
        }
        let full_cache_samples = [
            "开始流程开始数据处理—Résumé",
            "用户系统发送请求返回预览发布计划",
            "中文测试通过标签ABC!é",
        ];
        for style in &styles {
            for sample in full_cache_samples {
                let expected = reference_measure_candidate_width(&rich_measurer, sample, style);
                let first = rich_measurer.measure_candidate_width(sample, style);
                let second = rich_measurer.measure_candidate_width(sample, style);
                assert_eq!(
                    first.to_bits(),
                    expected.to_bits(),
                    "full-cache first call bit mismatch for {sample:?}"
                );
                assert_eq!(
                    second.to_bits(),
                    expected.to_bits(),
                    "full-cache second call bit mismatch for {sample:?}"
                );
            }
        }
        for face in &rich_measurer.faces {
            let cache = face.glyph_cache.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(cache.len(), MAX_GLYPH_CACHE_ENTRIES);
        }
    }
}
