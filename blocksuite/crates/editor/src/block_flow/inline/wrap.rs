use ui::{ShapedLine, TextRun, Window, px};

use crate::{
    highlight::{HighlightSpan, spans_fit_line},
    theme::ThemeMode,
};

use super::{
    InlineAlign, InlineBaseline, InlineLayout, InlinePiece, InlineStyle, baseline_in_line,
    sanitize_single_line, shape, shape_highlighted_with_scratch,
};

/// Reusable scratch buffers for laying out consecutive lines inside one code block.
#[derive(Default)]
pub(crate) struct CodeLineScratch {
    runs: Vec<TextRun>,
    sub_spans: Vec<HighlightSpan>,
    char_ends: Vec<usize>,
}

/// Find the largest index `k` in `1..=max_k` where `try_fit(k)` returns `Some(val)`,
/// starting from `seed` with local exponential bracketing and binary search.
fn search_max_fit<T>(
    seed: usize,
    max_k: usize,
    mut try_fit: impl FnMut(usize) -> Option<T>,
) -> Option<(usize, T)> {
    let seed = seed.clamp(1, max_k);
    let (mut lo, mut best_val, mut hi) = if let Some(seed_val) = try_fit(seed) {
        let (mut lo, mut lo_val, mut hi, mut step) = (seed, seed_val, max_k + 1, 1usize);
        while hi - lo > 1 {
            let probe = lo.saturating_add(step).min(hi - 1);
            if let Some(val) = try_fit(probe) {
                (lo, lo_val, step) = (probe, val, step.saturating_mul(2));
            } else {
                hi = probe;
                break;
            }
        }
        (lo, lo_val, hi)
    } else {
        if seed == 1 {
            return None;
        }
        let (mut hi, mut lo, mut lo_val, mut step) = (seed, 1usize, None, 1usize);
        while hi > 1 {
            let probe = hi.saturating_sub(step).max(1);
            if let Some(val) = try_fit(probe) {
                (lo, lo_val) = (probe, Some(val));
                break;
            }
            hi = probe;
            step = step.saturating_mul(2);
        }
        (lo, lo_val?, hi)
    };
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if let Some(val) = try_fit(mid) {
            (lo, best_val) = (mid, val);
        } else {
            hi = mid;
        }
    }
    Some((lo, best_val))
}

/// Find the exact character count for one wrapped code visual line starting at `byte_start`.
///
/// `rem_char_ends` starts at `byte_start` and stores absolute byte end offsets for every remaining
/// character in `line`. Matches the character-by-character prefix scan: finds the longest fitting
/// character prefix (always advancing by at least one character), then breaks right after the last
/// whitespace character inside that prefix so trailing whitespace stays on the current visual line.
fn find_code_wrap_split_from_seed(
    window: &Window,
    line: &str,
    byte_start: usize,
    rem_char_ends: &[usize],
    seed: usize,
    style: &InlineStyle,
    max_width: f32,
) -> usize {
    let n = rem_char_ends.len().saturating_sub(1);
    if n <= 1 {
        return n;
    }

    let fits = |k: usize| -> bool {
        f32::from(shape(window, &line[byte_start..rem_char_ends[k]], style).width()) <= max_width
    };

    let mut lo = search_max_fit(seed, n, |k| fits(k).then_some(())).map_or(1, |(k, ())| k);

    // Recheck the immediate left neighbor to catch negative kerning or ligature dips where
    // `prefix(lo)` fit even though `prefix(lo - 1)` exceeded `max_width`.
    if lo >= 3 && !fits(lo - 1) {
        lo -= 2;
        while lo >= 2 && !fits(lo) {
            lo -= 1;
        }
    }

    if lo == n {
        return n;
    }
    let overflow_end = rem_char_ends[lo];
    line[byte_start..overflow_end]
        .chars()
        .rev()
        .position(char::is_whitespace)
        .map_or(lo, |from_end| lo - from_end)
}

#[inline]
fn utf16_unit_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

/// Lay out a syntax-highlighted code line with a precomputed baseline and scratch buffers.
/// Invalid spans fail a debug assertion. In release builds the whole line has no highlighting.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_highlighted_code_line_with_scratch(
    line: &str,
    style: &InlineStyle,
    spans: &[HighlightSpan],
    mode: ThemeMode,
    max_width: f32,
    line_height: f32,
    baseline: f32,
    window: &Window,
    scratch: &mut CodeLineScratch,
) -> InlineLayout {
    let spans_fit = spans_fit_line(line, spans);
    debug_assert!(spans_fit, "{spans:?}");
    let spans = if spans_fit { spans } else { &[] };
    let finish = |pieces: Vec<InlinePiece>, line_count: usize| InlineLayout {
        pieces,
        line_count,
        line_height,
        width: max_width,
        baseline,
        align: InlineAlign::Left,
    };
    let make_piece = |line_idx, shaped: ShapedLine, source_start, source_len| InlinePiece {
        line: line_idx,
        x: 0.0,
        visible_width: f32::from(shaped.width()),
        baseline_shift: baseline - baseline_in_line(line_height, &shaped),
        shaped,
        source_start,
        source_len,
    };
    if line.is_empty() {
        return finish(Vec::new(), 1);
    }
    let full_shaped =
        shape_highlighted_with_scratch(window, line, style, spans, mode, &mut scratch.runs);
    let full_w = f32::from(full_shaped.width());
    if full_w <= max_width || !max_width.is_finite() {
        let source_len = utf16_unit_len(line);
        return finish(vec![make_piece(0, full_shaped, 0, source_len)], 1);
    }

    // Wrap across visual lines while preserving per-byte syntax highlight spans, which are in
    // order (see `HighlightSpan`).
    scratch.char_ends.clear();
    scratch.char_ends.push(0);
    scratch
        .char_ends
        .extend(line.char_indices().map(|(idx, ch)| idx + ch.len_utf8()));
    let total_chars = scratch.char_ends.len().saturating_sub(1);
    let is_pure_ltr = full_shaped.runs.iter().all(|run| !run.is_rtl());

    let mut pieces = Vec::new();
    let (mut base_char_idx, mut utf16_offset, mut line_idx, mut span_cursor) = (0, 0, 0, 0);

    let slice_spans =
        |cursor: usize, seg_start: usize, seg_end: usize, out: &mut Vec<HighlightSpan>| {
            out.clear();
            for s in &spans[cursor..] {
                if s.bytes.start >= seg_end {
                    break;
                }
                let (s0, s1) = (s.bytes.start.max(seg_start), s.bytes.end.min(seg_end));
                if s1 > s0 {
                    out.push(HighlightSpan {
                        bytes: (s0 - seg_start)..(s1 - seg_start),
                        kind: s.kind,
                    });
                }
            }
        };

    while base_char_idx < total_chars {
        let byte_start = scratch.char_ends[base_char_idx];
        while span_cursor < spans.len() && spans[span_cursor].bytes.end <= byte_start {
            span_cursor += 1;
        }
        let rem_char_ends = &scratch.char_ends[base_char_idx..];
        let n = total_chars - base_char_idx;
        let seed = if n <= 1 {
            n
        } else if is_pure_ltr {
            let start_x = f32::from(full_shaped.x_for_index(byte_start));
            if full_w - start_x <= max_width + 2.0 {
                n
            } else {
                let seed_abs_byte = full_shaped
                    .index_for_x(px(start_x + max_width))
                    .unwrap_or(line.len());
                rem_char_ends
                    .partition_point(|&b| b <= seed_abs_byte)
                    .saturating_sub(1)
                    .clamp(1, n - 1)
            }
        } else {
            (((total_chars as f32) * (max_width / full_w.max(1.0))) as usize).clamp(1, n)
        };

        let split_chars = find_code_wrap_split_from_seed(
            window,
            line,
            byte_start,
            rem_char_ends,
            seed,
            style,
            max_width,
        );
        base_char_idx += split_chars;
        let seg_end = scratch.char_ends[base_char_idx];
        let seg = &line[byte_start..seg_end];
        slice_spans(span_cursor, byte_start, seg_end, &mut scratch.sub_spans);
        let piece_shaped = shape_highlighted_with_scratch(
            window,
            seg,
            style,
            &scratch.sub_spans,
            mode,
            &mut scratch.runs,
        );
        let source_len = utf16_unit_len(seg);
        pieces.push(make_piece(line_idx, piece_shaped, utf16_offset, source_len));
        utf16_offset += source_len;
        line_idx += 1;
    }

    finish(pieces, line_idx.max(1))
}

/// Zero-allocation iterator over word segments keeping trailing whitespace; `None` marks `\n`.
struct InlineSegments<'a> {
    rest: &'a str,
    pending_break: bool,
}

impl<'a> Iterator for InlineSegments<'a> {
    type Item = Option<&'a str>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pending_break {
            self.pending_break = false;
            return Some(None);
        }
        if self.rest.is_empty() {
            return None;
        }
        if let Some(after_nl) = self.rest.strip_prefix('\n') {
            self.rest = after_nl;
            return Some(None);
        }
        let mut in_space = false;
        for (offset, ch) in self.rest.char_indices() {
            if ch == '\n' {
                let seg = &self.rest[..offset];
                self.rest = &self.rest[offset + 1..];
                self.pending_break = true;
                return Some(Some(seg));
            }
            let space = ch.is_whitespace();
            if in_space && !space {
                let seg = &self.rest[..offset];
                self.rest = &self.rest[offset..];
                return Some(Some(seg));
            }
            in_space = space;
        }
        let seg = self.rest;
        self.rest = "";
        Some(Some(seg))
    }
}

fn inline_segments_iter(text: &str) -> InlineSegments<'_> {
    InlineSegments {
        rest: text,
        pending_break: false,
    }
}

/// Split text into words that keep their trailing whitespace; `None` marks a hard break.
#[cfg(test)]
pub(crate) fn inline_segments(text: &str) -> Vec<Option<&str>> {
    inline_segments_iter(text).collect()
}

/// Shorten `text` with a trailing ellipsis until it fits `max_width`.
pub(crate) fn truncate_to_width(
    window: &Window,
    text: &str,
    style: &InlineStyle,
    max_width: f32,
) -> ShapedLine {
    let text = sanitize_single_line(text);
    let shaped = shape(window, &text, style);
    if f32::from(shaped.width()) <= max_width {
        return shaped;
    }

    let char_ends: Vec<usize> = text
        .char_indices()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .collect();
    let n = char_ends.len();
    let ellipsis_shaped = shape(window, "\u{2026}", style);
    if n <= 1 {
        return ellipsis_shaped;
    }

    let ellipsis_w = f32::from(ellipsis_shaped.width());
    let target_x = (max_width - ellipsis_w).max(0.0);
    let seed = if target_x <= 0.0 {
        1
    } else {
        let seed_byte = shaped.index_for_x(px(target_x)).unwrap_or(text.len());
        char_ends
            .partition_point(|&end| end <= seed_byte)
            .clamp(1, n - 1)
    };

    let mut buf = String::with_capacity(text.len() + '\u{2026}'.len_utf8());
    let try_prefix = |k: usize| -> Option<ShapedLine> {
        buf.clear();
        buf.push_str(&text[..char_ends[k - 1]]);
        buf.push('\u{2026}');
        let candidate = shape(window, &buf, style);
        (f32::from(candidate.width()) <= max_width).then_some(candidate)
    };

    search_max_fit(seed, n - 1, try_prefix).map_or(ellipsis_shaped, |(_, shaped)| shaped)
}

/// Wrap `text` to `max_width` on lines of `line_height`.
pub fn layout_inline(
    text: &str,
    style: &InlineStyle,
    max_width: f32,
    line_height: f32,
    baseline: InlineBaseline<'_>,
    align: InlineAlign,
    window: &Window,
) -> InlineLayout {
    let max_width = max_width.max(1.0);
    let baseline = match baseline {
        InlineBaseline::Of(base) => baseline_in_line(line_height, &shape(window, "Ag", base)),
        InlineBaseline::At(baseline) => baseline,
    };
    let mut pieces: Vec<InlinePiece> = Vec::new();
    let mut line = 0_usize;
    let mut x = 0.0_f32;
    let mut source_cursor = 0_usize;

    for segment in inline_segments_iter(text) {
        let Some(mut rest) = segment else {
            line += 1;
            x = 0.0;
            source_cursor += 1;
            continue;
        };
        while !rest.is_empty() {
            let shaped = shape(window, rest, style);
            let trimmed_len = rest.trim_end_matches(char::is_whitespace).len();
            let visible_width = if trimmed_len == rest.len() {
                f32::from(shaped.width())
            } else {
                f32::from(shaped.x_for_index(trimmed_len))
            };

            if x > 0.0 && x + visible_width > max_width {
                line += 1;
                x = 0.0;
            }

            let mut piece_text = rest;
            let mut piece_shaped = shaped;
            let mut piece_visible = visible_width;
            let mut wrapped = false;
            if visible_width > max_width && rest.chars().count() > 1 {
                // A single word wider than the line: break it at the last glyph that fits.
                let mut split = piece_shaped
                    .index_for_x(px(max_width))
                    .unwrap_or(rest.len());
                while split > 0 && !rest.is_char_boundary(split) {
                    split -= 1;
                }
                if split == 0 {
                    split = rest.chars().next().map_or(rest.len(), char::len_utf8);
                }
                if split < rest.len() {
                    piece_text = &rest[..split];
                    piece_shaped = shape(window, piece_text, style);
                    piece_visible = f32::from(piece_shaped.width());
                    wrapped = true;
                }
            }

            let source_len = piece_text.encode_utf16().count();
            let advance = f32::from(piece_shaped.width());
            pieces.push(InlinePiece {
                line,
                x,
                visible_width: piece_visible,
                baseline_shift: baseline - baseline_in_line(line_height, &piece_shaped),
                shaped: piece_shaped,
                source_start: source_cursor,
                source_len,
            });
            source_cursor += source_len;
            rest = &rest[piece_text.len()..];
            if wrapped {
                line += 1;
                x = 0.0;
            } else {
                x += advance;
            }
        }
    }

    let line_count = line + 1;
    if align != InlineAlign::Left {
        let mut line_right = vec![0.0_f32; line_count];
        for piece in &pieces {
            let right = piece.x + piece.visible_width;
            line_right[piece.line] = line_right[piece.line].max(right);
        }
        for piece in &mut pieces {
            let free = (max_width - line_right[piece.line]).max(0.0);
            piece.x += match align {
                InlineAlign::Center => (free / 2.0).floor(),
                _ => free.floor(),
            };
        }
    }

    InlineLayout {
        pieces,
        line_count,
        line_height,
        width: max_width,
        baseline,
        align,
    }
}

#[cfg(test)]
mod tests {
    use ui::{AppContext, Application, HeadlessPlatform, Window, WindowOptions, hsla};

    use crate::{
        highlight::{HighlightSpan, TokenKind},
        theme::ThemeMode,
    };

    use super::super::{layout_code_line_number, shape_highlighted};
    use super::*;

    fn layout_highlighted_code_line(
        line: &str,
        style: &InlineStyle,
        spans: &[HighlightSpan],
        mode: ThemeMode,
        max_width: f32,
        line_height: f32,
        window: &Window,
    ) -> InlineLayout {
        let baseline = baseline_in_line(line_height, &shape(window, "Ag", style));
        let mut scratch = CodeLineScratch::default();
        layout_highlighted_code_line_with_scratch(
            line,
            style,
            spans,
            mode,
            max_width,
            line_height,
            baseline,
            window,
            &mut scratch,
        )
    }

    fn with_test_window(f: impl FnOnce(&Window)) {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| f(window))
                .expect("run in window");
        });
    }

    fn ref_layout_highlighted_code_line(
        line: &str,
        style: &InlineStyle,
        spans: &[HighlightSpan],
        mode: ThemeMode,
        max_width: f32,
        line_height: f32,
        window: &Window,
    ) -> InlineLayout {
        let baseline = baseline_in_line(line_height, &shape(window, "Ag", style));
        if line.is_empty() {
            return InlineLayout {
                pieces: Vec::new(),
                line_count: 1,
                line_height,
                width: max_width,
                baseline,
                align: InlineAlign::Left,
            };
        }
        let shaped = shape_highlighted(window, line, style, spans, mode);
        let visible_width = f32::from(shaped.width());
        if visible_width <= max_width || !max_width.is_finite() {
            let source_len = line.encode_utf16().count();
            return InlineLayout {
                pieces: vec![InlinePiece {
                    line: 0,
                    x: 0.0,
                    visible_width,
                    baseline_shift: baseline - baseline_in_line(line_height, &shaped),
                    shaped,
                    source_start: 0,
                    source_len,
                }],
                line_count: 1,
                line_height,
                width: max_width,
                baseline,
                align: InlineAlign::Left,
            };
        }

        let mut pieces = Vec::new();
        let mut byte_start = 0usize;
        let mut utf16_offset = 0usize;
        let mut line_idx = 0usize;
        while byte_start < line.len() {
            let rem = &line[byte_start..];
            let mut split = rem.len();
            let mut best_space = None;
            for (idx, ch) in rem.char_indices() {
                let end = idx + ch.len_utf8();
                let w = f32::from(shape(window, &rem[..end], style).width());
                if w > max_width && idx > 0 {
                    split = best_space.unwrap_or(idx);
                    break;
                }
                if ch.is_whitespace() {
                    best_space = Some(end);
                }
            }
            let seg = &rem[..split];
            let seg_end = byte_start + split;
            let sub_spans: Vec<HighlightSpan> = spans
                .iter()
                .filter_map(|s| {
                    let s0 = s.bytes.start.max(byte_start);
                    let s1 = s.bytes.end.min(seg_end);
                    (s1 > s0).then(|| HighlightSpan {
                        bytes: (s0 - byte_start)..(s1 - byte_start),
                        kind: s.kind,
                    })
                })
                .collect();
            let piece_shaped = shape_highlighted(window, seg, style, &sub_spans, mode);
            let piece_w = f32::from(piece_shaped.width());
            let source_len = seg.encode_utf16().count();
            pieces.push(InlinePiece {
                line: line_idx,
                x: 0.0,
                visible_width: piece_w,
                baseline_shift: baseline - baseline_in_line(line_height, &piece_shaped),
                shaped: piece_shaped,
                source_start: utf16_offset,
                source_len,
            });
            byte_start = seg_end;
            utf16_offset += source_len;
            line_idx += 1;
        }
        InlineLayout {
            pieces,
            line_count: line_idx.max(1),
            line_height,
            width: max_width,
            baseline,
            align: InlineAlign::Left,
        }
    }

    fn ref_truncate_to_width(
        window: &Window,
        text: &str,
        style: &InlineStyle,
        max_width: f32,
    ) -> ShapedLine {
        let text = sanitize_single_line(text);
        let shaped = shape(window, &text, style);
        if f32::from(shaped.width()) <= max_width {
            return shaped;
        }
        let mut chars: Vec<char> = text.chars().collect();
        while chars.len() > 1 {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>() + "\u{2026}";
            let shaped = shape(window, &candidate, style);
            if f32::from(shaped.width()) <= max_width {
                return shaped;
            }
        }
        shape(window, "\u{2026}", style)
    }

    fn ref_inline_segments(text: &str) -> Vec<Option<&str>> {
        let mut segments = Vec::new();
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                segments.push(None);
            }
            let mut start = 0;
            let mut in_space = false;
            for (offset, ch) in line.char_indices() {
                let space = ch.is_whitespace();
                if in_space && !space {
                    segments.push(Some(&line[start..offset]));
                    start = offset;
                }
                in_space = space;
            }
            if start < line.len() {
                segments.push(Some(&line[start..]));
            }
        }
        segments
    }

    fn ref_layout_inline(
        text: &str,
        style: &InlineStyle,
        max_width: f32,
        line_height: f32,
        baseline: InlineBaseline<'_>,
        align: InlineAlign,
        window: &Window,
    ) -> InlineLayout {
        let max_width = max_width.max(1.0);
        let baseline = match baseline {
            InlineBaseline::Of(base) => baseline_in_line(line_height, &shape(window, "Ag", base)),
            InlineBaseline::At(baseline) => baseline,
        };
        let mut pieces: Vec<InlinePiece> = Vec::new();
        let mut line = 0_usize;
        let mut x = 0.0_f32;
        let mut source_cursor = 0_usize;

        for segment in ref_inline_segments(text) {
            let Some(mut rest) = segment else {
                line += 1;
                x = 0.0;
                source_cursor += 1;
                continue;
            };
            while !rest.is_empty() {
                let shaped = shape(window, rest, style);
                let trimmed_len = rest.trim_end_matches(char::is_whitespace).len();
                let visible_width = if trimmed_len == rest.len() {
                    f32::from(shaped.width())
                } else {
                    f32::from(shaped.x_for_index(trimmed_len))
                };

                if x > 0.0 && x + visible_width > max_width {
                    line += 1;
                    x = 0.0;
                    continue;
                }

                let mut piece_text = rest;
                let mut piece_shaped = shaped;
                let mut piece_visible = visible_width;
                let mut wrapped = false;
                if visible_width > max_width && rest.chars().count() > 1 {
                    let mut split = piece_shaped
                        .index_for_x(px(max_width))
                        .unwrap_or(rest.len());
                    while split > 0 && !rest.is_char_boundary(split) {
                        split -= 1;
                    }
                    if split == 0 {
                        split = rest.chars().next().map_or(rest.len(), char::len_utf8);
                    }
                    if split < rest.len() {
                        piece_text = &rest[..split];
                        piece_shaped = shape(window, piece_text, style);
                        piece_visible = f32::from(piece_shaped.width());
                        wrapped = true;
                    }
                }

                let source_len = piece_text.encode_utf16().count();
                let advance = f32::from(piece_shaped.width());
                pieces.push(InlinePiece {
                    line,
                    x,
                    visible_width: piece_visible,
                    baseline_shift: baseline - baseline_in_line(line_height, &piece_shaped),
                    shaped: piece_shaped,
                    source_start: source_cursor,
                    source_len,
                });
                source_cursor += source_len;
                rest = &rest[piece_text.len()..];
                if wrapped {
                    line += 1;
                    x = 0.0;
                } else {
                    x += advance;
                }
            }
        }

        let line_count = line + 1;
        if align != InlineAlign::Left {
            let mut line_right = vec![0.0_f32; line_count];
            for piece in &pieces {
                let right = piece.x + piece.visible_width;
                line_right[piece.line] = line_right[piece.line].max(right);
            }
            for piece in &mut pieces {
                let free = (max_width - line_right[piece.line]).max(0.0);
                piece.x += match align {
                    InlineAlign::Center => (free / 2.0).floor(),
                    _ => free.floor(),
                };
            }
        }

        InlineLayout {
            pieces,
            line_count,
            line_height,
            width: max_width,
            baseline,
            align,
        }
    }

    fn assert_layouts_match(label: &str, got: &InlineLayout, expected: &InlineLayout) {
        assert_eq!(got.line_count, expected.line_count, "{label}: line_count");
        assert_eq!(
            got.pieces.len(),
            expected.pieces.len(),
            "{label}: pieces.len()"
        );
        for (i, (g, e)) in got.pieces.iter().zip(expected.pieces.iter()).enumerate() {
            assert_eq!(g.line, e.line, "{label} piece[{i}]: line");
            assert_eq!(g.x, e.x, "{label} piece[{i}]: x");
            assert_eq!(
                g.source_start, e.source_start,
                "{label} piece[{i}]: source_start"
            );
            assert_eq!(g.source_len, e.source_len, "{label} piece[{i}]: source_len");
            assert_eq!(
                g.shaped.text.as_ref(),
                e.shaped.text.as_ref(),
                "{label} piece[{i}]: text"
            );
            assert_eq!(
                g.visible_width, e.visible_width,
                "{label} piece[{i}]: visible_width"
            );
            assert_eq!(
                format!("{:?}", g.shaped),
                format!("{:?}", e.shaped),
                "{label} piece[{i}]: shaped line & decoration runs"
            );
        }
    }

    #[test]
    fn inline_segments_iter_matches_reference_across_edge_cases() {
        let cases = [
            "",
            "\n",
            "\n\n",
            "a\n",
            "\na",
            "a\n\nb",
            " lead",
            "   ",
            "two  words\nnext",
            "a \nb",
            "foo\u{3000}bar\tbaz\n\tqux ",
            "中文 空格\n第二行",
        ];
        for case in cases {
            assert_eq!(
                inline_segments(case),
                ref_inline_segments(case),
                "case={case:?}"
            );
        }
    }

    #[test]
    fn layout_highlighted_code_line_matches_reference_bitwise() {
        with_test_window(|window| {
            let mono = InlineStyle::new("IBM Plex Mono", 13.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));
            let proportional = InlineStyle::new("Inter", 14.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));

            let long_code = "let result = compute_something_very_long(\"this is a long string literal that crosses multiple wrapped visual lines without losing syntax color\", 42, /* comment spanning across wrap boundary */ true);";
            let str_start = long_code.find('"').expect("quote start");
            let str_end = long_code.rfind('"').expect("quote end") + 1;
            let cmt_start = long_code.find("/*").expect("comment start");
            let cmt_end = long_code.find("*/").expect("comment end") + 2;
            let code_spans = vec![
                HighlightSpan {
                    bytes: 0..3,
                    kind: TokenKind::Keyword,
                },
                HighlightSpan {
                    bytes: str_start..str_end,
                    kind: TokenKind::String,
                },
                HighlightSpan {
                    bytes: cmt_start..cmt_end,
                    kind: TokenKind::Comment,
                },
            ];

            let spaceless_url = format!("https://example.com/{}", "segment/".repeat(48));
            let whitespace_cases =
                "   leading   and   trailing   spaces\u{3000}fullwidth\u{3000}space  end  ";
            let cjk_text =
                "这是一段很长的中文代码注释，用来验证中日韩宽字符在换行和空格切分下的逐位一致性。";
            let combining_text =
                "cafe\u{0301} naive\u{0308} re\u{0301}sume\u{0301} A\u{030a} V\u{0300} AVToWe "
                    .repeat(4);
            let emoji_text = "🚀🎉🔥👨‍👩‍👧‍👦 flag 🇯🇵 rocket 🚀 end ".repeat(5);
            let rtl_text = "مرحبا بالعالم hello world שלום עולם 12345 ".repeat(4);

            let long_multi_span_unit =
                "const item = compute(value, \"quoted string\", /* note */ 42); ";
            let very_long_multi_span = long_multi_span_unit.repeat(36);
            let mut very_long_spans = Vec::new();
            for rep in 0..36 {
                let base = rep * long_multi_span_unit.len();
                very_long_spans.push(HighlightSpan {
                    bytes: base..(base + 5),
                    kind: TokenKind::Keyword,
                });
                let q0 = base + long_multi_span_unit.find('"').expect("quote");
                let q1 = base + long_multi_span_unit.rfind('"').expect("quote end") + 1;
                very_long_spans.push(HighlightSpan {
                    bytes: q0..q1,
                    kind: TokenKind::String,
                });
                let c0 = base + long_multi_span_unit.find("/*").expect("comment");
                let c1 = base + long_multi_span_unit.find("*/").expect("comment end") + 2;
                very_long_spans.push(HighlightSpan {
                    bytes: c0..c1,
                    kind: TokenKind::Comment,
                });
            }
            let long_rtl_bidi =
                "مرحبا بالعالم const label = \"שלום עולם 12345\"; // تجربة النص الثنائي الاتجاه "
                    .repeat(18);
            let long_rtl_spans = vec![
                HighlightSpan {
                    bytes: 0..25,
                    kind: TokenKind::Comment,
                },
                HighlightSpan {
                    bytes: 26..50,
                    kind: TokenKind::Keyword,
                },
                HighlightSpan {
                    bytes: 60..141,
                    kind: TokenKind::String,
                },
            ];

            let cases: &[(&str, &str, &[HighlightSpan], &InlineStyle, &[f32])] = &[
                ("empty", "", &[], &mono, &[120.0]),
                (
                    "long_code_sorted",
                    long_code,
                    &code_spans,
                    &mono,
                    &[80.0, 180.0, 320.0],
                ),
                ("spaceless_url", &spaceless_url, &[], &mono, &[120.0, 260.0]),
                (
                    "whitespace_fullwidth",
                    whitespace_cases,
                    &[],
                    &mono,
                    &[60.0, 110.0],
                ),
                ("cjk", cjk_text, &[], &mono, &[90.0, 170.0]),
                (
                    "combining_prop",
                    &combining_text,
                    &[],
                    &proportional,
                    &[75.0, 150.0],
                ),
                ("emoji", &emoji_text, &[], &proportional, &[70.0, 140.0]),
                ("rtl_bidi", &rtl_text, &[], &proportional, &[85.0, 160.0]),
                (
                    "very_long_multi_span",
                    &very_long_multi_span,
                    &very_long_spans,
                    &mono,
                    &[160.0, 340.0],
                ),
                (
                    "very_long_rtl_bidi",
                    &long_rtl_bidi,
                    &long_rtl_spans,
                    &proportional,
                    &[110.0, 220.0],
                ),
                ("ultra_narrow", "abcdef 12345", &[], &mono, &[1.0, 4.0, 8.0]),
                ("single_char_narrow", "W", &[], &mono, &[1.0]),
            ];

            let mut shared_scratch = CodeLineScratch::default();
            for &(name, text, spans, style, widths) in cases {
                let baseline = baseline_in_line(20.0, &shape(window, "Ag", style));
                for &w in widths {
                    let got = layout_highlighted_code_line_with_scratch(
                        text,
                        style,
                        spans,
                        ThemeMode::Light,
                        w,
                        20.0,
                        baseline,
                        window,
                        &mut shared_scratch,
                    );
                    let expected = ref_layout_highlighted_code_line(
                        text,
                        style,
                        spans,
                        ThemeMode::Light,
                        w,
                        20.0,
                        window,
                    );
                    assert_layouts_match(&format!("{name}@{w}"), &got, &expected);
                }
            }
            // Verify the thin wrapper remains equivalent on a highlighted line.
            let wrapped = layout_highlighted_code_line(
                long_code,
                &mono,
                &code_spans,
                ThemeMode::Light,
                140.0,
                20.0,
                window,
            );
            let expected = ref_layout_highlighted_code_line(
                long_code,
                &mono,
                &code_spans,
                ThemeMode::Light,
                140.0,
                20.0,
                window,
            );
            assert_layouts_match("wrapper_check", &wrapped, &expected);
        });
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn layout_wrapped_code_line_with_invalid_spans_matches_unhighlighted_line() {
        with_test_window(|window| {
            let style = InlineStyle::new("IBM Plex Mono", 12.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));
            let line = "abc def";
            let width = f32::from(shape(window, "abc ", &style).width());
            let layout = |spans: &[HighlightSpan]| {
                layout_highlighted_code_line(
                    line,
                    &style,
                    spans,
                    ThemeMode::Light,
                    width,
                    20.0,
                    window,
                )
            };
            let expected = layout(&[]);
            assert!(expected.line_count > 1, "the code line must wrap");
            let span = |bytes| HighlightSpan {
                bytes,
                kind: TokenKind::String,
            };
            let cases = [
                ("past the end", vec![span(0..99)]),
                (
                    "valid span before an empty span",
                    vec![span(0..3), span(4..4)],
                ),
            ];
            for (label, spans) in cases {
                assert_layouts_match(label, &layout(&spans), &expected);
            }
        });
    }

    #[test]
    fn layout_code_line_number_matches_layout_inline_bitwise() {
        with_test_window(|window| {
            let code_style =
                InlineStyle::new("IBM Plex Mono", 12.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));
            let number_style = InlineStyle::new("Inter", 12.0, 400.0, hsla(0.0, 0.0, 0.4, 1.0));
            let line_height = 20.0;
            let code_baseline = baseline_in_line(line_height, &shape(window, "Ag", &code_style));

            for line_number in [1usize, 9, 10, 42, 400, 9_999, 1_234_567, usize::MAX] {
                let got = layout_code_line_number(
                    line_number,
                    &number_style,
                    line_height,
                    code_baseline,
                    window,
                );
                let expected = layout_inline(
                    &line_number.to_string(),
                    &number_style,
                    f32::MAX,
                    line_height,
                    InlineBaseline::Of(&code_style),
                    InlineAlign::Left,
                    window,
                );
                assert_eq!(got.width, expected.width, "line={line_number}: width");
                assert_eq!(
                    got.baseline, expected.baseline,
                    "line={line_number}: baseline"
                );
                assert_eq!(got.align, expected.align, "line={line_number}: align");
                assert_eq!(
                    got.line_height, expected.line_height,
                    "line={line_number}: line_height"
                );
                assert_layouts_match(&format!("line_number_{line_number}"), &got, &expected);
                assert_eq!(
                    got.pieces[0].baseline_shift, expected.pieces[0].baseline_shift,
                    "line={line_number}: baseline_shift"
                );
            }
        });
    }

    #[test]
    fn truncate_to_width_matches_reference_bitwise() {
        with_test_window(|window| {
            let prop = InlineStyle::new("Inter", 14.0, 500.0, hsla(0.0, 0.0, 0.1, 1.0));
            let mono = InlineStyle::new("IBM Plex Mono", 13.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));
            let long_title = "Frame Title AVToWe Kerning Pairs — Quarterly Architecture Review and Mobile Performance Roadmap 2026 Edition";
            let cjk_title = "边缘画布框架标题截断测试：包含中文全角字符与标点符号的长标题字符串";
            let combining_title =
                "Re\u{0301}sume\u{0301} of Cafe\u{0301} & Naive\u{0308} Design Specifications";
            let emoji_title = "🚀 Launch Plan 🎉 Phase 2 🔥 Team 👨‍👩‍👧‍👦 Sync Notes";
            let rtl_title = "مرحبا بالعالم — Frame Title שלום עולם 2026";
            let multiline_title = "Line one\r\nLine two\nLine three\rLine four";

            let cases: &[(&str, &str, &InlineStyle, &[f32])] = &[
                ("empty", "", &prop, &[0.0, 50.0]),
                ("single_char", "W", &prop, &[0.0, 1.0, 50.0]),
                (
                    "long_title_prop",
                    long_title,
                    &prop,
                    &[0.0, 5.0, 12.0, 40.0, 120.0, 220.0, 800.0],
                ),
                ("long_title_mono", long_title, &mono, &[10.0, 80.0, 180.0]),
                ("cjk", cjk_title, &prop, &[10.0, 50.0, 140.0, 260.0]),
                ("combining", combining_title, &prop, &[15.0, 70.0, 150.0]),
                ("emoji", emoji_title, &prop, &[10.0, 60.0, 140.0]),
                ("rtl", rtl_title, &prop, &[15.0, 80.0, 170.0]),
                ("multiline", multiline_title, &prop, &[20.0, 90.0, 180.0]),
            ];

            for &(name, text, style, widths) in cases {
                for &w in widths {
                    let got = truncate_to_width(window, text, style, w);
                    let expected = ref_truncate_to_width(window, text, style, w);
                    assert_eq!(
                        got.text.as_ref(),
                        expected.text.as_ref(),
                        "{name}@{w}: truncated text"
                    );
                    assert_eq!(got.width(), expected.width(), "{name}@{w}: truncated width");
                }
            }
        });
    }

    #[test]
    fn layout_inline_matches_reference_bitwise() {
        with_test_window(|window| {
            let style = InlineStyle::new("Inter", 14.0, 400.0, hsla(0.0, 0.0, 0.1, 1.0));
            let long_para = "word1 word2  word3\nlongunbreakabletoken1234567890abcdefghijklmnopqrstuvwxyz next 中文 🚀 مرحبا ".repeat(6);
            for align in [InlineAlign::Left, InlineAlign::Center, InlineAlign::Right] {
                for width in [40.0, 120.0, 260.0] {
                    let got = layout_inline(
                        &long_para,
                        &style,
                        width,
                        22.0,
                        InlineBaseline::Of(&style),
                        align,
                        window,
                    );
                    let expected = ref_layout_inline(
                        &long_para,
                        &style,
                        width,
                        22.0,
                        InlineBaseline::Of(&style),
                        align,
                        window,
                    );
                    assert_layouts_match(&format!("inline_{align:?}@{width}"), &got, &expected);
                }
            }
        });
    }
}
