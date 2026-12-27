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
        let theme = raw_tokens::theme(mode);
        let typography = &raw_tokens::TYPOGRAPHY;
        let color = |rgba: raw_tokens::Rgba| ui::rgba(rgba.to_u32()).into();
        let family = |stack: &'static str| {
            SharedString::from(stack.split(',').next().unwrap_or(stack).trim_matches('"'))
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
