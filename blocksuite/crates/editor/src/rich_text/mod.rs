//! Shaped paragraph geometry in document UTF-16 coordinates.
mod bi_index;
mod cells;
mod layout;
pub(crate) mod mention;
mod paint;
mod paragraph;
mod shaping;
mod style;
#[cfg(test)]
mod tests;

use std::ops::Range;

use crate::directory::{DocLinkIcon, EditorDocDisplay};
use crate::theme::IconPaint;
pub use crate::theme::ThemeMode;
pub use mention::{InlineMention, MentionVisualState};
use ui::{Bounds, Hsla, Pixels};
use y_octo::{Any, TextAttributes};

pub use bi_index::TextBiIndex;
pub use layout::{LaidOutRichLine, LaidOutRichParagraph};
pub(crate) use paint::GlyphInkSpan;
pub use paint::RichParagraphElement;
pub(crate) use paragraph::PreparedRichParagraph;
pub use paragraph::RichParagraph;
use paragraph::{PAGE_PREFIX, ParagraphView, PreparedSpans, reference_trailing_inset};
pub use style::RichParagraphStyle;
use style::{ParagraphPaintStyle, span_color};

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
    pub reference: Option<Box<InlineReference>>,
    pub mention: Option<Box<InlineMention>>,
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
                    Box::new(InlineReference {
                        kind,
                        page_id,
                        title: string_attr(obj.get("title")),
                        params,
                    })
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
            mention: mention::parse_mention_attr(attrs).map(Box::new),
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

/// Shared fixture for comparing plain document text with its rendered marks.
#[cfg(feature = "harness")]
pub fn sample_paragraph() -> anyhow::Result<RichParagraph> {
    use crate::i18n::Locale;
    use y_octo::{TextDeltaOp, TextInsert};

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
