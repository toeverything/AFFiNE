use blocksuite_playground_doc::{
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow,
        DatabaseSelectOption, PageSnapshot, RichText,
    },
    schema::{ListType, ParagraphType},
};
use playground::rich_text::RichParagraph;
use serde::Serialize;

use super::{
    ExportDocContext,
    markdown::{format_database_number, lookup_database_option},
};

#[derive(Serialize)]
struct Paragraph {
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
struct Document {
    paragraphs: Vec<Paragraph>,
}

pub(super) fn document(snapshot: &PageSnapshot, ctx: &ExportDocContext) -> Option<Vec<u8>> {
    let root = snapshot.root.as_ref()?;
    let mut paragraphs = Vec::new();
    let title = snapshot.title().trim();
    if !title.is_empty() {
        paragraphs.push(Paragraph {
            kind: "title",
            text: title.into(),
        });
    }
    append(&root.children, 0, ctx, &mut paragraphs);
    if paragraphs.is_empty() {
        return None;
    }
    serde_json::to_vec(&Document { paragraphs }).ok()
}

fn text(rich: &RichText, ctx: &ExportDocContext) -> String {
    RichParagraph::from_delta_with_resolver(rich.delta.clone(), ui_i18n::Locale::En, |page_id| {
        ctx.doc_titles
            .get(page_id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
    })
    .ok()
    .filter(|paragraph| !paragraph.spans().is_empty())
    .map_or_else(
        || rich.plain.clone(),
        |paragraph| paragraph.display_text().to_owned(),
    )
}

fn append(
    blocks: &[BlockNode],
    depth: usize,
    ctx: &ExportDocContext,
    paragraphs: &mut Vec<Paragraph>,
) {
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
                text(rich, ctx),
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
                    format!("{}{marker} {}", "  ".repeat(depth), text(rich, ctx)),
                )
            }
            BlockContent::Code { text, .. } => ("code", text.clone()),
            BlockContent::Divider => ("rule", "────────".into()),
            BlockContent::Latex { latex } => ("body", latex.clone()),
            BlockContent::Callout {
                icon, text: rich, ..
            } => {
                let body = text(rich, ctx);
                let icon = icon.trim();
                let combined = if icon.is_empty() {
                    body
                } else if body.is_empty() {
                    icon.to_owned()
                } else {
                    format!("{icon} {body}")
                };
                ("quote", combined)
            }
            BlockContent::Bookmark { url, title, .. }
            | BlockContent::ExternalEmbed { url, title, .. } => (
                "body",
                title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .unwrap_or(url)
                    .into(),
            ),
            BlockContent::Image { caption, .. } | BlockContent::SurfaceRef { caption, .. } => {
                ("quote", caption.clone())
            }
            BlockContent::Attachment { name, caption, .. } => (
                "quote",
                if !name.trim().is_empty() {
                    name.clone()
                } else {
                    caption.clone()
                },
            ),
            BlockContent::EmbedLinkedDoc {
                page_id, caption, ..
            }
            | BlockContent::EmbedSyncedDoc {
                page_id, caption, ..
            } => (
                "body",
                if !caption.trim().is_empty() {
                    caption.trim().to_owned()
                } else {
                    ctx.doc_titles
                        .get(page_id)
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|title| !title.is_empty())
                        .unwrap_or("Untitled")
                        .to_owned()
                },
            ),
            BlockContent::Database(data) => {
                append_database(data, ctx, paragraphs);
                continue;
            }
            BlockContent::Table(table) => {
                for row in &table.rows {
                    let cells: Vec<_> = table
                        .columns
                        .iter()
                        .map(|col| {
                            table
                                .cells
                                .get(&(row.row_id.clone(), col.column_id.clone()))
                                .map_or_else(String::new, |cell| text(&cell.text, ctx))
                        })
                        .collect();
                    paragraphs.push(Paragraph {
                        kind: "table",
                        text: cells.join("  |  "),
                    });
                }
                append(&block.children, depth, ctx, paragraphs);
                continue;
            }
            _ => {
                append(&block.children, depth, ctx, paragraphs);
                continue;
            }
        };
        if !value.trim().is_empty() {
            paragraphs.push(Paragraph { kind, text: value });
        }
        append(
            &block.children,
            depth + usize::from(kind == "list"),
            ctx,
            paragraphs,
        );
    }
}

fn database_cell_plain(
    row: &DatabaseRow,
    column: &DatabaseColumn,
    options: &[DatabaseSelectOption],
    cell: Option<&DatabaseCellValue>,
    ctx: &ExportDocContext,
) -> String {
    if column.column_type == "title" {
        return text(&row.title, ctx);
    }
    match cell {
        Some(cell) if matches!(column.column_type.as_str(), "date" | "number" | "progress") => {
            format_database_number(column, cell)
        }
        Some(DatabaseCellValue::RichText(rich)) => text(rich, ctx),
        Some(DatabaseCellValue::Text(value)) if column.column_type == "select" => {
            lookup_database_option(options, value).to_owned()
        }
        Some(DatabaseCellValue::Text(value)) => value.clone(),
        Some(DatabaseCellValue::MultiSelect(ids)) => ids
            .iter()
            .map(|id| lookup_database_option(options, id))
            .collect::<Vec<_>>()
            .join(", "),
        Some(DatabaseCellValue::Number(n)) => n.to_string(),
        Some(DatabaseCellValue::Integer(n)) => n.to_string(),
        Some(DatabaseCellValue::Bool(v)) => if *v { "true" } else { "false" }.into(),
        Some(DatabaseCellValue::Json(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn append_database(data: &DatabaseData, ctx: &ExportDocContext, paragraphs: &mut Vec<Paragraph>) {
    let title = text(&data.title, ctx);
    if !title.trim().is_empty() {
        paragraphs.push(Paragraph {
            kind: "heading",
            text: title,
        });
    }
    let has_title = data
        .columns
        .iter()
        .any(|column| column.column_type == "title");
    let mut header = Vec::with_capacity(usize::from(!has_title) + data.columns.len());
    if !has_title {
        header.push("Title");
    }
    header.extend(data.columns.iter().map(|column| column.name.as_str()));
    if header.is_empty() {
        return;
    }
    paragraphs.push(Paragraph {
        kind: "table",
        text: header.join("  |  "),
    });
    let select_options: Vec<Vec<DatabaseSelectOption>> = data
        .columns
        .iter()
        .map(DatabaseColumn::select_options)
        .collect();
    for row in &data.rows {
        let mut cells = Vec::with_capacity(usize::from(!has_title) + data.columns.len());
        if !has_title {
            cells.push(text(&row.title, ctx));
        }
        for (column, options) in data.columns.iter().zip(&select_options) {
            let cell = data.cells.get(&(row.row_id.clone(), column.id.clone()));
            cells.push(database_cell_plain(row, column, options, cell, ctx));
        }
        paragraphs.push(Paragraph {
            kind: "table",
            text: cells.join("  |  "),
        });
    }
}
