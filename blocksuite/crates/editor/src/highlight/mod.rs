//! Pure-Rust line-state-machine syntax highlighter.
//!
//! Replaces regex/Wasm highlighters with a deterministic, linear-time per-line lexer
//! that propagates multi-line state (block comments, multi-line strings, template
//! literals) across lines. Single-line edits re-lex only until the end-of-line state
//! converges with the cached state of the next line.

mod languages;
mod lexer;

use std::{collections::HashMap, ops::Range, sync::Arc};

use ui::Hsla;

use crate::theme::ThemeMode;

pub use languages::{LanguageId, LanguageSpec, language_spec, resolve_language};
pub use lexer::{LineState, lex_line};

/// Semantic token slots mapped to light and dark theme colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Macro,
    Property,
    Constant,
    Tag,
    DiffAdded,
    DiffRemoved,
}

/// One byte-offset highlight span within a single line of source code. Each span is not empty,
/// the spans of a line are in order and do not overlap, and they start and end on character
/// boundaries of the line (`spans_fit_line`; an empty line has no spans). The lexer makes them
/// so, and the text shaping of a code line needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub bytes: Range<usize>,
    pub kind: TokenKind,
}

/// Whether `spans` are not empty, are in order, do not overlap, and start and end on character
/// boundaries of `line`.
pub(crate) fn spans_fit_line(line: &str, spans: &[HighlightSpan]) -> bool {
    let mut end = 0;
    spans.iter().all(|span| {
        let fits = end <= span.bytes.start
            && span.bytes.start < span.bytes.end
            && line.is_char_boundary(span.bytes.start)
            && line.is_char_boundary(span.bytes.end);
        end = span.bytes.end;
        fits
    })
}

/// Highlighted spans and outgoing lexer state for a single source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightedLine {
    pub spans: Vec<HighlightSpan>,
    pub end_state: LineState,
}

/// Highlight a single line starting from `start_state`.
pub fn highlight_line(lang: LanguageId, line: &str, start_state: LineState) -> HighlightedLine {
    lex_line(lang, line, start_state)
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

fn line_count(text: &str) -> usize {
    count_newlines(text.as_bytes()) + 1
}

fn common_prefix_bytes(a: &[u8], b: &[u8]) -> usize {
    let mut i = 0;
    for (ac, bc) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        if ac != bc {
            break;
        }
        i += 8;
    }
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    i
}

fn common_suffix_bytes(a: &[u8], b: &[u8]) -> usize {
    let mut matched = 0;
    for (ac, bc) in a.rchunks_exact(8).zip(b.rchunks_exact(8)) {
        if ac != bc {
            break;
        }
        matched += 8;
    }
    while matched < a.len()
        && matched < b.len()
        && a[a.len() - 1 - matched] == b[b.len() - 1 - matched]
    {
        matched += 1;
    }
    matched
}

fn highlight_document_for_lang(lang: LanguageId, text: &str) -> Vec<HighlightedLine> {
    let mut state = LineState::Normal;
    let mut out = Vec::with_capacity(line_count(text));
    for line in text.split('\n') {
        let highlighted = lex_line(lang, line, state);
        state = highlighted.end_state;
        out.push(highlighted);
    }
    out
}

/// Highlight a full multi-line document, propagating lexer state across lines.
pub fn highlight_document(language: &str, text: &str) -> Vec<HighlightedLine> {
    highlight_document_for_lang(resolve_language(language), text)
}

/// Incrementally re-highlight `lines` starting at `changed_line`, stopping as soon as
/// a line's outgoing [`LineState`] matches the previously cached state.
///
/// Returns the number of lines re-lexed.
pub fn highlight_incremental(
    language: &str,
    lines: &[&str],
    cache: &mut Vec<HighlightedLine>,
    changed_line: usize,
) -> usize {
    highlight_incremental_range(language, lines, cache, changed_line, changed_line)
}

/// Incrementally re-lex lines starting at `first_changed`, continuing at least past
/// `last_changed` before allowing early convergence when `end_state` matches.
pub fn highlight_incremental_range(
    language: &str,
    lines: &[&str],
    cache: &mut Vec<HighlightedLine>,
    first_changed: usize,
    last_changed: usize,
) -> usize {
    let lang = resolve_language(language);
    if cache.len() != lines.len() || first_changed >= lines.len() {
        cache.clear();
        let mut state = LineState::Normal;
        for line in lines {
            let hl = lex_line(lang, line, state);
            state = hl.end_state;
            cache.push(hl);
        }
        return lines.len();
    }

    let mut state = if first_changed == 0 {
        LineState::Normal
    } else {
        cache[first_changed - 1].end_state
    };
    let mut relexed = 0;
    for idx in first_changed..lines.len() {
        let prev_end = cache[idx].end_state;
        let next = lex_line(lang, lines[idx], state);
        state = next.end_state;
        cache[idx] = next;
        relexed += 1;
        if idx > last_changed && state == prev_end {
            break;
        }
    }
    relexed
}

struct CachedHighlight {
    lang: LanguageId,
    text: String,
    lines: Arc<[HighlightedLine]>,
    last_used: u64,
}

#[derive(Default)]
struct BlockHighlightCache {
    entries: HashMap<String, CachedHighlight>,
    tick: u64,
}

impl BlockHighlightCache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn evict_lru_if_full(&mut self) {
        if self.entries.len() < MAX_HIGHLIGHT_CACHE_ENTRIES {
            return;
        }
        if let Some(oldest_key) = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest_key);
        }
    }
}

const MAX_HIGHLIGHT_CACHE_ENTRIES: usize = 128;

thread_local! {
    static BLOCK_HIGHLIGHT_CACHE: std::cell::RefCell<BlockHighlightCache> =
        std::cell::RefCell::new(BlockHighlightCache::default());
}

enum OldLines<'a> {
    Owned(&'a mut [HighlightedLine]),
    Shared(&'a [HighlightedLine]),
}

impl OldLines<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Owned(lines) => lines.len(),
            Self::Shared(lines) => lines.len(),
        }
    }

    fn end_state(&self, idx: usize) -> LineState {
        match self {
            Self::Owned(lines) => lines[idx].end_state,
            Self::Shared(lines) => lines[idx].end_state,
        }
    }

    fn extend_into(&mut self, range: Range<usize>, out: &mut Vec<HighlightedLine>) {
        match self {
            Self::Owned(lines) => out.extend(lines[range].iter_mut().map(|line| HighlightedLine {
                spans: std::mem::take(&mut line.spans),
                end_state: line.end_state,
            })),
            Self::Shared(lines) => out.extend_from_slice(&lines[range]),
        }
    }
}

fn splice_highlighted_lines(
    lang: LanguageId,
    mid_slice: Option<&str>,
    suf_slice: &str,
    mut old: OldLines<'_>,
    new_len: usize,
    prefix: usize,
    suffix: usize,
) -> Vec<HighlightedLine> {
    let mut out = Vec::with_capacity(new_len);
    old.extend_into(0..prefix, &mut out);
    let mut state = out.last().map_or(LineState::Normal, |line| line.end_state);
    if let Some(mid) = mid_slice {
        for line in mid.split('\n') {
            let hl = lex_line(lang, line, state);
            state = hl.end_state;
            out.push(hl);
        }
    }
    if suffix > 0 {
        let old_suffix_start = old.len() - suffix;
        let old_pre_suffix_state = if old_suffix_start == 0 {
            LineState::Normal
        } else {
            old.end_state(old_suffix_start - 1)
        };
        if state == old_pre_suffix_state {
            old.extend_into(old_suffix_start..(old_suffix_start + suffix), &mut out);
        } else {
            for (k, line) in suf_slice.split('\n').enumerate() {
                let old_idx = old_suffix_start + k;
                let old_end = old.end_state(old_idx);
                let hl = lex_line(lang, line, state);
                state = hl.end_state;
                out.push(hl);
                if state == old_end {
                    old.extend_into((old_idx + 1)..(old_suffix_start + suffix), &mut out);
                    break;
                }
            }
        }
    }
    out
}

/// Highlight a code block by `block_id`, returning a shared [`Arc<[HighlightedLine]>`]
/// with exact source-text verification, incremental line convergence, and bounded LRU eviction.
pub fn highlight_block_cached(
    block_id: &str,
    language: &str,
    text: &str,
) -> Arc<[HighlightedLine]> {
    let lang = resolve_language(language);
    BLOCK_HIGHLIGHT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let tick = cache.next_tick();
        if let Some(entry) = cache.entries.get_mut(block_id)
            && entry.lang == lang
        {
            entry.last_used = tick;
            let old_bytes = entry.text.as_bytes();
            let new_bytes = text.as_bytes();
            let bp = common_prefix_bytes(old_bytes, new_bytes);
            if bp == old_bytes.len() && old_bytes.len() == new_bytes.len() {
                return Arc::clone(&entry.lines);
            }
            let (prefix, mid_start) = match old_bytes[..bp].iter().rposition(|&b| b == b'\n') {
                Some(nl) => (count_newlines(&old_bytes[..=nl]), nl + 1),
                None => (0, 0),
            };
            let anchor = mid_start.saturating_sub(1);
            let bs = common_suffix_bytes(&old_bytes[anchor..], &new_bytes[anchor..]);
            let common_suf = &new_bytes[new_bytes.len() - bs..];
            let (suffix, new_suf_start, old_suf_start, mid_slice, new_len) =
                match common_suf.iter().position(|&b| b == b'\n') {
                    Some(rel) => {
                        let suf_nl = new_bytes.len() - bs + rel;
                        let new_suf_start = suf_nl + 1;
                        let old_suf_start = old_bytes.len() - (new_bytes.len() - new_suf_start);
                        let suffix = count_newlines(&new_bytes[new_suf_start..]) + 1;
                        if new_suf_start == mid_start {
                            (suffix, new_suf_start, old_suf_start, None, prefix + suffix)
                        } else {
                            let mid = &text[mid_start..suf_nl];
                            let mid_lines = count_newlines(mid.as_bytes()) + 1;
                            (
                                suffix,
                                new_suf_start,
                                old_suf_start,
                                Some(mid),
                                prefix + mid_lines + suffix,
                            )
                        }
                    }
                    None => {
                        let mid = &text[mid_start..];
                        let mid_lines = count_newlines(mid.as_bytes()) + 1;
                        (
                            0,
                            new_bytes.len(),
                            old_bytes.len(),
                            Some(mid),
                            prefix + mid_lines,
                        )
                    }
                };
            let old_len = entry.lines.len();
            let suf_slice = &text[new_suf_start..];

            if old_len == new_len
                && let Some(lines) = Arc::get_mut(&mut entry.lines)
            {
                let suffix_start = new_len - suffix;
                let old_pre_suffix_state = if suffix_start == 0 {
                    LineState::Normal
                } else {
                    lines[suffix_start - 1].end_state
                };
                let mut state = if prefix == 0 {
                    LineState::Normal
                } else {
                    lines[prefix - 1].end_state
                };
                if let Some(mid) = mid_slice {
                    for (idx, line) in (prefix..suffix_start).zip(mid.split('\n')) {
                        let next = lex_line(lang, line, state);
                        state = next.end_state;
                        lines[idx] = next;
                    }
                }
                if suffix > 0 && state != old_pre_suffix_state {
                    for (idx, line) in (suffix_start..new_len).zip(suf_slice.split('\n')) {
                        let prev_end = lines[idx].end_state;
                        let next = lex_line(lang, line, state);
                        state = next.end_state;
                        lines[idx] = next;
                        if state == prev_end {
                            break;
                        }
                    }
                }
                entry
                    .text
                    .replace_range(mid_start..old_suf_start, &text[mid_start..new_suf_start]);
                debug_assert_eq!(entry.text, text);
                return Arc::clone(&entry.lines);
            }

            let buf = if let Some(slice) = Arc::get_mut(&mut entry.lines) {
                splice_highlighted_lines(
                    lang,
                    mid_slice,
                    suf_slice,
                    OldLines::Owned(slice),
                    new_len,
                    prefix,
                    suffix,
                )
            } else {
                splice_highlighted_lines(
                    lang,
                    mid_slice,
                    suf_slice,
                    OldLines::Shared(&entry.lines),
                    new_len,
                    prefix,
                    suffix,
                )
            };
            let shared: Arc<[HighlightedLine]> = Arc::from(buf);
            entry
                .text
                .replace_range(mid_start..old_suf_start, &text[mid_start..new_suf_start]);
            debug_assert_eq!(entry.text, text);
            entry.lines = Arc::clone(&shared);
            return shared;
        }

        cache.evict_lru_if_full();
        let lines: Arc<[HighlightedLine]> = Arc::from(highlight_document_for_lang(lang, text));
        cache.entries.insert(
            block_id.to_string(),
            CachedHighlight {
                lang,
                text: text.to_string(),
                lines: Arc::clone(&lines),
                last_used: tick,
            },
        );
        lines
    })
}

/// Resolve a semantic [`TokenKind`] into a crisp light or dark theme color.
pub fn syntax_color(kind: TokenKind, mode: ThemeMode) -> Hsla {
    let rgb = match mode {
        ThemeMode::Light => match kind {
            TokenKind::Plain => 0x1E1E1E,
            TokenKind::Keyword => 0xCF222E,
            TokenKind::Type => 0x953800,
            TokenKind::Function => 0x8250DF,
            TokenKind::String => 0x0A3069,
            TokenKind::Number => 0x0550AE,
            TokenKind::Comment => 0x6E7781,
            TokenKind::Operator => 0x0550AE,
            TokenKind::Punctuation => 0x57606A,
            TokenKind::Macro => 0x953800,
            TokenKind::Property => 0x116329,
            TokenKind::Constant => 0x0550AE,
            TokenKind::Tag => 0x116329,
            TokenKind::DiffAdded => 0x116329,
            TokenKind::DiffRemoved => 0xCF222E,
        },
        ThemeMode::Dark => match kind {
            TokenKind::Plain => 0xE6EDF3,
            TokenKind::Keyword => 0xFF7B72,
            TokenKind::Type => 0xFFA657,
            TokenKind::Function => 0xD2A8FF,
            TokenKind::String => 0xA5D6FF,
            TokenKind::Number => 0x79C0FF,
            TokenKind::Comment => 0x8B949E,
            TokenKind::Operator => 0x79C0FF,
            TokenKind::Punctuation => 0x9CA3AF,
            TokenKind::Macro => 0xFFA657,
            TokenKind::Property => 0x7EE787,
            TokenKind::Constant => 0x79C0FF,
            TokenKind::Tag => 0x7EE787,
            TokenKind::DiffAdded => 0x7EE787,
            TokenKind::DiffRemoved => 0xFF7B72,
        },
    };
    ui::rgb(rgb).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_fit_line_accepts_only_ordered_non_empty_spans_on_character_boundaries() {
        let span = |bytes: Range<usize>| HighlightSpan {
            bytes,
            kind: TokenKind::Keyword,
        };
        // "a混b": `混` takes bytes 1..4.
        let line = "a混b";
        let cases: [(&str, Vec<HighlightSpan>, bool); 8] = [
            ("no spans", vec![], true),
            ("adjacent", vec![span(0..1), span(1..4), span(4..5)], true),
            ("gap", vec![span(0..1), span(4..5)], true),
            ("empty span", vec![span(1..1)], false),
            ("out of order", vec![span(4..5), span(0..1)], false),
            ("overlapping", vec![span(0..4), span(1..5)], false),
            ("past the end", vec![span(4..6)], false),
            ("inside a character", vec![span(0..2)], false),
        ];
        for (case, spans, expected) in cases {
            assert_eq!(spans_fit_line(line, &spans), expected, "{case}");
        }
    }

    #[test]
    fn every_lexer_makes_spans_that_fit_their_lines() {
        // Escapes before multi-byte characters in strings, raw strings, and regular expressions,
        // empty and blank lines, CRLF line ends, strings and comments that stay open up to the
        // end of the text, a long token, and combining marks, ZWJ sequences, flags, and
        // right-to-left text.
        let long_token = format!("x{}混", "y".repeat(4096));
        let corpus = [
            r#"let a = "\混"; let b = '\🚀'; let c = r"\混"; let d = /\混/u;"#,
            "s = '\\é' + \"\\\u{0301}\" + `\\👨‍👩‍👧‍👦` # 混 🇯🇵 مرحبا שלום",
            "",
            "   \t  ",
            "x = 1;\r",
            "/* comment 中文 🚀 \r",
            "still open \\混",
            "\"\"\" doc 混 \\",
            r#"<!-- 混 --> <p a="\混">🎉</p> {{ 混 }} $\alpha$ % 混"#,
            "# 标题 `code \\混` **粗** - [ ] e\u{0301} n\u{0303}",
            "+ added 混\n- removed 🚀",
            &long_token,
            "\"unclosed string \\",
            "'unclosed 混",
        ]
        .join("\n");
        for lang in languages::ALL_LANGUAGES {
            let lines = highlight_document_for_lang(lang, &corpus);
            for (index, line) in corpus.split('\n').enumerate() {
                let spans = &lines[index].spans;
                assert!(
                    spans_fit_line(line, spans),
                    "{lang:?} line {index} {line:?}: {spans:?}"
                );
            }
        }
    }

    #[test]
    fn resolves_language_aliases_across_thirty_families() {
        let cases = [
            ("rs", LanguageId::Rust),
            ("rust", LanguageId::Rust),
            ("ts", LanguageId::TypeScript),
            ("typescript", LanguageId::TypeScript),
            ("tsx", LanguageId::Tsx),
            ("js", LanguageId::JavaScript),
            ("py", LanguageId::Python),
            ("go", LanguageId::Go),
            ("c", LanguageId::C),
            ("cpp", LanguageId::Cpp),
            ("java", LanguageId::Java),
            ("kt", LanguageId::Kotlin),
            ("swift", LanguageId::Swift),
            ("bash", LanguageId::Shell),
            ("json", LanguageId::Json),
            ("yml", LanguageId::Yaml),
            ("toml", LanguageId::Toml),
            ("sql", LanguageId::Sql),
            ("html", LanguageId::Html),
            ("css", LanguageId::Css),
            ("md", LanguageId::Markdown),
            ("tex", LanguageId::Latex),
            ("typ", LanguageId::Typst),
            ("mermaid", LanguageId::Mermaid),
            ("gql", LanguageId::Graphql),
            ("dockerfile", LanguageId::Dockerfile),
            ("diff", LanguageId::Diff),
            ("rb", LanguageId::Ruby),
            ("php", LanguageId::Php),
            ("cs", LanguageId::CSharp),
            ("lua", LanguageId::Lua),
            ("zig", LanguageId::Zig),
            ("unknown-lang", LanguageId::Plain),
        ];
        for (alias, expected) in cases {
            assert_eq!(resolve_language(alias), expected, "alias={alias}");
        }
    }

    #[test]
    fn multiline_state_propagates_and_incremental_relex_converges() {
        let lines = [
            "/* start comment",
            "still comment",
            "end comment */",
            "fn alpha() -> usize { 42 }",
            "let beta = \"hello\";",
        ];
        let mut cache = highlight_document("rust", &lines.join("\n"));
        assert_eq!(cache.len(), 5);
        assert!(cache[1].spans.iter().all(|s| s.kind == TokenKind::Comment));
        assert_eq!(cache[2].end_state, LineState::Normal);
        assert!(cache[3].spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(cache[3].spans.iter().any(|s| s.kind == TokenKind::Number));
        assert!(cache[4].spans.iter().any(|s| s.kind == TokenKind::String));

        // Editing line 3 without changing its end state re-lexes line 3 and converges on line 4.
        let edited = [
            "/* start comment",
            "still comment",
            "end comment */",
            "fn alpha() -> usize { 99 }",
            "let beta = \"hello\";",
        ];
        let count = highlight_incremental("rust", &edited, &mut cache, 3);
        assert!(count <= 2, "expected early convergence, relexed {count}");
    }

    #[test]
    fn latex_and_typescript_tokens_classify_distinct_semantic_slots() {
        let tex = highlight_document("latex", r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}");
        assert!(tex[0].spans.iter().any(|s| s.kind == TokenKind::Macro));
        assert!(tex[0].spans.iter().any(|s| s.kind == TokenKind::Number));
        assert!(
            tex[0]
                .spans
                .iter()
                .any(|s| s.kind == TokenKind::Punctuation)
        );

        let ts = highlight_document("ts", "export const count: number = 3; // total");
        let kinds: Vec<TokenKind> = ts[0].spans.iter().map(|s| s.kind).collect();
        assert!(kinds.contains(&TokenKind::Keyword));
        assert!(kinds.contains(&TokenKind::Type));
        assert!(kinds.contains(&TokenKind::Number));
        assert!(kinds.contains(&TokenKind::Comment));
    }

    #[test]
    fn js_python_single_quoted_strings_and_rust_raw_strings_highlight_correctly() {
        let js = highlight_document("js", "const s = 'hello';");
        assert!(js[0].spans.iter().any(|s| s.kind == TokenKind::String
            && &("const s = 'hello';")[s.bytes.clone()] == "'hello'"));

        let py = highlight_document("python", "msg = 'world'");
        assert!(py[0].spans.iter().any(
            |s| s.kind == TokenKind::String && &("msg = 'world'")[s.bytes.clone()] == "'world'"
        ));

        let rs_src = r##"let raw = r#"a "quoted" b"#;"##;
        let rs = highlight_document("rust", rs_src);
        assert!(
            rs[0].spans.iter().any(|s| s.kind == TokenKind::String
                && &rs_src[s.bytes.clone()] == r##"r#"a "quoted" b"#"##)
        );
    }

    #[test]
    fn cached_code_block_edit_uses_incremental_relex_path() {
        let block_id = "test-code-block-incremental";
        let v1 = "/* comment */\nfn a() {}\nlet x = 1;\nlet y = 2;";
        let v2 = "/* comment */\nfn a() {}\nlet x = 42;\nlet y = 2;";
        let first = highlight_block_cached(block_id, "rust", v1);
        let first_hit = highlight_block_cached(block_id, "rust", v1);
        assert!(
            Arc::ptr_eq(&first, &first_hit),
            "cache hit must share Arc without cloning"
        );
        let second = highlight_block_cached(block_id, "rust", v2);
        let expected = highlight_document("rust", v2);
        assert_eq!(first.len(), 4);
        assert_eq!(second.as_ref(), expected.as_slice());

        // Simultaneous non-contiguous edit on lines 0 and 2 while line 1 is unchanged.
        let v3 = "let alpha = \"hi\";\nfn a() {}\nconst Z: usize = 99;\nlet y = 2;";
        let third = highlight_block_cached(block_id, "rust", v3);
        assert_eq!(third.as_ref(), highlight_document("rust", v3).as_slice());

        // Bounded LRU eviction: inserting > 128 entries keeps hot entries warm instead of clearing all.
        let hot_id = "test-code-block-lru-hot";
        let hot = highlight_block_cached(hot_id, "rust", "let hot = 1;");
        for i in 0..MAX_HIGHLIGHT_CACHE_ENTRIES + 8 {
            let _ = highlight_block_cached(&format!("test-lru-filler-{i}"), "rust", "let x = 0;");
            let _ = highlight_block_cached(hot_id, "rust", "let hot = 1;");
        }
        let hot_after = highlight_block_cached(hot_id, "rust", "let hot = 1;");
        assert!(
            Arc::ptr_eq(&hot, &hot_after),
            "hot entry must survive bounded LRU eviction"
        );
    }

    #[test]
    fn language_filters_have_zero_false_negatives_and_resolve_handles_unicode_and_length() {
        use LanguageId::*;
        let all_languages = [
            Plain, Rust, TypeScript, Tsx, JavaScript, Python, Go, C, Cpp, Java, Kotlin, Swift,
            Shell, Json, Yaml, Toml, Sql, Html, Css, Markdown, Latex, Typst, Mermaid, Graphql,
            Dockerfile, Diff, Ruby, Php, CSharp, Lua, Zig,
        ];
        for lang in all_languages {
            // Keep ALL_LANGUAGES exhaustive when LanguageId changes.
            match lang {
                LanguageId::Plain
                | LanguageId::Rust
                | LanguageId::TypeScript
                | LanguageId::Tsx
                | LanguageId::JavaScript
                | LanguageId::Python
                | LanguageId::Go
                | LanguageId::C
                | LanguageId::Cpp
                | LanguageId::Java
                | LanguageId::Kotlin
                | LanguageId::Swift
                | LanguageId::Shell
                | LanguageId::Json
                | LanguageId::Yaml
                | LanguageId::Toml
                | LanguageId::Sql
                | LanguageId::Html
                | LanguageId::Css
                | LanguageId::Markdown
                | LanguageId::Latex
                | LanguageId::Typst
                | LanguageId::Mermaid
                | LanguageId::Graphql
                | LanguageId::Dockerfile
                | LanguageId::Diff
                | LanguageId::Ruby
                | LanguageId::Php
                | LanguageId::CSharp
                | LanguageId::Lua
                | LanguageId::Zig => {}
            }
            let lookup = languages::language_lookup(lang);
            let spec = language_spec(lang);
            assert_eq!(lookup.spec.keywords, spec.keywords);
            assert_eq!(lookup.spec.types, spec.types);
            assert_eq!(lookup.spec.constants, spec.constants);
            for &word in spec.keywords {
                assert!(
                    word.len() <= lookup.any_max_len as usize,
                    "keyword exceeds any_max_len for {lang:?}: {word}"
                );
                assert!(
                    lookup.keywords.may_contain(word),
                    "keyword filter false negative for {lang:?}: {word}"
                );
            }
            for &word in spec.types {
                assert!(
                    word.len() <= lookup.any_max_len as usize,
                    "type exceeds any_max_len for {lang:?}: {word}"
                );
                assert!(
                    lookup.types.may_contain(word),
                    "type filter false negative for {lang:?}: {word}"
                );
            }
            for &word in spec.constants {
                assert!(
                    word.len() <= lookup.any_max_len as usize,
                    "constant exceeds any_max_len for {lang:?}: {word}"
                );
                assert!(
                    lookup.constants.may_contain(word),
                    "constant filter false negative for {lang:?}: {word}"
                );
            }
            // Oversized and non-ASCII words must never overflow shifts or panic.
            assert!(!lookup.keywords.may_contain(&"a".repeat(80)));
            assert!(!lookup.keywords.may_contain("你好"));
            assert!(!lookup.keywords.may_contain(""));
        }

        let css = highlight_document("css", "@media screen { display: flex; }");
        assert!(css[0].spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(css[0].spans.iter().any(|s| s.kind == TokenKind::Constant));
        let sql = highlight_document("sql", "SELECT id JSONB FROM items;");
        assert!(sql[0].spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(sql[0].spans.iter().any(|s| s.kind == TokenKind::Type));
        let gql = highlight_document("graphql", "type User { id: ID ok: Boolean }");
        assert!(gql[0].spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(gql[0].spans.iter().any(|s| s.kind == TokenKind::Type));
        let typst = highlight_document("typst", "show heading: set text(fill: true)");
        assert!(typst[0].spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(typst[0].spans.iter().any(|s| s.kind == TokenKind::Constant));

        let resolve_cases = [
            ("\u{3000}Rust\u{00A0}", LanguageId::Rust),
            ("\u{2003}TypeScript\t\n", LanguageId::TypeScript),
            ("   PostgreSQL   ", LanguageId::Sql),
            ("  C#  ", LanguageId::CSharp),
            ("  C++  ", LanguageId::Cpp),
            ("DOCKERFILE", LanguageId::Dockerfile),
            ("GrApHqL", LanguageId::Graphql),
            ("                 rust                 ", LanguageId::Rust),
            ("typescript-extended-alias", LanguageId::Plain),
            ("rust\u{00E9}", LanguageId::Plain),
            ("", LanguageId::Plain),
            ("   \u{3000}\n", LanguageId::Plain),
        ];
        for (raw, expected) in resolve_cases {
            assert_eq!(resolve_language(raw), expected, "raw={raw:?}");
        }
    }

    #[test]
    fn cached_splice_matches_full_highlight_across_line_boundaries_and_multiline_states() {
        let sequences: &[(&str, &str, &[&str])] = &[
            (
                "eof-enter-and-blank-lines",
                "rust",
                &[
                    "let x = 1;",
                    "let x = 1;\n",
                    "let x = 1;",
                    "\nlet x = 1;",
                    "let x = 1;",
                    "\n\n",
                    "\n\n\n",
                    "\n\n",
                    "",
                    "\n",
                    "fn done() {}",
                    "",
                ],
            ),
            (
                "delete-block-comment-opener-middle",
                "rust",
                &[
                    "let a = 1;\n/* open\nlet b = 2;\nlet c = 3;\nlet d = 4;",
                    "let a = 1;\nlet b = 2;\nlet c = 3;\nlet d = 4;",
                    "let a = 1;\n/* open\nlet b = 2;\nlet c = 3;\nlet d = 4;",
                ],
            ),
            (
                "delete-block-comment-opener-top",
                "rust",
                &[
                    "/* open\nlet a = 1;\nlet b = 2;\nlet c = 3;",
                    "let a = 1;\nlet b = 2;\nlet c = 3;",
                    "/* open\nlet a = 1;\nlet b = 2;\nlet c = 3;",
                ],
            ),
            (
                "nested-block-comment-splice-convergence",
                "rust",
                &[
                    "/* outer\n/* inner\nlet mid = 1;\n*/\nlet after = 2;\n*/\nlet tail = 3;",
                    "/* outer\nlet mid = 1;\n*/\nlet after = 2;\n*/\nlet tail = 3;",
                    "/* outer\nlet mid = 1;\nlet after = 2;\n*/\nlet tail = 3;",
                    "/* outer\n/* inner\nlet mid = 1;\n*/\nlet after = 2;\n*/\nlet tail = 3;",
                ],
            ),
            (
                "multiline-string-and-html-comment-delete",
                "python",
                &[
                    "x = 1\n\"\"\"open\ny = 2\nz = 3\n\"\"\"\nw = 4",
                    "x = 1\ny = 2\nz = 3\n\"\"\"\nw = 4",
                    "x = 1\ny = 2\nz = 3\nw = 4",
                ],
            ),
            (
                "js-template-literal-splice",
                "ts",
                &[
                    "const a = 1;\nconst s = `hello\nconst b = 2;\nworld`;\nconst c = 3;",
                    "const a = 1;\nconst b = 2;\nworld`;\nconst c = 3;",
                    "const a = 1;\nconst b = 2;\nconst c = 3;",
                ],
            ),
            (
                "html-comment-delete",
                "html",
                &[
                    "<!--\n<div>hi</div>\n-->\n<p>ok</p>",
                    "<div>hi</div>\n-->\n<p>ok</p>",
                    "<div>hi</div>\n<p>ok</p>",
                ],
            ),
            (
                "utf8-cjk-and-emoji-mid-char-byte-diff",
                "rust",
                &[
                    "let prefix = \"世界\";\nlet msg = \"你好世界🚀完成\";\nlet tail = \"终点\";",
                    "let prefix = \"世界\";\nlet msg = \"你好东界🎉完成\";\nlet tail = \"终点\";",
                    "let prefix = \"世界\";\nlet msg = \"你好东界🎉\";\nlet extra = \"中文插入\";\nlet tail = \"终点\";",
                    "let prefix = \"世界\";\nlet tail = \"终点\";",
                ],
            ),
        ];

        for &(name, lang, steps) in sequences {
            // Exclusive Arc ownership path (strong_count == 1).
            let exclusive_id = format!("test-splice-exclusive-{name}");
            for (step_idx, &src) in steps.iter().enumerate() {
                let got = highlight_block_cached(&exclusive_id, lang, src);
                let expected = highlight_document(lang, src);
                assert_eq!(
                    got.as_ref(),
                    expected.as_slice(),
                    "exclusive seq={name} step={step_idx}"
                );
            }

            // Shared Arc snapshot path (strong_count > 1).
            let shared_id = format!("test-splice-shared-{name}");
            let mut snapshots: Vec<(Arc<[HighlightedLine]>, Vec<HighlightedLine>)> = Vec::new();
            for (step_idx, &src) in steps.iter().enumerate() {
                let got = highlight_block_cached(&shared_id, lang, src);
                let expected = highlight_document(lang, src);
                assert_eq!(
                    got.as_ref(),
                    expected.as_slice(),
                    "shared seq={name} step={step_idx}"
                );
                snapshots.push((got, expected));
                for (prev_idx, (prev_arc, prev_expected)) in snapshots.iter().enumerate() {
                    assert_eq!(
                        prev_arc.as_ref(),
                        prev_expected.as_slice(),
                        "mutated prior snapshot seq={name} step={step_idx} prev={prev_idx}"
                    );
                }
            }
        }
    }

    #[test]
    fn cached_same_and_diff_len_edits_preserve_held_arc_snapshots() {
        let block_id = "test-arc-snapshot-immutability";
        let v1 = "let a = 1;\nlet b = 2;\nlet c = 3;";
        let v2 = "let a = 1;\nlet b = 99;\nlet c = 3;";
        let v3 = "let a = 1;\nlet inserted = 0;\nlet b = 99;\nlet c = 3;";
        let v4 = "let a = 1;\nlet c = 3;";

        let exp1 = highlight_document("rust", v1);
        let exp2 = highlight_document("rust", v2);
        let exp3 = highlight_document("rust", v3);
        let exp4 = highlight_document("rust", v4);

        let s1 = highlight_block_cached(block_id, "rust", v1);
        let s2 = highlight_block_cached(block_id, "rust", v2);
        assert!(!Arc::ptr_eq(&s1, &s2));
        assert_eq!(s1.as_ref(), exp1.as_slice());
        assert_eq!(s2.as_ref(), exp2.as_slice());

        let s3 = highlight_block_cached(block_id, "rust", v3);
        assert_eq!(s1.as_ref(), exp1.as_slice());
        assert_eq!(s2.as_ref(), exp2.as_slice());
        assert_eq!(s3.as_ref(), exp3.as_slice());

        let s4 = highlight_block_cached(block_id, "rust", v4);
        assert_eq!(s1.as_ref(), exp1.as_slice());
        assert_eq!(s2.as_ref(), exp2.as_slice());
        assert_eq!(s3.as_ref(), exp3.as_slice());
        assert_eq!(s4.as_ref(), exp4.as_slice());
    }
}
