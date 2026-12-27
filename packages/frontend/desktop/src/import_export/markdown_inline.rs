use serde_json::Value;

// Protect punctuation from the block and inline parser until it has built the text deltas.
// Double literal escape characters so text in the private use area can also round trip.
const ESCAPE: char = '\u{e000}';
pub(super) const HARD_BREAK: &str = "\u{e000}\u{e001}";
pub(super) const BREAK_TAG: &str = "<br />";
const PUNCTUATION_BASE: u32 = 0xe100;

pub(super) fn protect(text: &str) -> String {
    let mut rest = text;
    let mut out = String::with_capacity(text.len());
    while let Some(ch) = rest.chars().next() {
        let tail = &rest[ch.len_utf8()..];
        if ch == '\\'
            && let Some(punctuation) = tail.chars().next().filter(char::is_ascii_punctuation)
            && let Some(token) = char::from_u32(PUNCTUATION_BASE + u32::from(punctuation))
        {
            out.push(ESCAPE);
            out.push(token);
            rest = &tail[1..];
            continue;
        }
        if let Some(span) = verbatim_prefix(rest) {
            for ch in span.chars() {
                if ch == ESCAPE {
                    out.push(ESCAPE);
                }
                out.push(ch);
            }
            rest = &rest[span.len()..];
            continue;
        }
        if let Some(tail) = rest.strip_prefix(BREAK_TAG) {
            out.push_str(HARD_BREAK);
            rest = tail;
            continue;
        }
        if ch == ESCAPE {
            out.push(ESCAPE);
        }
        out.push(ch);
        rest = tail;
    }
    out
}

fn verbatim_prefix(text: &str) -> Option<&str> {
    if text.starts_with('\x60') {
        let width = text.bytes().take_while(|byte| *byte == b'\x60').count();
        let mut tail = &text[width..];
        while let Some(start) = tail.find('\x60') {
            let end = start
                + tail[start..]
                    .bytes()
                    .take_while(|byte| *byte == b'\x60')
                    .count();
            tail = &tail[end..];
            if end - start == width {
                return Some(&text[..text.len() - tail.len()]);
            }
        }
        return Some(&text[..width]);
    }
    if let Some(after) = text.strip_prefix("$$") {
        let (formula, tail) = after.split_once("$$")?;
        return (!formula.trim().is_empty()).then(|| &text[..text.len() - tail.len()]);
    }
    let after = text.strip_prefix('$')?;
    let (formula, tail) = after.split_once('$')?;
    (!formula.is_empty()
        && !formula.starts_with(char::is_whitespace)
        && !formula.ends_with(char::is_whitespace)
        && !tail.starts_with(|ch: char| ch.is_ascii_digit()))
    .then(|| &text[..text.len() - tail.len()])
}

pub(super) fn restore(value: &mut Value) {
    match value {
        Value::String(text) if text.contains(ESCAPE) => {
            let mut decoded = String::with_capacity(text.len());
            let mut chars = text.chars();
            while let Some(ch) = chars.next() {
                if ch == ESCAPE {
                    match chars.next() {
                        Some(ESCAPE) => decoded.push(ESCAPE),
                        Some('\u{e001}') => decoded.push('\n'),
                        Some(token) => {
                            let literal =
                                char::from_u32(u32::from(token).saturating_sub(PUNCTUATION_BASE));
                            if let Some(literal) = literal.filter(char::is_ascii_punctuation) {
                                decoded.push(literal);
                            } else {
                                decoded.push(ch);
                                decoded.push(token);
                            }
                        }
                        None => decoded.push(ch),
                    }
                } else {
                    decoded.push(ch);
                }
            }
            *text = decoded;
        }
        Value::Array(values) => values.iter_mut().for_each(restore),
        Value::Object(values) => values.values_mut().for_each(restore),
        _ => {}
    }
}
