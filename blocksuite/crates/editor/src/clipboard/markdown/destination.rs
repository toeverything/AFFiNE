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
