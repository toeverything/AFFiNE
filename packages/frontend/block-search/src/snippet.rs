//! The snippet of a block hit.

use crate::SnippetPart;

/// The characters of context that a cut snippet keeps before its first match.
const LEAD_CHARS: usize = 16;

/// Cut `text` to at most `max_chars` characters around its first highlight and split it into
/// matched and plain parts. `spans` are UTF-8 byte ranges in `text`. A range that does not lie
/// on character boundaries grows to the nearest ones, and a range outside the cut is dropped.
pub fn snippet_from_highlights(
    text: &str,
    spans: &[(u32, u32)],
    max_chars: usize,
) -> Vec<SnippetPart> {
    let floor = |mut at: usize| {
        at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let ceil = |mut at: usize| {
        at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at += 1;
        }
        at
    };
    let mut spans: Vec<(usize, usize)> = spans
        .iter()
        .map(|&(start, end)| (floor(start as usize), ceil(end as usize)))
        .filter(|(start, end)| start < end)
        .collect();
    spans.sort_unstable();

    // The cut starts a few characters before the first match, at a character boundary.
    let first = spans.first().map_or(0, |span| span.0);
    let lead = LEAD_CHARS.min(max_chars / 2);
    let start = if text.char_indices().nth(max_chars).is_none() {
        0
    } else if lead == 0 {
        first
    } else {
        text[..first]
            .char_indices()
            .rev()
            .nth(lead - 1)
            .map_or(0, |(at, _)| at)
    };
    let end = text[start..]
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(at, _)| start + at);

    let mut parts: Vec<SnippetPart> = Vec::new();
    let mut push = |from: usize, to: usize, matched: bool| {
        if from >= to {
            return;
        }
        match parts.last_mut() {
            Some(last) if last.matched == matched => last.text.push_str(&text[from..to]),
            _ => parts.push(SnippetPart {
                text: text[from..to].to_owned(),
                matched,
            }),
        }
    };
    let mut at = start;
    for (from, to) in spans {
        // `end` is a character boundary, so a match that the cut ends in stays valid text.
        let (from, to) = (from.max(at), to.min(end));
        if from >= to {
            continue;
        }
        push(at, from, false);
        push(from, to, true);
        at = to;
    }
    push(at, end, false);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(text: &str, spans: &[(u32, u32)], max_chars: usize) -> Vec<(String, bool)> {
        snippet_from_highlights(text, spans, max_chars)
            .into_iter()
            .map(|part| (part.text, part.matched))
            .collect()
    }

    #[test]
    fn snippets_cut_at_character_boundaries_for_latin_cjk_and_emoji() {
        let long = format!("{}needle{}", "前".repeat(40), "后".repeat(40));
        let needle = (120, 126);
        let cases: Vec<(&str, &str, Vec<(u32, u32)>, usize, Vec<(&str, bool)>)> = vec![
            (
                "no span",
                "plain text",
                vec![],
                80,
                vec![("plain text", false)],
            ),
            ("empty text", "", vec![(0, 4)], 80, vec![]),
            (
                "latin middle",
                "Observe the violet quasar tonight.",
                vec![(19, 25)],
                80,
                vec![
                    ("Observe the violet ", false),
                    ("quasar", true),
                    (" tonight.", false),
                ],
            ),
            (
                "whole text",
                "quasar",
                vec![(0, 6)],
                80,
                vec![("quasar", true)],
            ),
            (
                "cjk",
                "搜索引擎很快",
                vec![(6, 12)],
                80,
                vec![("搜索", false), ("引擎", true), ("很快", false)],
            ),
            (
                "span inside a cjk character grows to the character",
                "搜索引擎",
                vec![(7, 8)],
                80,
                vec![("搜索", false), ("引", true), ("擎", false)],
            ),
            (
                "emoji and zwj sequence",
                "a👨‍👩‍👧b🚀c",
                vec![(20, 24)],
                80,
                vec![("a👨‍👩‍👧b", false), ("🚀", true), ("c", false)],
            ),
            (
                "adjacent and overlapping spans merge",
                "abcdef",
                vec![(0, 2), (2, 3), (1, 4)],
                80,
                vec![("abcd", true), ("ef", false)],
            ),
            (
                "span past the end is clamped",
                "abc",
                vec![(1, 99), (200, 300)],
                80,
                vec![("a", false), ("bc", true)],
            ),
            (
                "long cjk text caps lead at half the budget and cuts the tail",
                &long,
                vec![needle],
                24,
                vec![
                    ("前前前前前前前前前前前前", false),
                    ("needle", true),
                    ("后后后后后后", false),
                ],
            ),
            (
                "long cjk text keeps full lead when budget allows",
                &long,
                vec![needle],
                34,
                vec![
                    ("前前前前前前前前前前前前前前前前", false),
                    ("needle", true),
                    ("后后后后后后后后后后后后", false),
                ],
            ),
            (
                "cut ends inside a match",
                "0123456789abcdefghij-needle",
                vec![(21, 27)],
                8,
                vec![("hij-", false), ("need", true)],
            ),
            (
                "short budget 16 keeps half lead and full match",
                "0123456789abcdefghij-needle-end",
                vec![(21, 27)],
                16,
                vec![("defghij-", false), ("needle", true), ("-e", false)],
            ),
            (
                "short budget 12 keeps half lead and full match",
                "0123456789abcdefghij-needle-end",
                vec![(21, 27)],
                12,
                vec![("fghij-", false), ("needle", true)],
            ),
            (
                "budget 1 starts at match without underflow",
                "0123456789abcdefghij-needle",
                vec![(21, 27)],
                1,
                vec![("n", true)],
            ),
            (
                "budget 1 without spans keeps first character",
                "abc",
                vec![],
                1,
                vec![("a", false)],
            ),
            ("zero budget", "abc", vec![(0, 1)], 0, vec![]),
        ];
        for (name, text, spans, max_chars, expected) in cases {
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(text, matched)| (text.to_owned(), matched))
                .collect();
            assert_eq!(parts(text, &spans, max_chars), expected, "{name}");
        }
    }
}
