mod tables_inline;

use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, fmt::Write};

use anyhow::{Context as _, Result};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::{ListType, ParagraphType},
};
use playground::room_client::BlobMap;

use crate::doc_store::{DesktopDocMeta, DesktopDocStore};

use super::{base64, bundle, image_mime, markdown_escape};
use tables_inline::{escape, fence};

#[derive(Clone, Copy)]
struct Document<'a> {
    pub(super) html: bool,
    pub(super) store: Option<&'a DesktopDocStore>,
    pub(super) root_doc: &'a str,
    pub(super) embed_depth: u8,
    pub(super) origin: &'a str,
    pub(super) workspace: &'a str,
    pub(super) images: Option<&'a BlobMap>,
    /// Markdown with linked files: the ZIP path of each written asset and its blob ID.
    pub(super) assets: Option<&'a RefCell<BTreeMap<String, String>>>,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::{
        DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, RichText,
    };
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

    #[test]
    fn database_rows_uses_row_title_and_first_duplicate_option_including_non_multiselect_column() {
        let mut data = DatabaseData {
            columns: vec![
                DatabaseColumn {
                    id: "col_title".into(),
                    column_type: "title".into(),
                    name: "Task".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col_select".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "opt_a", "value": "First Choice"},
                            {"id": "opt_a", "value": "Second Choice"},
                            {"id": "opt_b", "value": "Beta"}
                        ]
                    }),
                },
                DatabaseColumn {
                    id: "col_tags".into(),
                    column_type: "text".into(),
                    name: "Tags".into(),
                    data: json!({
                        "options": [
                            {"id": "tag_1", "value": "First Tag"},
                            {"id": "tag_1", "value": "Shadowed Tag"},
                            {"id": "tag_2", "value": "Second Tag"}
                        ]
                    }),
                },
            ],
            rows: vec![
                DatabaseRow {
                    row_id: "r1".into(),
                    title: RichText {
                        plain: "Alpha".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                DatabaseRow {
                    row_id: "r2".into(),
                    title: RichText {
                        plain: "Beta".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        data.cells.insert(
            ("r1".into(), "col_title".into()),
            DatabaseCellValue::Text("stale-cell-title".into()),
        );
        data.cells.insert(
            ("r1".into(), "col_select".into()),
            DatabaseCellValue::Text("opt_a".into()),
        );
        data.cells.insert(
            ("r1".into(), "col_tags".into()),
            DatabaseCellValue::MultiSelect(vec!["tag_1".into(), "tag_missing".into()]),
        );
        data.cells.insert(
            ("r2".into(), "col_select".into()),
            DatabaseCellValue::Text("opt_missing".into()),
        );
        data.cells.insert(
            ("r2".into(), "col_tags".into()),
            DatabaseCellValue::MultiSelect(vec!["tag_2".into()]),
        );

        let expected_md = "\
| Task | Status | Tags |
| --- | --- | --- |
| Alpha | First Choice | First Tag, tag_missing |
| Beta | opt_missing | Second Tag |

";
        let expected_html = "\
<table>
<thead><tr><th>Task</th><th>Status</th><th>Tags</th></tr></thead><tbody>
<tr><td>Alpha</td><td>First Choice</td><td>First Tag, tag_missing</td></tr>
<tr><td>Beta</td><td>opt_missing</td><td>Second Tag</td></tr>
</tbody></table>
";

        for (html, expected) in [(false, expected_md), (true, expected_html)] {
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
            assert_eq!(output, expected);
        }
    }
}
