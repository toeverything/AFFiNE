use blocksuite_playground_doc::read::BlockContent;

use super::{
    tests::{TIME, TODAY, file},
    *,
};

#[test]
fn markdown_exports_roundtrip_text_hard_breaks_and_block_types() -> Result<()> {
    use blocksuite_playground_doc::schema::{ListType, ParagraphType};

    let paragraphs = [
        ("# Release draft", r"\# Release draft"),
        ("> 5 units", r"\> 5 units"),
        ("1. literal text", r"1\. literal text"),
        ("- literal dash", r"\- literal dash"),
        ("+ literal plus", r"\+ literal plus"),
        ("* literal star", r"\* literal star"),
        ("1) literal paren", r"1\) literal paren"),
        ("```text", r"\`\`\`text"),
        ("~~~text", r"\~\~\~text"),
        ("---", r"\---"),
        ("* * *", r"\* \* \*"),
        ("v0.27.5 - ready", "v0.27.5 - ready"),
        (
            r"# Release [draft] *note* ~test~ \path",
            r"\# Release \[draft\] \*note\* \~test\~ \\path",
        ),
        ("# Release draft\nnext", "\\# Release draft  \nnext"),
        ("Opening\n# Release draft", "Opening  \n\\# Release draft"),
        ("$$", r"\$\$"),
        ("$$\n", r"\$\$<br />"),
        ("# Release\n\nending", "\\# Release  \n  \nending"),
        ("literal <br />\n\n", r"literal \<br /><br /><br />"),
        ("Opening\n$$\nClosing", "Opening  \n\\$\\$  \nClosing"),
    ];
    let headings_and_quotes = [
        (ParagraphType::H2, "Real heading", "## Real heading"),
        (ParagraphType::Quote, "Real quote", "> Real quote"),
    ];
    let lists = [
        (
            ListType::Bulleted,
            false,
            "# Literal in bullet\n- continuation [draft]",
            "- \\# Literal in bullet  \n  \\- continuation \\[draft\\]",
        ),
        (
            ListType::Numbered,
            false,
            "1. Literal in order\n$$",
            "1. 1\\. Literal in order  \n   \\$\\$",
        ),
        (
            ListType::Todo,
            false,
            "# Release [draft]",
            r"- [ ] \# Release \[draft\]",
        ),
        (ListType::Todo, true, "1. Tail\n", r"- [x] 1\. Tail<br />"),
        (
            ListType::Todo,
            true,
            "1. Literal *note*\n+ Plus",
            "- [x] 1\\. Literal \\*note\\*  \n  \\+ Plus",
        ),
    ];
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(
        ImportFormat::Markdown,
        file("Release.md", "# Release"),
        TIME,
    )?
    .install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Document")?;
    let mut edit = PageDocSession::new(&id, 285)?;
    edit.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1()?)?;

    let vacant = entry
        .snapshot()
        .root
        .as_ref()
        .context("Document root")?
        .children
        .iter()
        .find(|node| node.id == entry.note_id)
        .and_then(|note| note.children.first())
        .context("Empty paragraph")?;
    edit.delete_block_subtree(&entry.note_id, &vacant.id, TIME as u64)?;
    let mut expected = Vec::new();
    let mut lines = vec!["# Release"];
    for (kind, text, line) in paragraphs
        .map(|(text, line)| (ParagraphType::Text, text, line))
        .into_iter()
        .chain(headings_and_quotes)
    {
        edit.add_block(
            &format!("paragraph-{}", expected.len()),
            BlockSpec::Paragraph {
                paragraph_type: kind,
                text: text.into(),
            },
            Some(&entry.note_id),
            None,
            TIME as u64,
        )?;
        expected.push(("affine:paragraph", kind.as_str(), text, false));
        lines.push(line);
    }
    for (kind, checked, text, line) in lists {
        edit.add_block(
            &format!("list-{}", expected.len()),
            BlockSpec::List {
                list_type: kind,
                text: text.into(),
                checked,
                order: None,
            },
            Some(&entry.note_id),
            None,
            TIME as u64,
        )?;
        expected.push(("affine:list", kind.as_str(), text, checked));
        lines.push(line);
    }
    assert!(store.apply_remote_doc_update(&id, &edit.encode_update_v1()?));

    for format in [ExportFormat::Markdown, ExportFormat::CopyMarkdown] {
        let entry = store.get_doc(&id).context("Edited document")?;
        let space = &store.active_workspace().id;
        let output = export(entry, format, &store, "https://app.affine.pro", space, None)?;
        let markdown = std::str::from_utf8(&output.bytes)?;
        assert_eq!(
            markdown
                .lines()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>(),
            lines
                .iter()
                .flat_map(|line| line.lines())
                .collect::<Vec<_>>(),
        );
        let imported = ImportedDoc::read(
            ImportFormat::Markdown,
            SourceFile {
                name: output.name,
                bytes: output.bytes,
            },
            TIME,
        )?;
        let snapshot = imported.prepare(TIME)?.page.read_page_snapshot()?;
        let root = snapshot.root.context("Imported document root")?;
        let note = root
            .children
            .iter()
            .find(|node| node.is_page_visible_note())
            .context("Imported note")?;
        let actual = note
            .children
            .iter()
            .map(|node| {
                ensure!(
                    node.children.is_empty(),
                    "Unexpected children in {}",
                    node.flavour
                );
                let (kind, text, checked) = match &node.content {
                    BlockContent::Paragraph { kind, text, .. } => (kind.as_str(), text, false),
                    BlockContent::List {
                        kind,
                        checked,
                        text,
                        ..
                    } => (kind.as_str(), text, *checked),
                    _ => bail!("Unexpected imported block: {}", node.flavour),
                };
                Ok((node.flavour.as_str(), kind, text.plain.as_str(), checked))
            })
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[test]
fn markdown_roundtrip_keeps_literal_dollars_and_equations() -> Result<()> {
    use blocksuite_playground_doc::schema::{ListType, ParagraphType};

    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let id = ImportedDoc::read(
        ImportFormat::Markdown,
        file(
            "Math.md",
            "# Math\n\nAn equation $x + y$\n\n$$\na^2 + b^2\n$$",
        ),
        TIME,
    )?
    .install(&mut store, TIME)?;
    let entry = store.get_doc(&id).context("Document")?;
    let mut edit = PageDocSession::new(&id, 285)?;
    edit.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1()?)?;
    for (id, spec) in [
        (
            "paired",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "$$x$$".into(),
            },
        ),
        (
            "task",
            BlockSpec::List {
                list_type: ListType::Todo,
                checked: true,
                text: "$$a + b$$".into(),
                order: None,
            },
        ),
        (
            "delimiter",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "$$".into(),
            },
        ),
    ] {
        edit.add_block(id, spec, Some(&entry.note_id), None, TIME as u64)?;
    }
    assert!(store.apply_remote_doc_update(&id, &edit.encode_update_v1()?));
    let space = store.active_workspace().id.clone();
    let origin = "https://app.affine.pro";
    let entry = store.get_doc(&id).context("Edited document")?;
    let original = export(entry, ExportFormat::Html, &store, origin, &space, None)?;
    let html = std::str::from_utf8(&original.bytes)?;
    for expected in [
        "<p>$$x$$</p>",
        "<li data-task><input type=\"checkbox\" disabled checked> $$a + b$$</li>",
        "<p>$$</p>",
        "<p>An equation <code>x + y</code></p>",
        "<pre>a^2 + b^2</pre>",
    ] {
        assert!(html.contains(expected), "{expected}: {html}");
    }

    for format in [ExportFormat::Markdown, ExportFormat::CopyMarkdown] {
        let entry = store.get_doc(&id).context("Edited document")?;
        let exported = export(entry, format, &store, origin, &space, None)?;
        let markdown = std::str::from_utf8(&exported.bytes)?;
        for expected in [
            r"\$\$x\$\$",
            r"- [x] \$\$a + b\$\$",
            r"\$\$",
            "An equation $x + y$",
            "$$\na^2 + b^2\n$$",
        ] {
            assert!(markdown.contains(expected), "{expected}: {markdown}");
        }

        let id = ImportedDoc::read(
            ImportFormat::Markdown,
            SourceFile {
                name: exported.name,
                bytes: exported.bytes,
            },
            TIME,
        )?
        .install(&mut store, TIME)?;
        let imported = store.get_doc(&id).context("Reimported document")?;
        let roundtrip = export(imported, ExportFormat::Html, &store, origin, &space, None)?;
        assert_eq!(std::str::from_utf8(&roundtrip.bytes)?, html);
    }
    Ok(())
}
