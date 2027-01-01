//! Pure-Rust Markdown clipboard importer and exporter replacing `remark` / `rehype`.

use std::collections::BTreeMap;

use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
use serde_json::{Value, json};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

#[cfg(test)]
use super::callout_slice_block;
use super::{Slice, SliceBlock, sanitize::sanitize_url, text_value};

#[cfg(test)]
fn super_item_plain(slice: &Slice, plain: String) -> String {
    let item = super::compat_bs_slice_clipboard::item_with_text(
        slice,
        &json!({}),
        plain,
        slice.to_markdown(),
    );
    item.text().unwrap_or_default()
}

#[cfg(test)]
fn super_table_block(rows: Vec<Vec<&str>>) -> SliceBlock {
    let delta_rows = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| {
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(cell.into()),
                        format: None,
                    }]
                })
                .collect()
        })
        .collect();
    super::table_slice_block(delta_rows, 0)
}
use crate::rich_text::{InlineMarkSet, InlineReference};

mod blocks;
mod destination;
mod media;
#[cfg(test)]
mod tests;

use blocks::{
    escape_table_cell, flush_list_stack, is_divider_line, is_table_separator,
    leading_indent_columns, parse_numbered_item, parse_todo_item, push_indented_list_continuation,
    push_nested_list_item, split_table_row,
};
use destination::{
    CodeFence, inline_code_span, link_destination, split_bare_url, split_inline_code_span,
    split_link_destination,
};

use media::{escape_link_label, media_to_markdown};

/// Resolves an inline `@reference` to the title and URL of its Markdown link.
pub type ReferenceLink<'a> = dyn Fn(&InlineReference) -> Option<(String, String)> + 'a;
/// Resolves an inline `@mention` member ID to its display state.
pub type MentionResolver<'a> = dyn Fn(&str) -> crate::directory::MentionUserState + 'a;

/// Export a [`Slice`] to standard GitHub-Flavored Markdown, keeping inline references as their text.
pub fn slice_to_markdown(slice: &Slice) -> String {
    slice_to_markdown_with(slice, &|_| None)
}

/// Export a [`Slice`] to GitHub-Flavored Markdown and write each inline `@reference` that
/// `reference_link` resolves as `[title](url)` (`0.27.5` `referenceDeltaToMarkdownAdapterMatcher`).
pub fn slice_to_markdown_with(slice: &Slice, reference_link: &ReferenceLink) -> String {
    slice_to_markdown_with_mentions(
        slice,
        reference_link,
        &|_| crate::directory::MentionUserState::Unknown,
        crate::i18n::Locale::En,
    )
}

/// Export a [`Slice`] to GitHub-Flavored Markdown, resolving inline references and `@mention`s.
pub fn slice_to_markdown_with_mentions(
    slice: &Slice,
    reference_link: &ReferenceLink,
    resolve_mention: &MentionResolver,
    locale: crate::i18n::Locale,
) -> String {
    let mut lines = Vec::new();
    let mut after_table = false;
    for block in &slice.content {
        export_block(
            block,
            0,
            reference_link,
            resolve_mention,
            locale,
            &mut lines,
            &mut after_table,
        );
    }
    lines.join("\n")
}

fn export_block(
    block: &SliceBlock,
    depth: usize,
    reference_link: &ReferenceLink,
    resolve_mention: &MentionResolver,
    locale: crate::i18n::Locale,
    out: &mut Vec<String>,
    after_table: &mut bool,
) {
    let table = (block.flavour == "affine:table")
        .then(|| export_table_markdown(block, reference_link, resolve_mention, locale))
        .flatten();
    if (*after_table || table.is_some()) && out.last().is_some_and(|line| !line.is_empty()) {
        out.push(String::new());
    }
    *after_table = table.is_some();
    let indent = "  ".repeat(depth);
    let inline = delta_to_markdown(&block.delta(), reference_link, resolve_mention, locale);
    let media = media_to_markdown(block, reference_link);
    match block.flavour.as_str() {
        _ if media.is_some() => out.extend(media.map(|media| format!("{indent}{media}"))),
        "affine:code" => {
            let code = block.plain();
            let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(3.max(longest + 1));
            let lang = block
                .props
                .get("language")
                .and_then(Value::as_str)
                .and_then(|s| s.split_ascii_whitespace().next())
                .filter(|v| !v.contains('`'))
                .unwrap_or("");
            out.extend([
                format!("{indent}{fence}{lang}"),
                code,
                format!("{indent}{fence}"),
            ]);
        }
        "affine:divider" => out.push(format!("{indent}---")),
        "affine:latex" => {
            let tex = block
                .props
                .get("latex")
                .and_then(Value::as_str)
                .unwrap_or("");
            out.push(format!("{indent}$$\n{tex}\n$$"));
        }
        "affine:callout" => {
            out.push(format!("{indent}> [!NOTE]"));
            if !inline.is_empty() {
                out.push(format!("{indent}> {inline}"));
            }
            let (mut nested, mut nested_after_table) = (Vec::new(), false);
            for child in &block.children {
                export_block(
                    child,
                    0,
                    reference_link,
                    resolve_mention,
                    locale,
                    &mut nested,
                    &mut nested_after_table,
                );
            }
            out.extend(nested.iter().flat_map(|s| s.split('\n')).map(|line| {
                if line.is_empty() {
                    format!("{indent}>")
                } else {
                    format!("{indent}> {line}")
                }
            }));
            return;
        }
        "affine:table" => out.extend(table),
        "affine:list" => {
            let kind = block
                .props
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("bulleted");
            match kind {
                "numbered" => {
                    let order = block
                        .props
                        .get("order")
                        .and_then(Value::as_i64)
                        .unwrap_or(1);
                    out.push(format!("{indent}{order}. {inline}"));
                }
                "todo" => {
                    let checked = block.props.get("checked") == Some(&Value::Bool(true));
                    let mark = if checked { "x" } else { " " };
                    out.push(format!("{indent}- [{mark}] {inline}"));
                }
                _ => out.push(format!("{indent}- {inline}")),
            }
        }
        _ => match block.spec() {
            BlockSpec::Paragraph { paragraph_type, .. } => match paragraph_type {
                ParagraphType::H1 => out.push(format!("{indent}# {inline}")),
                ParagraphType::H2 => out.push(format!("{indent}## {inline}")),
                ParagraphType::H3 => out.push(format!("{indent}### {inline}")),
                ParagraphType::H4 => out.push(format!("{indent}#### {inline}")),
                ParagraphType::H5 => out.push(format!("{indent}##### {inline}")),
                ParagraphType::H6 => out.push(format!("{indent}###### {inline}")),
                ParagraphType::Quote => {
                    let quoted = inline
                        .split('\n')
                        .map(|line| format!("{indent}> {line}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    out.push(quoted);
                }
                ParagraphType::Text => out.push(format!("{indent}{inline}")),
            },
            _ => out.push(format!("{indent}{inline}")),
        },
    }
    for child in &block.children {
        export_block(
            child,
            depth + 1,
            reference_link,
            resolve_mention,
            locale,
            out,
            after_table,
        );
    }
}

fn export_table_markdown(
    block: &SliceBlock,
    reference_link: &ReferenceLink,
    resolve_mention: &MentionResolver,
    locale: crate::i18n::Locale,
) -> Option<String> {
    let mut row_ids: Vec<(String, String)> = Vec::new();
    let mut col_ids: Vec<(String, String)> = Vec::new();
    for (k, v) in &block.props {
        if let Some(rest) = k.strip_prefix("rows.")
            && let Some(id) = rest.strip_suffix(".order")
        {
            row_ids.push((v.as_str().unwrap_or("").to_string(), id.to_string()));
        } else if let Some(rest) = k.strip_prefix("columns.")
            && let Some(id) = rest.strip_suffix(".order")
        {
            col_ids.push((v.as_str().unwrap_or("").to_string(), id.to_string()));
        }
    }
    if row_ids.is_empty()
        && let Some(rows) = block.props.get("rows").and_then(Value::as_object)
    {
        for (k, v) in rows {
            let order = v.get("order").and_then(Value::as_str).unwrap_or("");
            row_ids.push((order.to_string(), k.clone()));
        }
    }
    if col_ids.is_empty()
        && let Some(cols) = block.props.get("columns").and_then(Value::as_object)
    {
        for (k, v) in cols {
            let order = v.get("order").and_then(Value::as_str).unwrap_or("");
            col_ids.push((order.to_string(), k.clone()));
        }
    }
    let cells = block.props.get("cells").and_then(Value::as_object);
    blocksuite_playground_doc::wasm_sort::sort(&mut row_ids);
    blocksuite_playground_doc::wasm_sort::sort(&mut col_ids);
    if row_ids.is_empty() || col_ids.is_empty() {
        return None;
    }
    let extract_text = |value: &Value| {
        value.as_str().map(str::to_owned).or_else(|| {
            super::decode_text_value(value)
                .ok()
                .map(|delta| delta_to_markdown(&delta, reference_link, resolve_mention, locale))
        })
    };
    let mut lines = Vec::new();
    for (r_idx, (_, row_id)) in row_ids.iter().enumerate() {
        let mut row_cells = Vec::with_capacity(col_ids.len());
        for (_, col_id) in &col_ids {
            let key = format!("{row_id}:{col_id}");
            let flat_key = format!("cells.{key}.text");
            let text = block
                .props
                .get(&flat_key)
                .and_then(extract_text)
                .or_else(|| {
                    cells
                        .and_then(|c| c.get(&key))
                        .and_then(|cell| cell.get("text"))
                        .and_then(extract_text)
                })
                .unwrap_or_default();
            let text = text.replace("\r\n", "\n").replace(['\r', '\n'], "<br>");
            row_cells.push(escape_table_cell(&text));
        }
        lines.push(format!("| {} |", row_cells.join(" | ")));
        if r_idx == 0 {
            let sep = vec!["---"; col_ids.len()].join(" | ");
            lines.push(format!("| {sep} |"));
        }
    }
    Some(lines.join("\n"))
}

fn delta_to_markdown(
    delta: &[TextDeltaOp],
    reference_link: &ReferenceLink,
    resolve_mention: &MentionResolver,
    locale: crate::i18n::Locale,
) -> String {
    let mut out = String::new();
    for op in delta {
        let TextDeltaOp::Insert {
            insert: TextInsert::Text(s),
            format,
        } = op
        else {
            continue;
        };
        let mut chunk = s.clone();
        if let Some(attrs) = format {
            if let Some(Any::String(tex)) = attrs.get("latex") {
                out.push_str(&format!("${tex}$"));
                continue;
            }
            if !s.is_empty()
                && s.bytes().all(|b| b == b' ')
                && let Some(mention) = crate::rich_text::mention::parse_mention_attr(attrs)
            {
                let (label, _) = crate::rich_text::mention::mention_label(
                    &resolve_mention(&mention.member),
                    locale,
                );
                for _ in s.bytes() {
                    out.push_str(&label);
                }
                continue;
            }
            let reference = InlineMarkSet::from_attrs(attrs)
                .reference
                .as_deref()
                .and_then(reference_link);
            if let Some((title, _)) = &reference {
                chunk = escape_link_label(title);
            }
            if attrs.get("code") == Some(&Any::True) {
                chunk = inline_code_span(&chunk);
            }
            if attrs.get("strike") == Some(&Any::True) {
                chunk = format!("~~{chunk}~~");
            }
            if attrs.get("italic") == Some(&Any::True) {
                chunk = format!("*{chunk}*");
            }
            if attrs.get("bold") == Some(&Any::True) {
                chunk = format!("**{chunk}**");
            }
            let url = reference
                .map(|(_, url)| url)
                .or_else(|| match attrs.get("link") {
                    Some(Any::String(url)) => sanitize_url(url),
                    _ => None,
                });
            if let Some(url) = url {
                chunk = format!("[{chunk}]({})", link_destination(&url));
            }
        }
        out.push_str(&chunk);
    }
    out
}

/// Parse GitHub-Flavored Markdown into a sanitized [`Slice`].
pub fn parse_markdown_blocks(input: &str) -> Option<Slice> {
    let mut next_id = 0usize;
    let blocks = parse_markdown_blocks_with_ids(input, &mut next_id);
    (!blocks.is_empty()).then(|| Slice::new("", "", blocks))
}

fn parse_markdown_blocks_with_ids(input: &str, next_id: &mut usize) -> Vec<SliceBlock> {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut list_stack: Vec<(usize, SliceBlock)> = Vec::new();
    let mut i = 0;
    let alloc_id = |next_id: &mut usize| {
        let id = *next_id;
        *next_id += 1;
        id
    };

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        // Horizontal rule (must precede list parsing so `- - -` and `* * *` are not
        // misparsed as unordered list items).
        if is_divider_line(trimmed) {
            flush_list_stack(&mut list_stack, &mut blocks);
            blocks.push(SliceBlock {
                kind: "block".into(),
                id: alloc_id(next_id).to_string(),
                flavour: "affine:divider".into(),
                version: Some(1),
                props: BTreeMap::new(),
                children: Vec::new(),
            });
            i += 1;
            continue;
        }
        // Task list (- [x] / - [ ])
        if let Some((checked, body)) = parse_todo_item(trimmed) {
            let indent = leading_indent_columns(line);
            let item = rich_list_block(ListType::Todo, checked, None, body, alloc_id(next_id));
            push_nested_list_item(indent, item, &mut list_stack, &mut blocks);
            i += 1;
            continue;
        }
        // Bulleted list
        if let Some(body) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let indent = leading_indent_columns(line);
            let item = rich_list_block(ListType::Bulleted, false, None, body, alloc_id(next_id));
            push_nested_list_item(indent, item, &mut list_stack, &mut blocks);
            i += 1;
            continue;
        }
        // Numbered list
        if let Some((order, body)) = parse_numbered_item(trimmed) {
            let indent = leading_indent_columns(line);
            let item = rich_list_block(
                ListType::Numbered,
                false,
                Some(order),
                body,
                alloc_id(next_id),
            );
            push_nested_list_item(indent, item, &mut list_stack, &mut blocks);
            i += 1;
            continue;
        }
        // Indented continuation line inside an open list keeps the list stack intact.
        if !list_stack.is_empty()
            && leading_indent_columns(line) > list_stack[0].0
            && !trimmed.starts_with('|')
            && !trimmed.starts_with('>')
            && trimmed != "$$"
            && CodeFence::parse(trimmed).is_none()
            && parse_heading(trimmed).is_none()
        {
            let indent = leading_indent_columns(line);
            let child = rich_paragraph_block("text", trimmed, alloc_id(next_id));
            if push_indented_list_continuation(indent, child, &mut list_stack) {
                i += 1;
                continue;
            }
        }
        flush_list_stack(&mut list_stack, &mut blocks);
        // Fenced code block (3+ backticks or tildes)
        if let Some(fence) = CodeFence::parse(trimmed) {
            let lang = fence.language.to_string();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !fence.closes(lines[i]) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let mut b = SliceBlock::plain_block(&code_lines.join("\n"), alloc_id(next_id));
            b.flavour = "affine:code".into();
            if !lang.is_empty() {
                b.props.insert("language".into(), json!(lang));
            }
            blocks.push(b);
            continue;
        }
        // Block LaTeX math ($$ ... $$)
        if trimmed == "$$" {
            i += 1;
            let mut math_lines = Vec::new();
            while i < lines.len() && lines[i].trim() != "$$" {
                math_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let mut b = SliceBlock {
                kind: "block".into(),
                id: alloc_id(next_id).to_string(),
                flavour: "affine:latex".into(),
                version: Some(1),
                props: BTreeMap::new(),
                children: Vec::new(),
            };
            b.props
                .insert("latex".into(), json!(math_lines.join("\n").trim()));
            blocks.push(b);
            continue;
        }
        // GFM Table
        if trimmed.starts_with('|')
            && i + 1 < lines.len()
            && is_table_separator(lines[i + 1].trim())
        {
            let mut table_rows = vec![split_table_row(trimmed)];
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                table_rows.push(split_table_row(lines[i].trim()));
                i += 1;
            }
            let delta_rows = table_rows
                .into_iter()
                .map(|row| row.iter().map(|cell| parse_inline_markdown(cell)).collect())
                .collect();
            blocks.push(super::table_slice_block(delta_rows, alloc_id(next_id)));
            continue;
        }
        // Callout (> [!NOTE] / [!TIP] / [!WARNING] / [!IMPORTANT] / [!CAUTION])
        if let Some(after) = trimmed.strip_prefix("> [!")
            && let Some((kind_raw, _)) = after.split_once(']')
        {
            let (icon, bg) = match kind_raw.to_ascii_uppercase().as_str() {
                "WARNING" | "CAUTION" => ("\u{26A0}\u{FE0F}", "yellow"),
                "TIP" => ("\u{1F4A1}", "green"),
                "IMPORTANT" => ("\u{2757}", "purple"),
                _ => ("\u{1F4A1}", "blue"),
            };
            i += 1;
            let mut body_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(body) = t.strip_prefix("> ").or_else(|| t.strip_prefix('>')) {
                    body_lines.push(body);
                    i += 1;
                } else {
                    break;
                }
            }
            let id = alloc_id(next_id);
            let children = parse_markdown_blocks_with_ids(&body_lines.join("\n"), next_id);
            blocks.push(super::callout_slice_block(icon, bg, &[], children, id));
            continue;
        }
        // Headings (# .. ######)
        if let Some((level, body)) = parse_heading(trimmed) {
            let kind = match level {
                1 => "h1",
                2 => "h2",
                3 => "h3",
                4 => "h4",
                5 => "h5",
                _ => "h6",
            };
            blocks.push(rich_paragraph_block(kind, body, alloc_id(next_id)));
            i += 1;
            continue;
        }
        // Blockquote: merge consecutive `> ...` lines into a single multi-line quote block
        // (separated into a new quote block only by a blank line or a `> [!KIND]` callout).
        if let Some(first_body) = trimmed
            .strip_prefix("> ")
            .or_else(|| trimmed.strip_prefix('>'))
        {
            let mut quote_lines = vec![first_body.trim()];
            i += 1;
            while i < lines.len() {
                let next_trimmed = lines[i].trim();
                if next_trimmed.is_empty() || next_trimmed.starts_with("> [!") {
                    break;
                }
                if let Some(body) = next_trimmed
                    .strip_prefix("> ")
                    .or_else(|| next_trimmed.strip_prefix('>'))
                {
                    quote_lines.push(body.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(rich_paragraph_block(
                "quote",
                &quote_lines.join("\n"),
                alloc_id(next_id),
            ));
            continue;
        }
        // Plain or inline-formatted paragraph
        blocks.push(rich_paragraph_block("text", line, alloc_id(next_id)));
        i += 1;
    }

    flush_list_stack(&mut list_stack, &mut blocks);
    blocks
}

fn rich_paragraph_block(kind: &str, text: &str, index: usize) -> SliceBlock {
    let mut b = SliceBlock {
        kind: "block".into(),
        id: index.to_string(),
        flavour: "affine:paragraph".into(),
        version: Some(1),
        props: BTreeMap::new(),
        children: Vec::new(),
    };
    b.props.insert("type".into(), json!(kind));
    b.props
        .insert("text".into(), text_value(&parse_inline_markdown(text)));
    b
}

fn rich_list_block(
    kind: ListType,
    checked: bool,
    order: Option<i32>,
    text: &str,
    index: usize,
) -> SliceBlock {
    let mut b = SliceBlock {
        kind: "block".into(),
        id: index.to_string(),
        flavour: "affine:list".into(),
        version: Some(1),
        props: BTreeMap::new(),
        children: Vec::new(),
    };
    b.props.insert("type".into(), json!(kind.as_str()));
    b.props.insert("checked".into(), json!(checked));
    if let Some(order) = order {
        b.props.insert("order".into(), json!(order));
    }
    b.props
        .insert("text".into(), text_value(&parse_inline_markdown(text)));
    b
}

/// Parse inline Markdown (`**bold**`, `*italic*`, `~~strike~~`, `` `code` ``,
/// `[text](url)`, `$latex$`) into BlockSuite Y.Text delta operations with strict URL sanitization.
pub fn parse_inline_markdown(input: &str) -> Vec<TextDeltaOp> {
    let mut ops = Vec::new();
    let mut rest = input;
    let mut plain = String::new();
    let flush = |plain: &mut String, ops: &mut Vec<TextDeltaOp>| {
        if !plain.is_empty() {
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(std::mem::take(plain)),
                format: None,
            });
        }
    };

    while !rest.is_empty() {
        // Inline code (CommonMark §6.1 multi-backtick spans)
        if rest.starts_with('`') {
            match split_inline_code_span(rest) {
                Ok((code, tail)) if !code.is_empty() => {
                    flush(&mut plain, &mut ops);
                    ops.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(code.to_string()),
                        format: Some(TextAttributes::from([("code".into(), Any::True)])),
                    });
                    rest = tail;
                }
                Ok((_, tail)) => {
                    plain.push_str(&rest[..rest.len() - tail.len()]);
                    rest = tail;
                }
                Err(n) => {
                    plain.push_str(&rest[..n]);
                    rest = &rest[n..];
                }
            }
            continue;
        }
        // Inline math $$...$$ (BlockSuite / AFFiNE double-dollar inline equation).
        if let Some(after) = rest.strip_prefix("$$")
            && let Some((tex, tail)) = after.split_once("$$")
            && !tex.trim().is_empty()
        {
            flush(&mut plain, &mut ops);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format: Some(TextAttributes::from([(
                    "latex".into(),
                    Any::String(tex.trim().to_string()),
                )])),
            });
            rest = tail;
            continue;
        }
        // Inline math $...$ (Pandoc/KaTeX currency guard: opening `$` not followed by space,
        // closing `$` not preceded by space and not followed by an ASCII digit).
        if let Some(after) = rest.strip_prefix('$')
            && !after.starts_with('$')
            && !after.starts_with(char::is_whitespace)
            && let Some((tex, tail)) = after.split_once('$')
            && !tex.is_empty()
            && !tex.ends_with(char::is_whitespace)
            && !tail.starts_with(|c: char| c.is_ascii_digit())
        {
            flush(&mut plain, &mut ops);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format: Some(TextAttributes::from([(
                    "latex".into(),
                    Any::String(tex.trim().to_string()),
                )])),
            });
            rest = tail;
            continue;
        }
        // Bold **...**
        if let Some(after) = rest.strip_prefix("**")
            && let Some((body, tail)) = after.split_once("**")
            && !body.is_empty()
        {
            flush(&mut plain, &mut ops);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(body.to_string()),
                format: Some(TextAttributes::from([("bold".into(), Any::True)])),
            });
            rest = tail;
            continue;
        }
        // Strikethrough ~~...~~
        if let Some(after) = rest.strip_prefix("~~")
            && let Some((body, tail)) = after.split_once("~~")
            && !body.is_empty()
        {
            flush(&mut plain, &mut ops);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(body.to_string()),
                format: Some(TextAttributes::from([("strike".into(), Any::True)])),
            });
            rest = tail;
            continue;
        }
        // Italic *...*
        if let Some(after) = rest.strip_prefix('*')
            && !after.starts_with('*')
            && let Some((body, tail)) = after.split_once('*')
            && !body.is_empty()
        {
            flush(&mut plain, &mut ops);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(body.to_string()),
                format: Some(TextAttributes::from([("italic".into(), Any::True)])),
            });
            rest = tail;
            continue;
        }
        // Image ![alt](url)
        if let Some(after) = rest.strip_prefix("![")
            && let Some((alt, after_alt)) = after.split_once("](")
            && let Some((url, tail)) = split_link_destination(after_alt)
        {
            flush(&mut plain, &mut ops);
            let label = if alt.is_empty() { "image" } else { alt };
            let format = sanitize_url(&url)
                .map(|clean| TextAttributes::from([("link".into(), Any::String(clean))]));
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(label.to_string()),
                format,
            });
            rest = tail;
            continue;
        }
        // Link [label](url) with balanced parentheses support
        if let Some(after) = rest.strip_prefix('[')
            && let Some((label, after_label)) = after.split_once("](")
            && let Some((url, tail)) = split_link_destination(after_label)
        {
            flush(&mut plain, &mut ops);
            let format = sanitize_url(&url)
                .map(|clean| TextAttributes::from([("link".into(), Any::String(clean))]));
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(label.to_string()),
                format,
            });
            rest = tail;
            continue;
        }
        // Bare http(s):// URL autolink
        if (rest.starts_with("https://") || rest.starts_with("http://"))
            && let Some((url, tail)) = split_bare_url(rest)
        {
            flush(&mut plain, &mut ops);
            let format = sanitize_url(url)
                .map(|clean| TextAttributes::from([("link".into(), Any::String(clean))]));
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(url.to_string()),
                format,
            });
            rest = tail;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    flush(&mut plain, &mut ops);
    ops
}

fn parse_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    trimmed[hashes..]
        .strip_prefix(' ')
        .map(|body| (hashes, body))
}
