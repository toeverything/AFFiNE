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
use tables_inline::{escape, write_fence, write_html_escaped};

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
    let mut out = String::from("# ");
    if meta.title.contains('\n') {
        markdown_escape::write_text(&mut out, &meta.title.replace('\n', " "));
    } else {
        markdown_escape::write_text(&mut out, &meta.title);
    }
    out.push_str("\n\n");
    let mut scratch = String::new();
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
    .write_body(snapshot, &mut out, &mut scratch)?;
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
    let mut scratch = String::new();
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
    .write_body(snapshot, &mut out, &mut scratch)?;
    out.push_str("</main></body></html>\n");
    Ok(out)
}

impl<'a> Document<'a> {
    fn write_body(
        self,
        snapshot: &PageSnapshot,
        out: &mut String,
        scratch: &mut String,
    ) -> Result<()> {
        if let Some(root) = &snapshot.root {
            for note in root
                .children
                .iter()
                .filter(|node| node.is_page_visible_note())
            {
                self.write_blocks(&note.children, out, scratch)?;
            }
        }
        Ok(())
    }

    fn write_blocks(
        self,
        blocks: &[BlockNode],
        out: &mut String,
        scratch: &mut String,
    ) -> Result<()> {
        let mut remaining = blocks;
        while let Some((block, rest)) = remaining.split_first() {
            if let BlockContent::List { kind, .. } = &block.content {
                let ordered = *kind == ListType::Numbered;
                let count = remaining.iter().take_while(|node| {
                    matches!(&node.content, BlockContent::List { kind, .. } if (*kind == ListType::Numbered) == ordered)
                }).count();
                let tag = if ordered { "ol" } else { "ul" };
                if self.html {
                    out.push('<');
                    out.push_str(tag);
                    if let BlockContent::List {
                        order: Some(start), ..
                    } = &block.content
                        && ordered
                    {
                        let _ = write!(out, " start=\"{start}\"");
                    }
                    out.push_str(">\n");
                }
                for item in remaining.iter().take(count) {
                    self.list_item(item, out, scratch)?;
                }
                if self.html {
                    let _ = writeln!(out, "</{tag}>");
                } else {
                    out.push('\n');
                }
                remaining = remaining.get(count..).unwrap_or_default();
            } else {
                self.write_block(block, out, scratch)?;
                remaining = rest;
            }
        }
        Ok(())
    }

    fn list_item(self, block: &BlockNode, out: &mut String, scratch: &mut String) -> Result<()> {
        const SPACES: &str = "                                ";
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
        if self.html {
            if *kind == ListType::Todo {
                out.push_str("<li data-task><input type=\"checkbox\" disabled");
                if *checked {
                    out.push_str(" checked");
                }
                out.push_str("> ");
            } else {
                out.push_str("<li>");
            }
            self.write_inline(text, out);
            self.write_blocks(&block.children, out, scratch)?;
            out.push_str("</li>\n");
        } else {
            let prefix_len = match kind {
                ListType::Numbered => {
                    let start = out.len();
                    let _ = write!(
                        out,
                        "{}. ",
                        order.unwrap_or(i64::from(numbered_index.unwrap_or(1)))
                    );
                    out.len() - start
                }
                ListType::Todo => {
                    out.push_str(if *checked { "- [x] " } else { "- [ ] " });
                    2
                }
                _ => {
                    out.push_str("- ");
                    2
                }
            };
            let indent: Cow<'_, str> = if prefix_len <= SPACES.len() {
                Cow::Borrowed(&SPACES[..prefix_len])
            } else {
                Cow::Owned(" ".repeat(prefix_len))
            };
            scratch.clear();
            self.write_inline(text, scratch);
            markdown_escape::write_block_prefixes_and_hard_breaks(out, scratch, true, &indent);
            out.push('\n');
            if !block.children.is_empty() {
                let mut children = String::new();
                self.write_blocks(&block.children, &mut children, scratch)?;
                for line in children.trim_end().lines() {
                    let _ = writeln!(out, "{indent}{line}");
                }
            }
        }
        Ok(())
    }

    fn write_block(self, block: &BlockNode, out: &mut String, scratch: &mut String) -> Result<()> {
        match &block.content {
            BlockContent::Paragraph { kind, text, .. } => {
                if self.html {
                    let tag = match kind {
                        ParagraphType::Quote => "blockquote",
                        ParagraphType::Text => "p",
                        heading => heading.as_str(),
                    };
                    let _ = write!(out, "<{tag}>");
                    self.write_inline(text, out);
                    let _ = writeln!(out, "</{tag}>");
                } else if *kind == ParagraphType::Quote {
                    scratch.clear();
                    self.write_inline(text, scratch);
                    for line in scratch.lines() {
                        let _ = writeln!(out, "> {line}");
                    }
                    out.push('\n');
                } else {
                    if let Some(level) = kind
                        .as_str()
                        .strip_prefix('h')
                        .and_then(|n| n.parse::<usize>().ok())
                    {
                        for _ in 0..level {
                            out.push('#');
                        }
                        out.push(' ');
                    }
                    scratch.clear();
                    self.write_inline(text, scratch);
                    markdown_escape::write_block_prefixes_and_hard_breaks(
                        out,
                        scratch,
                        *kind == ParagraphType::Text,
                        "",
                    );
                    out.push_str("\n\n");
                }
            }
            BlockContent::Divider => out.push_str(if self.html { "<hr>\n" } else { "---\n\n" }),
            BlockContent::Code { language, text, .. } => {
                if self.html {
                    out.push_str("<pre><code class=\"language-");
                    write_html_escaped(out, language);
                    out.push_str("\">");
                    write_html_escaped(out, text);
                    out.push_str("</code></pre>\n");
                } else {
                    write_fence(out, text, 3);
                    for ch in language
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || "-_+#".contains(*c))
                    {
                        out.push(ch);
                    }
                    let _ = writeln!(out, "\n{text}");
                    write_fence(out, text, 3);
                    out.push_str("\n\n");
                }
            }
            BlockContent::Callout { icon, text, .. } => {
                if self.html {
                    out.push_str("<aside><p>");
                    write_html_escaped(out, icon);
                    out.push(' ');
                    self.write_inline(text, out);
                    out.push_str("</p>");
                    self.write_blocks(&block.children, out, scratch)?;
                    out.push_str("</aside>\n");
                } else {
                    let mut children = String::new();
                    self.write_blocks(&block.children, &mut children, scratch)?;
                    scratch.clear();
                    self.write_inline(text, scratch);
                    scratch.push('\n');
                    scratch.push_str(&children);
                    out.push_str("> [!NOTE]\n");
                    for line in scratch.trim_end().lines() {
                        out.push_str("> ");
                        out.push_str(line);
                        out.push('\n');
                    }
                    out.push('\n');
                }
                return Ok(());
            }
            BlockContent::Table(table) => self.write_simple_table(table, out),
            BlockContent::Database(data) => {
                if !data.title.is_empty() {
                    let (open, close) = if self.html {
                        ("<h2>", "</h2>\n")
                    } else {
                        ("## ", "\n\n")
                    };
                    out.push_str(open);
                    self.write_inline(&data.title, out);
                    out.push_str(close);
                }
                self.write_database_table(data, out);
                return Ok(());
            }
            BlockContent::Latex { latex } => {
                if self.html {
                    out.push_str("<pre>");
                    write_html_escaped(out, latex);
                    out.push_str("</pre>\n");
                } else {
                    let _ = writeln!(out, "$$\n{latex}\n$$\n");
                }
            }
            BlockContent::Bookmark { title, url, .. }
            | BlockContent::ExternalEmbed { title, url, .. } => {
                let label = title.as_deref().unwrap_or(url);
                self.write_paragraph_block(out, |dst| {
                    self.write_link_with(url, dst, |d| self.write_text(label, d));
                });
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
                        out.push_str("<figcaption>");
                        write_html_escaped(out, caption);
                        out.push_str("</figcaption>");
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
                            .write_body(snapshot, out, scratch)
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
        self.write_blocks(&block.children, out, scratch)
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

    fn write_paragraph_block(self, out: &mut String, body: impl FnOnce(&mut String)) {
        if self.html {
            out.push_str("<p>");
        }
        body(out);
        out.push_str(if self.html { "</p>\n" } else { "\n\n" });
    }

    fn document_link(self, id: &str, out: &mut String) {
        let title = self.document_title(id).unwrap_or("Untitled");
        let url = playground::BlockLink::document_url(
            self.origin,
            self.workspace,
            id,
            None,
            &[] as &[&str],
            &[] as &[&str],
            false,
        );
        self.write_paragraph_block(out, |dst| {
            self.write_link_with(&url, dst, |d| self.write_text(title, d));
        });
    }

    fn caption(self, caption: &str, out: &mut String) {
        if !caption.is_empty() {
            self.write_paragraph_block(out, |dst| self.write_text(caption, dst));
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
            export.write_database_table(&data, &mut output);
            assert!(output.contains("2025/11/30"));
            assert!(output.contains("64"));
            assert!(!output.contains("64%"));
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
            export.write_database_table(&data, &mut output);
            assert_eq!(output, expected);
        }
    }

    fn doc_ctx(html: bool) -> Document<'static> {
        Document {
            html,
            store: None,
            root_doc: "doc-1",
            embed_depth: 0,
            origin: "https://app.affine.pro",
            workspace: "ws-1",
            images: None,
            assets: None,
        }
    }

    fn page_with_blocks(children: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "doc-1".into(),
            root: Some(BlockNode {
                id: "page".into(),
                flavour: "affine:page".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    props: BTreeMap::new(),
                    content: BlockContent::Note {
                        display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                        xywh: "[0,0,800,600]".into(),
                        background: json!(null),
                        hidden: false,
                    },
                    children,
                }],
            }),
            detached: Vec::new(),
            surface_ref_registration: std::sync::Arc::default(),
            lookup: Default::default(),
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    #[test]
    fn adversarial_escape_inline_and_block_prefix_edges() -> Result<()> {
        // HTML metacharacters including single quote -> &#39; (never &apos;).
        assert_eq!(
            escape("a & b < c > d \"e\" 'f' 中文"),
            "a &amp; b &lt; c &gt; d &quot;e&quot; &#39;f&#39; 中文"
        );
        assert!(!escape("'").contains("&apos;"));

        // Markdown block_prefixes & hard_breaks streaming parity.
        let prefix_cases = [
            ("_under", r"\_under"),
            ("  _indented", r"  \_indented"),
            ("--", r"\--"),
            ("- ", r"\- "),
            ("-a", "-a"),
            ("+\t", "\\+\t"),
            ("+a", "+a"),
            ("1)a", r"1\)a"),
            ("1. a", r"1\. a"),
            ("1.\r\n", "1\\.\r<br />"),
            ("3.14", "3.14"),
            ("= eq", r"\= eq"),
            ("\n\n", "<br /><br />"),
            ("a\n\n", "a<br /><br />"),
            ("\na", "  \na"),
            ("a\n# b\n\n", "a  \n\\# b<br /><br />"),
        ];
        for (input, expected) in prefix_cases {
            let mut streamed = String::new();
            markdown_escape::write_block_prefixes_and_hard_breaks(&mut streamed, input, true, "");
            let oracle = markdown_escape::hard_breaks(&markdown_escape::block_prefixes(input), "");
            assert_eq!(
                streamed, oracle,
                "streamed vs oracle mismatch for {input:?}"
            );
            assert_eq!(streamed, expected, "expected mismatch for {input:?}");
        }

        // Cross-span prefix detection, h1..h6 & Quote non-escaping, empty Quote, and CRLF.
        let blocks = vec![
            BlockNode {
                id: "p_cross_span".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText {
                        plain: "  - item".into(),
                        delta: vec![
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text("  ".into()),
                                format: None,
                            },
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text("- item".into()),
                                format: None,
                            },
                        ],
                    },
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            },
            BlockNode {
                id: "h2_literal".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::H2,
                    text: RichText {
                        plain: "_keep -- 1. x".into(),
                        ..Default::default()
                    },
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            },
            BlockNode {
                id: "q_empty".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Quote,
                    text: RichText::default(),
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            },
            BlockNode {
                id: "q_crlf".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Quote,
                    text: RichText {
                        plain: "_a\r\n--b".into(),
                        ..Default::default()
                    },
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            },
            BlockNode {
                id: "p_formats".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                props: BTreeMap::new(),
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText {
                        plain: "combo".into(),
                        delta: vec![
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text(" `a*b` ".into()),
                                format: Some(
                                    [
                                        ("code".into(), y_octo::Any::True),
                                        ("bold".into(), y_octo::Any::True),
                                    ]
                                    .into_iter()
                                    .collect(),
                                ),
                            },
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text("  x  ".into()),
                                format: Some(
                                    [
                                        ("bold".into(), y_octo::Any::True),
                                        ("code".into(), y_octo::Any::True),
                                        ("latex".into(), y_octo::Any::String("a<b&c".into())),
                                        (
                                            "link".into(),
                                            y_octo::Any::String("https://example.com/q(1)".into()),
                                        ),
                                    ]
                                    .into_iter()
                                    .collect(),
                                ),
                            },
                            y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text("  y  ".into()),
                                format: Some(
                                    [
                                        ("bold".into(), y_octo::Any::True),
                                        ("latex".into(), y_octo::Any::String("x+1".into())),
                                        (
                                            "link".into(),
                                            y_octo::Any::String("https://example.com/z".into()),
                                        ),
                                    ]
                                    .into_iter()
                                    .collect(),
                                ),
                            },
                        ],
                    },
                    collapsed: false,
                    text_align: None,
                },
                children: Vec::new(),
            },
        ];
        let snapshot = page_with_blocks(blocks);
        let mut md = String::new();
        doc_ctx(false).write_body(&snapshot, &mut md, &mut String::new())?;
        assert_eq!(
            md,
            concat!(
                "  \\- item\n\n",
                "## _keep -- 1. x\n\n",
                "\n",
                "> _a\n> --b\n\n",
                "**``  `a*b`  ``**[$a<b&c$](https://example.com/q%281%29)  [$x+1$](https://example.com/z)  \n\n"
            )
        );
        let mut html = String::new();
        doc_ctx(true).write_body(&snapshot, &mut html, &mut String::new())?;
        assert_eq!(
            html,
            concat!(
                "<p>  - item</p>\n",
                "<h2>_keep -- 1. x</h2>\n",
                "<blockquote></blockquote>\n",
                "<blockquote>_a\r\n--b</blockquote>\n",
                "<p><strong><code> `a*b` </code></strong><a href=\"https://example.com/q(1)\"><code>a&lt;b&amp;c</code></a><a href=\"https://example.com/z\"><code>x+1</code></a></p>\n",
            )
        );
        assert_eq!(sha256_hex(md.as_bytes()).len(), 64);
        assert_eq!(sha256_hex(html.as_bytes()).len(), 64);
        Ok(())
    }

    #[test]
    fn adversarial_tables_and_database_edge_contracts() {
        use blocksuite_playground_doc::read::{TableCell, TableColumn, TableData, TableRow};

        // Empty simple table -> no output.
        let empty_table = TableData::default();
        for html in [false, true] {
            let mut out = String::new();
            doc_ctx(html).write_simple_table(&empty_table, &mut out);
            assert_eq!(out, "");
        }

        // Single-row simple table with Markdown \| / \\| / \n and HTML without empty <tbody>.
        let mut single_table = TableData {
            columns: vec![
                TableColumn {
                    column_id: "c1".into(),
                    order: "a0".into(),
                    width: None,
                    background_color: None,
                },
                TableColumn {
                    column_id: "c2".into(),
                    order: "a1".into(),
                    width: None,
                    background_color: None,
                },
            ],
            rows: vec![TableRow {
                row_id: "r1".into(),
                order: "a0".into(),
                background_color: None,
            }],
            cells: BTreeMap::new(),
        };
        single_table.cells.insert(
            ("r1".into(), "c1".into()),
            TableCell {
                text: RichText {
                    plain: "a\\|b|c\\\\|d\n|e".into(),
                    ..Default::default()
                },
            },
        );
        single_table.cells.insert(
            ("r1".into(), "c2".into()),
            TableCell {
                text: RichText {
                    plain: "code".into(),
                    delta: vec![y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(r"a\|b\\|c".into()),
                        format: Some([("code".into(), y_octo::Any::True)].into_iter().collect()),
                    }],
                },
            },
        );
        let mut md_single = String::new();
        doc_ctx(false).write_simple_table(&single_table, &mut md_single);
        assert_eq!(
            md_single,
            "| a\\\\\\|b\\|c\\\\\\\\\\|d<br>\\|e | `a\\|b\\\\\\|c` |\n| --- | --- |\n\n"
        );
        let mut html_single = String::new();
        doc_ctx(true).write_simple_table(&single_table, &mut html_single);
        assert_eq!(
            html_single,
            "<table>\n<thead><tr><th>a\\|b|c\\\\|d\n|e</th><th><code>a\\|b\\\\|c</code></th></tr></thead>\n</table>\n"
        );
        assert!(!html_single.contains("<tbody>"));

        // Database with 0 rows: HTML must not emit empty <tbody></tbody>.
        let empty_db = DatabaseData {
            columns: vec![DatabaseColumn {
                id: "c1".into(),
                column_type: "text".into(),
                name: "Note's & <Val>".into(),
                data: json!({}),
            }],
            ..Default::default()
        };
        let mut db_empty_html = String::new();
        doc_ctx(true).write_database_table(&empty_db, &mut db_empty_html);
        assert_eq!(
            db_empty_html,
            "<table>\n<thead><tr><th>Title</th><th>Note&#39;s &amp; &lt;Val&gt;</th></tr></thead>\n</table>\n"
        );
        assert!(!db_empty_html.contains("<tbody>"));

        // Duplicate option.id where first entry has empty value "", >8 options binary search,
        // duplicate column.id, and orphan cell outside columns.
        let many_options: Vec<_> = std::iter::once(json!({"id": "dup_empty", "value": ""}))
            .chain(std::iter::once(
                json!({"id": "dup_empty", "value": "Later Shadowed"}),
            ))
            .chain(
                (0..10).map(|i| json!({"id": format!("opt_{i:02}"), "value": format!("V{i}'&") })),
            )
            .collect();
        let mut db = DatabaseData {
            columns: vec![
                DatabaseColumn {
                    id: "col_dup".into(),
                    column_type: "select".into(),
                    name: "FirstDup".into(),
                    data: json!({ "options": many_options }),
                },
                DatabaseColumn {
                    id: "col_dup".into(),
                    column_type: "select".into(),
                    name: "SecondDup".into(),
                    data: json!({ "options": many_options }),
                },
                DatabaseColumn {
                    id: "col_text_multi".into(),
                    column_type: "text".into(),
                    name: "TextMulti".into(),
                    data: json!({ "options": many_options }),
                },
            ],
            rows: vec![DatabaseRow {
                row_id: "r1".into(),
                title: RichText {
                    plain: "Row'1".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            cells: BTreeMap::new(),
            ..Default::default()
        };
        db.cells.insert(
            ("r1".into(), "col_dup".into()),
            DatabaseCellValue::Text("dup_empty".into()),
        );
        db.cells.insert(
            ("r1".into(), "col_orphan".into()),
            DatabaseCellValue::Text("ignored".into()),
        );
        db.cells.insert(
            ("r1".into(), "col_text_multi".into()),
            DatabaseCellValue::MultiSelect(vec![
                "dup_empty".into(),
                "opt_09".into(),
                "missing".into(),
            ]),
        );
        let mut db_html = String::new();
        doc_ctx(true).write_database_table(&db, &mut db_html);
        assert_eq!(
            db_html,
            concat!(
                "<table>\n",
                "<thead><tr><th>Title</th><th>FirstDup</th><th>SecondDup</th><th>TextMulti</th></tr></thead><tbody>\n",
                "<tr><td>Row&#39;1</td><td></td><td></td><td>, V9&#39;&amp;, missing</td></tr>\n",
                "</tbody></table>\n",
            )
        );
    }
}
