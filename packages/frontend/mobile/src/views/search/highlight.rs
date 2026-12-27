//! UTF-16 highlight span rendering and snippet window cropping for Mobile Search, preserving
//! cursive Arabic word ligatures.

use playground::directory::Utf16HighlightSpan;
use ui::{Direction, Hsla, IntoElement, ParentElement, Styled, div, px};

use super::{row_dir, utf16_to_byte};

/// A half-open UTF-16 highlight range `[start, end)`, read in place from the span list of its
/// caller.
pub(crate) trait Utf16Span: Copy {
    fn range(self) -> (usize, usize);
}

impl Utf16Span for (usize, usize) {
    fn range(self) -> (usize, usize) {
        self
    }
}

impl Utf16Span for Utf16HighlightSpan {
    fn range(self) -> (usize, usize) {
        (self.start, self.end)
    }
}

fn contains_arabic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}'))
}

pub(super) fn render_highlighted_line<S: Utf16Span>(
    text: &str,
    utf16_spans: &[S],
    font_size: f32,
    normal_color: Hsla,
    hi_color: Hsla,
    hi_bg: Hsla,
    dir: Direction,
) -> impl IntoElement {
    let preserve_words = dir.is_rtl() || contains_arabic(text);
    let segments = split_utf16_highlights_mode(text, utf16_spans, preserve_words);
    let mut row = row_dir(dir).w_full().overflow_hidden();
    for (seg, highlighted) in segments {
        if highlighted {
            row = row.child(
                div()
                    .rounded(px(3.0))
                    .bg(hi_bg)
                    .text_size(px(font_size))
                    .text_color(hi_color)
                    .child(seg),
            );
        } else {
            row = row.child(
                div()
                    .text_size(px(font_size))
                    .text_color(normal_color)
                    .child(seg),
            );
        }
    }
    row
}

fn byte_to_utf16_offset(text: &str, byte_target: usize) -> usize {
    text[..byte_target.min(text.len())].encode_utf16().count()
}

/// Crops a long body preview to a UTF-16 window of at most `max_utf16` code units centered
/// around the first match span, adding leading/trailing `"…"` ellipses and rebasing spans.
pub(crate) fn snippet_window_utf16<S: Utf16Span>(
    text: &str,
    spans: &[S],
    max_utf16: usize,
) -> (String, Vec<(usize, usize)>) {
    let total_utf16: usize = text.encode_utf16().count();
    if total_utf16 <= max_utf16 || max_utf16 == 0 {
        return (text.to_string(), spans.iter().map(|s| s.range()).collect());
    }

    let first_hit = spans.iter().map(|s| s.range()).min_by_key(|(s, _)| *s);
    let (raw_start, raw_end) = if let Some((hs, he)) = first_hit {
        let lead = (max_utf16 / 2).min(24);
        let mut s = hs.saturating_sub(lead);
        let mut e = (s + max_utf16).min(total_utf16);
        if e < he.min(total_utf16) {
            e = he.min(total_utf16);
            s = e.saturating_sub(max_utf16);
        }
        if e == total_utf16 {
            s = total_utf16.saturating_sub(max_utf16);
        }
        (s, e)
    } else {
        (0, max_utf16.min(total_utf16))
    };

    let mut b_start = utf16_to_byte(text, raw_start);
    let mut b_end = utf16_to_byte(text, raw_end);

    let hit_b_start = first_hit.map(|(hs, _)| utf16_to_byte(text, hs));
    let hit_b_end = first_hit.map(|(_, he)| utf16_to_byte(text, he));
    if b_start > 0 {
        if let Some(rel) = text[b_start..b_end].find(' ') {
            let candidate = b_start + rel + 1;
            if hit_b_start.is_none_or(|hs| candidate <= hs) && candidate < b_end {
                b_start = candidate;
            }
        }
    }
    if b_end < text.len() {
        if let Some(rel) = text[b_start..b_end].rfind(' ') {
            let candidate = b_start + rel;
            if hit_b_end.is_none_or(|he| candidate >= he) && candidate > b_start {
                b_end = candidate;
            }
        }
    }

    let win_start = byte_to_utf16_offset(text, b_start);
    let win_end = byte_to_utf16_offset(text, b_end);
    let has_prefix = win_start > 0;
    let has_suffix = win_end < total_utf16;
    let prefix_utf16 = usize::from(has_prefix);

    let mut out = String::new();
    if has_prefix {
        out.push('…');
    }
    out.push_str(&text[b_start..b_end]);
    if has_suffix {
        out.push('…');
    }

    let shifted = spans
        .iter()
        .filter_map(|span| {
            let (s, e) = span.range();
            let cs = s.max(win_start);
            let ce = e.min(win_end);
            (ce > cs).then_some((cs - win_start + prefix_utf16, ce - win_start + prefix_utf16))
        })
        .collect();
    (out, shifted)
}

fn split_utf16_highlights_mode<S: Utf16Span>(
    text: &str,
    spans: &[S],
    expand_to_word_boundaries: bool,
) -> Vec<(String, bool)> {
    if spans.is_empty() {
        return vec![(text.to_string(), false)];
    }
    let mut byte_spans: Vec<(usize, usize)> = spans
        .iter()
        .map(|span| {
            let (u_start, u_end) = span.range();
            let mut b_start = utf16_to_byte(text, u_start);
            let mut b_end = utf16_to_byte(text, u_end).max(b_start);
            if expand_to_word_boundaries && b_end > b_start {
                b_start = text[..b_start]
                    .rfind(char::is_whitespace)
                    .map(|idx| idx + text[idx..].chars().next().map_or(1, char::len_utf8))
                    .unwrap_or(0);
                b_end = text[b_end..]
                    .find(char::is_whitespace)
                    .map(|rel| b_end + rel)
                    .unwrap_or(text.len());
            }
            (b_start, b_end)
        })
        .collect();
    byte_spans.sort_by_key(|(s, _)| *s);

    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in byte_spans {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }

    let mut out = Vec::new();
    let mut cursor = 0usize;
    for (b_start, b_end) in merged {
        let s = b_start.max(cursor);
        let e = b_end.max(s);
        if s > cursor {
            out.push((text[cursor..s].to_string(), false));
        }
        if e > s {
            out.push((text[s..e].to_string(), true));
        }
        cursor = e;
    }
    if cursor < text.len() {
        out.push((text[cursor..].to_string(), false));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_highlight_splitter_slices_exact_match_runs() {
        let runs = split_utf16_highlights_mode("Offline Sync Protocol v1", &[(8, 12)], false);
        assert_eq!(
            runs,
            vec![
                ("Offline ".to_string(), false),
                ("Sync".to_string(), true),
                (" Protocol v1".to_string(), false),
            ]
        );
    }

    #[test]
    fn arabic_highlight_expands_to_whole_word_preserving_ligatures() {
        let text = "بروتوكول المزامنة دون اتصال";
        let match_byte = text.find("زامن").expect("substring present");
        let start_u16 = byte_to_utf16_offset(text, match_byte);
        let end_u16 = byte_to_utf16_offset(text, match_byte + "زامن".len());
        let runs = split_utf16_highlights_mode(text, &[(start_u16, end_u16)], true);
        assert!(
            runs.iter().any(|(seg, hi)| *hi && seg == "المزامنة"),
            "Arabic highlight must keep whole cursive word intact, got {runs:?}"
        );
    }

    #[test]
    fn highlight_span_lists_match_tuple_lists() {
        let body = "This document describes the architecture of the local storage layer, the deterministic event queue, and the SpaceSync engine used for zero-loss mobile upgrades.";
        let cases: [(&str, &[(usize, usize)]); 5] = [
            ("Offline Sync Protocol v1", &[]),
            ("Offline Sync Protocol v1", &[(8, 12), (0, 3), (2, 9)]),
            ("بروتوكول المزامنة دون اتصال", &[(11, 15)]),
            ("猫🚀猫 notes", &[(0, 4), (5, 9)]),
            (body, &[(113, 117), (20, 30)]),
        ];
        for (text, tuples) in cases {
            let spans: Vec<Utf16HighlightSpan> = tuples
                .iter()
                .map(|&(start, end)| Utf16HighlightSpan { start, end })
                .collect();
            for expand in [false, true] {
                assert_eq!(
                    split_utf16_highlights_mode(text, &spans, expand),
                    split_utf16_highlights_mode(text, tuples, expand),
                    "{text:?} expand={expand}"
                );
            }
            assert_eq!(
                snippet_window_utf16(text, &spans, 44),
                snippet_window_utf16(text, tuples, 44),
                "{text:?}"
            );
        }
    }

    #[test]
    fn snippet_window_centers_deep_match_with_ellipses_and_shifted_spans() {
        let body = "This document describes the architecture of the local storage layer, the deterministic event queue, and the SpaceSync engine used for zero-loss mobile upgrades.";
        let hit_byte = body.find("Sync").expect("Sync present");
        let hit_u16 = body[..hit_byte].encode_utf16().count();
        assert!(hit_u16 > 80);

        let (snippet, spans) = snippet_window_utf16(body, &[(hit_u16, hit_u16 + 4)], 44);
        assert!(snippet.starts_with('…'));
        assert!(snippet.ends_with('…'));
        assert_eq!(spans.len(), 1);
        let runs = split_utf16_highlights_mode(&snippet, &spans, false);
        assert!(runs.iter().any(|(seg, hi)| *hi && seg == "Sync"));
    }
}
