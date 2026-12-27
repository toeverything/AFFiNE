//! The searchable text of a page.

use blocksuite_playground_doc::{
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseData, PageSnapshot,
        active_transcription_child,
    },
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
        .read_searchable_page_snapshot()
        .map_err(|error| error.to_string())?;
    Ok(extract_searchable_blocks(&snapshot))
}

fn extract_searchable_blocks(snapshot: &PageSnapshot) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut stack: Vec<&BlockNode> = snapshot.root.iter().collect();
    while let Some(block) = stack.pop() {
        if block.is_edgeless_only()
            || matches!(block.content, BlockContent::Note { hidden: true, .. })
        {
            continue;
        }
        if matches!(block.content, BlockContent::Attachment { .. }) {
            if let Some(tr) = active_transcription_child(block) {
                stack.push(tr);
            }
        } else if !matches!(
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
    blocks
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
            if !table.cells.is_empty() {
                text.reserve(table.cells.len().saturating_mul(16));
                for row in &table.rows {
                    for column in &table.columns {
                        if let Some(cell) = table.cell(&row.row_id, &column.column_id) {
                            push_line(&mut text, &cell.text.plain);
                        }
                    }
                }
            }
        }
        BlockContent::Database(data) => push_database(&mut text, data),
        _ => {}
    }
    text
}

enum ColumnKind<'a> {
    Select(Vec<(&'a str, &'a str)>),
    Plain,
}

struct CompiledColumn<'a>(&'a str, usize, ColumnKind<'a>);

fn compile_database_columns(data: &DatabaseData) -> (Vec<CompiledColumn<'_>>, Vec<&str>) {
    let mut cols = Vec::with_capacity(data.columns.len());
    for column in &data.columns {
        let kind = match column.column_type.as_str() {
            "title" | "number" | "progress" | "checkbox" | "date" | "created-time" => continue,
            "select" | "multi-select" => {
                let Some(items) = column.data.get("options").and_then(|v| v.as_array()) else {
                    continue;
                };
                let mut opts = Vec::with_capacity(items.len());
                for o in items {
                    if let (Some(id), Some(v)) = (
                        o.get("id").and_then(|v| v.as_str()),
                        o.get("value").and_then(|v| v.as_str()),
                    ) {
                        opts.push((id, v));
                    }
                }
                if opts.is_empty() {
                    continue;
                }
                opts.sort_by_key(|&(id, _)| id);
                opts.dedup_by_key(|(id, _)| *id);
                ColumnKind::Select(opts)
            }
            _ => ColumnKind::Plain,
        };
        cols.push(CompiledColumn(&column.id, 0, kind));
    }
    if cols.len() < 3 {
        return (cols, Vec::new());
    }
    let mut unique_ids: Vec<&str> = cols.iter().map(|c| c.0).collect();
    unique_ids.sort_unstable();
    unique_ids.dedup();
    for col in &mut cols {
        if let Ok(slot) = unique_ids.binary_search(&col.0) {
            col.1 = slot;
        }
    }
    (cols, unique_ids)
}

fn push_database_cell(text: &mut String, kind: &ColumnKind<'_>, value: &DatabaseCellValue) {
    match kind {
        ColumnKind::Select(options) => {
            let mut push_option = |id: &str| {
                if let Ok(i) = options.binary_search_by_key(&id, |&(k, _)| k)
                    && let Some(&(_, name)) = options.get(i)
                {
                    push_line(text, name);
                }
            };
            match value {
                DatabaseCellValue::Text(id) => push_option(id),
                DatabaseCellValue::MultiSelect(ids) => ids.iter().for_each(|id| push_option(id)),
                DatabaseCellValue::Json(ids) => {
                    if let Some(items) = ids.as_array() {
                        items
                            .iter()
                            .filter_map(|v| v.as_str())
                            .for_each(push_option);
                    }
                }
                _ => {}
            }
        }
        ColumnKind::Plain => value.as_str().into_iter().for_each(|s| push_line(text, s)),
    }
}

/// Add the title, the column names, and the shown cell text of `data` to `text`, row by row and
/// column by column, each row after its title. Select cells show the names of their options. Cells
/// that a column formats (numbers, progress, check boxes, and dates) are not added.
fn push_database(text: &mut String, data: &DatabaseData) {
    push_line(text, &data.title.plain);
    for column in &data.columns {
        push_line(text, &column.name);
    }
    if data.rows.is_empty() {
        return;
    }
    let (cols, unique_ids) = if data.cells.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        compile_database_columns(data)
    };
    let reserve = data.rows.len().saturating_mul(16).saturating_add(
        usize::from(!cols.is_empty()).saturating_mul(data.cells.len().saturating_mul(8)),
    );
    text.reserve(reserve);
    if unique_ids.is_empty() {
        for row in &data.rows {
            push_line(text, &row.title.plain);
            for col in &cols {
                if let Some(value) = data.cell(&row.row_id, col.0) {
                    push_database_cell(text, &col.2, value);
                }
            }
        }
        return;
    }
    let mut slots: Vec<Option<&DatabaseCellValue>> = vec![None; unique_ids.len()];
    for row in &data.rows {
        push_line(text, &row.title.plain);
        let mut idx = 0usize;
        let mut any_hit = false;
        for (col_id, value) in data.row_cells(&row.row_id) {
            while unique_ids.get(idx).is_some_and(|&target| target < col_id) {
                idx += 1;
            }
            if unique_ids.get(idx) == Some(&col_id)
                && let Some(slot) = slots.get_mut(idx)
            {
                *slot = Some(value);
                any_hit = true;
                idx += 1;
            }
            if idx >= unique_ids.len() {
                break;
            }
        }
        if any_hit {
            for col in &cols {
                if let Some(Some(value)) = slots.get(col.1) {
                    push_database_cell(text, &col.2, value);
                }
            }
            slots.fill(None);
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
        schema::{
            BlockSpec, ConnectorEndpointSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec,
            DatabaseViewSpec, ListType, MindmapNodeSpec, ParagraphType, SurfaceElementSpec,
        },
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
    fn transcription_children_extract_only_under_an_embedded_audio_attachment() {
        let page = |embed: bool, mime_type: &str| {
            let mut page = PageDocSession::new("doc", 1).unwrap();
            let blocks: [(&str, Option<BlockSpec>, &str, &str); 10] = [
                ("page", Some(BlockSpec::Page { title: "T".into() }), "", ""),
                ("note", Some(BlockSpec::Note { xywh: None }), "page", ""),
                (
                    "audio",
                    Some(BlockSpec::Attachment {
                        name: "System Audio.opus".into(),
                        size: 1,
                        mime_type: mime_type.into(),
                        source_id: "blob".into(),
                        caption: "Japanese Song Snippet".into(),
                        embed,
                    }),
                    "note",
                    "",
                ),
                ("tr", None, "audio", "affine:transcription"),
                (
                    "callout",
                    Some(BlockSpec::Callout {
                        icon: "💬".into(),
                        background_color: None,
                    }),
                    "tr",
                    "",
                ),
                (
                    "heading",
                    Some(BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H6,
                        text: "Transcript".into(),
                    }),
                    "callout",
                    "",
                ),
                (
                    "seg",
                    Some(paragraph("00:00:01 Speaker 1: hello there")),
                    "callout",
                    "",
                ),
                ("panel", None, "note", "affine:embed-custom-panel"),
                ("hidden", Some(paragraph("panel secret")), "panel", ""),
                ("after", Some(paragraph("after")), "note", ""),
            ];
            for (now, (id, spec, parent, raw)) in (1..).zip(blocks) {
                let parent = (!parent.is_empty()).then_some(parent);
                match spec {
                    Some(spec) => page.add_block(id, spec, parent, None, now).map(drop),
                    None => page
                        .add_raw_block(id, raw, 1, Vec::new(), parent, None, now)
                        .map(drop),
                }
                .unwrap();
            }
            page
        };
        let audio = ("audio", "System Audio.opus\nJapanese Song Snippet");
        let shown = [
            audio,
            ("heading", "Transcript"),
            ("seg", "00:00:01 Speaker 1: hello there"),
            ("after", "after"),
        ];
        let hidden = [audio, ("after", "after")];
        // Search reads the transcription only where Page mode shows it. The unknown flavour
        // hides its subtree in every case.
        let cases: [(bool, &str, &[(&str, &str)]); 4] = [
            (true, "audio/opus", &shown),
            (false, "audio/opus", &hidden),
            (true, "application/pdf", &hidden),
            (true, "audio/mpeg", &shown),
        ];
        for (embed, mime_type, want) in cases {
            let want: Vec<(String, String)> = want
                .iter()
                .map(|(id, text)| (id.to_string(), text.to_string()))
                .collect();
            let page = page(embed, mime_type);
            // The first read is cold. A full read starts the cache, so the second is warm.
            assert_eq!(
                searchable_blocks(&page).unwrap(),
                want,
                "cold {embed} {mime_type}"
            );
            page.read_page_snapshot().unwrap();
            assert_eq!(
                searchable_blocks(&page).unwrap(),
                want,
                "warm {embed} {mime_type}"
            );
        }
    }

    #[test]
    fn multiple_transcriptions_extract_only_the_last_child_cold_warm_and_full() {
        let build = |second_has_callout: bool, duplicate_old_tail: bool| {
            let mut page = PageDocSession::new("doc:multi-tr", 1).unwrap();
            page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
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
                "audio",
                BlockSpec::Attachment {
                    name: "Meeting.opus".into(),
                    size: 1,
                    mime_type: "audio/opus".into(),
                    source_id: "blob".into(),
                    caption: String::new(),
                    embed: true,
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.add_raw_block(
                "tr-old",
                "affine:transcription",
                1,
                Vec::new(),
                Some("audio"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "c-old",
                BlockSpec::Callout {
                    icon: "💬".into(),
                    background_color: None,
                },
                Some("tr-old"),
                None,
                5,
            )
            .unwrap();
            page.add_block(
                "p-old",
                paragraph("Stale transcript"),
                Some("c-old"),
                None,
                6,
            )
            .unwrap();
            page.add_raw_block(
                "tr-new",
                "affine:transcription",
                1,
                Vec::new(),
                Some("audio"),
                None,
                7,
            )
            .unwrap();
            if second_has_callout {
                page.add_block(
                    "c-new",
                    BlockSpec::Callout {
                        icon: "💬".into(),
                        background_color: None,
                    },
                    Some("tr-new"),
                    None,
                    8,
                )
                .unwrap();
                page.add_block(
                    "p-new",
                    paragraph("Fresh transcript"),
                    Some("c-new"),
                    None,
                    9,
                )
                .unwrap();
            }
            page.add_block("after", paragraph("After"), Some("note"), None, 10)
                .unwrap();
            if duplicate_old_tail {
                let mut peer = PageDocSession::new("doc:multi-tr", 2).unwrap();
                peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                    .unwrap();
                let sv = page.encode_state_vector_v1().unwrap();
                page.reparent_block("tr-old", "audio", "audio", 0, 11)
                    .unwrap();
                peer.reparent_block("tr-old", "audio", "audio", 1, 12)
                    .unwrap();
                let peer_diff = peer.encode_diff_v1(&sv).unwrap();
                page.apply_remote_update_v1(&peer_diff).unwrap();
                assert_eq!(
                    page.read_unknown_block("audio").unwrap().children,
                    vec!["tr-old", "tr-new", "tr-old"]
                );
            }
            page
        };

        let cases: [(bool, bool, &[(&str, &str)]); 4] = [
            (
                true,
                false,
                &[
                    ("audio", "Meeting.opus"),
                    ("p-new", "Fresh transcript"),
                    ("after", "After"),
                ],
            ),
            // Empty trailing transcription never falls back to the earlier transcription.
            (
                false,
                false,
                &[("audio", "Meeting.opus"), ("after", "After")],
            ),
            // Concurrent merge leaving raw `[tr-old, tr-new, tr-old]` keeps first-seen order
            // `[tr-old, tr-new]` and selects `tr-new`.
            (
                true,
                true,
                &[
                    ("audio", "Meeting.opus"),
                    ("p-new", "Fresh transcript"),
                    ("after", "After"),
                ],
            ),
            (
                false,
                true,
                &[("audio", "Meeting.opus"), ("after", "After")],
            ),
        ];
        for (second_has_callout, duplicate_old_tail, want) in cases {
            let want: Vec<(String, String)> = want
                .iter()
                .map(|(id, text)| (id.to_string(), text.to_string()))
                .collect();
            let page = build(second_has_callout, duplicate_old_tail);
            assert_eq!(
                searchable_blocks(&page).unwrap(),
                want,
                "cold second={second_has_callout} dup={duplicate_old_tail}"
            );
            let full = page.read_page_snapshot().unwrap();
            assert_eq!(
                extract_searchable_blocks(&full),
                want,
                "full second={second_has_callout} dup={duplicate_old_tail}"
            );
            assert_eq!(
                searchable_blocks(&page).unwrap(),
                want,
                "warm second={second_has_callout} dup={duplicate_old_tail}"
            );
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

    #[test]
    fn searchable_blocks_matches_full_snapshot_across_all_flavours_and_disposable_v1() {
        let options = |pairs: &[(&str, &str)]| {
            let items: Vec<_> = pairs
                .iter()
                .map(|(id, value)| {
                    json!({ "id": id, "value": value, "color": "var(--affine-tag-blue)" })
                })
                .collect();
            json!({ "options": items })
        };
        let mut page = PageDocSession::new("doc:full-parity", 1).unwrap();
        let mut now = 1u64;
        let add = |page: &mut PageDocSession,
                   now: &mut u64,
                   id: &str,
                   spec: BlockSpec,
                   parent: Option<&str>| {
            *now += 1;
            page.add_block(id, spec, parent, None, *now).unwrap();
        };

        add(
            &mut page,
            &mut now,
            "page",
            BlockSpec::Page {
                title: "Full Parity Document".into(),
            },
            None,
        );
        add(
            &mut page,
            &mut now,
            "surface",
            BlockSpec::Surface,
            Some("page"),
        );
        for (idx, (id, spec)) in [
            (
                "shape-1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,120,60]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("shape secret".into()),
                },
            ),
            (
                "text-1",
                SurfaceElementSpec::Text {
                    seed: 2,
                    xywh: "[10,10,80,24]".into(),
                    text: "canvas text secret".into(),
                },
            ),
            (
                "conn-1",
                SurfaceElementSpec::Connector {
                    source: ConnectorEndpointSpec::element("shape-1", None),
                    target: ConnectorEndpointSpec::point(200.0, 50.0),
                    mode: 1,
                    seed: 3,
                    text: Some("connector secret".into()),
                    label_xywh: None,
                },
            ),
            (
                "brush-1",
                SurfaceElementSpec::Brush {
                    seed: 4,
                    xywh: "[0,0,40,40]".into(),
                    points: vec![vec![0.0, 0.0], vec![10.0, 10.0]],
                },
            ),
            (
                "hl-1",
                SurfaceElementSpec::Highlighter {
                    seed: 5,
                    xywh: "[0,0,40,40]".into(),
                    points: vec![vec![1.0, 1.0]],
                },
            ),
            (
                "group-1",
                SurfaceElementSpec::Group {
                    seed: 6,
                    title: "group secret".into(),
                    children: vec!["shape-1".into()],
                },
            ),
            (
                "mindmap-1",
                SurfaceElementSpec::Mindmap {
                    seed: 7,
                    style: 1,
                    layout_type: 0,
                    children: vec![(
                        "shape-1".into(),
                        MindmapNodeSpec {
                            index: "a0".into(),
                            parent: None,
                            collapsed: false,
                        },
                    )],
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            now += 1;
            page.add_surface_element("surface", id, &format!("a{idx}"), spec, now)
                .unwrap();
        }
        add(
            &mut page,
            &mut now,
            "frame-1",
            BlockSpec::Frame {
                title: "frame title secret".into(),
                xywh: Some("[0,0,400,300]".into()),
                presentation_index: None,
            },
            Some("surface"),
        );
        add(
            &mut page,
            &mut now,
            "etext-1",
            BlockSpec::EdgelessText { xywh: None },
            Some("surface"),
        );
        add(
            &mut page,
            &mut now,
            "etext-child",
            paragraph("edgeless text secret"),
            Some("etext-1"),
        );
        now += 1;
        page.add_edgeless_note(
            "page",
            "edgeless-note",
            "edgeless-note-para",
            "a9",
            [0.0; 4],
            "edgeless note secret",
            now,
        )
        .unwrap();

        add(
            &mut page,
            &mut now,
            "note",
            BlockSpec::Note {
                xywh: Some("[0,0,800,600]".into()),
            },
            Some("page"),
        );
        add(
            &mut page,
            &mut now,
            "h1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Heading One".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "p-nested",
            paragraph("Nested under heading"),
            Some("h1"),
        );
        add(
            &mut page,
            &mut now,
            "quote",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Quote,
                text: "Quoted remark".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "list-bullet",
            BlockSpec::List {
                list_type: ListType::Bulleted,
                text: "Bullet entry".into(),
                checked: false,
                order: None,
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "list-num",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Numbered entry".into(),
                checked: false,
                order: Some(3),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "list-todo",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Todo entry".into(),
                checked: true,
                order: None,
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "list-toggle",
            BlockSpec::List {
                list_type: ListType::Toggle,
                text: "Toggle parent".into(),
                checked: false,
                order: None,
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "toggle-child",
            paragraph("Inside toggle"),
            Some("list-toggle"),
        );
        add(&mut page, &mut now, "div", BlockSpec::Divider, Some("note"));
        add(
            &mut page,
            &mut now,
            "callout",
            BlockSpec::Callout {
                icon: "\u{1F525}".into(),
                background_color: Some("var(--affine-tag-red)".into()),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "callout-para",
            paragraph("Inside callout body"),
            Some("callout"),
        );
        add(
            &mut page,
            &mut now,
            "code",
            BlockSpec::Code {
                text: "let x = 42;".into(),
                language: Some("rust".into()),
                caption: "rust snippet".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "bookmark",
            BlockSpec::Bookmark {
                url: "https://example.com/docs".into(),
                title: Some("Example Docs".into()),
                description: Some("Reference guide".into()),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "attachment",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 1024,
                mime_type: "application/pdf".into(),
                source_id: "blob-1".into(),
                caption: "architecture pdf".into(),
                embed: true,
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "image",
            BlockSpec::Image {
                source_id: "blob-2".into(),
                caption: "diagram figure".into(),
                width: 320.0,
                height: 240.0,
                xywh: None,
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "latex",
            BlockSpec::Latex {
                latex: r"\sum_{i=1}^n i".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "linked",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc-2".into(),
                style: "horizontal".into(),
                caption: "linked note".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "synced",
            BlockSpec::EmbedSyncedDoc {
                page_id: "doc-3".into(),
                caption: "synced note".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "sref",
            BlockSpec::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: "ref caption".into(),
            },
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "ext-embed",
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Youtube,
                url: "https://youtube.com/watch?v=1".into(),
                title: Some("Demo Video".into()),
                description: Some("Walkthrough".into()),
                html: Some("<iframe></iframe>".into()),
                caption: "watch demo".into(),
            },
            Some("note"),
        );

        // Table with moved axes, deleted row/col, and sparse empty cell.
        add(
            &mut page,
            &mut now,
            "tbl",
            BlockSpec::Table {
                rows: vec![
                    vec!["a0".into(), "".into(), "drop-c".into()],
                    vec!["b0".into(), "b1".into(), "drop-c2".into()],
                    vec!["drop-r".into(), "drop-r2".into(), "drop-rc".into()],
                ],
            },
            Some("note"),
        );
        let tbl_before = page.read_table_block("tbl").unwrap().unwrap();
        let drop_row = tbl_before.rows[2].row_id.clone();
        let drop_col = tbl_before.columns[2].column_id.clone();
        let move_row = tbl_before.rows[1].row_id.clone();
        now += 1;
        page.move_table_axis("tbl", true, &move_row, true, now)
            .unwrap();
        now += 1;
        page.delete_table_row("tbl", &drop_row, now).unwrap();
        now += 1;
        page.delete_table_column("tbl", &drop_col, now).unwrap();

        // Database with paragraph, list, and non-text (code) rows, multiple views, duplicate multi-select.
        let db = DatabaseSpec {
            title: "Roadmap DB".into(),
            columns: vec![
                column("title", "title", "Item", json!({})),
                column(
                    "status",
                    "select",
                    "Stage",
                    options(&[("s1", "Draft"), ("s2", "Shipped")]),
                ),
                column(
                    "tags",
                    "multi-select",
                    "Labels",
                    options(&[("t1", "core"), ("t2", "perf")]),
                ),
                column("notes", "rich-text", "Summary", json!({})),
                column("points", "number", "Points", json!({})),
                column("done", "checkbox", "Done", json!({})),
                column("due", "date", "Due", json!({})),
            ],
            views: vec![
                DatabaseViewSpec {
                    id: "v1".into(),
                    name: "Grid".into(),
                    mode: "table".into(),
                    raw: json!({"columns": [{"id": "title", "width": 200}]}),
                },
                DatabaseViewSpec {
                    id: "v2".into(),
                    name: "Board".into(),
                    mode: "kanban".into(),
                    raw: json!({"groupBy": {"type": "groupBy", "columnId": "status", "name": "select"}}),
                },
            ],
            cells: [
                (
                    "db-p",
                    vec![
                        ("status", DatabaseCellSpec::Text("s2".into())),
                        (
                            "tags",
                            DatabaseCellSpec::MultiSelect(vec![
                                "t2".into(),
                                "t1".into(),
                                "t2".into(),
                            ]),
                        ),
                        ("notes", DatabaseCellSpec::RichText("paragraph cell".into())),
                        ("points", DatabaseCellSpec::Number(9.5)),
                        ("done", DatabaseCellSpec::Bool(true)),
                        ("due", DatabaseCellSpec::Integer(1_733_700_000_000)),
                    ],
                ),
                (
                    "db-l",
                    vec![
                        ("status", DatabaseCellSpec::Text("s1".into())),
                        ("notes", DatabaseCellSpec::Text("list cell".into())),
                    ],
                ),
                (
                    "db-code",
                    vec![("notes", DatabaseCellSpec::RichText("code row cell".into()))],
                ),
            ]
            .into_iter()
            .map(|(row, entries)| {
                (
                    row.to_owned(),
                    entries
                        .into_iter()
                        .map(|(k, v)| (k.to_owned(), v))
                        .collect(),
                )
            })
            .collect(),
        };
        add(
            &mut page,
            &mut now,
            "db",
            BlockSpec::Database(db),
            Some("note"),
        );
        add(
            &mut page,
            &mut now,
            "db-p",
            paragraph("Paragraph row"),
            Some("db"),
        );
        add(
            &mut page,
            &mut now,
            "db-l",
            BlockSpec::List {
                list_type: ListType::Bulleted,
                text: "List row".into(),
                checked: false,
                order: None,
            },
            Some("db"),
        );
        add(
            &mut page,
            &mut now,
            "db-code",
            BlockSpec::Code {
                text: "non-text row code".into(),
                language: None,
                caption: String::new(),
            },
            Some("db"),
        );

        // Detached block (unreachable from page root).
        add(
            &mut page,
            &mut now,
            "detached-1",
            paragraph("detached secret"),
            None,
        );

        let full_blocks = extract_searchable_blocks(&page.read_page_snapshot().unwrap());
        let fast_blocks = searchable_blocks(&page).unwrap();
        assert_eq!(fast_blocks, full_blocks);

        // Disposable V1 round-trip session also matches full snapshot byte-for-byte.
        let v1 = page.encode_update_v1().unwrap();
        let mut disposable = PageDocSession::new("doc:full-parity", 2).unwrap();
        disposable.apply_remote_update_v1(&v1).unwrap();
        let disposable_fast = searchable_blocks(&disposable).unwrap();
        let disposable_full = extract_searchable_blocks(&disposable.read_page_snapshot().unwrap());
        assert_eq!(disposable_fast, disposable_full);
        assert_eq!(disposable_fast, full_blocks);

        // Sanity-check key inclusions and exclusions.
        let joined: String = disposable_fast
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Heading One",
            "Nested under heading",
            "Inside callout body",
            "b0\nb1\na0",
            "Paragraph row",
            "List row",
            "code row cell",
            "perf\ncore",
            "Shipped",
        ] {
            assert!(
                joined.contains(expected),
                "missing expected text: {expected}"
            );
        }
        for secret in [
            "shape secret",
            "canvas text secret",
            "connector secret",
            "group secret",
            "frame title secret",
            "edgeless text secret",
            "edgeless note secret",
            "detached secret",
            "drop-r",
            "drop-c",
        ] {
            assert!(
                !joined.contains(secret),
                "unexpected secret leaked: {secret}"
            );
        }
    }

    fn reference_push_database(text: &mut String, data: &DatabaseData) {
        push_line(text, &data.title.plain);
        for column in &data.columns {
            push_line(text, &column.name);
        }
        for row in &data.rows {
            push_line(text, &row.title.plain);
            for column in &data.columns {
                let Some(value) = data.cell(&row.row_id, &column.id) else {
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

    fn db_column(
        id: &str,
        column_type: &str,
        name: &str,
        data: serde_json::Value,
    ) -> blocksuite_playground_doc::read::DatabaseColumn {
        blocksuite_playground_doc::read::DatabaseColumn {
            id: id.into(),
            column_type: column_type.into(),
            name: name.into(),
            data,
        }
    }

    fn rich_text(plain: &str) -> blocksuite_playground_doc::read::RichText {
        blocksuite_playground_doc::read::RichText {
            plain: plain.into(),
            delta: Vec::new(),
        }
    }

    fn db_row(row_id: &str, title: &str) -> blocksuite_playground_doc::read::DatabaseRow {
        blocksuite_playground_doc::read::DatabaseRow {
            row_id: row_id.into(),
            title: rich_text(title),
            created_at: None,
        }
    }

    #[test]
    fn database_option_index_preserves_duplicate_id_fallthrough_and_blank_shadowing() {
        let mut cells = std::collections::BTreeMap::new();
        cells.insert(
            ("r1".to_owned(), "sel".to_owned()),
            DatabaseCellValue::Text("o_fallthrough".into()),
        );
        cells.insert(
            ("r1".to_owned(), "msel".to_owned()),
            DatabaseCellValue::MultiSelect(vec![
                "o_empty".into(),
                "o_spaces".into(),
                "o_live".into(),
            ]),
        );
        cells.insert(
            ("r1".to_owned(), "jsel".to_owned()),
            DatabaseCellValue::Json(json!(["o_live", 7, "o_fallthrough", "missing"])),
        );
        let data = DatabaseData {
            title: rich_text("OptDB"),
            columns: vec![
                db_column(
                    "sel",
                    "select",
                    "Sel",
                    json!({
                        "options": [
                            {"id": "o_fallthrough"},
                            {"id": "o_fallthrough", "value": null},
                            {"id": "o_fallthrough", "value": 123},
                            {"id": "o_fallthrough", "value": "Done"},
                            {"id": "o_fallthrough", "value": "Later"}
                        ]
                    }),
                ),
                db_column(
                    "msel",
                    "multi-select",
                    "MSel",
                    json!({
                        "options": [
                            {"id": "o_empty", "value": ""},
                            {"id": "o_empty", "value": "ShouldNotShowEmpty"},
                            {"id": "o_spaces", "value": "   "},
                            {"id": "o_spaces", "value": "ShouldNotShowSpaces"},
                            {"id": 99, "value": "WrongIdType"},
                            {"value": "MissingId"},
                            {"id": "o_live", "value": "Live"}
                        ]
                    }),
                ),
                db_column(
                    "jsel",
                    "select",
                    "JSel",
                    json!({
                        "options": [
                            {"id": "o_fallthrough"},
                            {"id": "o_fallthrough", "value": "JsonDone"},
                            {"id": "o_live", "value": "JsonLive"}
                        ]
                    }),
                ),
            ],
            rows: vec![db_row("r1", "Row 1")],
            cells,
            views: Vec::new(),
        };

        let mut actual = String::new();
        push_database(&mut actual, &data);
        let mut expected = String::new();
        reference_push_database(&mut expected, &data);
        assert_eq!(actual, expected);
        assert_eq!(
            actual,
            "OptDB\nSel\nMSel\nJSel\nRow 1\nDone\nLive\nJsonLive\nJsonDone"
        );
    }

    #[test]
    fn database_column_plan_handles_ignored_types_updated_time_duplicate_ids_and_empty_cells() {
        let mut cells = std::collections::BTreeMap::new();
        for (col_id, val) in [
            ("c_title", DatabaseCellValue::Text("ign-title".into())),
            ("c_num", DatabaseCellValue::Text("ign-num".into())),
            ("c_prog", DatabaseCellValue::Text("ign-prog".into())),
            ("c_chk", DatabaseCellValue::Text("ign-chk".into())),
            ("c_date", DatabaseCellValue::Text("ign-date".into())),
            ("c_ctime", DatabaseCellValue::Text("ign-ctime".into())),
            ("c_utime", DatabaseCellValue::Text("kept-utime".into())),
            ("dup", DatabaseCellValue::Text("opt1".into())),
            ("ms", DatabaseCellValue::Json(json!(["a", "b"]))),
        ] {
            cells.insert(("r1".to_owned(), col_id.to_owned()), val);
        }
        let data = DatabaseData {
            title: rich_text("PlanDB"),
            columns: vec![
                db_column("c_title", "title", "ColTitle", json!({})),
                db_column("c_num", "number", "ColNum", json!({})),
                db_column("c_prog", "progress", "ColProg", json!({})),
                db_column("c_chk", "checkbox", "ColChk", json!({})),
                db_column("c_date", "date", "ColDate", json!({})),
                db_column("c_ctime", "created-time", "ColCreated", json!({})),
                db_column("c_utime", "updated-time", "ColUpdated", json!({})),
                db_column(
                    "dup",
                    "select",
                    "DupSelect",
                    json!({"options": [{"id": "opt1", "value": "FirstDup"}]}),
                ),
                db_column("dup", "rich-text", "DupText", json!({})),
                db_column(
                    "ms",
                    "multi-select",
                    "JsonSelect",
                    json!({"options": [{"id": "a", "value": "Alpha"}, {"id": "b", "value": "Beta"}]}),
                ),
            ],
            rows: vec![db_row("r1", "Row One"), db_row("r2", "Row Two")],
            cells,
            views: Vec::new(),
        };

        let mut actual = String::new();
        push_database(&mut actual, &data);
        let mut expected = String::new();
        reference_push_database(&mut expected, &data);
        assert_eq!(actual, expected);
        assert!(actual.contains("ColCreated"));
        assert!(actual.contains("kept-utime"));
        assert!(actual.contains("FirstDup\nopt1"));
        for ignored in [
            "ign-title",
            "ign-num",
            "ign-prog",
            "ign-chk",
            "ign-date",
            "ign-ctime",
        ] {
            assert!(!actual.contains(ignored));
        }

        // Empty cells still output title, all column names, and all row titles.
        let mut empty_cells_db = data;
        empty_cells_db.cells.clear();
        let mut actual_empty = String::new();
        push_database(&mut actual_empty, &empty_cells_db);
        let mut expected_empty = String::new();
        reference_push_database(&mut expected_empty, &empty_cells_db);
        assert_eq!(actual_empty, expected_empty);
        assert!(actual_empty.contains("Row One\nRow Two"));

        // Empty table cells skip cleanly.
        let empty_table = blocksuite_playground_doc::read::TableData {
            rows: vec![blocksuite_playground_doc::read::TableRow {
                row_id: "r0".into(),
                order: "a0".into(),
                background_color: None,
            }],
            columns: vec![blocksuite_playground_doc::read::TableColumn {
                column_id: "c0".into(),
                order: "a0".into(),
                width: None,
                background_color: None,
            }],
            cells: std::collections::BTreeMap::new(),
        };
        assert_eq!(block_text(&BlockContent::Table(empty_table)), "");
    }

    #[test]
    fn database_large_500x12_matches_reference_character_for_character() {
        let make_options = |prefix: &str| {
            let mut items = Vec::with_capacity(32);
            items.push(json!({"id": "opt_00"}));
            items.push(json!({"id": "opt_01", "value": "   "}));
            for idx in 0..30 {
                items.push(json!({
                    "id": format!("opt_{idx:02}"),
                    "value": format!("{prefix}-label-{idx:02}")
                }));
            }
            json!({ "options": items })
        };
        let columns = vec![
            db_column("col_00_title", "title", "Title", json!({})),
            db_column("col_01_num", "number", "Number", json!({})),
            db_column("col_02_prog", "progress", "Progress", json!({})),
            db_column("col_03_chk", "checkbox", "Done", json!({})),
            db_column("col_04_date", "date", "Date", json!({})),
            db_column("col_05_ctime", "created-time", "Created", json!({})),
            db_column("col_06_sel", "select", "Status", make_options("status")),
            db_column("col_07_msel", "multi-select", "Tags", make_options("tag")),
            db_column(
                "col_08_jsel",
                "multi-select",
                "JsonTags",
                make_options("jtag"),
            ),
            db_column("col_09_rt1", "rich-text", "Summary", json!({})),
            db_column("col_10_rt2", "rich-text", "Notes", json!({})),
            db_column("col_11_utime", "updated-time", "Updated", json!({})),
        ];
        let mut rows = Vec::with_capacity(500);
        let mut cells = std::collections::BTreeMap::new();
        for r in 0..500usize {
            let row_id = format!("row_{r:04}");
            rows.push(db_row(&row_id, &format!("Task row {r}")));
            cells.insert(
                (row_id.clone(), "col_01_num".into()),
                DatabaseCellValue::Number(r as f64),
            );
            cells.insert(
                (row_id.clone(), "col_02_prog".into()),
                DatabaseCellValue::Integer((r % 100) as i64),
            );
            cells.insert(
                (row_id.clone(), "col_03_chk".into()),
                DatabaseCellValue::Bool(r % 2 == 0),
            );
            cells.insert(
                (row_id.clone(), "col_04_date".into()),
                DatabaseCellValue::Integer(1_700_000_000_000),
            );
            cells.insert(
                (row_id.clone(), "col_05_ctime".into()),
                DatabaseCellValue::Integer(1_700_000_000_000),
            );
            if r % 5 != 0 {
                cells.insert(
                    (row_id.clone(), "col_06_sel".into()),
                    DatabaseCellValue::Text(format!("opt_{:02}", r % 30)),
                );
                cells.insert(
                    (row_id.clone(), "col_07_msel".into()),
                    DatabaseCellValue::MultiSelect(vec![
                        format!("opt_{:02}", (r + 1) % 30),
                        format!("opt_{:02}", (r + 7) % 30),
                    ]),
                );
                cells.insert(
                    (row_id.clone(), "col_08_jsel".into()),
                    DatabaseCellValue::Json(json!([
                        format!("opt_{:02}", (r + 3) % 30),
                        format!("opt_{:02}", (r + 11) % 30),
                    ])),
                );
                cells.insert(
                    (row_id.clone(), "col_09_rt1".into()),
                    DatabaseCellValue::RichText(rich_text(&format!("Summary text for row {r}"))),
                );
                cells.insert(
                    (row_id.clone(), "col_10_rt2".into()),
                    DatabaseCellValue::Text(format!("Plain note {r}")),
                );
                cells.insert(
                    (row_id.clone(), "col_11_utime".into()),
                    DatabaseCellValue::Text(format!("2026-12-10T{:02}:00:00Z", r % 24)),
                );
            }
        }
        let data = DatabaseData {
            title: rich_text("Large 500x12 DB"),
            columns,
            rows,
            cells,
            views: Vec::new(),
        };

        let mut actual = String::new();
        push_database(&mut actual, &data);
        let mut expected = String::new();
        reference_push_database(&mut expected, &data);
        assert_eq!(actual, expected);
    }
}
