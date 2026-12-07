use super::{
    bundle::OPEN,
    markdown_import::{Fence, is_paragraph_line, is_table_start, list_prefix_len},
    markdown_inline,
};

/// Byte index of the closing delimiter on the same line, after the opening one.
fn closing(text: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (index, byte) in text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'\n' {
            return None;
        } else if byte == open {
            depth += 1;
        } else if byte == close {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
        }
    }
    None
}

fn flush_paragraph(
    paragraph: &mut String,
    out: &mut String,
    resolve: &mut impl FnMut(&str, &str) -> Option<String>,
) {
    if !paragraph.is_empty() {
        out.push_str(&rewrite_inline(&std::mem::take(paragraph), resolve));
    }
}

/// Rewrite Markdown links outside fenced code blocks, block math, and inline code spans.
/// Block boundaries mirror `markdown_import` so an unclosed backtick cannot cross into a
/// heading, quote, list item, divider, math block, or table.
pub(super) fn rewrite_markdown(
    text: &str,
    resolve: &mut impl FnMut(&str, &str) -> Option<String>,
) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let protected: Vec<String> = lines
        .iter()
        .map(|line| markdown_inline::protect(line.trim_end_matches(['\r', '\n'])))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut paragraph = String::new();
    let mut fence: Option<Fence<'_>> = None;
    let mut in_math = false;
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        let raw = line.trim_end_matches(['\r', '\n']);
        let trimmed = raw.trim_start_matches(' ');

        if let Some(active) = &fence {
            if active.closes(raw) {
                fence = None;
            }
            out.push_str(line);
            index += 1;
            continue;
        }
        if in_math {
            if raw.trim() == "$$" {
                in_math = false;
            }
            out.push_str(line);
            index += 1;
            continue;
        }
        if let Some(opened) = Fence::parse(trimmed) {
            flush_paragraph(&mut paragraph, &mut out, resolve);
            fence = Some(opened);
            out.push_str(line);
            index += 1;
            continue;
        }
        if trimmed.trim_end() == "$$" {
            flush_paragraph(&mut paragraph, &mut out, resolve);
            in_math = true;
            out.push_str(line);
            index += 1;
            continue;
        }
        if raw.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut out, resolve);
            out.push_str(line);
            index += 1;
            continue;
        }
        if is_table_start(&protected[index..]) {
            flush_paragraph(&mut paragraph, &mut out, resolve);
            out.push_str(&rewrite_inline(lines[index], resolve));
            out.push_str(&rewrite_inline(lines[index + 1], resolve));
            index += 2;
            while index < lines.len() && protected[index].trim_start().starts_with('|') {
                out.push_str(&rewrite_inline(lines[index], resolve));
                index += 1;
            }
            continue;
        }
        if list_prefix_len(trimmed).is_some() || !is_paragraph_line(&protected[index]) {
            flush_paragraph(&mut paragraph, &mut out, resolve);
            out.push_str(&rewrite_inline(line, resolve));
            index += 1;
            continue;
        }
        paragraph.push_str(line);
        index += 1;
    }

    flush_paragraph(&mut paragraph, &mut out, resolve);
    out
}

fn next_unescaped_backtick(text: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(rel) = text[offset..].find('`') {
        let start = offset + rel;
        let escapes = text[..start]
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'\\')
            .count();
        if escapes.is_multiple_of(2) {
            return Some(start);
        }
        offset = start + 1;
    }
    None
}

/// Rewrite the links of one paragraph and keep its code spans as written.
fn rewrite_inline(line: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = next_unescaped_backtick(rest) {
        let width = rest[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        let after = &rest[start + width..];
        out.push_str(&rewrite_links(&rest[..start], resolve));
        match backtick_run(after, width) {
            Some(end) => {
                out.push_str(&rest[start..start + width + end + width]);
                rest = &after[end + width..];
            }
            None => {
                out.push_str(&rest[start..start + width]);
                rest = after;
            }
        }
    }
    out.push_str(&rewrite_links(rest, resolve));
    out
}

/// Byte index of the next run of exactly `width` backticks.
fn backtick_run(text: &str, width: usize) -> Option<usize> {
    let mut index = 0;
    while let Some(offset) = text.get(index..)?.find('`') {
        let start = index + offset;
        let run = text[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        if run == width {
            return Some(start);
        }
        index = start + run;
    }
    None
}

fn rewrite_links(text: &str, resolve: &mut impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = closing(after, b'[', b']').and_then(|close| {
            let tail = after[close + 1..].strip_prefix('(')?;
            let end = closing(tail, b'(', b')')?;
            let token = resolve(&tail[..end], &after[..close])?;
            Some((token, &tail[end + 1..]))
        });
        match link {
            Some((token, tail)) => {
                let start = if rest[..open].ends_with('!') {
                    open - 1
                } else {
                    open
                };
                out.push_str(&rest[..start]);
                out.push_str(&token);
                rest = tail;
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | b'\x0c')
}

/// Byte offset after the closing `>` of a tag whose interior starts after `<`.
fn tag_end(after_lt: &str) -> Option<usize> {
    let bytes = after_lt.as_bytes();
    let first = *bytes.first()?;
    if !(first.is_ascii_alphabetic() || first == b'/' || first == b'!') {
        return None;
    }
    let mut quote: Option<u8> = None;
    for (index, &byte) in bytes.iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'<' => return None,
            None if byte == b'>' => return Some(index + 1),
            None => {}
        }
    }
    None
}

fn find_start_tag(text: &str, mut at: usize, name: &str) -> Option<(usize, usize)> {
    while at < text.len() {
        let lt = at + text[at..].find('<')?;
        if text[lt..].starts_with("<!--") {
            let close = text[lt + 4..].find("-->")?;
            at = lt + 4 + close + 3;
            continue;
        }
        let Some(len) = tag_end(&text[lt + 1..]) else {
            at = lt + 1;
            continue;
        };
        let end = lt + 1 + len;
        let inside = &text[lt + 1..end - 1];
        if inside
            .as_bytes()
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name.as_bytes()))
            && inside
                .as_bytes()
                .get(name.len())
                .is_none_or(|&byte| is_html_space(byte) || byte == b'/')
        {
            return Some((lt, end));
        }
        at = end;
    }
    None
}

fn find_close_anchor(text: &str, mut at: usize) -> Option<(usize, usize)> {
    while at < text.len() {
        let lt = at + text[at..].find('<')?;
        if text[lt..].starts_with("<!--") {
            let close = text[lt + 4..].find("-->")?;
            at = lt + 4 + close + 3;
            continue;
        }
        let Some(len) = tag_end(&text[lt + 1..]) else {
            at = lt + 1;
            continue;
        };
        let end = lt + 1 + len;
        let inside = text[lt + 1..end - 1].trim_matches(|ch: char| ch.is_ascii_whitespace());
        if let Some(rest) = inside.strip_prefix('/')
            && rest.eq_ignore_ascii_case("a")
        {
            return Some((lt, end));
        }
        at = end;
    }
    None
}

fn decode_attr_entities(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut index = 1;
    while index < bytes.len()
        && !is_html_space(bytes[index])
        && !matches!(bytes[index], b'>' | b'/')
    {
        index += 1;
    }
    while index < bytes.len() {
        while index < bytes.len() && (is_html_space(bytes[index]) || bytes[index] == b'/') {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] == b'>' {
            break;
        }
        let attr_start = index;
        while index < bytes.len()
            && !is_html_space(bytes[index])
            && !matches!(bytes[index], b'=' | b'>' | b'/')
        {
            index += 1;
        }
        let attr_name = &tag[attr_start..index];
        while index < bytes.len() && is_html_space(bytes[index]) {
            index += 1;
        }
        if bytes.get(index) != Some(&b'=') {
            continue;
        }
        index += 1;
        while index < bytes.len() && is_html_space(bytes[index]) {
            index += 1;
        }
        let value = match bytes.get(index).copied() {
            Some(quote @ (b'"' | b'\'')) => {
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                let value = &tag[value_start..index];
                if index < bytes.len() {
                    index += 1;
                }
                value
            }
            Some(b'>') | None => "",
            Some(_) => {
                let value_start = index;
                while index < bytes.len() && !is_html_space(bytes[index]) && bytes[index] != b'>' {
                    index += 1;
                }
                &tag[value_start..index]
            }
        };
        if attr_name.eq_ignore_ascii_case(name) {
            return Some(decode_attr_entities(value));
        }
    }
    None
}

fn plain_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut quote: Option<char> = None;
    for ch in html.chars() {
        match (in_tag, quote, ch) {
            (true, Some(q), ch) if ch == q => quote = None,
            (true, Some(_), _) => {}
            (true, None, '"' | '\'') => quote = Some(ch),
            (true, None, '>') => in_tag = false,
            (true, None, _) => {}
            (false, _, '<') => in_tag = true,
            (false, _, ch) => out.push(ch),
        }
    }
    decode_attr_entities(&out)
}

pub(super) fn rewrite_html(
    text: &str,
    resolve: &mut impl FnMut(&str, &str) -> Option<String>,
) -> String {
    let mut images = String::with_capacity(text.len());
    let (mut done, mut at) = (0, 0);
    while let Some((start, end)) = find_start_tag(text, at, "img") {
        let tag = &text[start..end];
        if let Some(token) = attribute(tag, "src")
            .and_then(|src| resolve(&src, &attribute(tag, "alt").unwrap_or_default()))
        {
            images.push_str(&text[done..start]);
            images.push_str(&token);
            done = end;
        }
        at = end;
    }
    images.push_str(&text[done..]);

    let mut out = String::with_capacity(images.len());
    let (mut done, mut at) = (0, 0);
    while let Some((start, open_end)) = find_start_tag(&images, at, "a") {
        let Some((close_start, close_end)) = find_close_anchor(&images, open_end) else {
            break;
        };
        let inner = &images[open_end..close_start];
        let replacement = if inner.contains(OPEN) {
            Some(inner.to_owned())
        } else {
            attribute(&images[start..open_end], "href")
                .and_then(|href| resolve(&href, &plain_html(inner)))
        };
        if let Some(replacement) = replacement {
            out.push_str(&images[done..start]);
            out.push_str(&replacement);
            done = close_end;
        }
        at = close_end;
    }
    out.push_str(&images[done..]);
    out
}
