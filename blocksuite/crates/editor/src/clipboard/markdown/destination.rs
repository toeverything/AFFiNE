use std::borrow::Cow;

/// Use an angle-delimited destination when a bare URL could close the Markdown link.
pub(super) fn link_destination(url: &str) -> Cow<'_, str> {
    if !url
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '\\'))
    {
        return Cow::Borrowed(url);
    }
    let mut out = String::with_capacity(url.len() + 2);
    out.push('<');
    for ch in url.chars() {
        if matches!(ch, '<' | '>' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('>');
    Cow::Owned(out)
}

/// Read an angle-delimited or bare destination, honoring backslash escapes.
pub(super) fn split_link_destination(input: &str) -> Option<(Cow<'_, str>, &str)> {
    let angle = input.starts_with('<');
    let body = if angle { &input[1..] } else { input };
    let mut chars = body.char_indices().peekable();
    let mut depth = 0;
    let mut decoded = String::new();
    let mut copied = 0;
    while let Some((index, ch)) = chars.next() {
        if ch == '\\'
            && let Some(&(next, punctuation)) = chars.peek()
            && punctuation.is_ascii_punctuation()
        {
            decoded.push_str(&body[copied..index]);
            decoded.push(punctuation);
            copied = next + punctuation.len_utf8();
            chars.next();
            continue;
        }
        if ch == '\n' || ch == '\r' || (angle && ch == '<') {
            return None;
        }
        if !angle && ch == '(' {
            depth += 1;
        } else if !angle && ch == ')' && depth > 0 {
            depth -= 1;
        } else if (angle && ch == '>') || (!angle && ch == ')') {
            let after = &body[index + 1..];
            let tail = if angle {
                after.strip_prefix(')')?
            } else {
                after
            };
            let destination = if copied == 0 {
                Cow::Borrowed(&body[..index])
            } else {
                decoded.push_str(&body[copied..index]);
                Cow::Owned(decoded)
            };
            return Some((destination, tail));
        }
    }
    None
}

pub(super) fn split_bare_url(s: &str) -> Option<(&str, &str)> {
    let raw_end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .unwrap_or(s.len());
    let mut end = raw_end;
    while end > 0 {
        let ch = s[..end].chars().next_back()?;
        if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?') {
            end -= ch.len_utf8();
        } else if ch == ')' && s[..end].matches(')').count() > s[..end].matches('(').count() {
            end -= 1;
        } else {
            break;
        }
    }
    let url = &s[..end];
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = after_scheme.split(['/', '?', '#']).next()?;
    if host.is_empty() {
        return None;
    }
    Some((url, &s[end..]))
}

pub(super) struct CodeFence<'a> {
    marker: u8,
    count: usize,
    pub(super) language: &'a str,
}

impl<'a> CodeFence<'a> {
    pub(super) fn parse(line: &'a str) -> Option<Self> {
        let marker = *line.as_bytes().first()?;
        if !matches!(marker, b'`' | b'~') {
            return None;
        }
        let count = line.bytes().take_while(|byte| *byte == marker).count();
        if count < 3 {
            return None;
        }
        let info = &line[count..];
        if marker == b'`' && info.contains('`') {
            return None;
        }
        let language = info.split_whitespace().next().unwrap_or_default();
        Some(Self {
            marker,
            count,
            language,
        })
    }

    pub(super) fn closes(&self, line: &str) -> bool {
        let line = line.trim_start_matches(' ');
        let count = line.bytes().take_while(|byte| *byte == self.marker).count();
        count >= self.count && line[count..].trim().is_empty()
    }
}

pub(super) fn inline_code_span(body: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let marker = "`".repeat(longest + 1);
    let pad = if body.starts_with('`')
        || body.ends_with('`')
        || (body.starts_with(' ') && body.ends_with(' ') && !body.bytes().all(|b| b == b' '))
    {
        " "
    } else {
        ""
    };
    format!("{marker}{pad}{body}{pad}{marker}")
}

/// Parse a CommonMark §6.1 inline code span starting at `s` (which must start with `` ` ``).
/// Returns `Ok((code, rest))` on an exact-length closing backtick run, or `Err(n)` with the
/// opening run length so callers advance past the entire unmatched run as literal text.
pub(super) fn split_inline_code_span(s: &str) -> Result<(&str, &str), usize> {
    let n = s.bytes().take_while(|&b| b == b'`').count();
    let after = &s[n..];
    let bytes = after.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == n {
                let raw = &after[..start];
                let code = if raw.len() >= 2
                    && raw.starts_with(' ')
                    && raw.ends_with(' ')
                    && !raw.bytes().all(|b| b == b' ')
                {
                    &raw[1..raw.len() - 1]
                } else {
                    raw
                };
                return Ok((code, &after[i..]));
            }
        } else {
            i += 1;
        }
    }
    Err(n)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use y_octo::{Any, TextDeltaOp, TextInsert};

    use crate::clipboard::{Slice, SliceBlock};

    #[test]
    fn media_and_inline_links_round_trip_an_unmatched_closing_parenthesis() {
        const URL: &str = "https://example.com/report?filter=closed)&view=weekly";
        const ESCAPED: &str = r"[Report](https://example.com/report?filter=closed\)&view=weekly)";
        let inline = Slice::from_markdown(ESCAPED).expect("read escaped inline link");
        let bookmark = Slice::new(
            "workspace",
            "page",
            vec![SliceBlock {
                kind: "block".into(),
                id: "report".into(),
                flavour: "affine:bookmark".into(),
                version: None,
                props: BTreeMap::from([
                    ("title".into(), json!("Report")),
                    ("url".into(), json!(URL)),
                ]),
                children: Vec::new(),
            }],
        );
        for source in [inline, bookmark] {
            let markdown = source.to_markdown();
            assert_eq!(markdown, format!("[Report](<{URL}>)"));
            let parsed = Slice::from_markdown(&markdown).expect("read exported link");
            let delta = parsed.content[0].delta();
            let [
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(label),
                    format: Some(attrs),
                },
            ] = delta.as_slice()
            else {
                panic!("expected one link run: {delta:?}");
            };
            assert_eq!(label, "Report");
            assert_eq!(attrs.get("link"), Some(&Any::String(URL.into())));
        }
    }
}
