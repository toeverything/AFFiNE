use std::sync::OnceLock;

use crate::theme::{PlaygroundTheme, ThemeMode, tokens as raw_tokens};
use ui::{FontWeight, Hsla, SharedString, TextAlign};

use super::{RichSpan, mention};

/// Ink of a span: reference and link colors win, then code, then a custom `color` mark.
pub(super) fn span_color(style: &RichParagraphStyle, span: &RichSpan) -> Hsla {
    if span.chip {
        if let Some(state) = span.mention_state {
            mention::mention_text_color(style, state)
        } else if span.deleted_reference {
            style
                .theme
                .css_var("--affine-text-disable-color")
                .unwrap_or(style.icon_color)
        } else {
            style.chip_fg
        }
    } else if span.marks.link.is_some() {
        style.link_color
    } else if span.marks.code {
        style.code_fg
    } else {
        span.marks
            .color
            .as_deref()
            .and_then(|color| style.theme.css_color(color))
            .unwrap_or(style.text_color)
    }
}

/// Compact paint-time subset of [`RichParagraphStyle`] retained on [`LaidOutRichParagraph`].
#[derive(Clone, Copy, Debug)]
pub(super) struct ParagraphPaintStyle {
    pub(super) align: TextAlign,
    pub(super) theme: PlaygroundTheme,
    pub(super) code_radius: f32,
    pub(super) code_border_width: f32,
    pub(super) code_border: Hsla,
}

impl ParagraphPaintStyle {
    pub(super) fn from_style(style: &RichParagraphStyle) -> Self {
        Self {
            align: style.align,
            theme: style.theme,
            code_radius: style.code_radius,
            code_border_width: style.code_border_width,
            code_border: style.code_border,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RichParagraphStyle {
    /// Theme that resolves `color` and `background` marks.
    pub theme: PlaygroundTheme,
    pub font_family: SharedString,
    pub code_font_family: SharedString,
    pub font_size: f32,
    pub base_weight: FontWeight,
    pub base_italic: bool,
    pub line_height: f32,
    /// Measured alphabetic baseline within the line box. Defaults to centered font metrics.
    pub baseline_offset: Option<f32>,
    pub letter_spacing: f32,
    /// Where each line sits inside the layout width.
    pub align: TextAlign,
    pub text_color: Hsla,
    pub link_color: Hsla,
    pub code_bg: Hsla,
    pub code_fg: Hsla,
    pub code_font_size: f32,
    pub code_border: Hsla,
    pub code_border_width: f32,
    pub code_radius: f32,
    pub code_padding_x: f32,
    pub code_padding_bottom: f32,
    pub code_baseline: f32,
    pub code_descent: f32,
    pub reference_divider: Hsla,
    pub icon_color: Hsla,
    pub chip_bg: Hsla,
    pub chip_fg: Hsla,
    /// Display scale factor used for rasterizing inline math formulas.
    pub dpr: f32,
    /// When `true` (Edgeless `gfx/text`, `gfx/shape`, and `gfx/connector` labels), evaluates
    /// BlockSuite `0.27.5` `RE_RTL_CHECK` per delta/line instead of paragraph-level LTR.
    pub gfx_per_delta_rtl: bool,
}

impl Default for RichParagraphStyle {
    fn default() -> Self {
        Self::from_theme(ThemeMode::Light)
    }
}

/// Inline code box as measured in the browser (`inline_formats.inline_code` of
/// `tokens/style-oracle.json`); a test keeps these constants equal to the oracle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CodeBoxMetrics {
    pub(super) baseline: f32,
    pub(super) descent: f32,
    pub(super) border: f32,
    pub(super) radius: f32,
    pub(super) padding_x: f32,
    pub(super) padding_bottom: f32,
}

impl CodeBoxMetrics {
    pub(super) const LIGHT: Self = Self {
        baseline: 12.0,
        descent: 3.0,
        border: 1.0,
        radius: 4.0,
        padding_x: 4.0,
        padding_bottom: 2.0,
    };
    pub(super) const DARK: Self = Self {
        baseline: 13.0,
        descent: 3.0,
        border: 1.0,
        radius: 4.0,
        padding_x: 4.0,
        padding_bottom: 2.0,
    };

    pub(super) fn for_theme(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::LIGHT,
            ThemeMode::Dark => Self::DARK,
        }
    }
}

impl RichParagraphStyle {
    pub fn from_theme(mode: ThemeMode) -> Self {
        static LIGHT: OnceLock<RichParagraphStyle> = OnceLock::new();
        static DARK: OnceLock<RichParagraphStyle> = OnceLock::new();
        let slot = match mode {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        };
        slot.get_or_init(|| Self::build_from_theme(mode)).clone()
    }

    fn build_from_theme(mode: ThemeMode) -> Self {
        let theme = raw_tokens::theme(mode);
        let typography = &raw_tokens::TYPOGRAPHY;
        let color = |rgba: raw_tokens::Rgba| ui::rgba(rgba.to_u32()).into();
        let family = |stack: &'static str| {
            SharedString::new_static(stack.split(',').next().unwrap_or(stack).trim_matches('"'))
        };
        let metrics = CodeBoxMetrics::for_theme(mode);
        Self {
            theme: mode.into(),
            font_family: family(typography.font_family),
            code_font_family: family(typography.font_code_family),
            font_size: typography.font_base_px,
            base_weight: FontWeight::NORMAL,
            base_italic: false,
            line_height: typography.line_height_base_px,
            baseline_offset: None,
            letter_spacing: 0.,
            align: TextAlign::Left,
            text_color: color(theme.text_primary),
            link_color: color(theme.link),
            code_bg: color(theme.background_code_block),
            code_fg: color(theme.text_primary),
            code_font_size: typography.font_base_px - 3.,
            code_border: color(theme.border),
            code_border_width: metrics.border,
            code_radius: metrics.radius,
            code_padding_x: metrics.padding_x,
            code_padding_bottom: metrics.padding_bottom,
            code_baseline: metrics.baseline,
            code_descent: metrics.descent,
            reference_divider: color(theme.divider),
            icon_color: color(theme.icon),
            chip_bg: color(raw_tokens::Rgba::TRANSPARENT),
            chip_fg: color(theme.text_primary),
            dpr: 2.0,
            gfx_per_delta_rtl: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    fn assert_style_eq(actual: &RichParagraphStyle, expected: &RichParagraphStyle) {
        let RichParagraphStyle {
            theme,
            font_family,
            code_font_family,
            font_size,
            base_weight,
            base_italic,
            line_height,
            baseline_offset,
            letter_spacing,
            align,
            text_color,
            link_color,
            code_bg,
            code_fg,
            code_font_size,
            code_border,
            code_border_width,
            code_radius,
            code_padding_x,
            code_padding_bottom,
            code_baseline,
            code_descent,
            reference_divider,
            icon_color,
            chip_bg,
            chip_fg,
            dpr,
            gfx_per_delta_rtl,
        } = actual;

        assert_eq!(*theme, expected.theme);
        assert_eq!(font_family, &expected.font_family);
        assert_eq!(code_font_family, &expected.code_font_family);
        assert_eq!(*font_size, expected.font_size);
        assert_eq!(*base_weight, expected.base_weight);
        assert_eq!(*base_italic, expected.base_italic);
        assert_eq!(*line_height, expected.line_height);
        assert_eq!(*baseline_offset, expected.baseline_offset);
        assert_eq!(*letter_spacing, expected.letter_spacing);
        assert_eq!(*align, expected.align);
        assert_eq!(*text_color, expected.text_color);
        assert_eq!(*link_color, expected.link_color);
        assert_eq!(*code_bg, expected.code_bg);
        assert_eq!(*code_fg, expected.code_fg);
        assert_eq!(*code_font_size, expected.code_font_size);
        assert_eq!(*code_border, expected.code_border);
        assert_eq!(*code_border_width, expected.code_border_width);
        assert_eq!(*code_radius, expected.code_radius);
        assert_eq!(*code_padding_x, expected.code_padding_x);
        assert_eq!(*code_padding_bottom, expected.code_padding_bottom);
        assert_eq!(*code_baseline, expected.code_baseline);
        assert_eq!(*code_descent, expected.code_descent);
        assert_eq!(*reference_divider, expected.reference_divider);
        assert_eq!(*icon_color, expected.icon_color);
        assert_eq!(*chip_bg, expected.chip_bg);
        assert_eq!(*chip_fg, expected.chip_fg);
        assert_eq!(*dpr, expected.dpr);
        assert_eq!(*gfx_per_delta_rtl, expected.gfx_per_delta_rtl);
    }

    #[test]
    fn from_theme_cache_matches_uncached_builder_and_typography() {
        assert_send_sync::<RichParagraphStyle>();

        let expected_font = raw_tokens::TYPOGRAPHY
            .font_family
            .split(',')
            .next()
            .unwrap_or(raw_tokens::TYPOGRAPHY.font_family)
            .trim_matches('"');
        let expected_code_font = raw_tokens::TYPOGRAPHY
            .font_code_family
            .split(',')
            .next()
            .unwrap_or(raw_tokens::TYPOGRAPHY.font_code_family)
            .trim_matches('"');

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let uncached = RichParagraphStyle::build_from_theme(mode);
            let first = RichParagraphStyle::from_theme(mode);
            let second = RichParagraphStyle::from_theme(mode);

            assert_style_eq(&first, &uncached);
            assert_style_eq(&second, &uncached);
            assert_eq!(first.font_family.as_ref(), expected_font);
            assert_eq!(first.code_font_family.as_ref(), expected_code_font);
        }

        assert_style_eq(
            &RichParagraphStyle::default(),
            &RichParagraphStyle::from_theme(ThemeMode::Light),
        );
    }
}
