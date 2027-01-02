use std::fmt::Write as _;

use blocksuite_playground_doc::{
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow,
        DatabaseSelectOption, PageSnapshot, RichText, TableData,
    },
    schema::{ListType, ParagraphType},
};
use playground::{
    clipboard::sanitize::sanitize_url,
    database::{format_database_date, format_database_progress, format_number_cell},
    rich_text::RichParagraph,
};

use super::ExportDocContext;

pub(super) fn document(
    snapshot: &PageSnapshot,
    blobs: &playground::room_client::BlobMap,
    ctx: &ExportDocContext,
) -> Option<String> {
    let root = snapshot.root.as_ref()?;
    let mut output = String::new();
    let title = snapshot.title().trim();
    if !title.is_empty() {
        let _ = writeln!(output, "# {}\n", escape(&title.replace(['\r', '\n'], " ")));
    }
    write_blocks(&root.children, blobs, ctx, &mut output);
    (!output.trim().is_empty()).then(|| output.trim_end().to_owned() + "\n")
}

fn html_escape(text: &str, table_cell: bool) -> String {
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            '\\' if table_cell => output.push_str("&#92;"),
            '*' if table_cell => output.push_str("&#42;"),
            '_' if table_cell => output.push_str("&#95;"),
            '~' if table_cell => output.push_str("&#126;"),
            '`' if table_cell => output.push_str("&#96;"),
            '[' if table_cell => output.push_str("&#91;"),
            ']' if table_cell => output.push_str("&#93;"),
            '|' if table_cell => output.push_str("&#124;"),
            _ => output.push(ch),
        }
    }
    output
}

fn escape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '*'
                | '_'
                | '`'
                | '['
                | ']'
                | '~'
                | '$'
                | '<'
                | '>'
                | '&'
                | '#'
                | '|'
                | '!'
                | '-'
                | '+'
                | '='
                | '.'
                | ')'
        ) {
            output.push('\\');
        }
        output.push(ch);
    }
    output
}

fn destination(url: &str) -> String {
    let mut encoded = String::new();
    for ch in url.chars() {
        if ch.is_ascii_whitespace() || matches!(ch, '<' | '>' | '\\' | '(' | ')' | '|') {
            let _ = write!(encoded, "%{:02X}", ch as u32);
        } else {
            encoded.push(ch);
        }
    }
    encoded
}

fn fence(text: &str, minimum: usize) -> String {
    let longest = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(minimum.max(longest + 1))
}

fn code_span(body: &str, table_cell: bool) -> String {
    let mut before_pipes = body.split('|');
    before_pipes.next_back();
    // A code span cannot escape a backslash. In a table cell, an odd run of backslashes before a
    // pipe would end the cell or gain a backslash, so it needs the HTML element.
    if table_cell
        && before_pipes.any(|part| (part.len() - part.trim_end_matches('\\').len()) % 2 == 1)
    {
        return format!("<code>{}</code>", html_escape(body, true));
    }
    let marker = fence(body, 1);
    let padding = if body.starts_with('`') || body.ends_with('`') {
        " "
    } else {
        ""
    };
    let body = if table_cell {
        body.replace('|', r"\|")
    } else {
        body.to_owned()
    };
    format!("{marker}{padding}{body}{padding}{marker}")
}

fn formula(latex: &str, table_cell: bool) -> String {
    let latex = latex.replace(['\r', '\n'], " ");
    if !table_cell {
        return format!("${latex}$");
    }
    let mut output = String::from("$");
    let mut chars = latex.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '|' => output.push_str(r"\|"),
            '\\' => match chars.next() {
                // `\Vert` is the same TeX delimiter as `\|`.
                Some('|') => output.push_str(r"\Vert "),
                next => {
                    output.push(ch);
                    output.extend(next);
                }
            },
            _ => output.push(ch),
        }
    }
    output + "$"
}

fn resolve_doc_title<'a>(ctx: &'a ExportDocContext, page_id: &str) -> &'a str {
    ctx.doc_titles
        .get(page_id)
        .map(String::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("Untitled")
}

fn resolve_doc_url(
    ctx: &ExportDocContext,
    page_id: &str,
    mode: Option<&str>,
    block_ids: &[String],
    element_ids: &[String],
) -> Option<String> {
    let (origin, ws_id) = ctx.workspace.as_ref()?;
    let block_refs: Vec<&str> = block_ids.iter().map(String::as_str).collect();
    let elem_refs: Vec<&str> = element_ids.iter().map(String::as_str).collect();
    let url = playground::BlockLink::document_url(
        origin,
        ws_id,
        page_id,
        mode,
        &block_refs,
        &elem_refs,
        false,
    );
    sanitize_url(&url)
}

fn inline(text: &RichText, table_cell: bool, ctx: &ExportDocContext) -> String {
    RichParagraph::from_delta(text.delta.clone())
        .ok()
        .filter(|paragraph| !paragraph.spans().is_empty())
        .map_or_else(
            || escape(&text.plain),
            |paragraph| spans(&paragraph, table_cell, ctx),
        )
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', if table_cell { "<br>" } else { "  \n" })
}

/// Renders the marks and keeps the line endings of the source text.
fn spans(paragraph: &RichParagraph, table_cell: bool, ctx: &ExportDocContext) -> String {
    let mut output = String::new();
    for span in paragraph.spans() {
        let raw = &paragraph.display_text()[span.display_bytes.clone()];
        let marks = &span.marks;
        if let Some(latex) = &marks.latex {
            output.push_str(&formula(latex, table_cell));
            continue;
        }
        if let Some(reference) = &marks.reference {
            let label = reference
                .alias()
                .unwrap_or_else(|| resolve_doc_title(ctx, &reference.page_id));
            let mut rendered = escape(label);
            for (enabled, marker) in [
                (marks.italic, "*"),
                (marks.bold, "**"),
                (marks.strike, "~~"),
            ] {
                if enabled {
                    rendered = format!("{marker}{rendered}{marker}");
                }
            }
            if marks.underline {
                rendered = format!("<u>{rendered}</u>");
            }
            let (mode, block_ids, element_ids) = match &reference.params {
                Some(params) => (
                    params.mode.as_deref(),
                    params.block_ids.as_slice(),
                    params.element_ids.as_slice(),
                ),
                None => (None, &[][..], &[][..]),
            };
            if let Some(url) =
                resolve_doc_url(ctx, &reference.page_id, mode, block_ids, element_ids)
            {
                let _ = write!(output, "[{rendered}]({})", destination(&url));
            } else {
                output.push_str(&rendered);
            }
            continue;
        }
        for line in raw.split_inclusive(['\r', '\n']) {
            let body = line.trim();
            if body.is_empty() {
                output.push_str(line);
                continue;
            }
            let start = line.len() - line.trim_start().len();
            output.push_str(&line[..start]);
            let mut rendered = if marks.code {
                code_span(body, table_cell)
            } else {
                escape(body)
            };
            for (enabled, marker) in [
                (marks.italic, "*"),
                (marks.bold, "**"),
                (marks.strike, "~~"),
            ] {
                if enabled {
                    rendered = format!("{marker}{rendered}{marker}");
                }
            }
            if marks.underline {
                rendered = format!("<u>{rendered}</u>");
            }
            if let Some(url) = marks.link.as_deref().and_then(sanitize_url) {
                let _ = write!(output, "[{rendered}]({})", destination(&url));
            } else {
                output.push_str(&rendered);
            }
            output.push_str(&line[start + body.len()..]);
        }
    }
    output
}

fn prefix_lines(output: &mut String, first: &str, next: &str, content: &str) {
    for (index, line) in content.split('\n').enumerate() {
        let prefix = if index == 0 { first } else { next };
        let _ = writeln!(output, "{prefix}{line}");
    }
}

fn write_blocks(
    blocks: &[BlockNode],
    blobs: &playground::room_client::BlobMap,
    ctx: &ExportDocContext,
    output: &mut String,
) {
    let mut previous_list = false;
    for block in blocks {
        let is_list = matches!(block.content, BlockContent::List { .. });
        if previous_list && !is_list {
            output.push('\n');
        }
        previous_list = is_list;
        match &block.content {
            BlockContent::Note { .. } | BlockContent::Surface { .. } => {
                write_blocks(&block.children, blobs, ctx, output);
                continue;
            }
            BlockContent::List {
                kind,
                checked,
                text,
                order,
                numbered_index,
                ..
            } => {
                let marker = match kind {
                    ListType::Numbered => format!(
                        "{}. ",
                        order
                            .filter(|n| (1..=999_999_999).contains(n))
                            .unwrap_or_else(|| i64::from(numbered_index.unwrap_or(1)))
                    ),
                    _ => "- ".into(),
                };
                let indent = " ".repeat(marker.len());
                let text = inline(text, false, ctx);
                let task = match (kind, checked) {
                    (ListType::Todo, true) => "[x] ",
                    (ListType::Todo, false) => "[ ] ",
                    _ => "",
                };
                prefix_lines(output, &format!("{marker}{task}"), &indent, &text);
                let mut children = String::new();
                write_blocks(&block.children, blobs, ctx, &mut children);
                for line in children.trim_end().lines() {
                    let _ = writeln!(output, "{indent}{line}");
                }
                continue;
            }
            BlockContent::Paragraph { kind, text, .. } => {
                let heading = match kind {
                    ParagraphType::H1 => "# ",
                    ParagraphType::H2 => "## ",
                    ParagraphType::H3 => "### ",
                    ParagraphType::H4 => "#### ",
                    ParagraphType::H5 => "##### ",
                    ParagraphType::H6 => "###### ",
                    ParagraphType::Quote => "> ",
                    _ => "",
                };
                let next = if *kind == ParagraphType::Quote {
                    "> "
                } else {
                    ""
                };
                prefix_lines(output, heading, next, &inline(text, false, ctx));
            }
            BlockContent::Code { text, language, .. } => {
                let marker = fence(text, 3);
                let lang = language
                    .split_ascii_whitespace()
                    .next()
                    .filter(|value| !value.contains('`'))
                    .unwrap_or("");
                let _ = writeln!(output, "{marker}{lang}\n{text}\n{marker}");
            }
            BlockContent::Divider => output.push_str("---\n"),
            BlockContent::Callout { icon, text, .. } => {
                let mut content = String::new();
                let icon = icon.trim();
                let body = inline(text, false, ctx);
                if !icon.is_empty() {
                    content.push_str(&escape(icon));
                    if !body.is_empty() {
                        content.push(' ');
                    }
                }
                content.push_str(&body);
                if !content.is_empty() {
                    content.push_str("\n\n");
                }
                write_blocks(&block.children, blobs, ctx, &mut content);
                prefix_lines(
                    output,
                    "> ",
                    "> ",
                    &format!("[!NOTE]\n{}", content.trim_end()),
                );
                output.push('\n');
                continue;
            }
            BlockContent::Table(table) => write_table(table, ctx, output),
            BlockContent::Database(data) => {
                let mut wrote = false;
                if !data.title.is_empty() {
                    let title = inline(&data.title, false, ctx);
                    if !title.trim().is_empty() {
                        let _ = writeln!(output, "## {title}\n");
                        wrote = true;
                    }
                }
                if write_database_table(data, ctx, output) {
                    wrote = true;
                }
                if wrote {
                    output.push('\n');
                }
                continue;
            }
            BlockContent::Attachment { name, caption, .. } => {
                let label = if !name.trim().is_empty() {
                    name.as_str()
                } else {
                    caption.as_str()
                };
                if label.trim().is_empty() {
                    write_blocks(&block.children, blobs, ctx, output);
                    continue;
                }
                let _ = writeln!(output, "{}", escape(label));
            }
            BlockContent::EmbedLinkedDoc {
                page_id, caption, ..
            }
            | BlockContent::EmbedSyncedDoc {
                page_id, caption, ..
            } => {
                let label = if !caption.trim().is_empty() {
                    caption.trim()
                } else {
                    resolve_doc_title(ctx, page_id)
                };
                let escaped = escape(label);
                if let Some(url) = resolve_doc_url(ctx, page_id, None, &[], &[]) {
                    let _ = writeln!(output, "[{escaped}]({})", destination(&url));
                } else {
                    let _ = writeln!(output, "{escaped}");
                }
            }
            BlockContent::SurfaceRef { caption, .. } => {
                if caption.trim().is_empty() {
                    write_blocks(&block.children, blobs, ctx, output);
                    continue;
                }
                let _ = writeln!(output, "{}", escape(caption));
            }
            BlockContent::Bookmark { url, title, .. }
            | BlockContent::ExternalEmbed { url, title, .. } => {
                let label = escape(
                    title
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or(url),
                );
                if let Some(url) = sanitize_url(url) {
                    let _ = writeln!(output, "[{label}]({})", destination(&url));
                } else {
                    let _ = writeln!(output, "{label}");
                }
            }
            BlockContent::Image {
                source_id, caption, ..
            } => {
                let caption = if caption.is_empty() { "Image" } else { caption };
                let caption = escape(caption);
                if let Some((mime, bytes)) = blobs.get(source_id).and_then(|bytes| {
                    let mime = match image::guess_format(bytes).ok()? {
                        image::ImageFormat::Png => "image/png",
                        image::ImageFormat::Jpeg => "image/jpeg",
                        image::ImageFormat::Gif => "image/gif",
                        image::ImageFormat::WebP => "image/webp",
                        _ => return None,
                    };
                    Some((mime, bytes))
                }) {
                    let _ = write!(output, "![{caption}](data:{mime};base64,");
                    write_base64(output, bytes);
                    output.push_str(")\n");
                } else {
                    let _ = writeln!(output, "{caption} [image: {}]", escape(source_id));
                }
            }
            BlockContent::Latex { latex } => {
                let _ = writeln!(output, "$$\n{latex}\n$$");
            }
            _ => {
                write_blocks(&block.children, blobs, ctx, output);
                continue;
            }
        }
        output.push('\n');
        write_blocks(&block.children, blobs, ctx, output);
    }
}

fn write_table(table: &TableData, ctx: &ExportDocContext, output: &mut String) {
    if table.columns.is_empty() {
        return;
    }
    for (index, row) in table.rows.iter().enumerate() {
        output.push('|');
        for column in &table.columns {
            let cell = table
                .cells
                .get(&(row.row_id.clone(), column.column_id.clone()))
                .map_or_else(String::new, |cell| inline(&cell.text, true, ctx));
            let _ = write!(output, " {cell} |");
        }
        output.push('\n');
        if index == 0 {
            output.push('|');
            for _ in &table.columns {
                output.push_str(" --- |");
            }
            output.push('\n');
        }
    }
}

fn escape_table_text(text: &str) -> String {
    escape(text)
        .replace("\r\n", "\n")
        .replace(['\r', '\n'], "<br>")
}

pub(super) fn lookup_database_option<'a>(
    options: &'a [DatabaseSelectOption],
    id: &'a str,
) -> &'a str {
    options
        .iter()
        .find(|option| option.id == id)
        .map_or(id, |option| option.value.as_str())
}

pub(super) fn format_database_number(column: &DatabaseColumn, cell: &DatabaseCellValue) -> String {
    let formatted = match column.column_type.as_str() {
        "date" => cell.as_i64().map(|ms| format_database_date(ms, 0)),
        "progress" => cell.as_f64().map(|raw| format_database_progress(raw).2),
        "number" => cell
            .as_f64()
            .map(|value| format_number_cell(value, &column.data)),
        _ => None,
    };
    formatted
        .unwrap_or_default()
        .trim_matches(['\u{2066}', '\u{2069}'])
        .to_owned()
}

fn database_cell_markdown(
    row: &DatabaseRow,
    column: &DatabaseColumn,
    options: &[DatabaseSelectOption],
    cell: Option<&DatabaseCellValue>,
    ctx: &ExportDocContext,
) -> String {
    if column.column_type == "title" {
        return inline(&row.title, true, ctx);
    }
    match cell {
        Some(cell) if matches!(column.column_type.as_str(), "date" | "number" | "progress") => {
            escape_table_text(&format_database_number(column, cell))
        }
        Some(DatabaseCellValue::RichText(text)) => inline(text, true, ctx),
        Some(DatabaseCellValue::Text(text)) if column.column_type == "select" => {
            escape_table_text(lookup_database_option(options, text))
        }
        Some(DatabaseCellValue::Text(text)) => escape_table_text(text),
        Some(DatabaseCellValue::MultiSelect(ids)) => {
            let joined = ids
                .iter()
                .map(|id| lookup_database_option(options, id))
                .collect::<Vec<_>>()
                .join(", ");
            escape_table_text(&joined)
        }
        Some(DatabaseCellValue::Number(n)) => n.to_string(),
        Some(DatabaseCellValue::Integer(n)) => n.to_string(),
        Some(DatabaseCellValue::Bool(v)) => if *v { "true" } else { "false" }.into(),
        Some(DatabaseCellValue::Json(value)) => escape_table_text(&value.to_string()),
        _ => String::new(),
    }
}

fn write_database_table(data: &DatabaseData, ctx: &ExportDocContext, output: &mut String) -> bool {
    let has_title = data
        .columns
        .iter()
        .any(|column| column.column_type == "title");
    let col_count = usize::from(!has_title) + data.columns.len();
    if col_count == 0 {
        return false;
    }
    output.push('|');
    if !has_title {
        output.push_str(" Title |");
    }
    for column in &data.columns {
        let _ = write!(output, " {} |", escape_table_text(&column.name));
    }
    output.push_str("\n|");
    for _ in 0..col_count {
        output.push_str(" --- |");
    }
    output.push('\n');
    let select_options: Vec<Vec<DatabaseSelectOption>> = data
        .columns
        .iter()
        .map(DatabaseColumn::select_options)
        .collect();
    for row in &data.rows {
        output.push('|');
        if !has_title {
            let _ = write!(output, " {} |", inline(&row.title, true, ctx));
        }
        for (column, options) in data.columns.iter().zip(&select_options) {
            let cell = data.cells.get(&(row.row_id.clone(), column.id.clone()));
            let rendered = database_cell_markdown(row, column, options, cell, ctx);
            let _ = write!(output, " {rendered} |");
        }
        output.push('\n');
    }
    true
}

fn write_base64(output: &mut String, bytes: &[u8]) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        output.push(char::from(ALPHABET[usize::from(first >> 2)]));
        output.push(char::from(
            ALPHABET[usize::from((first & 3) << 4 | second >> 4)],
        ));
        output.push(if chunk.len() > 1 {
            char::from(ALPHABET[usize::from((second & 15) << 2 | third >> 6)])
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            char::from(ALPHABET[usize::from(third & 63)])
        } else {
            '='
        });
    }
}
