use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, RichText},
    schema::{ListType, ParagraphType},
};
use playground::rich_text::RichParagraph;
use serde::Serialize;

#[derive(Serialize)]
struct Paragraph {
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
struct Document {
    paragraphs: Vec<Paragraph>,
}

pub(super) fn document(snapshot: &PageSnapshot) -> Option<Vec<u8>> {
    let root = snapshot.root.as_ref()?;
    let mut paragraphs = Vec::new();
    let title = snapshot.title().trim();
    if !title.is_empty() {
        paragraphs.push(Paragraph {
            kind: "title",
            text: title.into(),
        });
    }
    append(&root.children, 0, &mut paragraphs);
    if paragraphs.is_empty() {
        return None;
    }
    serde_json::to_vec(&Document { paragraphs }).ok()
}

fn text(rich: &RichText) -> String {
    RichParagraph::from_delta(rich.delta.clone())
        .ok()
        .filter(|paragraph| !paragraph.spans().is_empty())
        .map_or_else(
            || rich.plain.clone(),
            |paragraph| paragraph.display_text().to_owned(),
        )
}

fn append(blocks: &[BlockNode], depth: usize, paragraphs: &mut Vec<Paragraph>) {
    for block in blocks {
        let (kind, value) = match &block.content {
            BlockContent::Paragraph {
                kind, text: rich, ..
            } => (
                match kind {
                    ParagraphType::Text => "body",
                    ParagraphType::Quote => "quote",
                    _ => "heading",
                },
                text(rich),
            ),
            BlockContent::List {
                kind,
                checked,
                numbered_index,
                order,
                text: rich,
                ..
            } => {
                let marker = match kind {
                    ListType::Numbered => format!(
                        "{}.",
                        order.unwrap_or_else(|| i64::from(numbered_index.unwrap_or(1)))
                    ),
                    ListType::Todo if *checked => "☑".into(),
                    ListType::Todo => "☐".into(),
                    _ => "•".into(),
                };
                (
                    "list",
                    format!("{}{marker} {}", "  ".repeat(depth), text(rich)),
                )
            }
            BlockContent::Code { text, .. } => ("code", text.clone()),
            BlockContent::Divider => ("rule", "────────".into()),
            BlockContent::Latex { latex } => ("body", latex.clone()),
            BlockContent::Callout { text: rich, .. } => ("quote", text(rich)),
            BlockContent::Bookmark { url, title, .. }
            | BlockContent::ExternalEmbed { url, title, .. } => (
                "body",
                title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .unwrap_or(url)
                    .into(),
            ),
            BlockContent::Image { caption, .. } => ("quote", caption.clone()),
            BlockContent::Attachment { name, .. } => ("quote", name.clone()),
            BlockContent::Table(table) => {
                for row in &table.rows {
                    let cells: Vec<_> = table
                        .columns
                        .iter()
                        .map(|col| {
                            table
                                .cells
                                .get(&(row.row_id.clone(), col.column_id.clone()))
                                .map_or_else(String::new, |cell| text(&cell.text))
                        })
                        .collect();
                    paragraphs.push(Paragraph {
                        kind: "table",
                        text: cells.join("  |  "),
                    });
                }
                append(&block.children, depth, paragraphs);
                continue;
            }
            _ => {
                append(&block.children, depth, paragraphs);
                continue;
            }
        };
        if !value.trim().is_empty() {
            paragraphs.push(Paragraph { kind, text: value });
        }
        append(
            &block.children,
            depth + usize::from(kind == "list"),
            paragraphs,
        );
    }
}
