use std::ops::Range;

use y_octo::{TextAttributes, TextDeltaOp, TextInsert};

struct Span<'a> {
    end: usize,
    embeds_before: usize,
    format: &'a Option<TextAttributes>,
    inline_object: bool,
}

/// Maps search offsets in the rendered text to UTF-16 positions in a live Y.Text.
pub struct TextReplacementSpans<'a> {
    spans: Vec<Span<'a>>,
    surrogate_interiors: Vec<usize>,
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
        })
    }

    /// Return a splice only when both endpoints bound full scalars in a single text run.
    pub fn splice(&self, range: Range<usize>, replacement: &str) -> Option<Vec<TextDeltaOp>> {
        let index = self.spans.partition_point(|span| span.end <= range.start);
        let span = self.spans.get(index)?;
        if span.inline_object
            || range.is_empty()
            || range.end > span.end
            || self.surrogate_interiors.binary_search(&range.start).is_ok()
            || self.surrogate_interiors.binary_search(&range.end).is_ok()
        {
            return None;
        }
        let mut delta = vec![
            TextDeltaOp::Retain {
                retain: (range.start + span.embeds_before) as u64,
                format: None,
            },
            TextDeltaOp::Delete {
                delete: range.len() as u64,
            },
        ];
        if !replacement.is_empty() {
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(replacement.into()),
                format: span.format.clone(),
            });
        }
        Some(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y_octo::Any;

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
