use super::markdown_inline::BREAK_TAG;

pub(super) fn text(text: &str) -> String {
    let mut escaped = String::new();
    for (index, ch) in text.char_indices() {
        if matches!(ch, '\\' | '`' | '*' | '[' | ']' | '~' | '$')
            || (ch == '<' && text[index..].starts_with(BREAK_TAG))
        {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

pub(super) fn hard_breaks(text: &str, indent: &str) -> String {
    let body = text.trim_end_matches('\n');
    let mut rendered = body.replace('\n', &format!("  \n{indent}"));
    for _ in body.len()..text.len() {
        rendered.push_str(BREAK_TAG);
    }
    rendered
}

pub(super) fn block_prefixes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        let bullets = trimmed.as_bytes();
        let digits = digit_prefix_len(trimmed);
        let blank_after = |offset| {
            bullets
                .get(offset)
                .is_none_or(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
        };
        let escape = match bullets.first() {
            Some(b'#' | b'>' | b'=' | b'_') => Some(0),
            Some(b'-') if blank_after(1) || bullets.get(1) == Some(&b'-') => Some(0),
            Some(b'+') if blank_after(1) => Some(0),
            Some(_) if digits > 0 => match bullets.get(digits) {
                Some(b')') => Some(digits),
                Some(b'.') if blank_after(digits + 1) => Some(digits),
                _ => None,
            },
            _ => None,
        };
        if let Some(offset) = escape {
            let offset = line.len() - trimmed.len() + offset;
            out.push_str(&line[..offset]);
            out.push('\\');
            out.push_str(&line[offset..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

pub(super) fn digit_prefix_len(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}
