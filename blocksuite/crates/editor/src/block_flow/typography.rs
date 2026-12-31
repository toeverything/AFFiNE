use blocksuite_playground_doc::schema::ParagraphType;
use ui::SharedString;

use super::{LIST_PREFIX_WIDTH, TextSpec, paragraph_spec};
use crate::theme::{FONT_CODE, FONT_SANS};

pub const EDITOR_FONT_SIZE_MIN: f32 = 12.0;
pub const EDITOR_FONT_SIZE_MAX: f32 = 24.0;
pub const EDITOR_FONT_SIZE_DEFAULT: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EditorFontStyle {
    #[default]
    Sans,
    Serif,
    Mono,
    Custom,
}

impl EditorFontStyle {
    pub const fn as_key(&self) -> &'static str {
        match self {
            Self::Sans => "sans",
            Self::Serif => "serif",
            Self::Mono => "mono",
            Self::Custom => "custom",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "serif" => Self::Serif,
            "mono" => Self::Mono,
            "custom" => Self::Custom,
            _ => Self::Sans,
        }
    }

    pub const fn family(self) -> &'static str {
        match self {
            Self::Sans | Self::Custom => FONT_SANS,
            Self::Serif => "Source Serif 4",
            Self::Mono => FONT_CODE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorTypography {
    style: EditorFontStyle,
    family_override: Option<SharedString>,
    size_px: f32,
    embed_card_preview: bool,
}

/// Line height of every block in the preview of a linked document card
/// (`embed-note-content-styles.ts:20-27`, `line-height: 20px`).
const EMBED_PREVIEW_LINE_HEIGHT: f32 = 20.0;

impl Default for EditorTypography {
    fn default() -> Self {
        Self::new(EditorFontStyle::default(), EDITOR_FONT_SIZE_DEFAULT)
    }
}

impl EditorTypography {
    pub fn new(style: EditorFontStyle, size_px: f32) -> Self {
        Self {
            style,
            family_override: None,
            size_px: EDITOR_FONT_SIZE_DEFAULT,
            embed_card_preview: false,
        }
        .with_size(size_px)
    }

    pub fn with_size(mut self, size_px: f32) -> Self {
        self.size_px = if size_px.is_nan() {
            EDITOR_FONT_SIZE_DEFAULT
        } else {
            size_px.clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX)
        };
        self
    }

    pub fn with_custom_family(mut self, family: Option<SharedString>) -> Self {
        if self.style == EditorFontStyle::Custom {
            self.family_override = family;
        }
        self
    }

    pub fn with_serif_family(mut self, family: SharedString) -> Self {
        if self.style == EditorFontStyle::Serif {
            self.family_override = Some(family);
        }
        self
    }

    pub fn custom_family(&self) -> Option<&SharedString> {
        if self.style == EditorFontStyle::Custom {
            self.family_override.as_ref()
        } else {
            None
        }
    }

    pub fn family(&self) -> SharedString {
        self.family_override
            .clone()
            .unwrap_or_else(|| SharedString::new_static(self.style.family()))
    }

    pub fn style(&self) -> EditorFontStyle {
        self.style
    }

    pub fn size_px(&self) -> f32 {
        self.size_px
    }

    /// The same font family with the block metrics of the preview inside a linked document
    /// card (`embedNoteContentStyles`).
    pub(super) fn embed_card_preview(mut self) -> Self {
        self.embed_card_preview = true;
        self
    }

    pub fn paragraph_spec(&self, kind: ParagraphType) -> TextSpec {
        if self.embed_card_preview {
            return embed_preview_spec(kind);
        }
        self.scale_spec(paragraph_spec(kind))
    }

    /// Scale of the list prefixes. In a card preview the prefix is 20px tall
    /// (`embed-note-content-styles.ts:28-30`).
    pub(super) fn scale(&self) -> f32 {
        if self.embed_card_preview {
            return EMBED_PREVIEW_LINE_HEIGHT / LIST_PREFIX_WIDTH;
        }
        self.size_px / EDITOR_FONT_SIZE_DEFAULT
    }

    pub(super) fn scale_spec(&self, mut spec: TextSpec) -> TextSpec {
        let scale = self.scale();
        spec.font_size *= scale;
        spec.line_height *= scale;
        spec.baseline *= scale;
        spec.letter_spacing *= scale;
        spec
    }
}

/// Block metrics of the preview inside a linked document card (`embed-note-content-styles.ts`):
/// every paragraph and list is `font-xs` (12px) on 20px lines with 4px margins (`:14-27`);
/// headings are weight 600 with a 6px top margin (`:36-57`).
fn embed_preview_spec(kind: ParagraphType) -> TextSpec {
    let heading = !matches!(kind, ParagraphType::Text | ParagraphType::Quote);
    TextSpec {
        font_size: crate::theme::TYPOGRAPHY.font_xs_px,
        font_weight: if heading { 600.0 } else { 400.0 },
        line_height: EMBED_PREVIEW_LINE_HEIGHT,
        baseline: 14.0,
        letter_spacing: 0.0,
        margin_top: if heading { 6.0 } else { 4.0 },
        margin_bottom: 4.0,
    }
}
