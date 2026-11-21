use std::ops::Range;

use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{PageCommit, PageDocSession};
use crate::{DocError, DocResult};

/// Normalize text for single-line fields by replacing `\r\n`, `\r`, and `\n` with spaces.
pub fn normalize_single_line_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// Normalize `\r\n`, `\r`, and `\n` to spaces across a sequence of `TextDeltaOp` inserts,
/// collapsing a `\r` at the end of one text op followed by `\n` at the start of the next text op
/// into a single space while preserving each op's `format`.
pub fn sanitize_single_line_delta(delta: Vec<TextDeltaOp>) -> Vec<TextDeltaOp> {
    let mut out = Vec::with_capacity(delta.len());
    let mut prev_cr = false;
    for op in delta {
        match op {
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                format,
            } => {
                if !prev_cr && !s.contains(['\n', '\r']) {
                    out.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(s),
                        format,
                    });
                    continue;
                }
                let mut clean = String::with_capacity(s.len());
                for ch in s.chars() {
                    match ch {
                        '\r' => {
                            clean.push(' ');
                            prev_cr = true;
                        }
                        '\n' => {
                            if prev_cr {
                                prev_cr = false;
                            } else {
                                clean.push(' ');
                            }
                        }
                        other => {
                            prev_cr = false;
                            clean.push(other);
                        }
                    }
                }
                if !clean.is_empty() {
                    out.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(clean),
                        format,
                    });
                }
            }
            other => {
                prev_cr = false;
                out.push(other);
            }
        }
    }
    out
}

/// Return the concatenated plain text and UTF-16 length (counting embeds) of a delta.
pub fn delta_plain_and_utf16_len(delta: &[TextDeltaOp]) -> (String, u64) {
    let mut plain = String::new();
    let mut len = 0u64;
    for op in delta {
        if let TextDeltaOp::Insert { insert, .. } = op {
            match insert {
                TextInsert::Text(s) => {
                    plain.push_str(s);
                    len += s.encode_utf16().count() as u64;
                }
                TextInsert::Embed(values) => {
                    len += values.len() as u64;
                }
            }
        }
    }
    (plain, len)
}

const INLINE_OBJECT_ATTR_KEYS: [&str; 4] = ["reference", "latex", "footnote", "mention"];

/// Return whether `attrs` marks a BlockSuite inline embed object (`reference`, `latex`,
/// `footnote`, or `mention`) rather than a character-level text mark.
pub fn is_inline_object_attrs(attrs: &TextAttributes) -> bool {
    INLINE_OBJECT_ATTR_KEYS.iter().any(|key| {
        attrs
            .get(*key)
            .is_some_and(|value| !matches!(value, Any::Null | Any::False))
    })
}

/// Return whether a `Y.Text` insert op represents an atomic inline object (`TextInsert::Embed`,
/// `\u{fffc}`, or an inline object attribute) that must not be split or inherit attributes.
pub fn is_inline_object_run(insert: &TextInsert, format: Option<&TextAttributes>) -> bool {
    match insert {
        TextInsert::Embed(_) => true,
        TextInsert::Text(text) => {
            text.contains('\u{fffc}') || format.is_some_and(is_inline_object_attrs)
        }
    }
}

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
    source: &'a str,
    spans: Vec<Span<'a>>,
    surrogate_interiors: Vec<usize>,
    live_len: usize,
}

impl<'a> TextReplacementSpans<'a> {
    pub fn new(delta: &'a [TextDeltaOp], source: &'a str) -> Option<Self> {
        let mut rest = source;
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
                    rest = rest.strip_prefix(text.as_str())?;
                    // A run with inline object marks is one object. In other runs, each
                    // U+FFFC is an object of its own, and the text around it stays editable.
                    let object_run = format.as_ref().is_some_and(is_inline_object_attrs);
                    let mut piece = None;
                    for ch in text.chars() {
                        let object = object_run || ch == '\u{fffc}';
                        if let Some(inline_object) = piece
                            && (inline_object != object || (object && !object_run))
                        {
                            spans.push(Span {
                                end,
                                embeds_before,
                                format,
                                inline_object,
                            });
                        }
                        if ch.len_utf16() == 2 {
                            surrogate_interiors.push(end + 1);
                        }
                        end += ch.len_utf16();
                        piece = Some(object);
                    }
                    if let Some(inline_object) = piece {
                        spans.push(Span {
                            end,
                            embeds_before,
                            format,
                            inline_object,
                        });
                    }
                }
                // The Page search string omits these items. Crossing one still
                // means crossing a Y.Text run, and later runs need its live length.
                TextInsert::Embed(values) => embeds_before += values.len(),
            }
        }
        rest.is_empty().then_some(Self {
            source,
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

    /// Build one minimal delta for ascending, non-overlapping UTF-16 edits, failing
    /// all-or-nothing if any sub-range is invalid, splits a surrogate pair, or crosses an
    /// inline object. After full-range validation, trims common Unicode scalar affixes.
    pub fn try_splice_many(&self, edits: &[(Range<usize>, &str)]) -> DocResult<Vec<TextDeltaOp>> {
        let visible_len = self.spans.last().map_or(0, |span| span.end);
        let mut delta = Vec::new();
        let mut cursor = 0;
        let mut prev_end = 0;
        let mut prev_empty = false;
        let mut has_prev = false;
        let mut utf16_cur = 0;
        let mut byte_cur = 0;
        for (range, replacement) in edits {
            if range.start > range.end || range.end > visible_len {
                return Err(DocError::InvalidState(
                    "text splice range out of bounds".into(),
                ));
            }
            if has_prev && (range.start < prev_end || (prev_empty && range.start == prev_end)) {
                return Err(DocError::InvalidState(
                    "text splice ranges must be ascending and non-overlapping".into(),
                ));
            }
            if self.surrogate_interiors.binary_search(&range.start).is_ok()
                || self.surrogate_interiors.binary_search(&range.end).is_ok()
            {
                return Err(DocError::InvalidState(
                    "text splice range splits a surrogate pair".into(),
                ));
            }
            if range.is_empty() {
                let (live_pos, format) = self.insert_point(range.start)?;
                if !replacement.is_empty() {
                    if live_pos > cursor {
                        delta.push(TextDeltaOp::Retain {
                            retain: (live_pos - cursor) as u64,
                            format: None,
                        });
                    }
                    delta.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text((*replacement).into()),
                        format,
                    });
                    cursor = live_pos;
                }
            } else {
                let orig_start_idx = self.spans.partition_point(|span| span.end <= range.start);
                let orig_end_idx = self.spans.partition_point(|span| span.end < range.end);
                let base_embeds = self.spans[orig_start_idx].embeds_before;
                for span in &self.spans[orig_start_idx..=orig_end_idx] {
                    if span.inline_object || span.embeds_before != base_embeds {
                        return Err(DocError::InvalidState(
                            "text splice crosses an inline object".into(),
                        ));
                    }
                }

                advance_utf16(self.source, &mut utf16_cur, &mut byte_cur, range.start)?;
                let byte_start = byte_cur;
                advance_utf16(self.source, &mut utf16_cur, &mut byte_cur, range.end)?;
                let old_slice = self.source.get(byte_start..byte_cur).ok_or_else(|| {
                    DocError::InvalidState("text splice UTF-16 slice out of bounds".into())
                })?;
                let (prefix_utf16, suffix_utf16, trimmed_new) =
                    trim_common_affixes(old_slice, replacement);
                let trimmed_range = (range.start + prefix_utf16)..(range.end - suffix_utf16);

                if trimmed_range.is_empty() {
                    if !trimmed_new.is_empty() {
                        let (mut live_pos, mut format) = self.insert_point(trimmed_range.start)?;
                        // Keep insertions from a range after an inline embed past that embed,
                        // and clear marks across the embed boundary.
                        let min_live_pos =
                            self.spans[orig_start_idx].live_offset(trimmed_range.start);
                        if live_pos < min_live_pos {
                            live_pos = min_live_pos;
                            format = None;
                        }
                        if live_pos > cursor {
                            delta.push(TextDeltaOp::Retain {
                                retain: (live_pos - cursor) as u64,
                                format: None,
                            });
                        }
                        delta.push(TextDeltaOp::Insert {
                            insert: TextInsert::Text(trimmed_new.into()),
                            format,
                        });
                        cursor = live_pos;
                    }
                } else {
                    let start_idx = self
                        .spans
                        .partition_point(|span| span.end <= trimmed_range.start);
                    let end_idx = self
                        .spans
                        .partition_point(|span| span.end < trimmed_range.end);
                    let live_start = self.spans[start_idx].live_offset(trimmed_range.start);
                    if live_start > cursor {
                        delta.push(TextDeltaOp::Retain {
                            retain: (live_start - cursor) as u64,
                            format: None,
                        });
                    }
                    delta.push(TextDeltaOp::Delete {
                        delete: trimmed_range.len() as u64,
                    });
                    if !trimmed_new.is_empty() {
                        delta.push(TextDeltaOp::Insert {
                            insert: TextInsert::Text(trimmed_new.into()),
                            format: self.spans[start_idx].format.clone(),
                        });
                    }
                    cursor = self.spans[end_idx].live_offset(trimmed_range.end);
                }
            }
            prev_end = range.end;
            prev_empty = range.is_empty();
            has_prev = true;
        }
        Ok(delta)
    }

    /// Build one minimal delta for a single UTF-16 splice, failing if the range is out of
    /// bounds, splits a surrogate pair, or crosses an inline object.
    pub fn try_splice(
        &self,
        range: Range<usize>,
        replacement: &str,
    ) -> DocResult<Vec<TextDeltaOp>> {
        self.try_splice_many(&[(range, replacement)])
    }

    fn insert_point(&self, pos: usize) -> DocResult<(usize, Option<TextAttributes>)> {
        if pos == 0 {
            let live_pos = self.spans.first().map_or(0, |span| span.live_offset(0));
            return Ok((live_pos, None));
        }
        // Trailing embeds add no span entry, so `pos == visible_len` selects the last text span
        // before any trailing embed (`"hello" -> "hello world"` stays contiguous).
        let index = self.spans.partition_point(|span| span.end < pos);
        let span = &self.spans[index];
        if pos < span.end && span.inline_object {
            return Err(DocError::InvalidState(
                "text splice enters an inline object".into(),
            ));
        }
        let live_pos = span.live_offset(pos);
        let format = if span.inline_object {
            None
        } else if pos == span.end {
            span.format.as_ref().and_then(|attrs| {
                let mut marks = attrs.clone();
                marks.remove("code");
                marks.remove("link");
                (!marks.is_empty()).then_some(marks)
            })
        } else {
            span.format.clone()
        };
        Ok((live_pos, format))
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

    /// Apply ascending, non-overlapping UTF-16 text splices to a block's editable text
    /// (`prop:title` or `prop:text`) all-or-nothing, returning `Err` if any sub-range is
    /// out of bounds, splits a surrogate pair, or crosses an inline object.
    pub fn splice_editable_text(
        &mut self,
        id: &str,
        edits: &[(Range<usize>, &str)],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let (prop_key, target) = self.editable_text_key_and_target(id)?;
        let delta = self.session.read_text_delta(&target)?;
        let plain = plain_text_from_insert_delta(&delta)?;
        let spans = TextReplacementSpans::new(&delta, &plain).ok_or_else(|| {
            DocError::InvalidState("editable text contains non-insert ops".into())
        })?;
        let ops = spans.try_splice_many(edits)?;
        if ops.is_empty() {
            return Ok(None);
        }
        self.apply_text_delta(id, prop_key, &ops, now_ms)
    }
}

fn plain_text_from_insert_delta(delta: &[TextDeltaOp]) -> DocResult<String> {
    let mut plain = String::new();
    for op in delta {
        let TextDeltaOp::Insert { insert, .. } = op else {
            return Err(DocError::InvalidState(
                "editable text contains non-insert ops".into(),
            ));
        };
        if let TextInsert::Text(text) = insert {
            plain.push_str(text);
        }
    }
    Ok(plain)
}

fn advance_utf16(
    text: &str,
    utf16_cur: &mut usize,
    byte_cur: &mut usize,
    target: usize,
) -> DocResult {
    while *utf16_cur < target {
        let ch = text
            .get(*byte_cur..)
            .and_then(|rest| rest.chars().next())
            .ok_or_else(|| {
                DocError::InvalidState("text splice UTF-16 offset out of bounds".into())
            })?;
        *utf16_cur += ch.len_utf16();
        *byte_cur += ch.len_utf8();
    }
    Ok(())
}

fn trim_common_affixes<'b>(old: &str, new: &'b str) -> (usize, usize, &'b str) {
    let mut prefix_bytes = 0usize;
    let mut prefix_utf16 = 0usize;
    for (a, b) in old.chars().zip(new.chars()) {
        if a != b {
            break;
        }
        prefix_bytes += a.len_utf8();
        prefix_utf16 += a.len_utf16();
    }
    let old_tail = &old[prefix_bytes..];
    let new_tail = &new[prefix_bytes..];
    let mut suffix_bytes = 0usize;
    let mut suffix_utf16 = 0usize;
    for (a, b) in old_tail.chars().rev().zip(new_tail.chars().rev()) {
        if a != b {
            break;
        }
        suffix_bytes += a.len_utf8();
        suffix_utf16 += a.len_utf16();
    }
    let trimmed_new = &new_tail[..new_tail.len() - suffix_bytes];
    (prefix_utf16, suffix_utf16, trimmed_new)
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

    #[test]
    fn inline_object_predicate_protects_all_embed_types_and_prevents_attribute_leak() {
        use crate::session::insertion_marks_at;

        let text = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };
        let obj_attrs = |key: &str| {
            let mut attrs = TextAttributes::from([
                ("bold".into(), Any::True),
                (
                    key.into(),
                    Any::Object(Box::new(
                        [("type".into(), Any::String(key.into()))]
                            .into_iter()
                            .collect(),
                    )),
                ),
            ]);
            if key == "latex" {
                attrs.insert(key.into(), Any::String("x^2".into()));
            }
            attrs
        };

        let cases = [
            ("reference", obj_attrs("reference")),
            ("latex", obj_attrs("latex")),
            ("footnote", obj_attrs("footnote")),
            ("mention", obj_attrs("mention")),
        ];
        for (name, attrs) in cases {
            assert!(is_inline_object_attrs(&attrs), "{name}");
            let delta = [
                text(
                    "ab",
                    Some(TextAttributes::from([("italic".into(), Any::True)])),
                ),
                text(" ", Some(attrs)),
                text("cd", None),
            ];
            let spans = TextReplacementSpans::new(&delta, "ab cd").unwrap();
            assert_eq!(spans.splice(2..3, "X"), None, "{name} single-unit splice");
            assert_eq!(spans.splice(1..4, "X"), None, "{name} spanning splice");
            assert!(
                spans.try_splice(2..3, "X").is_err(),
                "{name} try_splice on object"
            );
            assert!(
                spans.try_splice(1..4, "X").is_err(),
                "{name} try_splice crossing object"
            );
            assert!(
                spans.try_splice_many(&[(0..2, "AB"), (2..3, "X")]).is_err(),
                "{name} all-or-nothing rejects partial invalid subrange"
            );
            assert_eq!(
                spans
                    .try_splice_many(&[(0..2, "AB"), (3..5, "CD")])
                    .unwrap(),
                vec![
                    TextDeltaOp::Delete { delete: 2 },
                    text(
                        "AB",
                        Some(TextAttributes::from([("italic".into(), Any::True)]))
                    ),
                    TextDeltaOp::Retain {
                        retain: 1,
                        format: None,
                    },
                    TextDeltaOp::Delete { delete: 2 },
                    text("CD", None),
                ],
                "{name} untouched while flanking text splices"
            );
            assert!(
                insertion_marks_at(&delta, 3).is_empty(),
                "{name} must not leak attributes to subsequent typing"
            );
        }

        // Plain U+FFFC and TextInsert::Embed must also block attribute inheritance and splicing.
        let replacement_char_delta = [
            text(
                "\u{fffc}",
                Some(TextAttributes::from([("bold".into(), Any::True)])),
            ),
            text("tail", None),
        ];
        assert!(insertion_marks_at(&replacement_char_delta, 1).is_empty());
        // In an unmarked run, U+FFFC is one object: text after it inherits nothing, and text
        // before it ends the run, so `code` and `link` stop there.
        let bold_code =
            TextAttributes::from([("bold".into(), Any::True), ("code".into(), Any::True)]);
        let bold = TextAttributes::from([("bold".into(), Any::True)]);
        let mixed = [text("ab\u{fffc}cd", Some(bold_code.clone()))];
        for (offset, expected) in [(1, &bold_code), (2, &bold), (4, &bold_code), (5, &bold)] {
            assert_eq!(
                &insertion_marks_at(&mixed, offset),
                expected,
                "offset {offset}"
            );
        }
        assert!(insertion_marks_at(&mixed, 3).is_empty());
        let spans = TextReplacementSpans::new(&replacement_char_delta, "\u{fffc}tail").unwrap();
        assert!(spans.try_splice(0..1, "x").is_err());

        let embed_delta = [
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::True]),
                format: Some(TextAttributes::from([("bold".into(), Any::True)])),
            },
            text("tail", None),
        ];
        assert!(insertion_marks_at(&embed_delta, 1).is_empty());
        assert!(!is_inline_object_attrs(&TextAttributes::from([
            ("bold".into(), Any::True),
            ("footnote".into(), Any::Null),
            ("mention".into(), Any::False),
        ])));
    }

    #[test]
    fn splice_editable_text_is_all_or_nothing_across_inline_objects_and_surrogates() -> DocResult {
        use crate::schema::{BlockSpec, ParagraphType};

        let mut page = PageDocSession::new("doc:splice-helper", 11)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            0,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            2,
        )?;

        let insert = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };
        let footnote = TextAttributes::from([(
            "footnote".into(),
            Any::Object(Box::new(
                [("label".into(), Any::String("1".into()))]
                    .into_iter()
                    .collect(),
            )),
        )]);
        let mention = TextAttributes::from([(
            "mention".into(),
            Any::Object(Box::new(
                [("member".into(), Any::String("u1".into()))]
                    .into_iter()
                    .collect(),
            )),
        )]);
        page.apply_text_delta(
            "p1",
            "prop:text",
            &[
                insert("hi😀", None),
                insert(" ", Some(footnote)),
                insert(
                    "mid",
                    Some(TextAttributes::from([("bold".into(), Any::True)])),
                ),
                insert(" ", Some(mention)),
                insert("end", None),
            ],
            3,
        )?;

        let before = page.encode_state_vector_v1()?;
        let invalid_cases: [&[(Range<usize>, &str)]; 7] = [
            &[(4..5, "x")],
            &[(3..6, "x")],
            &[(7..10, "x")],
            &[(8..9, "x")],
            &[(2..3, "x")],
            &[(0..2, "HI"), (4..5, "x")],
            &[(5..8, "M"), (2..4, "x")],
        ];
        for edits in invalid_cases {
            assert!(
                page.splice_editable_text("p1", edits, 10).is_err(),
                "expected Err for {edits:?}"
            );
            assert_eq!(
                page.encode_state_vector_v1()?,
                before,
                "failed splice must leave CRDT untouched for {edits:?}"
            );
        }

        // Valid multi-range minimal splice preserves footnote, mention, and surrogate pair.
        let commit = page.splice_editable_text("p1", &[(0..2, "yo"), (9..12, "FIN")], 20)?;
        assert!(commit.is_some());
        let (rich, _) = page.read_editable_text("p1")?;
        assert_eq!(rich.plain, "yo😀 mid FIN");
        assert!(
            rich.delta
                .iter()
                .any(|op| matches!(op, TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key("footnote")))
        );
        assert!(
            rich.delta
                .iter()
                .any(|op| matches!(op, TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key("mention")))
        );
        Ok(())
    }

    #[test]
    fn try_splice_trims_common_affixes_preserving_inline_formats_and_skips_noops() -> DocResult {
        use crate::schema::{BlockSpec, ParagraphType};

        let bold = TextAttributes::from([("bold".into(), Any::True)]);
        let link =
            TextAttributes::from([("link".into(), Any::String("https://affine.pro".into()))]);
        let text = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };

        // 1. Cross-format context replacement preserves untouched prefix/suffix marks.
        let cross_delta = [
            text("hello ", Some(bold.clone())),
            text("world", Some(link.clone())),
        ];
        let spans = TextReplacementSpans::new(&cross_delta, "hello world").unwrap();
        let format_cases = [
            (
                "replace suffix inside link",
                0..11,
                "hello earth",
                vec![
                    TextDeltaOp::Retain {
                        retain: 6,
                        format: None,
                    },
                    TextDeltaOp::Delete { delete: 5 },
                    text("earth", Some(link.clone())),
                ],
            ),
            (
                "replace middle inside bold",
                0..11,
                "hi world",
                vec![
                    TextDeltaOp::Retain {
                        retain: 1,
                        format: None,
                    },
                    TextDeltaOp::Delete { delete: 4 },
                    text("i", Some(bold.clone())),
                ],
            ),
            (
                "identical text emits empty delta",
                0..11,
                "hello world",
                Vec::new(),
            ),
        ];
        for (name, range, replacement, expected) in format_cases {
            assert_eq!(
                spans.try_splice(range, replacement).unwrap(),
                expected,
                "{name}"
            );
        }

        // 2. Identical splice on PageDocSession writes 0 CRDT ops and 0 Undo steps.
        let mut page = PageDocSession::new("doc:noop-splice", 19)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            0,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            2,
        )?;
        page.apply_text_delta(
            "p1",
            "prop:text",
            &[
                text("hello ", Some(bold.clone())),
                text("world", Some(link.clone())),
            ],
            3,
        )?;
        page.stop_capturing()?;
        // Clear undo stack expectation by checking delta against a fresh baseline after apply.
        let mut fresh = PageDocSession::new("doc:noop-splice-2", 21)?;
        fresh.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let sv_before = fresh.encode_state_vector_v1()?;
        let noop_cases: [(&str, &[(Range<usize>, &str)]); 2] = [
            ("full identical range", &[(0..11, "hello world")]),
            (
                "split identical ranges",
                &[(0..6, "hello "), (6..11, "world")],
            ),
        ];
        for (name, edits) in noop_cases {
            let commit = fresh.splice_editable_text("p1", edits, 10)?;
            assert!(commit.is_none(), "{name}: expected Ok(None)");
            assert_eq!(
                fresh.encode_state_vector_v1()?,
                sv_before,
                "{name}: expected 0 CRDT writes"
            );
            assert!(!fresh.can_undo(), "{name}: expected 0 Undo steps");
        }

        // 3. Nonempty ranges that trim down to pure insertions follow insert_point boundary rules
        //    without leaking right-hand link/code marks, and preserve trailing-embed placement.
        let code = TextAttributes::from([("code".into(), Any::True)]);
        let italic = TextAttributes::from([("italic".into(), Any::True)]);
        let embed_prefix_delta = [
            text("ab", Some(italic.clone())),
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::Null]),
                format: None,
            },
            text("foo", Some(bold.clone())),
        ];
        let code_delta = [text("foo", Some(code.clone()))];
        let bold_delta = [text("foo", Some(bold.clone()))];
        let visit_link_delta = [
            text("visit ", None),
            text("example.com", Some(link.clone())),
        ];
        let visit_code_delta = [
            text("visit ", None),
            text("example.com", Some(code.clone())),
        ];
        let trailing_embed_delta = [
            text("hello", None),
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::Null]),
                format: None,
            },
        ];
        let trimmed_insert_cases: [(
            &str,
            &[TextDeltaOp],
            &str,
            Range<usize>,
            &str,
            Vec<TextDeltaOp>,
        ); 9] = [
            (
                "trimmed pure insert after embed stays past embed without leaking marks",
                &embed_prefix_delta,
                "abfoo",
                2..5,
                "barfoo",
                vec![
                    TextDeltaOp::Retain {
                        retain: 3,
                        format: None,
                    },
                    text("bar", None),
                ],
            ),
            (
                "trimmed pure insert before embed stays before embed and keeps left italic",
                &embed_prefix_delta,
                "abfoo",
                0..2,
                "abbar",
                vec![
                    TextDeltaOp::Retain {
                        retain: 2,
                        format: None,
                    },
                    text("bar", Some(italic)),
                ],
            ),
            (
                "trimmed pure insert at end of code span exits code mark",
                &code_delta,
                "foo",
                0..3,
                "foobar",
                vec![
                    TextDeltaOp::Retain {
                        retain: 3,
                        format: None,
                    },
                    text("bar", None),
                ],
            ),
            (
                "trimmed pure insert at start of bold span inherits no mark at offset 0",
                &bold_delta,
                "foo",
                0..3,
                "barfoo",
                vec![text("bar", None)],
            ),
            (
                "trimmed pure insert at end of bold span keeps bold mark",
                &bold_delta,
                "foo",
                0..3,
                "foobar",
                vec![
                    TextDeltaOp::Retain {
                        retain: 3,
                        format: None,
                    },
                    text("bar", Some(bold)),
                ],
            ),
            (
                "trimmed pure insert before link span does not leak link mark",
                &visit_link_delta,
                "visit example.com",
                0..17,
                "visit my example.com",
                vec![
                    TextDeltaOp::Retain {
                        retain: 6,
                        format: None,
                    },
                    text("my ", None),
                ],
            ),
            (
                "trimmed pure insert before code span does not leak code mark",
                &visit_code_delta,
                "visit example.com",
                0..17,
                "visit my example.com",
                vec![
                    TextDeltaOp::Retain {
                        retain: 6,
                        format: None,
                    },
                    text("my ", None),
                ],
            ),
            (
                "trimmed append before trailing embed stays before embed",
                &trailing_embed_delta,
                "hello",
                0..5,
                "hello world",
                vec![
                    TextDeltaOp::Retain {
                        retain: 5,
                        format: None,
                    },
                    text(" world", None),
                ],
            ),
            (
                "empty-range insert at visible_len stays before trailing embed",
                &trailing_embed_delta,
                "hello",
                5..5,
                " world",
                vec![
                    TextDeltaOp::Retain {
                        retain: 5,
                        format: None,
                    },
                    text(" world", None),
                ],
            ),
        ];
        for (name, delta, plain, range, replacement, expected) in trimmed_insert_cases {
            let spans = TextReplacementSpans::new(delta, plain).unwrap();
            assert_eq!(spans.try_splice(range, replacement)?, expected, "{name}");
        }

        // 4. Single-pass plain text extraction matches read_text_string across embeds and U+FFFC.
        let mut embed_page = PageDocSession::new("doc:embed-plain-splice", 23)?;
        embed_page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            0,
        )?;
        embed_page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        embed_page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            2,
        )?;
        embed_page.apply_text_delta(
            "p1",
            "prop:text",
            &[
                text("hello", None),
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::Null]),
                    format: None,
                },
            ],
            3,
        )?;
        let commit = embed_page.splice_editable_text("p1", &[(0..5, "hello world")], 4)?;
        assert!(commit.is_some());
        let (rich, _) = embed_page.read_editable_text("p1")?;
        assert_eq!(rich.plain, "hello world");
        assert_eq!(
            rich.delta,
            vec![
                text("hello world", None),
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::Null]),
                    format: None,
                },
            ]
        );
        Ok(())
    }

    /// One UTF-16 code unit of a text run, or one embed item, with its marks.
    #[derive(Clone, Debug, PartialEq)]
    enum Unit {
        Code(u16, Option<TextAttributes>),
        Embed(Any, Option<TextAttributes>),
    }

    fn units_of(delta: &[TextDeltaOp]) -> Vec<Unit> {
        let mut units = Vec::new();
        for op in delta {
            let TextDeltaOp::Insert { insert, format } = op else {
                panic!("non-insert op in a read delta: {op:?}");
            };
            let format = format.clone().filter(|attrs| !attrs.is_empty());
            match insert {
                TextInsert::Text(text) => units.extend(
                    text.encode_utf16()
                        .map(|code| Unit::Code(code, format.clone())),
                ),
                TextInsert::Embed(values) => units.extend(
                    values
                        .iter()
                        .map(|value| Unit::Embed(value.clone(), format.clone())),
                ),
            }
        }
        units
    }

    /// Naive reference model: apply UTF-16 splices to a flat unit list, or reject the batch.
    /// Each U+FFFC and each run of equal inline object marks is one atomic object.
    fn reference_splice(units: &[Unit], edits: &[(Range<usize>, String)]) -> Option<Vec<Unit>> {
        let visible: Vec<usize> = (0..units.len())
            .filter(|&i| matches!(units[i], Unit::Code(..)))
            .collect();
        let code = |v: usize| match &units[visible[v]] {
            Unit::Code(code, format) => (*code, format.clone()),
            Unit::Embed(..) => unreachable!(),
        };
        let is_object = |v: usize| {
            let (code, format) = code(v);
            code == 0xfffc || format.as_ref().is_some_and(is_inline_object_attrs)
        };
        let same_object = |left: usize, right: usize| {
            is_object(left)
                && is_object(right)
                && visible[right] == visible[left] + 1
                && code(left).1.as_ref().is_some_and(is_inline_object_attrs)
                && code(left).1 == code(right).1
        };
        let splits_pair =
            |p: usize| p > 0 && p < visible.len() && (0xd800..0xdc00).contains(&code(p - 1).0);
        let mut previous: Option<(usize, bool)> = None;
        for (range, _) in edits {
            if range.start > range.end || range.end > visible.len() {
                return None;
            }
            if let Some((end, empty)) = previous
                && (range.start < end || (empty && range.start == end))
            {
                return None;
            }
            if splits_pair(range.start) || splits_pair(range.end) {
                return None;
            }
            if range.is_empty() {
                let p = range.start;
                if p > 0 && p < visible.len() && same_object(p - 1, p) {
                    return None;
                }
            } else if range.clone().any(is_object)
                || visible[range.end - 1] - visible[range.start] != range.len() - 1
            {
                return None;
            }
            previous = Some((range.end, range.is_empty()));
        }
        let strip_code_and_link = |format: Option<TextAttributes>| {
            format.and_then(|mut attrs| {
                attrs.remove("code");
                attrs.remove("link");
                (!attrs.is_empty()).then_some(attrs)
            })
        };
        // An insertion goes right after the visible unit to its left and takes its marks,
        // except after an object, and without `code` and `link` at the end of a mark run.
        let insertion_at = |p: usize| {
            if p == 0 {
                return (visible.first().copied().unwrap_or(0), None);
            }
            let left = visible[p - 1];
            let format = code(p - 1).1;
            let run_ends = !matches!(
                units.get(left + 1),
                Some(Unit::Code(code, next)) if *next == format && *code != 0xfffc
            );
            let format = if is_object(p - 1) {
                None
            } else if run_ends {
                strip_code_and_link(format)
            } else {
                format
            };
            (left + 1, format)
        };
        let mut out = units.to_vec();
        let insert =
            |out: &mut Vec<Unit>, at: usize, text: &str, format: Option<TextAttributes>| {
                for (i, code) in text.encode_utf16().enumerate() {
                    out.insert(at + i, Unit::Code(code, format.clone()));
                }
            };
        for (range, replacement) in edits.iter().rev() {
            let old: Vec<u16> = range.clone().map(|v| code(v).0).collect();
            let old = String::from_utf16(&old).expect("whole scalars");
            if range.is_empty() {
                if replacement.is_empty() {
                    continue;
                }
                let (at, format) = insertion_at(range.start);
                insert(&mut out, at, replacement, format);
                continue;
            }
            let old_chars: Vec<char> = old.chars().collect();
            let new_chars: Vec<char> = replacement.chars().collect();
            let prefix = old_chars
                .iter()
                .zip(&new_chars)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = old_chars[prefix..]
                .iter()
                .rev()
                .zip(new_chars[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let utf16 = |chars: &[char]| chars.iter().map(|c| c.len_utf16()).sum::<usize>();
            let start = range.start + utf16(&old_chars[..prefix]);
            let end = range.end - utf16(&old_chars[old_chars.len() - suffix..]);
            let text: String = new_chars[prefix..new_chars.len() - suffix].iter().collect();
            if start < end {
                let format = code(start).1;
                out.drain(visible[start]..=visible[end - 1]);
                insert(&mut out, visible[start], &text, format);
            } else if !text.is_empty() {
                // A replacement that trims to an insertion follows the insertion rule, but
                // never moves before an embed in front of the range: there it takes no marks.
                let (at, format) = insertion_at(start);
                let min_at = visible[range.start] + (start - range.start);
                let (at, format) = if at < min_at {
                    (min_at, None)
                } else {
                    (at, format)
                };
                insert(&mut out, at, &text, format);
            }
        }
        Some(out)
    }

    /// Deterministic SplitMix64 stream: no wall clock and no system randomness.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn text(&mut self, max_chars: usize) -> String {
            const CHARS: [char; 9] = ['a', 'b', 'c', ' ', 'é', '中', '😀', '𝔸', '\u{fffc}'];
            (0..self.below(max_chars + 1))
                .map(|_| CHARS[self.below(CHARS.len())])
                .collect()
        }
    }

    fn random_delta(rng: &mut Rng) -> Vec<TextDeltaOp> {
        let attrs = |pairs: &[(&str, Any)]| {
            Some(TextAttributes::from_iter(
                pairs.iter().map(|(k, v)| (k.to_string(), v.clone())),
            ))
        };
        let object = |key: &str, id: usize| {
            let value = Any::Object(Box::new(
                [("id".to_string(), Any::String(format!("{key}-{id}")))]
                    .into_iter()
                    .collect(),
            ));
            attrs(&[(key, value)])
        };
        let marks = [
            None,
            attrs(&[("bold", Any::True)]),
            attrs(&[("bold", Any::True), ("italic", Any::True)]),
            attrs(&[("code", Any::True)]),
            attrs(&[("link", Any::String("https://affine.pro".into()))]),
            attrs(&[
                ("bold", Any::True),
                ("link", Any::String("https://a.b".into())),
            ]),
        ];
        (0..rng.below(7))
            .map(|id| match rng.below(10) {
                0..=5 => TextDeltaOp::Insert {
                    insert: TextInsert::Text(format!("{}{}", rng.text(4), 'x')),
                    format: marks[rng.below(marks.len())].clone(),
                },
                6 | 7 => {
                    let key = INLINE_OBJECT_ATTR_KEYS[rng.below(INLINE_OBJECT_ATTR_KEYS.len())];
                    let text = [" ", "\u{fffc}", "ab", "\u{fffc}a"][rng.below(4)];
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(text.into()),
                        format: object(key, id),
                    }
                }
                _ => TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::String(format!("embed-{id}"))]),
                    format: marks[rng.below(2)].clone(),
                },
            })
            .collect()
    }

    fn random_edits(rng: &mut Rng, plain: &[u16]) -> Vec<(Range<usize>, String)> {
        let len = plain.len();
        let count = 1 + rng.below(4);
        let mut points: Vec<usize> = (0..count * 2).map(|_| rng.below(len + 2)).collect();
        if rng.below(4) != 0 {
            points.sort_unstable();
        }
        points
            .chunks(2)
            .map(|pair| {
                let mut range = pair[0]..pair[1];
                if rng.below(4) == 0 {
                    range.end = range.start;
                }
                let replacement = match (rng.below(3), plain.get(range.clone())) {
                    // Change one character of the old text, so trimming keeps the affixes.
                    (0, Some(old)) if !old.is_empty() => {
                        let mut old = String::from_utf16_lossy(old);
                        let at = old
                            .char_indices()
                            .map(|(i, _)| i)
                            .nth(rng.below(old.chars().count()))
                            .unwrap_or(0);
                        old.insert_str(at, &rng.text(2));
                        old
                    }
                    (1, Some(old)) => String::from_utf16_lossy(old),
                    _ => rng.text(4),
                };
                (range, replacement)
            })
            .collect()
    }

    #[test]
    fn try_splice_many_matches_utf16_reference_model_and_undo_for_fixed_seeds() -> DocResult {
        use crate::schema::{BlockSpec, ParagraphType};

        let mut rng = Rng(0x5eed_a1f1_2026_1208);
        let (mut accepted, mut rejected) = (0, 0);
        for case in 0..5000 {
            let mut page = PageDocSession::new("doc:splice-model", 7)?;
            page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 0)?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                1,
            )?;
            let paragraph = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            };
            page.add_block("p", paragraph, Some("note"), None, 2)?;
            let seed = random_delta(&mut rng);
            page.apply_text_delta("p", "prop:text", &seed, 3)?;
            page.stop_capturing()?;
            let before = units_of(&page.editable_text_delta("p")?);
            let plain: Vec<u16> = before
                .iter()
                .filter_map(|unit| match unit {
                    Unit::Code(code, _) => Some(*code),
                    Unit::Embed(..) => None,
                })
                .collect();
            let edits = random_edits(&mut rng, &plain);
            let borrowed: Vec<(Range<usize>, &str)> =
                edits.iter().map(|(r, s)| (r.clone(), s.as_str())).collect();
            let sv = page.encode_state_vector_v1()?;
            let expected = reference_splice(&before, &edits);
            let result = page.splice_editable_text("p", &borrowed, 10_000);
            let after = units_of(&page.editable_text_delta("p")?);
            let context = format!("case {case}: seed {seed:?}, edits {edits:?}");
            match (expected, result) {
                (None, Err(_)) => {
                    rejected += 1;
                    assert_eq!(after, before, "{context}");
                    assert_eq!(page.encode_state_vector_v1()?, sv, "{context}");
                }
                (Some(expected), Ok(commit)) => {
                    accepted += 1;
                    assert_eq!(after, expected, "{context}");
                    assert_eq!(commit.is_some(), after != before, "{context}");
                    if commit.is_some() {
                        assert!(page.undo()?.is_some(), "{context}");
                        assert_eq!(
                            units_of(&page.editable_text_delta("p")?),
                            before,
                            "{context}"
                        );
                    }
                }
                (expected, result) => {
                    panic!("{context}: model {expected:?}, implementation {result:?}")
                }
            }
        }
        assert!(
            accepted > 800 && rejected > 800,
            "{accepted} accepted, {rejected} rejected"
        );
        Ok(())
    }
}
