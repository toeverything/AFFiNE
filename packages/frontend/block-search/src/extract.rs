//! The searchable text of a page.

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, DatabaseCellValue, DatabaseData},
    session::PageDocSession,
};

/// The ID and the plain text of each block that Page mode shows with searchable text, in
/// document order. A hit opens the page in Page mode at its block, so blocks that only the
/// Edgeless canvas shows (the surface, frames, Edgeless text, Edgeless-only notes) and hidden
/// notes are not searchable, with all the blocks under them. Page mode does not lay out the
/// child blocks of a database or of an unknown block, so they are not searchable either: the
/// database text holds the title of each row.
pub fn searchable_blocks(page: &PageDocSession) -> Result<Vec<(String, String)>, String> {
    let snapshot = page
        .read_page_snapshot()
        .map_err(|error| error.to_string())?;
    let mut blocks = Vec::new();
    let mut stack: Vec<&BlockNode> = snapshot.root.iter().collect();
    while let Some(block) = stack.pop() {
        if block.is_edgeless_only()
            || matches!(block.content, BlockContent::Note { hidden: true, .. })
        {
            continue;
        }
        if !matches!(
            block.content,
            BlockContent::Database(_) | BlockContent::Unknown(_)
        ) {
            stack.extend(block.children.iter().rev());
        }
        let text = block_text(&block.content);
        if !text.is_empty() {
            blocks.push((block.id.clone(), text));
        }
    }
    Ok(blocks)
}

/// The text that a user sees in `content`: each field that is not blank, on a line of its own.
/// An empty string when the block shows no text.
fn block_text(content: &BlockContent) -> String {
    let mut text = String::new();
    match content {
        BlockContent::Paragraph { text: rich, .. }
        | BlockContent::List { text: rich, .. }
        | BlockContent::Callout { text: rich, .. } => push_line(&mut text, &rich.plain),
        BlockContent::Code {
            text: code,
            caption,
            ..
        } => {
            push_line(&mut text, code);
            push_line(&mut text, caption);
        }
        BlockContent::Image { caption, .. }
        | BlockContent::EmbedLinkedDoc { caption, .. }
        | BlockContent::EmbedSyncedDoc { caption, .. }
        | BlockContent::SurfaceRef { caption, .. } => push_line(&mut text, caption),
        BlockContent::Bookmark {
            url,
            title,
            description,
            caption,
        }
        | BlockContent::ExternalEmbed {
            url,
            title,
            description,
            caption,
            ..
        } => {
            for field in [
                title.as_deref(),
                description.as_deref(),
                Some(url),
                Some(caption),
            ] {
                push_line(&mut text, field.unwrap_or_default());
            }
        }
        BlockContent::Attachment { name, caption, .. } => {
            push_line(&mut text, name);
            push_line(&mut text, caption);
        }
        BlockContent::Latex { latex } => push_line(&mut text, latex),
        BlockContent::Table(table) => {
            let mut key = (String::new(), String::new());
            for row in &table.rows {
                key.0.clear();
                key.0.push_str(&row.row_id);
                for column in &table.columns {
                    key.1.clear();
                    key.1.push_str(&column.column_id);
                    if let Some(cell) = table.cells.get(&key) {
                        push_line(&mut text, &cell.text.plain);
                    }
                }
            }
        }
        BlockContent::Database(data) => push_database(&mut text, data),
        _ => {}
    }
    text
}

/// Add the title, the column names, and the shown cell text of `data` to `text`, row by row and
/// column by column, each row after its title. Select cells show the names of their options. Cells that a column formats (numbers,
/// progress, check boxes, and dates) are not added.
fn push_database(text: &mut String, data: &DatabaseData) {
    push_line(text, &data.title.plain);
    for column in &data.columns {
        push_line(text, &column.name);
    }
    let mut key = (String::new(), String::new());
    for row in &data.rows {
        key.0.clear();
        key.0.push_str(&row.row_id);
        push_line(text, &row.title.plain);
        for column in &data.columns {
            key.1.clear();
            key.1.push_str(&column.id);
            let Some(value) = data.cells.get(&key) else {
                continue;
            };
            match column.column_type.as_str() {
                "select" | "multi-select" => {
                    let options = column
                        .data
                        .get("options")
                        .and_then(|options| options.as_array());
                    let mut push_option = |id: &str| {
                        let name = options.into_iter().flatten().find_map(|option| {
                            (option.get("id")?.as_str()? == id)
                                .then(|| option.get("value")?.as_str())
                                .flatten()
                        });
                        push_line(text, name.unwrap_or_default());
                    };
                    match value {
                        DatabaseCellValue::Text(id) => push_option(id),
                        DatabaseCellValue::MultiSelect(ids) => {
                            ids.iter().for_each(|id| push_option(id));
                        }
                        DatabaseCellValue::Json(ids) => {
                            let ids = ids.as_array().into_iter().flatten();
                            ids.filter_map(|id| id.as_str()).for_each(push_option);
                        }
                        _ => {}
                    }
                }
                "title" | "number" | "progress" | "checkbox" | "date" | "created-time" => {}
                _ => push_line(text, value.as_str().unwrap_or_default()),
            }
        }
    }
}

/// Add `line` to `text` on a line of its own, unless it is blank.
fn push_line(text: &mut String, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(line);
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::ExternalEmbedKind,
        schema::{BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, ParagraphType},
    };
    use serde_json::json;

    use super::*;

    #[test]
    fn table_blocks_extract_cells_in_visual_row_major_order_and_skip_deleted_axes() {
        let mut page = PageDocSession::new("doc", 1).unwrap();
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "table",
            BlockSpec::Table {
                rows: vec![
                    vec!["r0c0".into(), "r0c1".into(), "drop-col".into()],
                    vec!["r1c0".into(), "r1c1".into(), "drop-col-2".into()],
                    vec!["drop-row".into(), " ".into(), "drop-both".into()],
                ],
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();

        let table = page.read_table_block("table").unwrap().unwrap();
        let row1 = table.rows[1].row_id.clone();
        let row2 = table.rows[2].row_id.clone();
        let col1 = table.columns[1].column_id.clone();
        let col2 = table.columns[2].column_id.clone();

        page.move_table_axis("table", true, &row1, true, 4).unwrap();
        page.move_table_axis("table", false, &col1, true, 5)
            .unwrap();
        page.delete_table_row("table", &row2, 6).unwrap();
        page.delete_table_column("table", &col2, 7).unwrap();

        assert_eq!(
            searchable_blocks(&page).unwrap(),
            vec![("table".to_owned(), "r1c1\nr1c0\nr0c1\nr0c0".to_owned())]
        );
    }

    fn column(
        id: &str,
        column_type: &str,
        name: &str,
        data: serde_json::Value,
    ) -> DatabaseColumnSpec {
        DatabaseColumnSpec {
            id: id.into(),
            column_type: column_type.into(),
            name: name.into(),
            data,
        }
    }

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    #[test]
    fn page_rich_blocks_extract_shown_text_and_blocks_outside_page_layout_do_not() {
        let options = |pairs: &[(&str, &str)]| {
            let items: Vec<_> = pairs
                .iter()
                .map(|(id, value)| json!({ "id": id, "value": value, "color": "var(--affine-tag-blue)" }))
                .collect();
            json!({ "options": items })
        };
        let database = DatabaseSpec {
            title: "Tasks".into(),
            columns: vec![
                column("title", "title", "Title", json!({})),
                column(
                    "status",
                    "select",
                    "Status",
                    options(&[("o1", "Doing"), ("o2", "Done")]),
                ),
                column(
                    "tags",
                    "multi-select",
                    "Tags",
                    options(&[("t1", "alpha"), ("t2", "beta")]),
                ),
                column("note", "rich-text", "Note", json!({})),
                column("score", "number", "Score", json!({})),
                column("blank", "rich-text", " ", json!({})),
            ],
            views: Vec::new(),
            cells: [
                (
                    "r1",
                    vec![
                        ("status", DatabaseCellSpec::Text("o2".into())),
                        (
                            "tags",
                            DatabaseCellSpec::MultiSelect(vec!["t2".into(), "t1".into()]),
                        ),
                        ("note", DatabaseCellSpec::RichText("first note".into())),
                        ("score", DatabaseCellSpec::Number(42.0)),
                    ],
                ),
                (
                    "r2",
                    vec![
                        ("status", DatabaseCellSpec::Text("missing".into())),
                        ("note", DatabaseCellSpec::Text(" ".into())),
                    ],
                ),
            ]
            .into_iter()
            .map(|(row, cells)| {
                let cells = cells.into_iter().map(|(id, cell)| (id.to_owned(), cell));
                (row.to_owned(), cells.collect())
            })
            .collect(),
        };
        let external = |title: Option<&str>, description: Option<&str>, caption: &str| {
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Github,
                url: "https://github.com/a/b".into(),
                title: title.map(Into::into),
                description: description.map(Into::into),
                html: Some("<b>markup</b>".into()),
                caption: caption.into(),
            }
        };
        let note_blocks: Vec<(&str, BlockSpec)> = vec![
            (
                "code",
                BlockSpec::Code {
                    text: "fn main() {}".into(),
                    language: Some("rust".into()),
                    caption: "entry point".into(),
                },
            ),
            (
                "image",
                BlockSpec::Image {
                    source_id: "blob".into(),
                    caption: "sunset photo".into(),
                    width: 10.0,
                    height: 10.0,
                    xywh: None,
                },
            ),
            (
                "image-blank",
                BlockSpec::Image {
                    source_id: "blob".into(),
                    caption: "  ".into(),
                    width: 10.0,
                    height: 10.0,
                    xywh: None,
                },
            ),
            (
                "bookmark",
                BlockSpec::Bookmark {
                    url: "https://affine.pro".into(),
                    title: Some("AFFiNE".into()),
                    description: Some("Write, draw, plan".into()),
                },
            ),
            (
                "bookmark-url",
                BlockSpec::Bookmark {
                    url: "https://example.com".into(),
                    title: None,
                    description: Some(String::new()),
                },
            ),
            (
                "embed",
                external(Some("Repo"), Some("A repository"), "see repo"),
            ),
            ("embed-url", external(None, None, "")),
            (
                "attachment",
                BlockSpec::Attachment {
                    name: "report.pdf".into(),
                    size: 1,
                    mime_type: "application/pdf".into(),
                    source_id: "blob".into(),
                    caption: "quarterly".into(),
                    embed: false,
                },
            ),
            (
                "attachment-name",
                BlockSpec::Attachment {
                    name: "notes.txt".into(),
                    size: 1,
                    mime_type: "text/plain".into(),
                    source_id: "blob".into(),
                    caption: String::new(),
                    embed: false,
                },
            ),
            (
                "latex",
                BlockSpec::Latex {
                    latex: r"e^{i\pi} + 1 = 0".into(),
                },
            ),
            (
                "latex-blank",
                BlockSpec::Latex {
                    latex: String::new(),
                },
            ),
            (
                "linked",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "other".into(),
                    style: "horizontal".into(),
                    caption: "linked caption".into(),
                },
            ),
            (
                "synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "other".into(),
                    caption: "synced caption".into(),
                },
            ),
            (
                "surface-ref",
                BlockSpec::SurfaceRef {
                    reference: "frame".into(),
                    ref_flavour: "affine:frame".into(),
                    caption: "frame caption".into(),
                },
            ),
            ("database", BlockSpec::Database(database)),
        ];

        let mut page = PageDocSession::new("doc", 1).unwrap();
        let mut now = 1;
        let mut add = |page: &mut PageDocSession, id: &str, spec: BlockSpec, parent: &str| {
            now += 1;
            page.add_block(id, spec, (!parent.is_empty()).then_some(parent), None, now)
                .unwrap();
        };
        add(
            &mut page,
            "page",
            BlockSpec::Page {
                title: "Title".into(),
            },
            "",
        );
        add(&mut page, "surface", BlockSpec::Surface, "page");
        add(
            &mut page,
            "frame",
            BlockSpec::Frame {
                title: "frame secret".into(),
                xywh: None,
                presentation_index: None,
            },
            "surface",
        );
        add(
            &mut page,
            "etext",
            BlockSpec::EdgelessText { xywh: None },
            "surface",
        );
        add(
            &mut page,
            "etext-para",
            paragraph("edgeless text secret"),
            "etext",
        );
        add(&mut page, "note", BlockSpec::Note { xywh: None }, "page");
        for (id, spec) in note_blocks {
            add(&mut page, id, spec, "note");
        }
        add(&mut page, "r1", paragraph("Row one"), "database");
        add(&mut page, "r2", paragraph("Row two"), "database");
        page.add_edgeless_note(
            "page",
            "enote",
            "enote-para",
            "a9",
            [0.0; 4],
            "note secret",
            99,
        )
        .unwrap();

        let expected = [
            ("code", "fn main() {}\nentry point"),
            ("image", "sunset photo"),
            ("bookmark", "AFFiNE\nWrite, draw, plan\nhttps://affine.pro"),
            ("bookmark-url", "https://example.com"),
            (
                "embed",
                "Repo\nA repository\nhttps://github.com/a/b\nsee repo",
            ),
            ("embed-url", "https://github.com/a/b"),
            ("attachment", "report.pdf\nquarterly"),
            ("attachment-name", "notes.txt"),
            ("latex", r"e^{i\pi} + 1 = 0"),
            ("linked", "linked caption"),
            ("synced", "synced caption"),
            ("surface-ref", "frame caption"),
            (
                "database",
                "Tasks\nTitle\nStatus\nTags\nNote\nScore\nRow one\nDone\nbeta\nalpha\nfirst note\nRow two",
            ),
        ]
        .map(|(id, text)| (id.to_owned(), text.to_owned()));
        let blocks = searchable_blocks(&page).unwrap();
        assert_eq!(blocks, expected);

        // A row title and the cells of its row are one record, so a query of both finds the
        // database block, which Page mode can show.
        #[cfg(feature = "index")]
        {
            let mut index = crate::BlockIndex::new(Default::default()).unwrap();
            index.replace_doc("doc", 1, blocks).unwrap();
            let hits = index.search("Row one Done", 80).unwrap();
            assert_eq!(
                hits.first().map(|hit| hit.block_id.as_str()),
                Some("database")
            );
        }
    }
}
