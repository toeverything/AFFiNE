//! Shaped paragraph geometry in document UTF-16 coordinates.
mod bi_index;
mod layout;
pub(crate) mod mention;
mod paint;
mod shaping;

use std::ops::Range;
use std::sync::Arc;

use crate::directory::{DocLinkIcon, EditorDocDisplay, MentionUserState};
use crate::i18n::{Key, Locale};
pub use crate::theme::ThemeMode;
use crate::theme::{IconPaint, PlaygroundTheme, tokens as raw_tokens};
pub use mention::{InlineMention, MentionVisualState};
use ui::{Bounds, FontWeight, Hsla, Pixels, SharedString, TextAlign};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

pub use bi_index::TextBiIndex;
pub use layout::{LaidOutRichLine, LaidOutRichParagraph};
pub(crate) use paint::GlyphInkSpan;
pub use paint::RichParagraphElement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapAffinity {
    Upstream,
    Downstream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaretPosition {
    pub utf16_offset: u64,
    pub affinity: WrapAffinity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecorationKind {
    CodePill,
    LatexChip(String),
    ReferenceChip(InlineReference),
    MentionChip(InlineMention, MentionVisualState),
    ReferenceDivider,
    /// The icon in front of an inline reference.
    DocGlyph(DocLinkIcon),
    Underline,
    Strikethrough,
    Link(String),
    /// Background of a highlighted run, painted behind its glyphs.
    Highlight,
    Comment(Vec<(String, bool)>),
}

#[derive(Clone, Debug)]
pub struct InlineDecoration {
    pub kind: DecorationKind,
    pub bounds: Bounds<Pixels>,
    pub source_utf16: Range<u64>,
    pub color: Hsla,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineReferenceParams {
    pub mode: Option<String>,
    pub block_ids: Vec<String>,
    pub element_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineReference {
    pub kind: String,
    pub page_id: String,
    pub title: Option<String>,
    pub params: Option<InlineReferenceParams>,
}

impl InlineReference {
    /// The custom title of the reference, which the chip shows in place of the page title.
    pub fn alias(&self) -> Option<&str> {
        self.title.as_deref().filter(|title| !title.is_empty())
    }

    /// Whether the reference opens a block or an element of its page (`referenceToNode`).
    pub fn links_to_node(&self) -> bool {
        self.params.as_ref().is_some_and(|p| {
            p.mode.as_deref().is_some_and(|mode| !mode.is_empty())
                && !(p.block_ids.is_empty() && p.element_ids.is_empty())
        })
    }
}

/// Resolution outcome for an inline `@reference` target page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceResolution {
    /// The page title and what the host knows about the page for its link icon.
    Found(String, EditorDocDisplay),
    Deleted,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineMarkSet {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
    pub latex: Option<String>,
    pub reference: Option<InlineReference>,
    pub mention: Option<InlineMention>,
    /// Text color as stored in the document (`var(--token)` or a hex color).
    pub color: Option<String>,
    /// Highlight color as stored in the document (`var(--token)` or a hex color).
    pub background: Option<String>,
    pub comments: Vec<(String, bool)>,
}

fn string_attr(value: Option<&Any>) -> Option<String> {
    match value? {
        Any::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn string_list_attr(value: Option<&Any>) -> Vec<String> {
    match value {
        Some(Any::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Any::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl InlineMarkSet {
    pub(crate) fn from_attrs(attrs: &TextAttributes) -> Self {
        let enabled = |key| attrs.get(key) == Some(&Any::True);
        let reference = match attrs.get("reference") {
            Some(Any::Object(obj)) => string_attr(obj.get("type"))
                .zip(string_attr(obj.get("pageId")))
                .map(|(kind, page_id)| {
                    let params = match obj.get("params") {
                        Some(Any::Object(p)) => Some(InlineReferenceParams {
                            mode: string_attr(p.get("mode")),
                            block_ids: string_list_attr(p.get("blockIds")),
                            element_ids: string_list_attr(p.get("elementIds")),
                        }),
                        _ => None,
                    };
                    InlineReference {
                        kind,
                        page_id,
                        title: string_attr(obj.get("title")),
                        params,
                    }
                }),
            _ => None,
        };
        let mut comments: Vec<_> = blocksuite_playground_doc::comment::inline_comments(attrs)
            .map(|(id, open)| (id.to_owned(), open))
            .collect();
        comments.sort_unstable();
        Self {
            bold: enabled("bold"),
            italic: enabled("italic"),
            underline: enabled("underline"),
            strike: enabled("strike"),
            code: enabled("code"),
            link: string_attr(attrs.get("link")),
            latex: string_attr(attrs.get("latex")),
            reference,
            mention: mention::parse_mention_attr(attrs),
            color: string_attr(attrs.get("color")),
            background: string_attr(attrs.get("background")),
            comments,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RichSpan {
    pub source_utf16: Range<u64>,
    pub display_bytes: Range<usize>,
    pub marks: InlineMarkSet,
    pub(super) source_bytes: Range<usize>,
    pub(super) chip: bool,
    pub(super) deleted_reference: bool,
    pub(super) link_icon: DocLinkIcon,
    pub(super) mention_state: Option<MentionVisualState>,
}

impl RichSpan {
    pub(super) fn has_visual_decoration(&self) -> bool {
        self.chip
            || self.deleted_reference
            || self.marks.code
            || self.marks.underline
            || self.marks.strike
            || self.marks.background.is_some()
            || self.marks.link.is_some()
            || !self.marks.comments.is_empty()
    }
}

/// Owns the original snapshot, including opaque attributes and embedded values.
pub struct RichParagraph {
    delta: Vec<TextDeltaOp>,
    pub(super) source: String,
    pub(super) display: Option<String>,
    pub(super) spans: Vec<RichSpan>,
    pub(super) index: Arc<TextBiIndex>,
    /// Language of the chip texts that layout adds (`Equation`, `Error equation`).
    pub(super) locale: Locale,
}

impl RichParagraph {
    /// Uses the `en` chip labels, as the canvas label geometry, search, and export do: their
    /// results must not change with the language of the viewer. A view uses
    /// [`Self::from_delta_in`].
    pub fn from_delta(delta: Vec<TextDeltaOp>) -> anyhow::Result<Self> {
        Self::from_delta_in(delta, Locale::En)
    }

    /// Chip labels (`Untitled`, `Equation`) come from the editor catalog in `locale`.
    pub fn from_delta_in(delta: Vec<TextDeltaOp>, locale: Locale) -> anyhow::Result<Self> {
        Self::from_delta_with_reference_resolver(delta, locale, |_| ReferenceResolution::Unknown)
    }

    pub fn from_delta_with_resolver(
        delta: Vec<TextDeltaOp>,
        locale: Locale,
        resolve_doc_title: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Self> {
        Self::from_delta_with_reference_resolver(delta, locale, |id| {
            resolve_doc_title(id).map_or(ReferenceResolution::Unknown, |title| {
                ReferenceResolution::Found(title, EditorDocDisplay::default())
            })
        })
    }

    pub fn from_delta_with_reference_resolver(
        delta: Vec<TextDeltaOp>,
        locale: Locale,
        resolve_reference: impl Fn(&str) -> ReferenceResolution,
    ) -> anyhow::Result<Self> {
        Self::from_delta_with_resolvers(delta, locale, resolve_reference, |_| {
            MentionUserState::Unknown
        })
    }

    pub fn from_delta_with_resolvers(
        delta: Vec<TextDeltaOp>,
        locale: Locale,
        resolve_reference: impl Fn(&str) -> ReferenceResolution,
        resolve_mention: impl Fn(&str) -> MentionUserState,
    ) -> anyhow::Result<Self> {
        let mut paragraph =
            Self::prepare_from_delta(&delta, locale, resolve_reference, resolve_mention)?.0;
        paragraph.delta = delta;
        Ok(paragraph)
    }

    /// Prepare a snapshot for layout without keeping a copy of its delta.
    pub(crate) fn prepare_from_delta(
        delta: &[TextDeltaOp],
        locale: Locale,
        resolve_reference: impl Fn(&str) -> ReferenceResolution,
        resolve_mention: impl Fn(&str) -> MentionUserState,
    ) -> anyhow::Result<PreparedRichParagraph> {
        let mut source = String::new();
        let mut display: Option<String> = None;
        let mut spans = Vec::new();
        let mut utf16 = 0;
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                anyhow::bail!(
                    "paragraph layout requires a document snapshot containing insert operations"
                );
            };
            let marks = format
                .as_ref()
                .map(InlineMarkSet::from_attrs)
                .unwrap_or_default();
            let mut append =
                |text: &str,
                 label: &str,
                 chip: bool,
                 deleted_reference: bool,
                 link_icon: DocLinkIcon,
                 mention_state: Option<MentionVisualState>| {
                    if text.is_empty() {
                        return;
                    }
                    let start = source.len();
                    let display_start = display.as_ref().map_or(start, String::len);
                    let display_end = if chip {
                        let buf = display.get_or_insert_with(|| source.clone());
                        buf.push_str(label);
                        buf.len()
                    } else if let Some(buf) = display.as_mut() {
                        buf.push_str(label);
                        buf.len()
                    } else {
                        start + text.len()
                    };
                    source.push_str(text);
                    let end = utf16 + text.encode_utf16().count() as u64;
                    spans.push(RichSpan {
                        source_bytes: start..source.len(),
                        source_utf16: utf16..end,
                        display_bytes: display_start..display_end,
                        marks: marks.clone(),
                        chip,
                        deleted_reference,
                        link_icon,
                        mention_state,
                    });
                    utf16 = end;
                };
            match insert {
                TextInsert::Text(s)
                    if let Some(reference) = marks.reference.as_ref()
                        && s.bytes().all(|b| b == b' ') =>
                {
                    let alias = reference.alias();
                    let (title, deleted, display) = match resolve_reference(&reference.page_id) {
                        ReferenceResolution::Found(t, display) => (t, false, display),
                        ReferenceResolution::Unknown => (String::new(), false, Default::default()),
                        ReferenceResolution::Deleted => {
                            let deleted = Key::EditorReferenceDeletedPage.t(locale);
                            (deleted.into(), true, Default::default())
                        }
                    };
                    let title = alias
                        .or(Some(title.as_str()).filter(|t| !t.is_empty()))
                        .unwrap_or(Key::EditorCommonUntitled.t(locale));
                    let label = format!("{PAGE_PREFIX}{}", title.replace(['\r', '\n'], " "));
                    let icon =
                        DocLinkIcon::resolve(alias.is_some(), reference.links_to_node(), display);
                    // Y.Text may coalesce consecutive identically formatted placeholders.
                    for _ in s.bytes() {
                        append(" ", &label, true, deleted, icon, None);
                    }
                }
                TextInsert::Text(s)
                    if let Some(mention) = marks.mention.as_ref()
                        && s.bytes().all(|b| b == b' ') =>
                {
                    let (label, state) =
                        mention::mention_label(&resolve_mention(&mention.member), locale);
                    for _ in s.bytes() {
                        append(
                            " ",
                            &label,
                            true,
                            false,
                            DocLinkIcon::default(),
                            Some(state),
                        );
                    }
                }
                TextInsert::Text(s) if marks.latex.is_some() && s.bytes().all(|b| b == b' ') => {
                    let tex = marks.latex.as_deref().unwrap_or("");
                    let label = if tex.is_empty() {
                        Key::EditorEquationPlaceholder.t(locale).to_string()
                    } else {
                        tex.replace(['\r', '\n'], " ")
                    };
                    for _ in s.bytes() {
                        append(" ", &label, true, false, DocLinkIcon::default(), None);
                    }
                }
                TextInsert::Text(s) => append(s, s, false, false, DocLinkIcon::default(), None),
                TextInsert::Embed(values) => {
                    let objects = "\u{fffc}".repeat(values.len());
                    append(
                        &objects,
                        &objects,
                        false,
                        false,
                        DocLinkIcon::default(),
                        None,
                    );
                }
            }
        }
        let index = Arc::new(TextBiIndex::new(&source));
        Ok(PreparedRichParagraph(Self {
            delta: Vec::new(),
            source,
            display,
            spans,
            index,
            locale,
        }))
    }

    pub fn delta(&self) -> &[TextDeltaOp] {
        &self.delta
    }
    pub fn source_text(&self) -> &str {
        &self.source
    }
    pub fn display_text(&self) -> &str {
        self.display.as_deref().unwrap_or(&self.source)
    }
    pub fn spans(&self) -> &[RichSpan] {
        &self.spans
    }
    pub fn index(&self) -> &TextBiIndex {
        &self.index
    }

    /// Maps a document position to a UTF-8 boundary in the flattened display string.
    pub fn display_byte_for_utf16(&self, offset: u64) -> usize {
        let i = self.spans.partition_point(|s| s.source_utf16.end <= offset);
        self.spans.get(i).map_or(self.display_text().len(), |s| {
            s.display_bytes.start
                + (self.index.utf16_to_utf8_clamped(offset) - s.source_bytes.start)
        })
    }

    /// Inside a reference label, all interior byte positions address the placeholder's start.
    pub fn utf16_for_display_byte(&self, offset: usize) -> u64 {
        let i = self
            .spans
            .partition_point(|s| s.display_bytes.end <= offset);
        self.spans.get(i).map_or(self.index.utf16_len(), |s| {
            if s.chip {
                s.source_utf16.start
            } else {
                self.index
                    .utf8_to_utf16(s.source_bytes.start + (offset - s.display_bytes.start))
            }
        })
    }
}

/// A paragraph that keeps only the data that layout needs.
pub(crate) struct PreparedRichParagraph(RichParagraph);

impl PreparedRichParagraph {
    pub(crate) fn index(&self) -> &TextBiIndex {
        self.0.index()
    }

    pub(crate) fn layout(
        &self,
        text_system: &ui::WindowTextSystem,
        style: &RichParagraphStyle,
        max_width: f32,
    ) -> LaidOutRichParagraph {
        self.0.layout(text_system, style, max_width)
    }
}

// The display index includes the page symbol. Its outline is drawn with the
// paragraph so a platform's font fallback cannot substitute a color emoji.
const PAGE_PREFIX: &str = "▤ ";

fn reference_trailing_inset(following: &str) -> Pixels {
    use unicode_linebreak::{BreakClass, break_property};

    match following.chars().next().map(|ch| break_property(ch.into())) {
        Some(
            BreakClass::ClosePunctuation
            | BreakClass::CloseParenthesis
            | BreakClass::Exclamation
            | BreakClass::InfixSeparator,
        ) => Pixels::ZERO,
        _ => ui::px(2.0),
    }
}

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
struct CodeBoxMetrics {
    baseline: f32,
    descent: f32,
    border: f32,
    radius: f32,
    padding_x: f32,
    padding_bottom: f32,
}

impl CodeBoxMetrics {
    const LIGHT: Self = Self {
        baseline: 12.0,
        descent: 3.0,
        border: 1.0,
        radius: 4.0,
        padding_x: 4.0,
        padding_bottom: 2.0,
    };
    const DARK: Self = Self {
        baseline: 13.0,
        descent: 3.0,
        border: 1.0,
        radius: 4.0,
        padding_x: 4.0,
        padding_bottom: 2.0,
    };

    fn for_theme(mode: ThemeMode) -> Self {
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

/// Shared fixture for comparing plain document text with its rendered marks.
#[cfg(feature = "harness")]
pub fn sample_paragraph() -> anyhow::Result<RichParagraph> {
    let plain = |s: &str| TextDeltaOp::Insert {
        insert: TextInsert::Text(s.into()),
        format: None,
    };
    let marked = |s: &str, key: &str, value: Any| TextDeltaOp::Insert {
        insert: TextInsert::Text(s.into()),
        format: Some([(key.into(), value)].into()),
    };
    let reference = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("release".into())),
        ]
        .into_iter()
        .collect(),
    ));
    RichParagraph::from_delta_with_resolver(
        vec![
            plain("The "),
            marked("release", "bold", Any::True),
            plain(" is ready when "),
            marked("cargo test", "code", Any::True),
            plain(" passes.\nStatus: "),
            marked("draft", "strike", Any::True),
            plain(" "),
            marked("approved", "italic", Any::True),
            plain(". Read the "),
            marked(
                "review notes",
                "link",
                Any::String("https://example.org/review".into()),
            ),
            plain(" or "),
            marked(" ", "reference", reference),
            plain("."),
        ],
        Locale::En,
        |id| (id == "release").then(|| "Release guide".to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format,
        }
    }

    #[test]
    fn document_delta_preserves_marks_and_atomic_reference_offsets() {
        let mut page = PageDocSession::new("test:rich", 17).unwrap();
        page.add_block(
            "p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            None,
            None,
            0,
        )
        .unwrap();
        let mut attrs: TextAttributes = ["bold", "italic", "underline", "strike", "code"]
            .into_iter()
            .map(|key| (key.into(), Any::True))
            .collect();
        attrs.insert("link".into(), Any::String("https://example.org".into()));
        attrs.insert("custom".into(), Any::Integer(42));
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("page-x".into())),
                ("title".into(), Any::String("Reference title".into())),
            ]
            .into_iter()
            .collect(),
        ));
        page.apply_text_delta(
            "p",
            "prop:text",
            &[
                insert("😀", Some(attrs)),
                insert(" ", Some([("reference".into(), reference)].into())),
                insert("中", None),
            ],
            1,
        )
        .unwrap();
        let delta = page
            .inner()
            .read_text_delta(&y_octo::TypeTarget::Path(
                y_octo::TypePath::root("blocks").key("p").key("prop:text"),
            ))
            .unwrap();
        let para = RichParagraph::from_delta(delta.clone()).unwrap();
        assert_eq!(para.delta(), delta.as_slice());
        assert_eq!(para.source_text(), "😀 中");
        assert_eq!(para.display_text(), "😀▤ Reference title中");
        let marks = &para.spans()[0].marks;
        assert!(marks.bold && marks.italic && marks.underline && marks.strike && marks.code);
        assert_eq!(marks.link.as_deref(), Some("https://example.org"));
        let chip = &para.spans()[1];
        assert_eq!(chip.marks.reference.as_ref().unwrap().kind, "LinkedPage");
        assert_eq!(chip.source_utf16, 2..3);
        assert_eq!(para.display_byte_for_utf16(2), 4);
        assert_eq!(para.display_byte_for_utf16(3), 23);
        for i in 4..23 {
            assert_eq!(para.utf16_for_display_byte(i), 2);
        }
        assert_eq!(para.utf16_for_display_byte(23), 3);
    }

    #[test]
    fn code_box_constants_match_the_browser_oracle() {
        let oracle: serde_json::Value =
            serde_json::from_str(include_str!("../../../oracle/style-oracle.json")).unwrap();
        for (mode, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let node = &oracle["themes"][name]["inline_formats"]["inline_code"];
            let css = |property: &str| -> f32 {
                node["computed"][property]
                    .as_str()
                    .and_then(|s| s.strip_suffix("px"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| panic!("{name} inline code {property} is a pixel measure"))
            };
            let baseline = node["baseline_offset_px"].as_f64().unwrap() as f32;
            let height = node["rect"]["height"].as_f64().unwrap() as f32;
            let border = css("border_top_width");
            let padding_bottom = css("padding_bottom");
            assert_eq!(
                CodeBoxMetrics::for_theme(mode),
                CodeBoxMetrics {
                    baseline,
                    descent: height - baseline - padding_bottom - border,
                    border,
                    radius: css("border_radius"),
                    padding_x: css("padding_left"),
                    padding_bottom,
                },
                "{name} inline code box"
            );
        }
    }

    #[test]
    fn reference_title_resolution_preserves_document_identity() {
        let reference = |title: Option<&str>| {
            let mut attrs = vec![
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc:abc".into())),
            ];
            if let Some(s) = title {
                attrs.push(("title".into(), Any::String(s.into())));
            }
            vec![insert(
                " ",
                Some(
                    [(
                        "reference".into(),
                        Any::Object(Box::new(attrs.into_iter().collect())),
                    )]
                    .into(),
                ),
            )]
        };
        for (stored, resolved, expected) in [
            (None, Some("Initial Title"), "Initial Title"),
            (Some("Alias"), Some("Renamed Page"), "Alias"),
            (Some("Alias"), Some(""), "Alias"),
            (None, Some(""), "Untitled"),
            (Some(""), None, "Untitled"),
            (None, None, "Untitled"),
        ] {
            let delta = reference(stored);
            let p = RichParagraph::from_delta_with_resolver(delta.clone(), Locale::En, |id| {
                assert_eq!(id, "doc:abc");
                resolved.map(str::to_owned)
            })
            .unwrap();
            assert_eq!(p.display_text(), format!("{PAGE_PREFIX}{expected}"));
            assert_eq!(p.spans()[0].source_utf16, 0..1);
            assert_eq!(p.delta(), delta);
        }
    }

    #[test]
    fn reference_doc_mode_icon_and_deleted_page_strikethrough() {
        let edgeless_ref = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc:board".into())),
                (
                    "params".into(),
                    Any::Object(Box::new(
                        [("mode".into(), Any::String("edgeless".into()))]
                            .into_iter()
                            .collect(),
                    )),
                ),
            ]
            .into_iter()
            .collect(),
        ));
        let deleted_ref = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc:gone".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let delta = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some([("reference".into(), edgeless_ref)].into()),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some([("reference".into(), deleted_ref)].into()),
            },
        ];
        let p =
            RichParagraph::from_delta_with_reference_resolver(delta, Locale::En, |id| match id {
                "doc:board" => ReferenceResolution::Found(
                    "Architecture Board".into(),
                    EditorDocDisplay {
                        mode: crate::EditorDocMode::Edgeless,
                        journal: None,
                    },
                ),
                _ => ReferenceResolution::Deleted,
            })
            .unwrap();
        assert!(!p.spans()[0].deleted_reference);
        assert!(p.spans()[1].deleted_reference);
        assert!(p.display_text().contains("Architecture Board"));
        assert!(p.display_text().contains("Deleted page"));

        let platform = ui::HeadlessPlatform::new(400, 80, 1.0);
        let _ = ui::Application::with_platform(platform).run_embedded(move |cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let ts = ui::WindowTextSystem::new(cx.text_system().clone());
            let layout = p.layout(&ts, &RichParagraphStyle::default(), 400.0);
            let decos = layout.inline_decorations();
            assert!(
                decos
                    .iter()
                    .any(|d| d.kind == DecorationKind::DocGlyph(DocLinkIcon::LinkedEdgeless))
            );
            assert!(
                decos
                    .iter()
                    .any(|d| d.kind == DecorationKind::Strikethrough)
            );
        });
    }

    #[test]
    fn lazy_display_buffer_allocates_only_on_chip_and_keeps_trailing_text() {
        let plain =
            RichParagraph::from_delta(vec![insert("hello ", None), insert("world", None)]).unwrap();
        assert!(plain.display.is_none());
        assert_eq!(plain.display_text(), "hello world");

        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc:1".into())),
                ("title".into(), Any::String("Spec".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let leading_chip = RichParagraph::from_delta(vec![
            insert(" ", Some([("reference".into(), reference)].into())),
            insert(" after", None),
        ])
        .unwrap();
        assert!(leading_chip.display.is_some());
        assert_eq!(leading_chip.display_text(), "▤ Spec after");
        assert_eq!(leading_chip.display_byte_for_utf16(0), 0);
        assert_eq!(leading_chip.display_byte_for_utf16(1), "▤ Spec".len());
        assert_eq!(leading_chip.utf16_for_display_byte("▤ Spec ".len()), 2);
    }
}
