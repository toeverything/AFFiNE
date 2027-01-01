//! Helpers for Markdown list nesting, blockquotes, dividers, and escape-aware GFM table rows.

use super::SliceBlock;

/// Measure leading indentation in columns (`' '` = 1, `'\t'` = 4).
pub(super) fn leading_indent_columns(line: &str) -> usize {
    let mut cols = 0usize;
    for byte in line.bytes() {
        match byte {
            b' ' => cols += 1,
            b'\t' => cols += 4,
            _ => break,
        }
    }
    cols
}

/// Push a list item into `list_stack` according to its leading column `indent`,
/// nesting deeper items under their nearest shallower ancestor and flushing shallower/sibling items.
pub(super) fn push_nested_list_item(
    indent: usize,
    item: SliceBlock,
    list_stack: &mut Vec<(usize, SliceBlock)>,
    blocks: &mut Vec<SliceBlock>,
) {
    while list_stack
        .last()
        .is_some_and(|(top_indent, _)| *top_indent >= indent)
    {
        if let Some((_, done)) = list_stack.pop() {
            if let Some((_, parent)) = list_stack.last_mut() {
                parent.children.push(done);
            } else {
                blocks.push(done);
            }
        }
    }
    list_stack.push((indent, item));
}

/// Flush all open list items from `list_stack` into `blocks`, preserving their nested hierarchy.
pub(super) fn flush_list_stack(
    list_stack: &mut Vec<(usize, SliceBlock)>,
    blocks: &mut Vec<SliceBlock>,
) {
    while let Some((_, done)) = list_stack.pop() {
        if let Some((_, parent)) = list_stack.last_mut() {
            parent.children.push(done);
        } else {
            blocks.push(done);
        }
    }
}

/// Attach an indented continuation paragraph to the deepest open list item whose
/// indent is strictly smaller than `indent`, keeping `list_stack` open for sibling items.
pub(super) fn push_indented_list_continuation(
    indent: usize,
    child: SliceBlock,
    list_stack: &mut Vec<(usize, SliceBlock)>,
) -> bool {
    let Some((root_indent, _)) = list_stack.first() else {
        return false;
    };
    if indent <= *root_indent {
        return false;
    }
    while list_stack.len() > 1 && list_stack.last().is_some_and(|(top, _)| *top >= indent) {
        if let Some((_, done)) = list_stack.pop()
            && let Some((_, parent)) = list_stack.last_mut()
        {
            parent.children.push(done);
        }
    }
    if let Some((_, parent)) = list_stack.last_mut() {
        parent.children.push(child);
        return true;
    }
    false
}

pub(super) fn parse_todo_item(trimmed: &str) -> Option<(bool, &str)> {
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    if let Some(body) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        Some((true, body))
    } else {
        rest.strip_prefix("[ ] ").map(|body| (false, body))
    }
}

pub(super) fn parse_numbered_item(trimmed: &str) -> Option<(i32, &str)> {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let after = trimmed[digits..].strip_prefix(". ")?;
    let order = trimmed[..digits].parse::<i32>().ok()?;
    Some((order, after))
}

pub(super) fn is_divider_line(trimmed: &str) -> bool {
    let stripped: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    stripped.len() >= 3
        && (stripped.bytes().all(|b| b == b'-')
            || stripped.bytes().all(|b| b == b'*')
            || stripped.bytes().all(|b| b == b'_'))
}

pub(super) fn is_table_separator(trimmed: &str) -> bool {
    trimmed.starts_with('|')
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t'))
        && trimmed.contains('-')
}

/// Escape a GFM table cell for `| cell |` export using a bijective backslash-run rule:
/// only a backslash run immediately before `|` is doubled plus one (`k` -> `2*k + 1` + `|`),
/// so backslashes in inline LaTeX (`$a \\ b$`) and inline code (`` `\\server\share` ``) stay intact.
pub(super) fn escape_table_cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let mut count = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    count += 1;
                }
                if chars.peek() == Some(&'|') {
                    chars.next();
                    for _ in 0..(count * 2 + 1) {
                        out.push('\\');
                    }
                    out.push('|');
                } else {
                    for _ in 0..count {
                        out.push('\\');
                    }
                }
            }
            '|' => out.push_str("\\|"),
            _ => out.push(ch),
        }
    }
    out
}

/// Split a GFM table row into cells using the inverse backslash-run rule:
/// a run of `n` backslashes is unescaped (`n / 2` backslashes, literal `|` if odd, delimiter if even)
/// ONLY when immediately followed by `|`; otherwise all `n` backslashes are preserved verbatim.
pub(super) fn split_table_row(trimmed: &str) -> Vec<String> {
    let s = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut ended_with_unescaped_pipe = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        ended_with_unescaped_pipe = false;
        match ch {
            '\\' => {
                let mut count = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    count += 1;
                }
                if chars.peek() == Some(&'|') {
                    chars.next();
                    for _ in 0..(count / 2) {
                        current.push('\\');
                    }
                    if count % 2 == 1 {
                        current.push('|');
                    } else {
                        cells.push(current.trim().to_owned());
                        current.clear();
                        ended_with_unescaped_pipe = true;
                    }
                } else {
                    for _ in 0..count {
                        current.push('\\');
                    }
                }
            }
            '|' => {
                cells.push(current.trim().to_owned());
                current.clear();
                ended_with_unescaped_pipe = true;
            }
            _ => current.push(ch),
        }
    }
    if !ended_with_unescaped_pipe || !current.trim().is_empty() {
        cells.push(current.trim().to_owned());
    }
    cells
}
