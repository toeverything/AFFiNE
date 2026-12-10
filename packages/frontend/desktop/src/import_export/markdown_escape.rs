use super::markdown_inline::BREAK_TAG;

pub(super) fn write_text(out: &mut String, text: &str) {
    let mut last = 0;
    for (index, &byte) in text.as_bytes().iter().enumerate() {
        let escape = match byte {
            b'\\' | b'`' | b'*' | b'[' | b']' | b'~' | b'$' => true,
            b'<' => text[index..].starts_with(BREAK_TAG),
            _ => false,
        };
        if escape {
            out.push_str(&text[last..index]);
            out.push('\\');
            last = index;
        }
    }
    out.push_str(&text[last..]);
}

pub(super) fn text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_text(&mut out, text);
    out
}

fn prefix_escape_offset(line: &str) -> Option<usize> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let bullets = trimmed.as_bytes();
    let digits = digit_prefix_len(trimmed);
    let blank_after = |offset| {
        bullets
            .get(offset)
            .is_none_or(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
    };
    let offset = match bullets.first() {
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
    offset.map(|offset| line.len() - trimmed.len() + offset)
}

fn write_line_with_prefix_escape(out: &mut String, line: &str) {
    if let Some(offset) = prefix_escape_offset(line) {
        out.push_str(&line[..offset]);
        out.push('\\');
        out.push_str(&line[offset..]);
    } else {
        out.push_str(line);
    }
}

pub(super) fn write_block_prefixes_and_hard_breaks(
    out: &mut String,
    text: &str,
    escape_prefixes: bool,
    indent: &str,
) {
    if !text.as_bytes().contains(&b'\n') {
        if escape_prefixes {
            write_line_with_prefix_escape(out, text);
        } else {
            out.push_str(text);
        }
        return;
    }
    let body = text.trim_end_matches('\n');
    if !body.is_empty() {
        for (index, line) in body.split('\n').enumerate() {
            if index > 0 {
                out.push_str("  \n");
                out.push_str(indent);
            }
            if escape_prefixes {
                write_line_with_prefix_escape(out, line);
            } else {
                out.push_str(line);
            }
        }
    }
    for _ in body.len()..text.len() {
        out.push_str(BREAK_TAG);
    }
}

#[cfg(test)]
pub(super) fn hard_breaks(text: &str, indent: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_block_prefixes_and_hard_breaks(&mut out, text, false, indent);
    out
}

#[cfg(test)]
pub(super) fn block_prefixes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        write_line_with_prefix_escape(&mut out, line);
    }
    out
}

pub(super) fn digit_prefix_len(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}
