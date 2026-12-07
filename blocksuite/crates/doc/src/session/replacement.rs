use std::ops::Range;

use y_octo::{TextAttributes, TextDeltaOp, TextInsert};

use super::PageDocSession;
use crate::DocResult;

struct Span<'a> {
    end: usize,
    embeds_before: usize,
    format: &'a Option<TextAttributes>,
    inline_object: bool,
}

impl Span<'_> {
    fn live_offset(&self, visible: usize) -> usize {
        visible + self.embeds_before
    }
}

/// Maps UTF-16 offsets between plain search text and a live Y.Text.
pub struct TextReplacementSpans<'a> {
    spans: Vec<Span<'a>>,
    surrogate_interiors: Vec<usize>,
    live_len: usize,
}

impl<'a> TextReplacementSpans<'a> {
    pub fn new(delta: &'a [TextDeltaOp], mut source: &str) -> Option<Self> {
        let mut end = 0;
        let mut embeds_before = 0;
        let mut spans = Vec::with_capacity(delta.len());
        let mut surrogate_interiors = Vec::new();
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                return None;
            };
            match insert {
                TextInsert::Text(text) => {
                    source = source.strip_prefix(text.as_str())?;
                    for ch in text.chars() {
                        if ch.len_utf16() == 2 {
                            surrogate_interiors.push(end + 1);
                        }
                        end += ch.len_utf16();
                    }
                    let inline_object = text.contains('\u{fffc}')
                        || format.as_ref().is_some_and(|attrs| {
                            attrs.contains_key("reference") || attrs.contains_key("latex")
                        });
                    spans.push(Span {
                        end,
                        embeds_before,
                        format,
                        inline_object,
                    });
                }
                // The Page search string omits these items. Crossing one still
                // means crossing a Y.Text run, and later runs need its live length.
                TextInsert::Embed(values) => embeds_before += values.len(),
            }
        }
        source.is_empty().then_some(Self {
            spans,
            surrogate_interiors,
            live_len: end + embeds_before,
        })
    }

    /// Resolve a nonempty search match. Exclude embeds adjacent to its endpoints.
    pub fn live_range(&self, visible: Range<usize>) -> Option<Range<usize>> {
        if visible.is_empty() {
            return None;
        }
        let start = self.spans.partition_point(|span| span.end <= visible.start);
        let end = self.spans.partition_point(|span| span.end < visible.end);
        Some(
            self.spans.get(start)?.live_offset(visible.start)
                ..self.spans.get(end)?.live_offset(visible.end),
        )
    }

    /// Project a live Y.Text range onto the plain text. Embeds have no plain width.
    pub fn visible_range(&self, live: Range<usize>) -> Option<Range<usize>> {
        let visible_offset = |offset| {
            if offset > self.live_len {
                return None;
            }
            let index = self
                .spans
                .partition_point(|span| span.live_offset(span.end) < offset);
            let previous_end = index
                .checked_sub(1)
                .and_then(|previous| self.spans.get(previous))
                .map_or(0, |span| span.end);
            Some(self.spans.get(index).map_or(previous_end, |span| {
                offset.saturating_sub(span.embeds_before).max(previous_end)
            }))
        };
        Some(visible_offset(live.start)?..visible_offset(live.end)?)
    }

    /// Return a splice only when both endpoints bound full scalars in a single text run.
    pub fn splice(&self, range: Range<usize>, replacement: &str) -> Option<Vec<TextDeltaOp>> {
        let mut delta = Vec::new();
        let mut cursor = 0;
        self.append_splice(&range, replacement, &mut cursor, &mut delta)
            .then_some(delta)
    }

    /// Build one delta for ascending, non-overlapping UTF-16 ranges in the original text.
    /// Keep only the ranges that the delta replaces.
    pub fn splice_many(
        &self,
        ranges: &mut Vec<Range<usize>>,
        replacement: &str,
    ) -> Vec<TextDeltaOp> {
        let mut delta = Vec::new();
        let mut cursor = 0;
        ranges.retain(|range| self.append_splice(range, replacement, &mut cursor, &mut delta));
        delta
    }

    fn append_splice(
        &self,
        range: &Range<usize>,
        replacement: &str,
        cursor: &mut usize,
        delta: &mut Vec<TextDeltaOp>,
    ) -> bool {
        let index = self.spans.partition_point(|span| span.end <= range.start);
        let Some(span) = self.spans.get(index) else {
            return false;
        };
        let start = span.live_offset(range.start);
        if start < *cursor
            || span.inline_object
            || range.is_empty()
            || range.end > span.end
            || self.surrogate_interiors.binary_search(&range.start).is_ok()
            || self.surrogate_interiors.binary_search(&range.end).is_ok()
        {
            return false;
        }
        delta.push(TextDeltaOp::Retain {
            retain: (start - *cursor) as u64,
            format: None,
        });
        delta.push(TextDeltaOp::Delete {
            delete: range.len() as u64,
        });
        if !replacement.is_empty() {
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(replacement.into()),
                format: span.format.clone(),
            });
        }
        *cursor = span.live_offset(range.end);
        true
    }
}

impl PageDocSession {
    /// Read the live text runs for offset conversion.
    pub fn editable_text_delta(&self, id: &str) -> DocResult<Vec<TextDeltaOp>> {
        let target = self.editable_text_target(id)?;
        Ok(self.session.read_text_delta(&target)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y_octo::Any;

    #[test]
    fn splice_many_emits_relative_retains_for_valid_original_ranges() {
        let text = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };
        let retain = |retain| TextDeltaOp::Retain {
            retain,
            format: None,
        };
        let bold = Some(TextAttributes::from([("bold".into(), Any::True)]));
        let italic = Some(TextAttributes::from([("italic".into(), Any::True)]));
        let embed = TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        };
        let source = [
            embed.clone(),
            text("😀ab", bold.clone()),
            embed,
            text("cd", italic.clone()),
            text("\u{fffc}", None),
            text("ef", None),
        ];
        let spans = TextReplacementSpans::new(&source, "😀abcd\u{fffc}ef").unwrap();
        let mut ranges = vec![1..2, 2..3, 3..5, 5..6, 6..7, 7..9];
        assert_eq!(
            spans.splice_many(&mut ranges, "x"),
            vec![
                retain(3),
                TextDeltaOp::Delete { delete: 1 },
                text("x", bold),
                retain(3),
                TextDeltaOp::Delete { delete: 1 },
                text("x", italic),
                retain(1),
                TextDeltaOp::Delete { delete: 2 },
                text("x", None),
            ]
        );
        assert_eq!(ranges, [2..3, 5..6, 7..9]);
    }

    #[test]
    fn splice_preserves_marks_and_maps_offsets_around_inline_objects() {
        let text = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };
        let style = TextAttributes::from([("bold".into(), Any::True)]);
        let delta = [
            text("Ꭰ😀", Some(style.clone())),
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::Null]),
                format: None,
            },
            text("cd", Some(style.clone())),
            text(
                " ",
                Some(TextAttributes::from([("reference".into(), Any::True)])),
            ),
            text(
                " ",
                Some(TextAttributes::from([("latex".into(), Any::True)])),
            ),
            text("ef", None),
            text("g", Some(style.clone())),
        ];
        let spans = TextReplacementSpans::new(&delta, "Ꭰ😀cd  efg").unwrap();
        assert_eq!(spans.live_range(0..3), Some(0..3));
        assert_eq!(spans.live_range(3..5), Some(4..6));
        assert_eq!(spans.live_range(0..5), Some(0..6));
        assert_eq!(spans.visible_range(3..4), Some(3..3));
        assert_eq!(spans.visible_range(4..6), Some(3..5));
        assert_eq!(spans.visible_range(0..12), None);
        assert_eq!(
            spans.splice(3..5, "ok"),
            Some(vec![
                TextDeltaOp::Retain {
                    retain: 4,
                    format: None
                },
                TextDeltaOp::Delete { delete: 2 },
                text("ok", Some(style)),
            ])
        );
        for range in [2..3, 1..2, 1..4, 5..6, 6..7, 8..10] {
            assert_eq!(spans.splice(range, "skip"), None);
        }
    }
}
