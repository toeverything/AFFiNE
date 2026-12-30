//! Linked-document query types, exact UTF-16 substring matching, and zero-clone Top-K ranking.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};

use super::{DirectoryError, EditorDocId, EditorDocSummary};

/// Cooperative cancellation token for paginated linked-document queries.
#[derive(Clone, Debug, Default)]
pub struct DocQueryCancelToken {
    cancelled: Arc<AtomicBool>,
}

impl DocQueryCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Paginated linked-document query request.
#[derive(Clone, Debug)]
pub struct DocQueryRequest {
    pub query: String,
    pub cursor: Option<String>,
    pub limit: usize,
    pub cancel: DocQueryCancelToken,
}

impl DocQueryRequest {
    pub fn new(query: impl Into<String>, limit: usize) -> Self {
        Self {
            query: query.into(),
            cursor: None,
            limit,
            cancel: DocQueryCancelToken::new(),
        }
    }

    pub fn with_cursor(mut self, cursor: Option<String>) -> Self {
        self.cursor = cursor;
        self
    }

    pub fn with_cancel(mut self, cancel: DocQueryCancelToken) -> Self {
        self.cancel = cancel;
        self
    }
}

/// Half-open UTF-16 code-unit highlight span `[start, end)` within a document title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Utf16HighlightSpan {
    pub start: usize,
    pub end: usize,
}

/// Ranked query match with its score and UTF-16 highlight intervals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchedDocSummary {
    pub doc: EditorDocSummary,
    /// Lower is better (`0.0` = exact match, `(0.0, 1.0)` = partial substring match).
    pub score: f64,
    pub title_highlights: Vec<Utf16HighlightSpan>,
}

/// One page of linked-document query results.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DocQueryPage {
    pub items: Vec<MatchedDocSummary>,
    pub next_cursor: Option<String>,
    pub cancelled: bool,
}

/// Borrowed metadata for one linked-document candidate during zero-clone ranking.
#[derive(Clone, Copy, Debug)]
pub struct RankedDocView<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub updated_at_ms: i64,
}

/// Lowercase query shared by all fields in one search.
pub struct PreparedQuery {
    lower: String,
    scalar_count: usize,
}

/// Reusable buffers for [`PreparedQuery`] matching, so a scan over many fields allocates
/// only while the buffers grow.
#[derive(Debug, Default)]
pub struct QueryScratch {
    lower: String,
    /// Source UTF-16 range of the scalar that produced each byte of `lower`.
    byte_ranges: Vec<(usize, usize)>,
}

impl PreparedQuery {
    pub fn new(query: &str) -> Self {
        let lower = query.to_lowercase();
        let scalar_count = lower.chars().count();
        Self {
            lower,
            scalar_count,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }
}

/// Pure-Rust contiguous substring matcher returning `(score, utf16_highlights)`.
///
/// Uses full-string `str::to_lowercase()` (context-aware Unicode `Final_Sigma` folding) and
/// maps each folded character back to its original UTF-16 code-unit range. Enforces scalar
/// boundaries on multi-char lowercase expansions (such as `'İ' -> 'i' + '\u{307}'`) so a
/// query cannot match half of a single source scalar.
pub fn match_exact_substring_utf16(
    title: &str,
    query: &str,
) -> Option<(f64, Vec<Utf16HighlightSpan>)> {
    PreparedQuery::new(query).match_utf16(title)
}

impl PreparedQuery {
    pub fn match_utf16(&self, title: &str) -> Option<(f64, Vec<Utf16HighlightSpan>)> {
        self.match_utf16_with_scratch(title, &mut QueryScratch::default())
    }

    /// Returns the score of [`Self::match_utf16`] without building highlight spans.
    pub fn score_with_scratch(&self, text: &str, scratch: &mut QueryScratch) -> Option<f64> {
        if self.lower.is_empty() {
            return Some(0.0);
        }
        if text.is_ascii() {
            // ASCII lowercase equals `str::to_lowercase()` here, and every byte is one
            // scalar and one UTF-16 unit, so each match lies on scalar boundaries.
            fill_ascii_lower(text, scratch);
            return scratch
                .lower
                .contains(self.lower.as_str())
                .then(|| self.score(text.len(), text.len()));
        }
        if !fill_unicode_lower(text, scratch, self.lower.as_str()) {
            return None;
        }
        self.next_boundary_match(scratch, 0)?;
        Some(self.score_unicode(scratch))
    }

    /// Same result as [`Self::match_utf16`], reusing `scratch` buffers.
    pub fn match_utf16_with_scratch(
        &self,
        text: &str,
        scratch: &mut QueryScratch,
    ) -> Option<(f64, Vec<Utf16HighlightSpan>)> {
        if self.lower.is_empty() {
            return Some((0.0, Vec::new()));
        }
        let n = self.lower.len();
        let mut spans: Vec<Utf16HighlightSpan> = Vec::new();
        if text.is_ascii() {
            fill_ascii_lower(text, scratch);
            // `contains` rejects a miss faster than the `match_indices` searcher.
            if !scratch.lower.contains(self.lower.as_str()) {
                return None;
            }
            for (start, _) in scratch.lower.match_indices(self.lower.as_str()) {
                push_span(&mut spans, start, start + n);
            }
            return (!spans.is_empty()).then(|| (self.score(text.len(), text.len()), spans));
        }
        if !fill_unicode_lower(text, scratch, self.lower.as_str()) {
            return None;
        }
        let mut from = 0;
        while let Some(start) = self.next_boundary_match(scratch, from) {
            let ranges = &scratch.byte_ranges;
            push_span(&mut spans, ranges[start].0, ranges[start + n - 1].1);
            from = start + n;
        }
        (!spans.is_empty()).then(|| (self.score_unicode(scratch), spans))
    }

    /// Exact full-text match has score 0.0; partial contiguous substring matches rank
    /// monotonically by coverage ratio (position-independent).
    fn score(&self, hay_len: usize, hay_scalars: usize) -> f64 {
        if hay_len == self.lower.len() {
            0.0
        } else {
            let ratio = self.scalar_count as f64 / hay_scalars as f64;
            ((1.0 - ratio) * 0.5).clamp(1e-6, 0.5)
        }
    }

    fn score_unicode(&self, scratch: &QueryScratch) -> f64 {
        self.score(scratch.lower.len(), scratch.lower.chars().count())
    }

    /// Finds the first match at or after byte `from` of `scratch.lower` that starts and
    /// ends on source scalar boundaries.
    fn next_boundary_match(&self, scratch: &QueryScratch, mut from: usize) -> Option<usize> {
        let hay = scratch.lower.as_str();
        let ranges = &scratch.byte_ranges;
        let n = self.lower.len();
        while let Some(offset) = hay.get(from..)?.find(self.lower.as_str()) {
            let start = from + offset;
            let end = start + n;
            let at_start_boundary = start == 0 || ranges[start - 1] != ranges[start];
            let at_end_boundary = end == hay.len() || ranges[end - 1] != ranges[end];
            if at_start_boundary && at_end_boundary {
                return Some(start);
            }
            from = start + hay[start..].chars().next()?.len_utf8();
        }
        None
    }
}

fn fill_ascii_lower(text: &str, scratch: &mut QueryScratch) {
    scratch.lower.clear();
    scratch.lower.push_str(text);
    scratch.lower.make_ascii_lowercase();
}

/// Lowercases `text` into `scratch` and returns `false` early when `needle` cannot occur.
/// On a possible match, also maps each lowercase byte to its source UTF-16 range.
fn fill_unicode_lower(text: &str, scratch: &mut QueryScratch, needle: &str) -> bool {
    // `str::to_lowercase()` applies context rules such as Greek `Final_Sigma`
    // (`"ΟΣ" -> "ος"` vs `"ΟΣΑ" -> "οσα"`) and lowercases ASCII runs in bulk.
    scratch.lower = text.to_lowercase();
    if !scratch.lower.contains(needle) {
        return false;
    }
    // Each scalar yields `ch.to_lowercase().count()` chars in both forms (`'Σ'` always
    // yields one char), so the source ranges line up with the lowercase chars.
    scratch.byte_ranges.clear();
    let mut lower_chars = scratch.lower.chars();
    let mut utf16_cursor = 0usize;
    for ch in text.chars() {
        let range = (utf16_cursor, utf16_cursor + ch.len_utf16());
        for _ in 0..ch.to_lowercase().count() {
            if let Some(lower) = lower_chars.next() {
                scratch
                    .byte_ranges
                    .extend(std::iter::repeat_n(range, lower.len_utf8()));
            }
        }
        utf16_cursor = range.1;
    }
    true
}

/// Appends a highlight span, merging it into the previous span when they touch or overlap.
fn push_span(spans: &mut Vec<Utf16HighlightSpan>, start: usize, end: usize) {
    match spans.last_mut() {
        Some(last) if start <= last.end => last.end = last.end.max(end),
        _ => spans.push(Utf16HighlightSpan { start, end }),
    }
}

#[derive(Clone, Copy)]
struct RankedIdx {
    score: f64,
    updated_at_ms: i64,
    orig_idx: usize,
}

fn parse_query_offset(cursor: Option<&str>) -> Result<usize, DirectoryError> {
    match cursor {
        None => Ok(0),
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| DirectoryError::InvalidCursor(raw.to_string())),
    }
}

/// Rank and paginate linked-document candidates without cloning entries outside the page window.
///
/// Evaluates `req.query` with one [`PreparedQuery`] and reusable [`QueryScratch`], ranks compact
/// match indices using partial selection (`select_nth_unstable_by`) under a strict total order,
/// and computes UTF-16 highlight spans plus owned [`EditorDocSummary`] values only for the
/// `start..end` page slice.
pub fn query_ranked_slice<T>(
    entries: &[T],
    req: &DocQueryRequest,
    view_of: impl Fn(&T) -> Option<RankedDocView<'_>>,
    to_summary: impl FnMut(&T) -> EditorDocSummary,
) -> Result<DocQueryPage, DirectoryError> {
    if req.cancel.is_cancelled() {
        return Ok(DocQueryPage {
            items: Vec::new(),
            next_cursor: None,
            cancelled: true,
        });
    }
    let offset = parse_query_offset(req.cursor.as_deref())?;
    query_ranked_slice_with_offset(entries, req, offset, view_of, to_summary)
}

pub(super) fn query_in_memory_docs(
    docs: &BTreeMap<EditorDocId, EditorDocSummary>,
    req: &DocQueryRequest,
) -> Result<DocQueryPage, DirectoryError> {
    if req.cancel.is_cancelled() {
        return Ok(DocQueryPage {
            items: Vec::new(),
            next_cursor: None,
            cancelled: true,
        });
    }
    let offset = parse_query_offset(req.cursor.as_deref())?;
    let entries: Vec<&EditorDocSummary> = docs.values().collect();
    query_ranked_slice_with_offset(
        &entries,
        req,
        offset,
        |doc| {
            Some(RankedDocView {
                id: doc.id.as_str(),
                title: doc.title.as_str(),
                updated_at_ms: doc.updated_at_ms,
            })
        },
        |doc| (*doc).clone(),
    )
}

fn query_ranked_slice_with_offset<T>(
    entries: &[T],
    req: &DocQueryRequest,
    offset: usize,
    view_of: impl Fn(&T) -> Option<RankedDocView<'_>>,
    mut to_summary: impl FnMut(&T) -> EditorDocSummary,
) -> Result<DocQueryPage, DirectoryError> {
    let prepared = PreparedQuery::new(&req.query);
    let mut scratch = QueryScratch::default();
    let mut ranked = if prepared.is_empty() {
        Vec::with_capacity(entries.len())
    } else {
        Vec::new()
    };

    for (orig_idx, entry) in entries.iter().enumerate() {
        if req.cancel.is_cancelled() {
            return Ok(DocQueryPage {
                items: Vec::new(),
                next_cursor: None,
                cancelled: true,
            });
        }
        let Some(view) = view_of(entry) else {
            continue;
        };
        if let Some(score) = prepared.score_with_scratch(view.title, &mut scratch) {
            ranked.push(RankedIdx {
                score,
                updated_at_ms: view.updated_at_ms,
                orig_idx,
            });
        }
    }

    let total = ranked.len();
    let limit = req.limit.max(1);
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let next_cursor = (end < total).then(|| end.to_string());

    if start >= end {
        return Ok(DocQueryPage {
            items: Vec::new(),
            next_cursor,
            cancelled: false,
        });
    }

    let cmp = |a: &RankedIdx, b: &RankedIdx| {
        a.score
            .total_cmp(&b.score)
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| {
                let id_a = view_of(&entries[a.orig_idx]).map_or("", |view| view.id);
                let id_b = view_of(&entries[b.orig_idx]).map_or("", |view| view.id);
                id_a.cmp(id_b)
            })
            .then_with(|| a.orig_idx.cmp(&b.orig_idx))
    };

    if end < total {
        ranked.select_nth_unstable_by(end, cmp);
    }
    if start > 0 {
        ranked[..end].select_nth_unstable_by(start, cmp);
    }
    let window = &mut ranked[start..end];
    blocksuite_playground_doc::wasm_sort::sort_unstable_by(window, cmp);

    let mut items = Vec::with_capacity(window.len());
    for item in window {
        let entry = &entries[item.orig_idx];
        let title_highlights = view_of(entry)
            .and_then(|view| prepared.match_utf16_with_scratch(view.title, &mut scratch))
            .map(|(_, spans)| spans)
            .unwrap_or_default();
        items.push(MatchedDocSummary {
            doc: to_summary(entry),
            score: item.score,
            title_highlights,
        });
    }

    Ok(DocQueryPage {
        items,
        next_cursor,
        cancelled: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::{EditorDocMode, InMemoryDocDirectory, WorkspaceDocDirectory};

    #[test]
    fn exact_substring_matcher_handles_ascii_unicode_and_emoji_utf16_spans() {
        let cases: &[(&str, &str, Option<&[(usize, usize)]>)] = &[
            // ASCII case folding
            ("Project Roadmap", "roadmap", Some(&[(8, 15)])),
            ("Alpha Beta Alpha", "ALPHA", Some(&[(0, 5), (11, 16)])),
            // Exact match vs non-match (threshold: 0 rejects fuzzy typos)
            ("Architecture", "architecture", Some(&[(0, 12)])),
            ("Architecture", "archtecture", None),
            // Unicode case folding (German umlaut, Greek, Cyrillic)
            ("Überblick & Änderung", "änder", Some(&[(12, 17)])),
            ("Ελλάδα Notes", "ελλάδα", Some(&[(0, 6)])),
            // Context-aware Greek Final_Sigma folding: positive & negative cases
            ("ΟΣ", "ος", Some(&[(0, 2)])),
            ("ος", "ΟΣ", Some(&[(0, 2)])),
            ("ΟΔΟΣ", "ΟΣ", Some(&[(2, 4)])),
            ("Τέλος Notes", "ΤΈΛΟΣ", Some(&[(0, 5)])),
            ("Τελος Notes", "ΤΕΛΟΣ", Some(&[(0, 5)])),
            ("ΟΣ", "οσ", None),
            ("ΟΔΟΣ", "οσ", None),
            ("ς", "σ", None),
            ("σ", "ς", None),
            // Emoji surrogate pairs: "🚀" is 2 UTF-16 code units; " " is 1 -> "Launch" starts at 3
            ("🚀 Launch Plan", "launch", Some(&[(3, 9)])),
            ("🚀 Launch 🚀", "🚀", Some(&[(0, 2), (10, 12)])),
            // ZWJ family emoji: 4 code points (2 each) + 3 ZWJs (1 each) = 11 UTF-16 units
            ("👨‍👩‍👧‍👦 Family", "family", Some(&[(12, 18)])),
            // Trailing/leading whitespace is preserved verbatim (no trimming)
            ("Foo Bar", "Foo ", Some(&[(0, 4)])),
            ("Foobar", "Foo ", None),
            ("Anything", "   ", None),
            // Empty query matches all with empty highlights
            ("Anything", "", Some(&[])),
            // Multi-char lowercase expansion ('İ' -> 'i' + '\u{307}') enforces scalar boundaries
            ("İx", "i", None),
            ("İx", "İ", Some(&[(0, 1)])),
            ("İx", "i\u{307}x", Some(&[(0, 2)])),
        ];

        for &(title, query, expected) in cases {
            let actual = match_exact_substring_utf16(title, query);
            match (actual, expected) {
                (None, None) => {}
                (Some((score, spans)), Some(exp)) => {
                    let got: Vec<(usize, usize)> = spans.iter().map(|s| (s.start, s.end)).collect();
                    assert_eq!(got, exp, "title={title:?} query={query:?}");
                    assert!(
                        (0.0..=0.5).contains(&score),
                        "unexpected score {score} for title={title:?} query={query:?}"
                    );
                }
                (got, exp) => {
                    panic!("title={title:?} query={query:?}: got {got:?}, expected {exp:?}")
                }
            }
        }
    }

    #[test]
    fn prepared_query_preserves_scalar_scores_and_utf16_spans() {
        let cases = [
            ("🚀猫🚀", "🚀", Some((1.0 / 3.0, vec![(0, 2), (3, 5)]))),
            ("前🚀猫后", "🚀猫", Some((0.25, vec![(1, 4)]))),
            ("🚀🚀", "🚀", Some((0.25, vec![(0, 4)]))),
            ("İi", "i", Some((1.0 / 3.0, vec![(1, 2)]))),
            ("İ猫", "i\u{307}", Some((1.0 / 6.0, vec![(0, 1)]))),
            ("ΟΣ", "οσ", None),
        ];
        for (title, query, expected) in cases {
            let result = PreparedQuery::new(query).match_utf16(title);
            assert_eq!(result, match_exact_substring_utf16(title, query));
            let actual = result.map(|(score, spans)| {
                (
                    score,
                    spans
                        .into_iter()
                        .map(|span| (span.start, span.end))
                        .collect::<Vec<_>>(),
                )
            });
            match (actual, expected) {
                (Some((score, spans)), Some((expected_score, expected_spans))) => {
                    assert!((score - expected_score).abs() < f64::EPSILON);
                    assert_eq!(spans, expected_spans);
                }
                (actual, expected) => assert_eq!(actual, expected),
            }
        }
    }

    /// Allocates a lowercase copy and UTF-16 tables for every text, as the matcher did
    /// before it reused buffers. The scratch matcher must give the same results.
    fn reference_match(text: &str, query: &str) -> Option<(f64, Vec<Utf16HighlightSpan>)> {
        let query_lower = query.to_lowercase();
        if query_lower.is_empty() {
            return Some((0.0, Vec::new()));
        }
        let units: Vec<u16> = query_lower.encode_utf16().collect();
        let lower = text.to_lowercase();
        let hay: Vec<u16> = lower.encode_utf16().collect();
        let mut ranges = Vec::new();
        let mut lower_chars = lower.chars();
        let mut cursor = 0;
        let mut hay_scalars = 0;
        for ch in text.chars() {
            let range = (cursor, cursor + ch.len_utf16());
            for _ in 0..ch.to_lowercase().count() {
                if let Some(c) = lower_chars.next() {
                    hay_scalars += 1;
                    ranges.extend(std::iter::repeat_n(range, c.len_utf16()));
                }
            }
            cursor = range.1;
        }
        let (n, h) = (units.len(), hay.len());
        let mut spans: Vec<Utf16HighlightSpan> = Vec::new();
        let mut i = 0;
        while i + n <= h {
            let at_start = i == 0 || ranges[i - 1] != ranges[i];
            let at_end = i + n == h || ranges[i + n - 1] != ranges[i + n];
            if at_start && at_end && hay[i..i + n] == units[..] {
                push_span(&mut spans, ranges[i].0, ranges[i + n - 1].1);
                i += n;
            } else {
                i += 1;
            }
        }
        if spans.is_empty() {
            return None;
        }
        let score = if n == h {
            0.0
        } else {
            let ratio = query_lower.chars().count() as f64 / hay_scalars as f64;
            ((1.0 - ratio) * 0.5).clamp(1e-6, 0.5)
        };
        Some((score, spans))
    }

    #[test]
    fn scratch_matcher_and_scorer_equal_reference_matcher() {
        let texts = [
            "",
            "abab",
            "aaaa",
            "Spec Document",
            "documentation estimated",
            "00042 00420 04200",
            "İstanbul",
            "İx İi i\u{307}",
            "\u{212A}elvin ΟΣ",
            "ΟΣΑ ΟΔΟΣ Τέλος",
            "Straße ﬁle",
            "前🚀猫后🚀猫",
            "👨‍👩‍👧‍👦 Family",
            "مرحبا بالعالم Spec",
            "שלום עולם spec",
            "Überblick & Änderung",
        ];
        let queries = [
            "",
            "ab",
            "a",
            "aa",
            "spec",
            "SPEC",
            "e",
            "documentation",
            "estimated",
            "00042",
            "0",
            "missing",
            "i",
            "İ",
            "i\u{307}",
            "İstanbul",
            "k",
            "ος",
            "οσ",
            "σ",
            "ΟΣ",
            "ss",
            "ß",
            "fi",
            "猫",
            "🚀猫",
            "😀",
            "family",
            " ",
            "بالعالم",
            "עולם",
            "änder",
        ];
        let mut scratch = QueryScratch::default();
        for query in queries {
            let prepared = PreparedQuery::new(query);
            for text in texts {
                let expected = reference_match(text, query);
                let label = format!("text={text:?} query={query:?}");
                assert_eq!(
                    prepared.match_utf16_with_scratch(text, &mut scratch),
                    expected,
                    "{label}"
                );
                assert_eq!(
                    prepared.score_with_scratch(text, &mut scratch),
                    expected.as_ref().map(|(score, _)| *score),
                    "{label}"
                );
                assert_eq!(prepared.match_utf16(text), expected, "{label}");
            }
        }
        let cases: [(&str, &str, Option<&[(usize, usize)]>); 5] = [
            ("abab", "ab", Some(&[(0, 4)])),
            ("İstanbul", "i", None),
            ("İstanbul", "İ", Some(&[(0, 1)])),
            ("ΟΣ", "ος", Some(&[(0, 2)])),
            ("ΟΣΑ", "ος", None),
        ];
        for (text, query, expected) in cases {
            let spans = PreparedQuery::new(query)
                .match_utf16_with_scratch(text, &mut scratch)
                .map(|(_, spans)| spans.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>());
            assert_eq!(spans.as_deref(), expected, "text={text:?} query={query:?}");
        }
    }

    fn reference_full_sort(
        entries: &[(EditorDocSummary, bool)],
        req: &DocQueryRequest,
    ) -> DocQueryPage {
        let offset = req
            .cursor
            .as_deref()
            .map(|raw| raw.parse::<usize>().expect("valid offset"))
            .unwrap_or(0);
        let mut matches = Vec::new();
        for (doc, trashed) in entries {
            if *trashed {
                continue;
            }
            if let Some((score, title_highlights)) =
                match_exact_substring_utf16(&doc.title, &req.query)
            {
                matches.push(MatchedDocSummary {
                    doc: doc.clone(),
                    score,
                    title_highlights,
                });
            }
        }
        matches.sort_by(|a, b| {
            a.score
                .total_cmp(&b.score)
                .then_with(|| b.doc.updated_at_ms.cmp(&a.doc.updated_at_ms))
                .then_with(|| a.doc.id.cmp(&b.doc.id))
        });
        let limit = req.limit.max(1);
        let start = offset.min(matches.len());
        let end = start.saturating_add(limit).min(matches.len());
        let next_cursor = (end < matches.len()).then(|| end.to_string());
        DocQueryPage {
            items: matches[start..end].to_vec(),
            next_cursor,
            cancelled: false,
        }
    }

    #[test]
    fn query_ranked_slice_and_in_memory_match_full_sort_across_pages_ties_and_edges() {
        let mut raw_entries = Vec::with_capacity(1_000);
        for i in 0..1_000usize {
            let trashed = i % 25 == 24;
            let title = if i % 5 == 0 {
                match i % 20 {
                    0 => "Roadmap".to_string(),
                    5 => format!("🚀 Launch Roadmap {i:04}"),
                    10 => "Roadmap Tie".to_string(),
                    _ => format!("2026 Engineering Roadmap & Milestones {i:04}"),
                }
            } else {
                format!("Architecture Note {i:04}")
            };
            // Deliberately create ties on both score and timestamp.
            let updated_at_ms = 1_700_000_000_000i64 + ((i / 10) as i64) * 1_000;
            raw_entries.push((
                EditorDocSummary {
                    id: EditorDocId::new(format!("doc-{i:04}")),
                    title,
                    mode: if i % 7 == 0 {
                        EditorDocMode::Edgeless
                    } else {
                        EditorDocMode::Page
                    },
                    updated_at_ms,
                },
                trashed,
            ));
        }

        let in_mem = InMemoryDocDirectory::with_docs(
            raw_entries
                .iter()
                .filter(|(_, trashed)| !trashed)
                .map(|(doc, _)| doc.clone()),
        );

        let page_cases: &[(&str, Option<&str>, usize)] = &[
            ("", None, 20),
            ("", Some("40"), 20),
            ("", Some("940"), 20),       // end == total (960)
            ("", Some("960"), 20),       // offset == total
            ("", Some("1500"), 20),      // offset > total
            ("", None, 0),               // limit == 0 clamps to 1
            ("", Some("0"), usize::MAX), // saturating_add guard
            ("roadmap", None, 20),
            ("roadmap", Some("60"), 25),
            ("roadmap", Some("180"), 20), // end == total (200)
            ("roadmap", Some("200"), 20), // offset == total
            ("🚀", None, 15),
            ("missing-zzz", None, 20),
        ];

        let max_offset = usize::MAX.to_string();
        for &(query, cursor, limit) in page_cases {
            let req = DocQueryRequest::new(query, limit).with_cursor(cursor.map(str::to_string));
            let expected = reference_full_sort(&raw_entries, &req);

            let sliced = query_ranked_slice(
                &raw_entries,
                &req,
                |(doc, trashed)| {
                    (!trashed).then(|| RankedDocView {
                        id: doc.id.as_str(),
                        title: doc.title.as_str(),
                        updated_at_ms: doc.updated_at_ms,
                    })
                },
                |(doc, _)| doc.clone(),
            )
            .expect("query_ranked_slice");
            assert_eq!(
                sliced, expected,
                "slice mismatch for query={query:?} cursor={cursor:?} limit={limit}"
            );

            let mem_page = in_mem.query_linked_docs(&req).expect("in_memory");
            assert_eq!(
                mem_page, expected,
                "in_memory mismatch for query={query:?} cursor={cursor:?} limit={limit}"
            );
        }

        // Explicit `usize::MAX` offset must return an empty page without overflowing.
        let overflow_req = DocQueryRequest::new("roadmap", 20).with_cursor(Some(max_offset));
        let overflow_page = in_mem.query_linked_docs(&overflow_req).expect("max offset");
        assert!(overflow_page.items.is_empty());
        assert_eq!(overflow_page.next_cursor, None);
        assert!(!overflow_page.cancelled);

        // Invalid cursor returns InvalidCursor.
        let bad_req = DocQueryRequest::new("roadmap", 20).with_cursor(Some("not-a-num".into()));
        assert_eq!(
            in_mem.query_linked_docs(&bad_req),
            Err(DirectoryError::InvalidCursor("not-a-num".into()))
        );

        // Identical score, timestamp, and ID preserve original slice order via `orig_idx`.
        let dup_entries: Vec<(EditorDocSummary, bool)> = (0..12)
            .map(|i| {
                (
                    EditorDocSummary {
                        id: EditorDocId::new("same-id"),
                        title: format!("Tie {i:02}"),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 500,
                    },
                    false,
                )
            })
            .collect();
        for &(offset, limit) in &[(0, 4), (4, 4), (8, 4), (10, 4)] {
            let req = DocQueryRequest::new("tie", limit).with_cursor(Some(offset.to_string()));
            let expected = reference_full_sort(&dup_entries, &req);
            let actual = query_ranked_slice(
                &dup_entries,
                &req,
                |(doc, _)| {
                    Some(RankedDocView {
                        id: doc.id.as_str(),
                        title: doc.title.as_str(),
                        updated_at_ms: doc.updated_at_ms,
                    })
                },
                |(doc, _)| doc.clone(),
            )
            .expect("dup tie page");
            assert_eq!(actual, expected, "dup tie offset={offset} limit={limit}");
        }
    }
}
