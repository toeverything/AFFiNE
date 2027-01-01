//! Edgeless color palettes, line-width tiers, font-size presets, and Shape fill/text contrast
//! rules aligned with BlockSuite `0.27.5` (`model/src/themes/default.ts`, `consts/line.ts`,
//! `gfx/text/src/toolbar/actions.ts`, and `gfx/shape/src/toolbar/config.ts`).

use blocksuite_playground_doc::read::{ColorValue, SurfaceText, TextAlign};
use serde_json::Value as JsonValue;
use ui::{Hsla, px};
use y_octo::TextDeltaOp;

use crate::{
    rich_text::{RichParagraph, RichParagraphStyle},
    theme::{FONT_CODE, FONT_SANS, PlaygroundTheme},
};

use super::ElementColorSlot;

/// Brush, Shape border, and Connector stroke width presets in world pixels
/// (`model/src/consts/line.ts`: `BRUSH_LINE_WIDTHS`).
pub const BRUSH_LINE_WIDTHS: [f64; 6] = [2.0, 4.0, 6.0, 8.0, 10.0, 12.0];

/// Highlighter stroke width presets in world pixels
/// (`model/src/consts/line.ts`: `HIGHLIGHTER_LINE_WIDTHS`).
pub const HIGHLIGHTER_LINE_WIDTHS: [f64; 6] = [10.0, 14.0, 18.0, 22.0, 26.0, 30.0];

/// Default highlighter width in world pixels (`model/src/consts/line.ts`).
pub const DEFAULT_HIGHLIGHTER_LINE_WIDTH: f64 = 22.0;

/// Supported text font-size presets in world pixels (`gfx/text/src/toolbar/actions.ts`).
pub const FONT_SIZE_LIST: [f64; 6] = [16.0, 24.0, 32.0, 40.0, 64.0, 128.0];

/// One swatch in a BlockSuite color palette (`{ light, dark }` or single string when equal).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteSwatch {
    pub key: &'static str,
    pub light: &'static str,
    pub dark: &'static str,
}

impl PaletteSwatch {
    pub const fn single(key: &'static str, value: &'static str) -> Self {
        Self {
            key,
            light: value,
            dark: value,
        }
    }

    pub const fn themed(key: &'static str, light: &'static str, dark: &'static str) -> Self {
        Self { key, light, dark }
    }

    /// Convert to BlockSuite's wire `ColorValue` (`packColor` / `getColorByKey` semantics):
    /// single string when `light == dark`, otherwise `{ light, dark }`.
    pub fn to_color_value(self) -> ColorValue {
        if self.light.eq_ignore_ascii_case(self.dark) {
            ColorValue::Single(self.light.to_string())
        } else {
            ColorValue::Themed {
                light: self.light.to_string(),
                dark: self.dark.to_string(),
            }
        }
    }

    pub fn is_transparent(self) -> bool {
        self.light.eq_ignore_ascii_case("transparent")
    }

    /// Resolve this swatch for display in `theme`.
    pub fn resolve_hsla(self, theme: PlaygroundTheme) -> Hsla {
        let raw = match theme {
            PlaygroundTheme::Light => self.light,
            PlaygroundTheme::Dark => self.dark,
        };
        if raw.eq_ignore_ascii_case("transparent") {
            return Hsla::transparent_black();
        }
        theme.css_color(raw).unwrap_or_else(Hsla::transparent_black)
    }
}

/// Full BlockSuite `DefaultTheme.Palettes` (Light×8, Transparent, Medium×8, White, Heavy×7, Black).
pub const DEFAULT_PALETTES: [PaletteSwatch; 26] = [
    // Row 1: Light (8) + Transparent
    PaletteSwatch::single("LightRed", "#fce5e6"),
    PaletteSwatch::single("LightOrange", "#ffebd5"),
    PaletteSwatch::single("LightYellow", "#fffbd5"),
    PaletteSwatch::single("LightGreen", "#f1fdf4"),
    PaletteSwatch::single("LightBlue", "#e6f5ff"),
    PaletteSwatch::themed("LightPurple", "#ede9ff", "#d7cdff"),
    PaletteSwatch::single("LightMagenta", "#ffecf6"),
    PaletteSwatch::single("LightGrey", "#e6e6e6"),
    PaletteSwatch::single("Transparent", "transparent"),
    // Row 2: Medium (8) + White (theme-adaptive)
    PaletteSwatch::single("MediumRed", "#fb7081"),
    PaletteSwatch::single("MediumOrange", "#ff8c38"),
    PaletteSwatch::single("MediumYellow", "#fcd34d"),
    PaletteSwatch::single("MediumGreen", "#3cbc36"),
    PaletteSwatch::single("MediumBlue", "#84cfff"),
    PaletteSwatch::single("MediumPurple", "#6e52df"),
    PaletteSwatch::single("MediumMagenta", "#e96cab"),
    PaletteSwatch::single("MediumGrey", "#929292"),
    PaletteSwatch::themed("White", "#ffffff", "#000000"),
    // Row 3: Heavy (7) + Black (theme-adaptive)
    PaletteSwatch::single("HeavyRed", "#761717"),
    PaletteSwatch::single("HeavyOrange", "#b55309"),
    PaletteSwatch::single("HeavyYellow", "#ac7400"),
    PaletteSwatch::single("HeavyGreen", "#447756"),
    PaletteSwatch::single("HeavyBlue", "#1c70a5"),
    PaletteSwatch::single("HeavyPurple", "#5a21b6"),
    PaletteSwatch::single("HeavyMagenta", "#941555"),
    PaletteSwatch::themed("Black", "#000000", "#ffffff"),
];

/// BlockSuite `NoteBackgroundColorPalettes` (9 dual-theme note backgrounds including Transparent).
pub const NOTE_BACKGROUND_PALETTES: [PaletteSwatch; 9] = [
    PaletteSwatch::themed("Red", "#fbb7b7", "#460606"),
    PaletteSwatch::themed("Orange", "#ffc58f", "#843b06"),
    PaletteSwatch::themed("Yellow", "#fde68a", "#704200"),
    PaletteSwatch::themed("Green", "#c9f8c1", "#3b5315"),
    PaletteSwatch::themed("Blue", "#ceecff", "#004b7b"),
    PaletteSwatch::themed("Purple", "#ddd6fe", "#312e81"),
    PaletteSwatch::themed("Magenta", "#ffdaed", "#5f0a35"),
    PaletteSwatch::themed("White", "#ffffff", "#252525"),
    PaletteSwatch::single("Transparent", "transparent"),
];

/// BlockSuite `ShapeTextColorPalettes` (pure `#ffffff` / `#000000` for White and Black).
pub const SHAPE_TEXT_PALETTES: [PaletteSwatch; 26] = [
    // Row 1: Light (8) + Transparent
    PaletteSwatch::single("LightRed", "#fce5e6"),
    PaletteSwatch::single("LightOrange", "#ffebd5"),
    PaletteSwatch::single("LightYellow", "#fffbd5"),
    PaletteSwatch::single("LightGreen", "#f1fdf4"),
    PaletteSwatch::single("LightBlue", "#e6f5ff"),
    PaletteSwatch::themed("LightPurple", "#ede9ff", "#d7cdff"),
    PaletteSwatch::single("LightMagenta", "#ffecf6"),
    PaletteSwatch::single("LightGrey", "#e6e6e6"),
    PaletteSwatch::single("Transparent", "transparent"),
    // Row 2: Medium (8) + pureWhite
    PaletteSwatch::single("MediumRed", "#fb7081"),
    PaletteSwatch::single("MediumOrange", "#ff8c38"),
    PaletteSwatch::single("MediumYellow", "#fcd34d"),
    PaletteSwatch::single("MediumGreen", "#3cbc36"),
    PaletteSwatch::single("MediumBlue", "#84cfff"),
    PaletteSwatch::single("MediumPurple", "#6e52df"),
    PaletteSwatch::single("MediumMagenta", "#e96cab"),
    PaletteSwatch::single("MediumGrey", "#929292"),
    PaletteSwatch::single("White", "#ffffff"),
    // Row 3: Heavy (7) + pureBlack
    PaletteSwatch::single("HeavyRed", "#761717"),
    PaletteSwatch::single("HeavyOrange", "#b55309"),
    PaletteSwatch::single("HeavyYellow", "#ac7400"),
    PaletteSwatch::single("HeavyGreen", "#447756"),
    PaletteSwatch::single("HeavyBlue", "#1c70a5"),
    PaletteSwatch::single("HeavyPurple", "#5a21b6"),
    PaletteSwatch::single("HeavyMagenta", "#941555"),
    PaletteSwatch::single("Black", "#000000"),
];

/// Select the palette slice and grid column count for an element toolbar color slot.
pub fn palette_for_slot(
    slot: ElementColorSlot,
    is_note_fill: bool,
    is_shape_text: bool,
) -> (&'static [PaletteSwatch], usize) {
    match slot {
        ElementColorSlot::Fill if is_note_fill => (&NOTE_BACKGROUND_PALETTES, 6),
        ElementColorSlot::Text if is_shape_text => (&SHAPE_TEXT_PALETTES, 9),
        _ => (&DEFAULT_PALETTES, 9),
    }
}

/// Convert a BlockSuite JSON prop value (`String` or `{ light, dark }` / `{ normal }`) into `ColorValue`.
pub fn json_to_color_value(value: &JsonValue) -> Option<ColorValue> {
    match value {
        JsonValue::String(s) => Some(ColorValue::Single(s.clone())),
        JsonValue::Object(map) => {
            if let (Some(light), Some(dark)) = (
                map.get("light").and_then(JsonValue::as_str),
                map.get("dark").and_then(JsonValue::as_str),
            ) {
                return Some(ColorValue::Themed {
                    light: light.to_string(),
                    dark: dark.to_string(),
                });
            }
            map.get("normal")
                .and_then(JsonValue::as_str)
                .map(|s| ColorValue::Single(s.to_string()))
        }
        _ => None,
    }
}

/// True when `color` represents transparent (`"transparent"`, `""`, or `--*-transparent`).
pub fn is_transparent_color(color: &ColorValue) -> bool {
    match color {
        ColorValue::Single(s) => {
            let t = s.trim();
            t.is_empty()
                || t.eq_ignore_ascii_case("transparent")
                || (t.starts_with("--") && t.to_ascii_lowercase().ends_with("transparent"))
        }
        ColorValue::Themed { .. } => false,
    }
}

fn themed_black() -> ColorValue {
    ColorValue::Themed {
        light: "#000000".into(),
        dark: "#ffffff".into(),
    }
}

fn themed_white() -> ColorValue {
    ColorValue::Themed {
        light: "#ffffff".into(),
        dark: "#000000".into(),
    }
}

fn pure_black() -> ColorValue {
    ColorValue::Single("#000000".into())
}

fn pure_white() -> ColorValue {
    ColorValue::Single("#ffffff".into())
}

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let hex = raw.trim().strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        3 | 4 => {
            let mut it = hex.chars().map(|c| c.to_digit(16));
            let r = it.next()?? as u8;
            let g = it.next()?? as u8;
            let b = it.next()?? as u8;
            Some((r * 17, g * 17, b * 17))
        }
        6 | 8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        _ => None,
    }
}

/// True when a Shape's current text `color` is empty or one of the neutral black/white
/// defaults (`--affine-palette-line-black`, `--affine-palette-line-white`, `#000000`,
/// `#ffffff`, or themed `DefaultTheme.black` / `DefaultTheme.white`), so changing fill
/// color may auto-update text contrast without clobbering user-chosen chromatic text colors.
pub fn is_neutral_shape_text_color(color: &ColorValue) -> bool {
    match color {
        ColorValue::Single(s) => {
            let t = s.trim();
            t.is_empty()
                || t.eq_ignore_ascii_case("--affine-palette-line-black")
                || t.eq_ignore_ascii_case("--affine-palette-line-white")
                || t.eq_ignore_ascii_case("#000000")
                || t.eq_ignore_ascii_case("#000")
                || t.eq_ignore_ascii_case("#ffffff")
                || t.eq_ignore_ascii_case("#fff")
        }
        ColorValue::Themed { light, dark } => {
            let l = light.trim();
            let d = dark.trim();
            (l.is_empty() && d.is_empty())
                || (l.eq_ignore_ascii_case("#000000") && d.eq_ignore_ascii_case("#ffffff"))
                || (l.eq_ignore_ascii_case("#ffffff") && d.eq_ignore_ascii_case("#000000"))
        }
    }
}

/// Compute contrasting Shape text `color` for a newly selected `fill_color`, matching
/// BlockSuite `gfx/shape/src/toolbar/config.ts:314-329` (`getTextColor`) 1:1.
pub fn shape_text_color_for_fill(fill_color: &ColorValue) -> ColorValue {
    if is_transparent_color(fill_color) {
        return themed_black();
    }
    match fill_color {
        ColorValue::Themed { light, dark } => {
            if light.eq_ignore_ascii_case("#000000") && dark.eq_ignore_ascii_case("#ffffff") {
                themed_white()
            } else if light.eq_ignore_ascii_case("#ffffff") && dark.eq_ignore_ascii_case("#000000")
            {
                themed_black()
            } else {
                pure_black()
            }
        }
        ColorValue::Single(s) => {
            let trimmed = s.trim();
            if trimmed.eq_ignore_ascii_case("#000000") || trimmed.eq_ignore_ascii_case("#000") {
                pure_white()
            } else {
                pure_black()
            }
        }
    }
}

/// Parse a user-entered custom hex color (`#RRGGBB`, `RRGGBB`, `#RGB`, or `#RRGGBBAA`)
/// into a normalized lowercase `#rrggbb` (or `#rrggbbaa`) wire string.
pub fn parse_custom_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => {
            let mut out = String::with_capacity(7);
            out.push('#');
            for ch in digits.chars() {
                let lc = ch.to_ascii_lowercase();
                out.push(lc);
                out.push(lc);
            }
            Some(out)
        }
        6 | 8 => Some(format!("#{}", digits.to_ascii_lowercase())),
        _ => None,
    }
}

fn strip_hex_alpha(raw: &str) -> String {
    if let Some((r, g, b)) = parse_hex_rgb(raw) {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        raw.trim().to_ascii_lowercase()
    }
}

fn with_hex_alpha(raw: &str, alpha: u8) -> String {
    if raw.trim().eq_ignore_ascii_case("transparent") {
        return "transparent".into();
    }
    if let Some((r, g, b)) = parse_hex_rgb(raw) {
        format!("#{r:02x}{g:02x}{b:02x}{alpha:02x}")
    } else {
        raw.to_string()
    }
}

/// Apply a fixed byte alpha (for example `0x4d` = `0.3` for Highlighter strokes) to a
/// `ColorValue`, matching BlockSuite `adjustColorAlpha(color, 0.3)` while preserving
/// `"transparent"`.
pub fn adjust_color_alpha(color: &ColorValue, alpha: u8) -> ColorValue {
    if is_transparent_color(color) {
        return color.clone();
    }
    match color {
        ColorValue::Single(s) => ColorValue::Single(with_hex_alpha(s, alpha)),
        ColorValue::Themed { light, dark } => ColorValue::Themed {
            light: with_hex_alpha(light, alpha),
            dark: with_hex_alpha(dark, alpha),
        },
    }
}

fn hsla_approx_eq(a: Hsla, b: Hsla, ignore_alpha: bool) -> bool {
    if !ignore_alpha && a.a < 0.01 && b.a < 0.01 {
        return true;
    }
    let ra: ui::Rgba = a.into();
    let rb: ui::Rgba = b.into();
    (ra.r - rb.r).abs() < 0.015
        && (ra.g - rb.g).abs() < 0.015
        && (ra.b - rb.b).abs() < 0.015
        && (ignore_alpha || (ra.a - rb.a).abs() < 0.02)
}

/// True when `current` matches `swatch` (either exact wire equality or resolved color match for
/// legacy `--affine-palette-*` tokens; `ignore_alpha` implements `shouldKeepColor` for Highlighter).
pub fn color_value_matches_swatch(
    current: &ColorValue,
    swatch: PaletteSwatch,
    theme: PlaygroundTheme,
    ignore_alpha: bool,
) -> bool {
    if swatch.is_transparent() {
        return is_transparent_color(current);
    }
    if is_transparent_color(current) {
        return false;
    }
    match (current, swatch.to_color_value()) {
        (ColorValue::Single(a), ColorValue::Single(b))
            if a.eq_ignore_ascii_case(&b)
                || (ignore_alpha && strip_hex_alpha(a) == strip_hex_alpha(&b)) =>
        {
            true
        }
        (
            ColorValue::Themed {
                light: al,
                dark: ad,
            },
            ColorValue::Themed {
                light: bl,
                dark: bd,
            },
        ) if (al.eq_ignore_ascii_case(&bl) && ad.eq_ignore_ascii_case(&bd))
            || (ignore_alpha
                && strip_hex_alpha(al) == strip_hex_alpha(&bl)
                && strip_hex_alpha(ad) == strip_hex_alpha(&bd)) =>
        {
            true
        }
        _ => theme.resolve_color_value(current).is_some_and(|resolved| {
            hsla_approx_eq(resolved, swatch.resolve_hsla(theme), ignore_alpha)
        }),
    }
}

/// Recompute a standalone `SurfaceText` element's `[x, y, w, h]` bounds after changing
/// `font_size`, matching BlockSuite `0.27.5` `gfx/text` `normalizeTextBound`:
/// - `has_max_width == false`: grow/shrink both `w` and `h` to fit all lines without clipping.
/// - `has_max_width == true`: preserve `w` and update `h` to the wrapped height.
pub fn measure_surface_text_xywh(
    text: &SurfaceText,
    new_font_size: f64,
    theme: PlaygroundTheme,
    ts: &ui::WindowTextSystem,
) -> [f64; 4] {
    let [x, y, cur_w, _cur_h] = text.xywh;
    let fs = new_font_size.max(1.0) as f32;
    let stripped = text
        .font_family
        .trim()
        .trim_start_matches("blocksuite:surface:");
    let mut families: Vec<String> = stripped
        .split(',')
        .map(|s| s.trim().trim_matches(['\'', '"']).trim())
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "sans-serif" | "cursive" | "system-ui" => FONT_SANS.to_string(),
            "monospace" => FONT_CODE.to_string(),
            _ => s.to_string(),
        })
        .collect();
    let primary = if families.is_empty() {
        FONT_SANS.to_string()
    } else {
        families.remove(0)
    };
    let resolved_family = if primary == FONT_SANS || primary == FONT_CODE {
        primary
    } else {
        let available = ts.all_font_names();
        std::iter::once(primary.as_str())
            .chain(families.iter().map(String::as_str))
            .find(|fam| available.iter().any(|a| a.eq_ignore_ascii_case(fam)))
            .unwrap_or(FONT_SANS)
            .to_string()
    };
    let mut fallbacks = families;
    if !fallbacks.iter().any(|f| f == FONT_SANS) {
        fallbacks.push(FONT_SANS.to_string());
    }
    fallbacks.extend(
        crate::default_font_fallbacks()
            .fallback_list()
            .iter()
            .cloned(),
    );
    let base_weight = ui::FontWeight(text.font_weight.parse().unwrap_or(
        if text.font_weight == "bold" {
            700.0
        } else {
            400.0
        },
    ));
    let mut face = ui::font(resolved_family.clone());
    face.weight = base_weight;
    face.fallbacks = Some(ui::FontFallbacks(std::sync::Arc::new(fallbacks)));
    let id = ts.resolve_font(&face);
    let size_px = px(fs);
    let ascent = f32::from(ts.ascent(id, size_px));
    let descent = f32::from(ts.descent(id, size_px)).abs();
    let line_height = (ascent + descent).max(fs);

    if text.text.is_empty() {
        let h = (line_height + 2.0).ceil() as f64;
        let w = if text.has_max_width {
            cur_w
        } else {
            cur_w.max(16.0)
        };
        return [x, y, w, h];
    }

    let mut delta = text.text.delta.clone();
    if matches!(text.font_style.as_str(), "italic" | "oblique") {
        for op in &mut delta {
            if let TextDeltaOp::Insert { format, .. } = op {
                format
                    .get_or_insert_with(Default::default)
                    .entry("italic".into())
                    .or_insert(y_octo::Any::True);
            }
        }
    }
    let style = RichParagraphStyle {
        font_family: resolved_family.into(),
        font_size: fs,
        base_weight,
        align: match text.text_align {
            TextAlign::Left => ui::TextAlign::Left,
            TextAlign::Center => ui::TextAlign::Center,
            TextAlign::Right => ui::TextAlign::Right,
        },
        gfx_per_delta_rtl: true,
        line_height,
        baseline_offset: Some(ascent),
        ..RichParagraphStyle::from_theme(theme.mode())
    };
    let wrap_w = if text.has_max_width {
        cur_w.max(1.0) as f32
    } else {
        100_000.0_f32
    };
    let Ok(para) = RichParagraph::from_delta(delta) else {
        let w = if text.has_max_width {
            cur_w
        } else {
            cur_w.max(16.0)
        };
        return [x, y, w, (line_height + 2.0).ceil() as f64];
    };
    let laid = para.layout(ts, &style, wrap_w);
    let new_h = (f32::from(laid.size().height) + 2.0)
        .ceil()
        .max(line_height.ceil()) as f64;
    if text.has_max_width {
        [x, y, cur_w, new_h]
    } else {
        let max_line_w = laid
            .lines()
            .iter()
            .map(|l| f32::from(l.width))
            .fold(0.0_f32, f32::max);
        let new_w = (max_line_w + 4.0).ceil().max(16.0) as f64;
        [x, y, new_w, new_h]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_counts_and_wire_encoding() {
        assert_eq!(DEFAULT_PALETTES.len(), 26);
        assert_eq!(NOTE_BACKGROUND_PALETTES.len(), 9);
        assert_eq!(SHAPE_TEXT_PALETTES.len(), 26);
        assert_eq!(BRUSH_LINE_WIDTHS, [2.0, 4.0, 6.0, 8.0, 10.0, 12.0]);
        assert_eq!(
            HIGHLIGHTER_LINE_WIDTHS,
            [10.0, 14.0, 18.0, 22.0, 26.0, 30.0]
        );
        assert_eq!(FONT_SIZE_LIST, [16.0, 24.0, 32.0, 40.0, 64.0, 128.0]);

        // Theme-adaptive Black/White/LightPurple emit `{ light, dark }`.
        let black = DEFAULT_PALETTES[25].to_color_value();
        assert_eq!(
            black,
            ColorValue::Themed {
                light: "#000000".into(),
                dark: "#ffffff".into(),
            }
        );
        // ShapeTextColorPalettes uses pure black/white singles.
        assert_eq!(
            SHAPE_TEXT_PALETTES[25].to_color_value(),
            ColorValue::Single("#000000".into())
        );
        assert_eq!(
            SHAPE_TEXT_PALETTES[17].to_color_value(),
            ColorValue::Single("#ffffff".into())
        );
        // Note blue emits dual-theme map.
        let note_blue = NOTE_BACKGROUND_PALETTES[4].to_color_value();
        assert_eq!(
            note_blue,
            ColorValue::Themed {
                light: "#ceecff".into(),
                dark: "#004b7b".into(),
            }
        );
    }

    #[test]
    fn shape_text_contrast_for_fill_rules() {
        let cases = [
            (
                ColorValue::Single("transparent".into()),
                ColorValue::Themed {
                    light: "#000000".into(),
                    dark: "#ffffff".into(),
                },
            ),
            (
                ColorValue::Themed {
                    light: "#000000".into(),
                    dark: "#ffffff".into(),
                },
                ColorValue::Themed {
                    light: "#ffffff".into(),
                    dark: "#000000".into(),
                },
            ),
            (
                ColorValue::Themed {
                    light: "#ffffff".into(),
                    dark: "#000000".into(),
                },
                ColorValue::Themed {
                    light: "#000000".into(),
                    dark: "#ffffff".into(),
                },
            ),
            (
                ColorValue::Single("#000000".into()),
                ColorValue::Single("#ffffff".into()),
            ),
            (
                ColorValue::Single("#ffffff".into()),
                ColorValue::Single("#000000".into()),
            ),
            (
                ColorValue::Single("#00277b".into()),
                ColorValue::Single("#000000".into()),
            ),
            (
                ColorValue::Single("#fb7081".into()),
                ColorValue::Single("#000000".into()),
            ),
            (
                ColorValue::Single("#fcd34d".into()),
                ColorValue::Single("#000000".into()),
            ),
        ];
        for (fill, expected) in cases {
            assert_eq!(shape_text_color_for_fill(&fill), expected, "fill={fill:?}");
        }
        assert!(is_neutral_shape_text_color(&ColorValue::Single("".into())));
        assert!(is_neutral_shape_text_color(&ColorValue::Single(
            "--affine-palette-line-black".into()
        )));
        assert!(is_neutral_shape_text_color(&ColorValue::Single(
            "--affine-palette-line-white".into()
        )));
        assert!(is_neutral_shape_text_color(&ColorValue::Single(
            "#000000".into()
        )));
        assert!(is_neutral_shape_text_color(&ColorValue::Single(
            "#ffffff".into()
        )));
        assert!(is_neutral_shape_text_color(&ColorValue::Themed {
            light: "#000000".into(),
            dark: "#ffffff".into(),
        }));
        assert!(!is_neutral_shape_text_color(&ColorValue::Single(
            "#fb7081".into()
        )));
    }

    #[test]
    fn parse_custom_hex_cases() {
        assert_eq!(parse_custom_hex_color("#1A2b3C"), Some("#1a2b3c".into()));
        assert_eq!(parse_custom_hex_color("ff00aa"), Some("#ff00aa".into()));
        assert_eq!(parse_custom_hex_color("#f0a"), Some("#ff00aa".into()));
        assert_eq!(
            parse_custom_hex_color("#12345678"),
            Some("#12345678".into())
        );
        assert_eq!(parse_custom_hex_color("not-hex"), None);
        assert_eq!(parse_custom_hex_color("#12345"), None);
        assert_eq!(parse_hex_rgb("#中中"), None);
        assert_eq!(parse_hex_rgb("#ééé"), None);
        assert_eq!(parse_hex_rgb("#😀ab"), None);
        assert_eq!(parse_hex_rgb("#1a2b3c"), Some((0x1a, 0x2b, 0x3c)));
    }
}
