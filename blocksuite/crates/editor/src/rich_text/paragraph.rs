use std::borrow::Cow;
use std::sync::Arc;

use crate::directory::{DocLinkIcon, EditorDocDisplay, MentionUserState};
use crate::i18n::{Key, Locale};
use ui::Pixels;
use y_octo::{TextDeltaOp, TextInsert};

use super::{
    InlineMarkSet, MentionVisualState, ReferenceResolution, RichSpan, TextBiIndex, mention,
};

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
        let prepared =
            Self::prepare_from_delta(&delta, locale, resolve_reference, resolve_mention)?;
        let source = prepared.source.into_owned();
        let spans = match prepared.spans {
            PreparedSpans::Empty => Vec::new(),
            PreparedSpans::One(span) => vec![span],
            PreparedSpans::Many(spans) => spans,
        };
        Ok(Self {
            source,
            display: prepared.display,
            spans,
            index: Arc::new(prepared.index),
            locale,
            delta,
        })
    }

    /// Prepare a snapshot for layout without keeping a copy of its delta.
    pub(crate) fn prepare_from_delta(
        delta: &[TextDeltaOp],
        locale: Locale,
        resolve_reference: impl Fn(&str) -> ReferenceResolution,
        resolve_mention: impl Fn(&str) -> MentionUserState,
    ) -> anyhow::Result<PreparedRichParagraph<'_>> {
        if let [
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                format: None,
            },
        ] = delta
        {
            if s.is_empty() {
                return Ok(PreparedRichParagraph {
                    source: Cow::Borrowed(""),
                    display: None,
                    spans: PreparedSpans::Empty,
                    index: TextBiIndex::new(""),
                    locale,
                });
            }
            let index = TextBiIndex::new(s);
            return Ok(PreparedRichParagraph {
                source: Cow::Borrowed(s),
                display: None,
                spans: PreparedSpans::One(RichSpan {
                    source_bytes: 0..s.len(),
                    source_utf16: 0..index.utf16_len(),
                    display_bytes: 0..s.len(),
                    marks: InlineMarkSet::default(),
                    chip: false,
                    deleted_reference: false,
                    link_icon: DocLinkIcon::default(),
                    mention_state: None,
                }),
                index,
                locale,
            });
        }
        let (mut source_bytes, mut nonempty_ops) = (0, 0);
        let mut last_insert = None;
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                anyhow::bail!(
                    "paragraph layout requires a document snapshot containing insert operations"
                );
            };
            let bytes = match insert {
                TextInsert::Text(text) => text.len(),
                TextInsert::Embed(values) => '\u{fffc}'.len_utf8() * values.len(),
            };
            if bytes != 0 {
                source_bytes += bytes;
                nonempty_ops += 1;
                last_insert = Some((insert, format));
            }
        }
        let mut single_marks = None;
        match (nonempty_ops, last_insert) {
            (0, _) => {
                return Ok(PreparedRichParagraph {
                    source: Cow::Borrowed(""),
                    display: None,
                    spans: PreparedSpans::Empty,
                    index: TextBiIndex::new(""),
                    locale,
                });
            }
            (1, Some((TextInsert::Text(s), format))) => {
                let marks = format
                    .as_ref()
                    .map(InlineMarkSet::from_attrs)
                    .unwrap_or_default();
                if !((marks.reference.is_some()
                    || marks.mention.is_some()
                    || marks.latex.is_some())
                    && s.bytes().all(|b| b == b' '))
                {
                    let index = TextBiIndex::new(s);
                    return Ok(PreparedRichParagraph {
                        source: Cow::Borrowed(s),
                        display: None,
                        spans: PreparedSpans::One(RichSpan {
                            source_bytes: 0..s.len(),
                            source_utf16: 0..index.utf16_len(),
                            display_bytes: 0..s.len(),
                            marks,
                            chip: false,
                            deleted_reference: false,
                            link_icon: DocLinkIcon::default(),
                            mention_state: None,
                        }),
                        index,
                        locale,
                    });
                }
                single_marks = Some(marks);
            }
            _ => {}
        }
        let mut source = String::with_capacity(source_bytes);
        let mut display: Option<String> = None;
        let mut spans = Vec::with_capacity(nonempty_ops);
        let mut utf16 = 0;
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                continue;
            };
            if match insert {
                TextInsert::Text(text) => text.is_empty(),
                TextInsert::Embed(values) => values.is_empty(),
            } {
                continue;
            }
            let marks = single_marks.take().unwrap_or_else(|| {
                format
                    .as_ref()
                    .map(InlineMarkSet::from_attrs)
                    .unwrap_or_default()
            });
            let mut append = |text: &str,
                              label: &str,
                              chip: bool,
                              deleted_reference: bool,
                              link_icon: DocLinkIcon,
                              mention_state: Option<MentionVisualState>,
                              marks: InlineMarkSet| {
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
                    marks,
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
                    for marks in std::iter::repeat_n(marks, s.len()) {
                        append(" ", &label, true, deleted, icon, None, marks);
                    }
                }
                TextInsert::Text(s)
                    if let Some(mention) = marks.mention.as_ref()
                        && s.bytes().all(|b| b == b' ') =>
                {
                    let (label, state) =
                        mention::mention_label(&resolve_mention(&mention.member), locale);
                    for marks in std::iter::repeat_n(marks, s.len()) {
                        append(
                            " ",
                            &label,
                            true,
                            false,
                            DocLinkIcon::default(),
                            Some(state),
                            marks,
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
                    for marks in std::iter::repeat_n(marks, s.len()) {
                        append(
                            " ",
                            &label,
                            true,
                            false,
                            DocLinkIcon::default(),
                            None,
                            marks,
                        );
                    }
                }
                TextInsert::Text(s) => {
                    append(s, s, false, false, DocLinkIcon::default(), None, marks)
                }
                TextInsert::Embed(values) => {
                    let objects = "\u{fffc}".repeat(values.len());
                    append(
                        &objects,
                        &objects,
                        false,
                        false,
                        DocLinkIcon::default(),
                        None,
                        marks,
                    );
                }
            }
        }
        let index = TextBiIndex::new(&source);
        Ok(PreparedRichParagraph {
            source: Cow::Owned(source),
            display,
            spans: PreparedSpans::Many(spans),
            index,
            locale,
        })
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

#[derive(Clone, Copy)]
pub(super) struct ParagraphView<'a> {
    pub(super) source: &'a str,
    pub(super) display: Option<&'a str>,
    pub(super) spans: &'a [RichSpan],
    pub(super) index: &'a TextBiIndex,
    pub(super) locale: Locale,
}

impl<'a> ParagraphView<'a> {
    pub(super) fn display_text(self) -> &'a str {
        self.display.unwrap_or(self.source)
    }
}

#[allow(clippy::large_enum_variant, reason = "A single span stays inline.")]
pub(super) enum PreparedSpans {
    Empty,
    One(RichSpan),
    Many(Vec<RichSpan>),
}

/// A paragraph that keeps only the data that layout needs.
pub(crate) struct PreparedRichParagraph<'a> {
    pub(super) source: Cow<'a, str>,
    pub(super) display: Option<String>,
    pub(super) spans: PreparedSpans,
    pub(super) index: TextBiIndex,
    pub(super) locale: Locale,
}

// The display index includes the page symbol. Its outline is drawn with the
// paragraph so a platform's font fallback cannot substitute a color emoji.
pub(super) const PAGE_PREFIX: &str = "▤ ";

pub(super) fn reference_trailing_inset(following: &str) -> Pixels {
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
