use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, fmt::Write};

use anyhow::{Context as _, Result};

use blocksuite_editor::{
    clipboard::sanitize::sanitize_url,
    database::{format_database_date, format_database_number, format_database_progress},
};
use blocksuite_playground_doc::{
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData, PageSnapshot,
        RichText, TableData,
    },
    schema::{ListType, ParagraphType},
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::doc_store::{DesktopDocMeta, DesktopDocStore};

use super::{base64, bundle, image_mime, markdown_escape};
use playground::room_client::BlobMap;

#[derive(Clone, Copy)]
struct Document<'a> {
    html: bool,
    store: Option<&'a DesktopDocStore>,
    root_doc: &'a str,
    embed_depth: u8,
    origin: &'a str,
    workspace: &'a str,
    images: Option<&'a BlobMap>,
    /// Markdown with linked files: the ZIP path of each written asset and its blob ID.
    assets: Option<&'a RefCell<BTreeMap<String, String>>>,
}

/// With `assets`, images and attachments link `assets/*` files, and `assets` receives the ZIP
/// path and blob ID of each one.
pub(super) fn markdown(
    meta: &DesktopDocMeta,
    snapshot: &PageSnapshot,
    store: &DesktopDocStore,
    origin: &str,
    workspace: &str,
    images: Option<&BlobMap>,
    assets: Option<&RefCell<BTreeMap<String, String>>>,
) -> Result<String> {
    let mut out = format!(
        "# {}\n\n",
        markdown_escape::text(&meta.title.replace('\n', " "))
    );
    Document {
        html: false,
        store: Some(store),
        root_doc: &meta.id,
        embed_depth: 0,
        origin,
        workspace,
        images,
        assets,
    }
    .write_body(snapshot, &mut out)?;
    Ok(out)
}

pub(super) fn html(
    meta: &DesktopDocMeta,
    snapshot: &PageSnapshot,
    store: &DesktopDocStore,
    origin: &str,
    workspace: &str,
    images: Option<&BlobMap>,
) -> Result<String> {
    let title = escape(&meta.title);
    let mut out = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
body{{margin:2rem auto;padding:0 2rem;max-width:54rem;background:white;color:#161616;font:16px/1.55 system-ui,sans-serif}}
h1,h2,h3,h4,h5,h6{{line-height:1.2;break-after:avoid}} p{{white-space:pre-wrap}}
ol,ul{{padding-inline-start:1.75em}} li[data-task]{{list-style:none}}
pre{{white-space:pre-wrap;padding:1rem;background:#f3f3f3;border-radius:6px}}
blockquote,aside{{border-inline-start:3px solid #bbb;margin-inline:0;padding-inline-start:1em}}
table{{border-collapse:collapse;margin-block:1em}} td,th{{border:1px solid #bbb;padding:.35em .6em;text-align:start}}
figure{{margin:1em 0;break-inside:avoid}} img{{display:block;max-width:100%;height:auto}}
@media print{{body{{margin:0;padding:0;max-width:none}} tr{{break-inside:avoid}}}}
</style></head><body><main><h1>{title}</h1>
"#
    );
    Document {
        html: true,
        store: Some(store),
        root_doc: &meta.id,
        embed_depth: 0,
        origin,
        workspace,
        images,
        assets: None,
    }
    .write_body(snapshot, &mut out)?;
    out.push_str("</main></body></html>\n");
    Ok(out)
}

impl<'a> Document<'a> {
    fn write_body(self, snapshot: &PageSnapshot, out: &mut String) -> Result<()> {
        if let Some(root) = &snapshot.root {
            for note in root
                .children
                .iter()
                .filter(|node| node.is_page_visible_note())
            {
                self.write_blocks(&note.children, out)?;
            }
        }
        Ok(())
    }

    fn write_blocks(self, blocks: &[BlockNode], out: &mut String) -> Result<()> {
        let mut remaining = blocks;
        while let Some((block, rest)) = remaining.split_first() {
            if let BlockContent::List { kind, .. } = &block.content {
                let ordered = *kind == ListType::Numbered;
                let count = remaining.iter().take_while(|node| {
                    matches!(&node.content, BlockContent::List { kind, .. } if (*kind == ListType::Numbered) == ordered)
                }).count();
                let tag = if ordered { "ol" } else { "ul" };
                if self.html {
                    let start = match &block.content {
                        BlockContent::List {
                            order: Some(start), ..
                        } if ordered => format!(" start=\"{start}\""),
                        _ => String::new(),
                    };
                    let _ = writeln!(out, "<{tag}{start}>");
                }
                for item in remaining.iter().take(count) {
                    self.list_item(item, out)?;
                }
                if self.html {
                    let _ = writeln!(out, "</{tag}>");
                } else {
                    out.push('\n');
                }
                remaining = remaining.get(count..).unwrap_or_default();
            } else {
                self.write_block(block, out)?;
                remaining = rest;
            }
        }
        Ok(())
    }

    fn list_item(self, block: &BlockNode, out: &mut String) -> Result<()> {
        let BlockContent::List {
            kind,
            checked,
            text,
            order,
            numbered_index,
            ..
        } = &block.content
        else {
            return Ok(());
        };
        let text = self.inline(text);
        if self.html {
            if *kind == ListType::Todo {
                let checked = if *checked { " checked" } else { "" };
                let _ = write!(
                    out,
                    "<li data-task><input type=\"checkbox\" disabled{checked}> {text}"
                );
            } else {
                let _ = write!(out, "<li>{text}");
            }
            self.write_blocks(&block.children, out)?;
            out.push_str("</li>\n");
        } else {
            let prefix = match kind {
                ListType::Numbered => format!(
                    "{}. ",
                    order.unwrap_or(i64::from(numbered_index.unwrap_or(1)))
                ),
                ListType::Todo if *checked => "- [x] ".into(),
                ListType::Todo => "- [ ] ".into(),
                _ => "- ".into(),
            };
            let indent = " ".repeat(if *kind == ListType::Todo {
                2
            } else {
                prefix.len()
            });
            let _ = writeln!(
                out,
                "{prefix}{}",
                markdown_escape::hard_breaks(&markdown_escape::block_prefixes(&text), &indent)
            );
            let mut children = String::new();
            self.write_blocks(&block.children, &mut children)?;
            for line in children.trim_end().lines() {
                let _ = writeln!(out, "{indent}{line}");
            }
        }
        Ok(())
    }

    fn write_block(self, block: &BlockNode, out: &mut String) -> Result<()> {
        match &block.content {
            BlockContent::Paragraph { kind, text, .. } => {
                let text = self.inline(text);
                if self.html {
                    let tag = match kind {
                        ParagraphType::Quote => "blockquote",
                        ParagraphType::Text => "p",
                        heading => heading.as_str(),
                    };
                    let _ = writeln!(out, "<{tag}>{text}</{tag}>");
                } else if *kind == ParagraphType::Quote {
                    for line in text.lines() {
                        let _ = writeln!(out, "> {line}");
                    }
                    out.push('\n');
                } else {
                    if let Some(level) = kind
                        .as_str()
                        .strip_prefix('h')
                        .and_then(|n| n.parse::<usize>().ok())
                    {
                        let _ = write!(out, "{} ", "#".repeat(level));
                    }
                    let text = if *kind == ParagraphType::Text {
                        markdown_escape::block_prefixes(&text)
                    } else {
                        text
                    };
                    let _ = writeln!(out, "{}\n", markdown_escape::hard_breaks(&text, ""));
                }
            }
            BlockContent::Divider => out.push_str(if self.html { "<hr>\n" } else { "---\n\n" }),
            BlockContent::Code { language, text, .. } => {
                if self.html {
                    let _ = writeln!(
                        out,
                        "<pre><code class=\"language-{}\">{}</code></pre>",
                        escape(language),
                        escape(text)
                    );
                } else {
                    let fence = fence(text, 3);
                    let lang: String = language
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || "-_+#".contains(*c))
                        .collect();
                    let _ = writeln!(out, "{fence}{lang}\n{text}\n{fence}\n");
                }
            }
            BlockContent::Callout { icon, text, .. } => {
                let mut children = String::new();
                self.write_blocks(&block.children, &mut children)?;
                let text = self.inline(text);
                if self.html {
                    let _ = writeln!(
                        out,
                        "<aside><p>{} {text}</p>{children}</aside>",
                        escape(icon)
                    );
                } else {
                    out.push_str("> [!NOTE]\n");
                    for line in format!("{text}\n{children}").trim_end().lines() {
                        let _ = writeln!(out, "> {line}");
                    }
                    out.push('\n');
                }
                return Ok(());
            }
            BlockContent::Table(table) => self.table(self.simple_rows(table), out),
            BlockContent::Database(data) => {
                if !data.title.is_empty() {
                    let title = self.inline(&data.title);
                    if self.html {
                        let _ = writeln!(out, "<h2>{title}</h2>");
                    } else {
                        let _ = writeln!(out, "## {title}\n");
                    }
                }
                self.table(self.database_rows(data), out);
                return Ok(());
            }
            BlockContent::Latex { latex } => {
                if self.html {
                    let _ = writeln!(out, "<pre>{}</pre>", escape(latex));
                } else {
                    let _ = writeln!(out, "$$\n{latex}\n$$\n");
                }
            }
            BlockContent::Bookmark { title, url, .. }
            | BlockContent::ExternalEmbed { title, url, .. } => {
                let label = self.text(title.as_deref().unwrap_or(url));
                let link = self.link(&label, url);
                if self.html {
                    let _ = writeln!(out, "<p>{link}</p>");
                } else {
                    let _ = writeln!(out, "{link}\n");
                }
            }
            BlockContent::Image {
                source_id, caption, ..
            } if !self.html && self.assets.is_some() && !source_id.is_empty() => {
                let data = self.blob(source_id)?;
                let extension = image_mime::sniff(&data)
                    .and_then(|mime| mime.strip_prefix("image/"))
                    .context("Cannot export this document because it contains an unsupported image format.")?;
                self.asset_link(true, caption, source_id, extension, out);
            }
            BlockContent::Image {
                source_id,
                width,
                height,
                caption,
                ..
            } => {
                let image = if self.html && !source_id.is_empty() {
                    self.find_blob(source_id)?
                } else {
                    None
                };
                if let Some(data) = image.as_deref() {
                    let mime = image_mime::sniff(data)
                        .context("Cannot export this document because it contains an unsupported image format.")?;
                    out.push_str("<figure><img alt=\"\"");
                    for (name, size) in [("width", width), ("height", height)] {
                        if let Some(size) = size.filter(|size| size.is_finite() && *size >= 1.0) {
                            let _ = write!(out, " {name}=\"{}\"", size.round() as u32);
                        }
                    }
                    let _ = write!(out, " src=\"data:{mime};base64,{}\">", base64::encode(data));
                    if !caption.is_empty() {
                        let _ = write!(out, "<figcaption>{}</figcaption>", escape(caption));
                    }
                    out.push_str("</figure>\n");
                } else {
                    self.caption(caption, out);
                }
            }
            BlockContent::EmbedLinkedDoc { page_id, .. } => self.document_link(page_id, out),
            BlockContent::EmbedSyncedDoc { page_id, .. } => {
                let expanded = if self.embed_depth == 0
                    && page_id != self.root_doc
                    && let Some(store) = self.store
                {
                    store
                        .with_optional_export_snapshot(page_id, |snapshot| {
                            Self {
                                embed_depth: 1,
                                ..self
                            }
                            .write_body(snapshot, out)
                        })?
                        .is_some()
                } else {
                    false
                };
                if !expanded {
                    self.document_link(page_id, out);
                }
                return Ok(());
            }
            BlockContent::Attachment {
                name, source_id, ..
            } if !self.html && self.assets.is_some() && !source_id.is_empty() => {
                self.blob(source_id)?;
                let extension = name
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .filter(|ext| {
                        (1..=10).contains(&ext.len())
                            && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
                    .unwrap_or_else(|| "bin".into());
                self.asset_link(false, name, source_id, &extension, out);
            }
            BlockContent::SurfaceRef { caption, .. }
            | BlockContent::Attachment { name: caption, .. } => self.caption(caption, out),
            _ => {}
        }
        self.write_blocks(&block.children, out)
    }

    fn find_blob(self, source_id: &str) -> Result<Option<Cow<'a, [u8]>>> {
        if let Some(bytes) = self.images.and_then(|blobs| blobs.get(source_id)) {
            return Ok(Some(Cow::Borrowed(bytes.as_slice())));
        }
        self.store
            .map(|store| store.load_sqlite_blob(source_id))
            .transpose()
            .map(|bytes| bytes.flatten().map(Cow::Owned))
    }

    fn blob(self, source_id: &str) -> Result<Cow<'a, [u8]>> {
        self.find_blob(source_id)?
            .context("Cannot export this document because an attachment is not loaded.")
    }

    fn asset_link(self, image: bool, label: &str, source: &str, ext: &str, out: &mut String) {
        let path = bundle::asset_path(source, ext);
        out.push_str(&bundle::asset_line(image, label, &path));
        if let Some(assets) = self.assets {
            assets.borrow_mut().insert(path, source.to_owned());
        }
    }

    fn document_title(self, id: &str) -> Option<&'a str> {
        self.store?
            .get_doc(id)
            .map(|entry| entry.meta.title.as_str())
            .filter(|title| !title.is_empty())
    }

    fn document_link(self, id: &str, out: &mut String) {
        let title = self.text(self.document_title(id).unwrap_or("Untitled"));
        let url = playground::BlockLink::document_url(
            self.origin,
            self.workspace,
            id,
            None,
            &[] as &[&str],
            &[] as &[&str],
            false,
        );
        let link = self.link(&title, &url);
        if self.html {
            let _ = writeln!(out, "<p>{link}</p>");
        } else {
            let _ = writeln!(out, "{link}\n");
        }
    }

    fn caption(self, caption: &str, out: &mut String) {
        if !caption.is_empty() {
            let text = self.text(caption);
            if self.html {
                let _ = writeln!(out, "<p>{text}</p>");
            } else {
                let _ = writeln!(out, "{text}\n");
            }
        }
    }

    fn simple_rows(self, data: &TableData) -> Vec<Vec<String>> {
        data.rows
            .iter()
            .map(|row| {
                data.columns
                    .iter()
                    .map(|col| {
                        data.cells
                            .get(&(row.row_id.clone(), col.column_id.clone()))
                            .map_or_else(String::new, |cell| self.inline(&cell.text))
                    })
                    .collect()
            })
            .collect()
    }

    fn database_rows(self, data: &DatabaseData) -> Vec<Vec<String>> {
        let has_title = data
            .columns
            .iter()
            .any(|column| column.column_type == "title");
        let mut rows = vec![
            (!has_title)
                .then(|| self.text("Title"))
                .into_iter()
                .chain(data.columns.iter().map(|column| self.text(&column.name)))
                .collect(),
        ];
        rows.extend(data.rows.iter().map(|row| {
            (!has_title)
                .then(|| self.inline(&row.title))
                .into_iter()
                .chain(data.columns.iter().map(|column| {
                    let cell = data.cells.get(&(row.row_id.clone(), column.id.clone()));
                    match cell {
                        _ if column.column_type == "title" => self.inline(&row.title),
                        Some(cell)
                            if matches!(
                                column.column_type.as_str(),
                                "date" | "number" | "progress"
                            ) =>
                        {
                            self.text(&database_number(column, cell))
                        }
                        Some(DatabaseCellValue::RichText(text)) => self.inline(text),
                        Some(DatabaseCellValue::Text(text)) if column.column_type == "select" => {
                            self.text(
                                &column
                                    .select_options()
                                    .into_iter()
                                    .find(|option| option.id == *text)
                                    .map_or_else(|| text.clone(), |option| option.value),
                            )
                        }
                        Some(DatabaseCellValue::Text(text)) => self.text(text),
                        Some(DatabaseCellValue::MultiSelect(ids)) => {
                            let options = column.select_options();
                            self.text(
                                &ids.iter()
                                    .map(|id| {
                                        options
                                            .iter()
                                            .find(|option| option.id == *id)
                                            .map_or(id.as_str(), |option| option.value.as_str())
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            )
                        }
                        Some(DatabaseCellValue::Number(n)) => n.to_string(),
                        Some(DatabaseCellValue::Integer(n)) => n.to_string(),
                        Some(DatabaseCellValue::Bool(value)) => value.to_string(),
                        Some(DatabaseCellValue::Json(value)) => self.text(&value.to_string()),
                        _ => String::new(),
                    }
                }))
                .collect()
        }));
        rows
    }

    fn table(self, rows: Vec<Vec<String>>, out: &mut String) {
        let Some(header) = rows.first().filter(|row| !row.is_empty()) else {
            return;
        };
        if self.html {
            out.push_str("<table>\n");
        }
        for (index, row) in rows.iter().enumerate() {
            if self.html {
                let tag = if index == 0 { "th" } else { "td" };
                out.push_str(if index == 0 { "<thead><tr>" } else { "<tr>" });
                for cell in row {
                    let _ = write!(out, "<{tag}>{cell}</{tag}>");
                }
                out.push_str(match index {
                    0 if rows.len() > 1 => "</tr></thead><tbody>\n",
                    0 => "</tr></thead>\n",
                    _ => "</tr>\n",
                });
            } else {
                out.push('|');
                for cell in row {
                    out.push(' ');
                    let mut escaped = false;
                    for ch in cell.chars() {
                        match ch {
                            '\n' => out.push_str("<br>"),
                            '|' if !escaped => out.push_str("\\|"),
                            _ => out.push(ch),
                        }
                        escaped = ch == '\\' && !escaped;
                    }
                    out.push_str(" |");
                }
                out.push('\n');
                if index == 0 {
                    let _ = writeln!(out, "|{}", " --- |".repeat(header.len()));
                }
            }
        }
        out.push_str(if !self.html {
            "\n"
        } else if rows.len() > 1 {
            "</tbody></table>\n"
        } else {
            "</table>\n"
        });
    }

    fn inline(self, text: &RichText) -> String {
        if text.delta.is_empty() {
            return self.text(&text.plain);
        }
        let mut out = String::new();
        for op in &text.delta {
            let TextDeltaOp::Insert {
                insert: TextInsert::Text(raw),
                format,
            } = op
            else {
                continue;
            };
            let Some(attrs) = format else {
                out.push_str(&self.text(raw));
                continue;
            };
            let reference = self.reference(attrs);
            let content = reference.as_ref().map_or(raw.as_str(), |(title, _)| title);
            let marks = [
                ("bold", "strong", "**"),
                ("italic", "em", "*"),
                ("strike", "s", "~~"),
                ("underline", "u", ""),
            ];
            let (leading, content, trailing) = if !self.html
                && attrs.get("code") != Some(&Any::True)
                && !content.trim().is_empty()
                && marks
                    .iter()
                    .any(|(mark, ..)| attrs.get(*mark) == Some(&Any::True))
            {
                let without_leading = content.trim_start();
                let core = without_leading.trim_end();
                (
                    &content[..content.len() - without_leading.len()],
                    core,
                    &without_leading[core.len()..],
                )
            } else {
                ("", content, "")
            };
            let mut rendered = self.text(content);
            let url = reference
                .as_ref()
                .map(|(_, url)| url.as_str())
                .or_else(|| string(attrs.get("link")));
            if attrs.get("code") == Some(&Any::True) {
                if self.html {
                    rendered = format!("<code>{rendered}</code>");
                } else {
                    let delim = fence(content, 1);
                    let pad = if content.starts_with('`')
                        || content.ends_with('`')
                        || content.starts_with(' ')
                        || content.ends_with(' ')
                    {
                        " "
                    } else {
                        ""
                    };
                    rendered = format!("{delim}{pad}{content}{pad}{delim}");
                }
            }
            for (mark, tag, md) in marks {
                if !content.trim().is_empty() && attrs.get(mark) == Some(&Any::True) {
                    rendered = if self.html || md.is_empty() {
                        format!("<{tag}>{rendered}</{tag}>")
                    } else {
                        format!("{md}{rendered}{md}")
                    };
                }
            }
            if let Some(tex) = string(attrs.get("latex")) {
                rendered = if self.html {
                    format!("<code>{}</code>", escape(tex))
                } else {
                    format!("${tex}$")
                };
            }
            if let Some(url) = url {
                rendered = self.link(&rendered, url);
            }
            out.push_str(leading);
            out.push_str(&rendered);
            out.push_str(trailing);
        }
        out
    }

    fn text(self, value: &str) -> String {
        if self.html {
            escape(value)
        } else {
            markdown_escape::text(value)
        }
    }

    fn link(self, label: &str, url: &str) -> String {
        match sanitize_url(url) {
            Some(url) if self.html => format!("<a href=\"{}\">{label}</a>", escape(&url)),
            Some(url) => format!("[{label}]({})", markdown_url(&url)),
            None => label.to_owned(),
        }
    }

    fn reference(self, attrs: &TextAttributes) -> Option<(String, String)> {
        let Any::Object(reference) = attrs.get("reference")? else {
            return None;
        };
        let page = string(reference.get("pageId"))?;
        let title = string(reference.get("title"))
            .or_else(|| self.document_title(page))
            .filter(|title| !title.is_empty())
            .unwrap_or("Untitled");
        let params = match reference.get("params") {
            Some(Any::Object(params)) => Some(params),
            _ => None,
        };
        let ids = |key| match params.and_then(|params| params.get(key)) {
            Some(Any::Array(ids)) => ids
                .iter()
                .filter_map(|value| string(Some(value)))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mode = params.and_then(|params| string(params.get("mode")));
        let url = playground::BlockLink::document_url(
            self.origin,
            self.workspace,
            page,
            mode,
            &ids("blockIds"),
            &ids("elementIds"),
            false,
        );
        Some((title.to_owned(), url))
    }
}

fn string(value: Option<&Any>) -> Option<&str> {
    match value? {
        Any::String(value) => Some(value),
        _ => None,
    }
}

fn fence(text: &str, min: usize) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(min.max(longest + 1))
}

fn markdown_url(url: &str) -> String {
    let mut escaped = String::new();
    for ch in url.chars() {
        if ch.is_whitespace() || matches!(ch, '(' | ')' | '<' | '>') {
            for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(escaped, "%{byte:02X}");
            }
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

fn database_number(column: &DatabaseColumn, cell: &DatabaseCellValue) -> String {
    let formatted = match column.column_type.as_str() {
        "date" => cell.as_i64().map(|ms| format_database_date(ms, 0)),
        "progress" => cell.as_i64().map(|raw| format_database_progress(raw).1),
        "number" => cell.as_f64().map(|value| {
            let format = column.data["format"].as_str().unwrap_or("number");
            let decimal = column.data["decimal"]
                .as_u64()
                .map(|digits| digits.min(20) as usize);
            format_database_number(value, format, decimal)
        }),
        _ => None,
    };
    formatted
        .unwrap_or_default()
        .trim_matches(['\u{2066}', '\u{2069}'])
        .to_owned()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::DatabaseRow;
    use serde_json::json;

    #[test]
    fn formatted_database_cells_use_display_values_in_exported_tables() {
        let row = DatabaseRow {
            row_id: "row".into(),
            title: RichText {
                plain: "Entry".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let entries = [
            (
                "Date",
                "date",
                json!({}),
                DatabaseCellValue::Integer(1_764_500_000_000),
            ),
            (
                "Progress",
                "progress",
                json!({}),
                DatabaseCellValue::Number(64.0),
            ),
            (
                "Cost",
                "number",
                json!({"format":"currencyUSD","decimal":2}),
                DatabaseCellValue::Number(12_345.67),
            ),
        ];
        let mut data = DatabaseData {
            rows: vec![row],
            ..Default::default()
        };
        for (name, column_type, config, value) in entries {
            data.columns.push(DatabaseColumn {
                id: name.into(),
                column_type: column_type.into(),
                name: name.into(),
                data: config,
            });
            data.cells.insert(("row".into(), name.into()), value);
        }
        for html in [false, true] {
            let export = Document {
                html,
                store: None,
                root_doc: "",
                embed_depth: 0,
                origin: "",
                workspace: "",
                images: None,
                assets: None,
            };
            let mut output = String::new();
            export.table(export.database_rows(&data), &mut output);
            assert!(output.contains("2025/11/30"));
            assert!(output.contains("64%"));
            assert!(output.contains("$12,345.67"));
            assert!(!output.contains("1764500000000"));
        }
    }
}
