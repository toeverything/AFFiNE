use std::sync::Arc;

use affine_i18n::Key;
use blocksuite_playground_doc::{
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow,
        NoteDisplayMode, PageSnapshot, RichText, TableCell, TableColumn, TableData, TableRow,
    },
    schema::{ListType, ParagraphType},
};
use playground::{
    clipboard::markdown::parse_inline_markdown, rich_text::RichParagraph, room_client::BlobMap,
};

use crate::{Locale, seed_showcase_state, state::DocMode};
use affine_client::{DirectKind, Origin};

use super::{ExportFormat, ExportScope, ExportState, document_bytes, filename};

fn rich(plain: &str) -> RichText {
    RichText {
        plain: plain.into(),
        delta: Vec::new(),
    }
}

fn node(content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
    BlockNode {
        id: String::new(),
        flavour: String::new(),
        version: None,
        content,
        props: Default::default(),
        children,
    }
}

fn paragraph(kind: ParagraphType, text: RichText) -> BlockNode {
    node(
        BlockContent::Paragraph {
            kind,
            text,
            collapsed: false,
            text_align: None,
        },
        vec![],
    )
}

fn snapshot() -> PageSnapshot {
    let list = node(
        BlockContent::List {
            kind: ListType::Numbered,
            text: rich("Plan"),
            checked: false,
            collapsed: false,
            order: Some(10),
            numbered_index: Some(1),
            text_align: None,
        },
        vec![node(
            BlockContent::List {
                kind: ListType::Todo,
                text: rich("Done"),
                checked: true,
                collapsed: false,
                order: None,
                numbered_index: None,
                text_align: None,
            },
            vec![],
        )],
    );
    let table = TableData {
        rows: vec![TableRow {
            row_id: "r".into(),
            order: "a".into(),
            background_color: None,
        }],
        columns: vec![TableColumn {
            column_id: "c".into(),
            order: "a".into(),
            width: None,
            background_color: None,
        }],
        cells: [(
            ("r".into(), "c".into()),
            TableCell {
                text: rich("a | b"),
            },
        )]
        .into(),
    };
    PageSnapshot {
        doc_id: "doc".into(),
        detached: vec![paragraph(ParagraphType::Text, rich("detached"))],
        surface_ref_registration: Default::default(),
        root: Some(node(
            BlockContent::Page {
                title: rich("Spec #1"),
            },
            vec![
                paragraph(ParagraphType::H2, rich("Scope")),
                paragraph(ParagraphType::Text, rich("2. <script> & [literal]")),
                paragraph(
                    ParagraphType::Text,
                    RichText {
                        plain: "docs".into(),
                        delta: parse_inline_markdown("[docs](https://example.com/(a))"),
                    },
                ),
                list,
                paragraph(ParagraphType::Quote, rich("A quote")),
                node(
                    BlockContent::Code {
                        language: "rust".into(),
                        text: "fn main() {}\n```".into(),
                        wrap: false,
                        caption: String::new(),
                    },
                    vec![],
                ),
                node(BlockContent::Divider, vec![]),
                node(
                    BlockContent::Callout {
                        icon: String::new(),
                        text: rich("Consider"),
                        background_color: None,
                    },
                    vec![paragraph(ParagraphType::Text, rich("a detail"))],
                ),
                node(BlockContent::Table(table), vec![]),
                node(
                    BlockContent::Bookmark {
                        url: "https://example.com".into(),
                        title: Some("Bookmark".into()),
                        description: None,
                        caption: String::new(),
                    },
                    vec![],
                ),
                node(
                    BlockContent::Image {
                        source_id: "image".into(),
                        width: None,
                        height: None,
                        caption: "Diagram".into(),
                        text_align: None,
                    },
                    vec![],
                ),
            ],
        )),
        lookup: Default::default(),
    }
}

#[test]
fn markdown_escapes_literals_and_preserves_document_blocks_and_available_image_bytes() {
    let mut blobs = BlobMap::default();
    blobs.insert("image".into(), Arc::new(b"\x89PNG\r\n\x1a\n".to_vec()));
    let actual = super::markdown::document(&snapshot(), &blobs).expect("document Markdown");
    for expected in [
        r"# Spec \#1",
        "## Scope",
        r"2\. \<script\> \& \[literal\]",
        "[docs](https://example.com/%28a%29)",
        "10. Plan\n    - [x] Done\n",
        "> A quote",
        "````rust\nfn main() {}\n```\n````",
        "\n---\n",
        "> [!NOTE]\n> Consider\n> \n> a detail",
        "| a \\| b |\n| --- |",
        "[Bookmark](https://example.com)",
        "![Diagram](data:image/png;base64,iVBORw0KGgo=)",
    ] {
        assert!(
            actual.contains(expected),
            "Expected {expected:?} in {actual:?}"
        );
    }
    assert!(!actual.contains("detached"));
}

#[test]
fn print_payload_keeps_block_order_and_leaves_literal_markup_as_text() {
    let bytes =
        document_bytes(snapshot(), DocMode::Page, ExportFormat::Pdf, None).expect("print payload");
    let payload: serde_json::Value = serde_json::from_slice(&bytes).expect("print JSON");
    let rows = payload["paragraphs"].as_array().expect("paragraphs");
    assert_eq!(rows[0]["kind"], "title");
    assert_eq!(rows[1]["kind"], "heading");
    assert_eq!(rows[2]["text"], "2. <script> & [literal]");
    assert!(rows.iter().any(|row| row["text"] == "  ☑ Done"));
}

fn note(display_mode: NoteDisplayMode, hidden: bool, text: &str) -> BlockNode {
    node(
        BlockContent::Note {
            display_mode,
            xywh: String::new(),
            background: Default::default(),
            hidden,
        },
        vec![paragraph(ParagraphType::Text, rich(text))],
    )
}

#[test]
fn markdown_and_print_include_only_notes_visible_in_the_current_mode() {
    let mut document = snapshot();
    document.root.as_mut().expect("root").children = vec![
        note(NoteDisplayMode::Both, false, "SharedNote"),
        note(NoteDisplayMode::DocOnly, false, "PageNote"),
        note(NoteDisplayMode::EdgelessOnly, false, "CanvasNote"),
        note(NoteDisplayMode::Both, true, "HiddenNote"),
    ];
    for (mode, expected) in [
        (DocMode::Page, ["SharedNote", "PageNote"]),
        (DocMode::Edgeless, ["SharedNote", "CanvasNote"]),
    ] {
        let markdown = document_bytes(document.clone(), mode, ExportFormat::Markdown, None)
            .expect("Markdown bytes");
        assert_eq!(
            String::from_utf8(markdown).expect("UTF-8 Markdown"),
            format!("# Spec \\#1\n\n{}\n\n{}\n", expected[0], expected[1]),
            "{mode:?}"
        );

        let print =
            document_bytes(document.clone(), mode, ExportFormat::Pdf, None).expect("print payload");
        let payload: serde_json::Value = serde_json::from_slice(&print).expect("print JSON");
        let texts: Vec<_> = payload["paragraphs"]
            .as_array()
            .expect("paragraphs")
            .iter()
            .filter_map(|row| row["text"].as_str())
            .collect();
        assert_eq!(texts, ["Spec #1", expected[0], expected[1]], "{mode:?}");
    }
}

/// Splits a table row as GFM does: a pipe without a backslash escape ends a cell, also in code
/// and links. Then `\|` becomes `|` before the inline parser reads the cell.
fn gfm_cells(row: &str) -> Vec<String> {
    let mut cells = vec![String::new()];
    let mut chars = row
        .strip_prefix('|')
        .expect("a leading pipe")
        .chars()
        .peekable();
    while let Some(ch) = chars.next() {
        let cell = cells.last_mut().expect("a cell");
        match ch {
            '\\' if chars.next_if_eq(&'|').is_some() => cell.push('|'),
            '\\' => {
                cell.push(ch);
                cell.extend(chars.next_if_eq(&'\\'));
            }
            '|' => cells.push(String::new()),
            _ => cell.push(ch),
        }
    }
    assert_eq!(cells.pop().as_deref(), Some(""), "a trailing pipe");
    cells.iter().map(|cell| cell.trim().to_owned()).collect()
}

#[test]
fn table_cells_survive_gfm_parsing_with_pipes_links_formulas_and_line_endings() {
    // Each case has the source of the rich text, the cell after the GFM split, and the display text,
    // code mark, and link of the parsed cell if it has no HTML or backslash escape.
    let cases = [
        ("`a|b`", "`a|b`", Some(("a|b", true, None))),
        (r"`a\\|b`", r"`a\\|b`", Some((r"a\\|b", true, None))),
        (r"`a\|b`", r"<code>a\\|b</code>", None),
        (
            "[x|y](https://example.com/a|b)",
            "[x|y](https://example.com/a%7Cb)",
            Some(("x|y", false, Some("https://example.com/a%7Cb"))),
        ),
        (r"$$|x|+\|y\|$$", r"$$|x|+\Vert y\Vert $$", None),
        (r"a\|b", r"a\\|b", None),
        ("a\r\nb\rc\nd", "a<br>b<br>c<br>d", None),
        ("`a|b\r\nc|d`", "`a|b`<br>`c|d`", None),
        ("`a\r`\nb", "`a`<br>b", None),
    ];
    let axis = |index: usize| format!("{index:02}");
    let table = TableData {
        rows: (0..cases.len())
            .map(|row| TableRow {
                row_id: axis(row),
                order: axis(row),
                background_color: None,
            })
            .collect(),
        columns: (0..2)
            .map(|column| TableColumn {
                column_id: axis(column),
                order: axis(column),
                width: None,
                background_color: None,
            })
            .collect(),
        cells: cases
            .iter()
            .enumerate()
            .flat_map(|(row, (source, ..))| {
                let first = RichText {
                    plain: String::new(),
                    delta: parse_inline_markdown(source),
                };
                [(0, first), (1, rich("keep"))]
                    .map(|(column, text)| ((axis(row), axis(column)), TableCell { text }))
            })
            .collect(),
    };
    let mut document = snapshot();
    document.root.as_mut().expect("root").children = vec![node(BlockContent::Table(table), vec![])];
    let bytes = document_bytes(document, DocMode::Page, ExportFormat::Markdown, None)
        .expect("Markdown bytes");
    let markdown = String::from_utf8(bytes).expect("UTF-8 Markdown");
    assert!(!markdown.contains('\r'));
    let mut rows = markdown
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(gfm_cells)
        .collect::<Vec<_>>();
    assert_eq!(rows.remove(1), ["---", "---"]);
    assert_eq!(rows.len(), cases.len());
    for (row, (_, cell, parsed)) in rows.iter().zip(cases) {
        assert_eq!(row, &[cell, "keep"]);
        if let Some(parsed) = parsed {
            let paragraph =
                RichParagraph::from_delta(parse_inline_markdown(&row[0])).expect("inline cell");
            let [span] = paragraph.spans() else {
                panic!("Expected one span in {cell:?}.");
            };
            assert_eq!(
                (
                    paragraph.display_text(),
                    span.marks.code,
                    span.marks.link.as_deref()
                ),
                parsed
            );
        }
    }
}

#[test]
fn filenames_keep_utf8_and_reject_traversal_control_chars_and_hidden_names() {
    for (title, expected) in [
        ("", "untitled.md"),
        ("...///", "untitled.md"),
        ("../目录/笔记", "_目录_笔记.md"),
        ("安全\u{0000}\\文档", "安全__文档.md"),
        ("budget..draft", "budget__draft.md"),
        (" .secret. ", "secret.md"),
        ("  笔记  ", "笔记.md"),
    ] {
        assert_eq!(filename(title, ExportFormat::Markdown), expected);
    }
    let long = filename(&"界".repeat(80), ExportFormat::Pdf);
    assert_eq!(long, format!("{}.pdf", "界".repeat(40)));
}

#[test]
fn export_generation_rejects_reentry_and_results_from_old_pages_modes_or_accounts() {
    let mut state = seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2026-11-28");
    state.export.host_supported = true;
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    state.open_sheet(crate::MobileSheet::Export, 0.0);
    let scope = ExportScope::current(&state).expect("open document");
    let mut export = ExportState::default();
    let first = export.start(scope.clone()).expect("first export");
    assert!(export.start(scope.clone()).is_none());
    assert!(export.accepts(first, Some(&scope)));

    let mut moved = scope.clone();
    moved.doc = "doc-sync".into();
    assert!(!export.accepts(first, Some(&moved)));
    moved = scope.clone();
    moved.mode = DocMode::Edgeless;
    assert!(!export.accepts(first, Some(&moved)));
    moved = scope.clone();
    moved.workspace.account_id = "another-account".into();
    assert!(!export.accepts(first, Some(&moved)));

    state.close_sheet(10.0);
    export.discard_if_scope_changed(ExportScope::current(&state).as_ref());
    assert!(!export.busy());
    state.open_sheet(crate::MobileSheet::Export, 20.0);
    let scope = ExportScope::current(&state).expect("reopened export");
    let second = export.start(scope.clone()).expect("new export");
    assert!(!export.accepts(first, Some(&scope)));
    assert!(export.accepts(second, Some(&scope)));
}

#[test]
fn export_format_png_metadata_gate_and_capture_error_labels() {
    assert_eq!(
        ExportFormat::ALL,
        [ExportFormat::Markdown, ExportFormat::Png, ExportFormat::Pdf]
    );
    assert_eq!(ExportFormat::Png.extension(), "png");
    assert_eq!(ExportFormat::Png.label(), "PNG");
    assert_eq!(ExportFormat::Png.id(), "mobile.sheet.export.png");
    assert_eq!(
        filename("  My / Spec: #1  ", ExportFormat::Png),
        "My _ Spec_ #1.png"
    );
    assert_eq!(filename("..", ExportFormat::Png), "untitled.png");

    let wire = super::ExportPayload {
        generation: 42,
        filename: "doc.png".into(),
        content: super::ExportContent::Document(ExportFormat::Png),
        bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
    }
    .into_host_bytes();
    assert_eq!(&wire[..8], &42_u64.to_be_bytes());
    assert_eq!(wire[8], 7);
    assert_eq!(&wire[9..16], b"doc.png");
    assert_eq!(&wire[16..], b"\x89PNG\r\n\x1a\n");

    let mut state = seed_showcase_state(Locale::En, ui_tokens::ThemeMode::Light, "2026-11-28");
    assert_eq!(
        state.export_formats().collect::<Vec<_>>(),
        [ExportFormat::Markdown, ExportFormat::Pdf]
    );
    state.export.supports_image = true;
    assert_eq!(
        state.export_formats().collect::<Vec<_>>(),
        [ExportFormat::Markdown, ExportFormat::Png, ExportFormat::Pdf]
    );

    let locale = Locale::En;
    for (capture_err, expected_label) in [
        (
            playground::CaptureError::EmptyDocument,
            Key::MobileShellExportEmpty.t(locale),
        ),
        (
            playground::CaptureError::EmptyCanvas,
            Key::MobileShellExportCanvasEmpty.t(locale),
        ),
        (
            playground::CaptureError::DragInProgress,
            Key::MobileShellExportDragInProgress.t(locale),
        ),
        (
            playground::CaptureError::CaptureLimitExceeded,
            Key::MobileShellExportCaptureLimit.t(locale),
        ),
        (
            playground::CaptureError::Unsupported,
            Key::MobileShellExportCaptureUnavailable.t(locale),
        ),
    ] {
        let export_err = super::ExportError::from(capture_err);
        assert_eq!(export_err.label(locale), expected_label);
    }
}

#[test]
fn markdown_and_print_export_database_attachment_embeds_and_surface_ref() {
    let mut database = DatabaseData {
        title: rich("Roadmap"),
        columns: vec![
            DatabaseColumn {
                id: "col_title".into(),
                column_type: "title".into(),
                name: "Task".into(),
                data: serde_json::json!({}),
            },
            DatabaseColumn {
                id: "col_status".into(),
                column_type: "select".into(),
                name: "Status".into(),
                data: serde_json::json!({
                    "options": [
                        {"id": "opt_done", "value": "Done"},
                        {"id": "opt_done", "value": "Shadow"}
                    ]
                }),
            },
            DatabaseColumn {
                id: "col_cost".into(),
                column_type: "number".into(),
                name: "Cost".into(),
                data: serde_json::json!({"format": "currencyUSD", "decimal": 2}),
            },
            DatabaseColumn {
                id: "col_tags".into(),
                column_type: "multi-select".into(),
                name: "Tags".into(),
                data: serde_json::json!({
                    "options": [
                        {"id": "tag_a", "value": "Mobile"},
                        {"id": "tag_b", "value": "Export"}
                    ]
                }),
            },
        ],
        rows: vec![DatabaseRow {
            row_id: "r1".into(),
            title: rich("Ship | Fix"),
            ..Default::default()
        }],
        ..Default::default()
    };
    database.cells.insert(
        ("r1".into(), "col_status".into()),
        DatabaseCellValue::Text("opt_done".into()),
    );
    database.cells.insert(
        ("r1".into(), "col_cost".into()),
        DatabaseCellValue::Number(1234.5),
    );
    database.cells.insert(
        ("r1".into(), "col_tags".into()),
        DatabaseCellValue::MultiSelect(vec!["tag_a".into(), "tag_b".into()]),
    );

    let mut document = snapshot();
    document.root.as_mut().expect("root").children = vec![
        node(
            BlockContent::Database(database),
            vec![paragraph(ParagraphType::Text, rich("Ship | Fix"))],
        ),
        node(
            BlockContent::Attachment {
                name: "spec.pdf".into(),
                size: 1024,
                mime_type: "application/pdf".into(),
                source_id: "blob-1".into(),
                caption: String::new(),
                embed: false,
            },
            vec![],
        ),
        node(
            BlockContent::EmbedLinkedDoc {
                page_id: "doc-linked-1".into(),
                style: "horizontal".into(),
                caption: "Linked Architecture".into(),
            },
            vec![],
        ),
        node(
            BlockContent::EmbedSyncedDoc {
                page_id: "doc-synced-2".into(),
                caption: String::new(),
            },
            vec![],
        ),
        node(
            BlockContent::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: "Overview Frame".into(),
            },
            vec![],
        ),
    ];

    let md_bytes = document_bytes(
        document.clone(),
        DocMode::Page,
        ExportFormat::Markdown,
        None,
    )
    .expect("Markdown bytes");
    let markdown = String::from_utf8(md_bytes).expect("UTF-8 Markdown");
    for expected in [
        "## Roadmap",
        "| Task | Status | Cost | Tags |",
        "| --- | --- | --- | --- |",
        r"| Ship \| Fix | Done | \$1,234\.50 | Mobile, Export |",
        r"spec\.pdf",
        "Linked Architecture",
        r"doc\-synced\-2",
        "Overview Frame",
    ] {
        assert!(
            markdown.contains(expected),
            "Expected {expected:?} in {markdown:?}"
        );
    }
    assert_eq!(
        markdown.matches(r"Ship \| Fix").count(),
        1,
        "Database child row block must not be duplicated after the table: {markdown:?}"
    );

    let print_bytes =
        document_bytes(document, DocMode::Page, ExportFormat::Pdf, None).expect("print payload");
    let payload: serde_json::Value = serde_json::from_slice(&print_bytes).expect("print JSON");
    let rows = payload["paragraphs"].as_array().expect("paragraphs");
    let texts: Vec<_> = rows.iter().filter_map(|row| row["text"].as_str()).collect();
    for expected in [
        "Roadmap",
        "Task  |  Status  |  Cost  |  Tags",
        "Ship | Fix  |  Done  |  $1,234.50  |  Mobile, Export",
        "spec.pdf",
        "Linked Architecture",
        "doc-synced-2",
        "Overview Frame",
    ] {
        assert!(
            texts.contains(&expected),
            "Expected {expected:?} in print texts {texts:?}"
        );
    }
    assert_eq!(
        texts.iter().filter(|t| t.contains("Ship | Fix")).count(),
        1,
        "Database child row block must not be duplicated in print payload: {texts:?}"
    );
}
