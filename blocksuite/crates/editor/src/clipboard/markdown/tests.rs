use super::*;

#[test]
fn split_table_row_handles_escaped_pipes_and_backslashes() {
    assert_eq!(split_table_row("| a \\| b | c |"), vec!["a | b", "c"]);
    assert_eq!(split_table_row("| a \\\\| b |"), vec!["a \\", "b"]);
    assert_eq!(split_table_row("| a \\\\\\| b | c |"), vec!["a \\| b", "c"]);
    assert_eq!(split_table_row("| trailing \\| |"), vec!["trailing |"]);

    let md = "| Expr | Meaning |\n| --- | --- |\n| `a \\| b` | or |\n| path\\\\| next |";
    let slice = parse_markdown_blocks(md).expect("table slice");
    assert_eq!(slice.content.len(), 1);
    let table = &slice.content[0];
    assert_eq!(table.flavour, "affine:table");
    assert_eq!(
        table.props["cells"]["row-1:col-0"]["text"]["delta"][0]["insert"],
        "a | b"
    );
    assert_eq!(
        table.props["cells"]["row-1:col-1"]["text"]["delta"][0]["insert"],
        "or"
    );
    assert_eq!(
        table.props["cells"]["row-2:col-0"]["text"]["delta"][0]["insert"],
        "path\\"
    );
    assert_eq!(
        table.props["cells"]["row-2:col-1"]["text"]["delta"][0]["insert"],
        "next"
    );
}

#[test]
fn parse_markdown_blocks_preserves_nested_mixed_lists_and_pops_parents() {
    let md = concat!(
        "- Top 1\n",
        "  - Child 1a\n",
        "    1. Grandchild 1a-i\n",
        "    - [x] Grandchild todo\n",
        "  - Child 1b\n",
        "- Top 2\n",
        "\t- Tab child\n",
    );
    let slice = parse_markdown_blocks(md).expect("nested list slice");
    assert_eq!(slice.content.len(), 2);
    assert_eq!(slice.content[0].plain(), "Top 1");
    assert_eq!(slice.content[0].children.len(), 2);
    assert_eq!(slice.content[0].children[0].plain(), "Child 1a");
    assert_eq!(slice.content[0].children[0].children.len(), 2);
    assert_eq!(
        slice.content[0].children[0].children[0].plain(),
        "Grandchild 1a-i"
    );
    assert_eq!(
        slice.content[0].children[0].children[0].props["type"],
        json!("numbered")
    );
    assert_eq!(
        slice.content[0].children[0].children[1].plain(),
        "Grandchild todo"
    );
    assert_eq!(
        slice.content[0].children[0].children[1].props["type"],
        json!("todo")
    );
    assert_eq!(
        slice.content[0].children[0].children[1].props["checked"],
        json!(true)
    );
    assert_eq!(slice.content[0].children[1].plain(), "Child 1b");
    assert_eq!(slice.content[1].plain(), "Top 2");
    assert_eq!(slice.content[1].children.len(), 1);
    assert_eq!(slice.content[1].children[0].plain(), "Tab child");
}

#[test]
fn parse_markdown_blocks_merges_consecutive_blockquotes_and_splits_on_blank_line() {
    let md = "> line one\n> line two\n\n> second quote";
    let slice = parse_markdown_blocks(md).expect("quote slice");
    assert_eq!(slice.content.len(), 2);
    assert_eq!(slice.content[0].props["type"], json!("quote"));
    assert_eq!(slice.content[0].plain(), "line one\nline two");
    assert_eq!(slice.content[1].props["type"], json!("quote"));
    assert_eq!(slice.content[1].plain(), "second quote");
}

#[test]
fn markdown_export_uses_dynamic_code_fence_and_recursive_callout_children() {
    let mut code = SliceBlock::plain_block("```rust\nlet x = 1;\n```", 0);
    code.flavour = "affine:code".into();
    code.props.insert("language".into(), json!("markdown"));
    let callout = callout_slice_block(
        "💡",
        "blue",
        &[],
        vec![SliceBlock::plain_block("First child", 1), code.clone()],
        2,
    );
    let md = slice_to_markdown(&Slice::new("", "", vec![callout]));
    assert!(md.contains("> [!NOTE]"), "{md}");
    assert!(md.contains("> First child"), "{md}");
    assert!(
        md.contains("> ````markdown"),
        "dynamic fence must exceed 3 backticks: {md}"
    );
    assert!(md.contains("> ````\n") || md.ends_with("> ````"), "{md}");
}

#[test]
fn plain_text_export_never_leaks_fffc_object_replacement_sentinel() {
    let mut block = SliceBlock::plain_block("", 0);
    block.props.insert(
        "text".into(),
        text_value(&[
            TextDeltaOp::Insert {
                insert: TextInsert::Text("Before ".into()),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::True]),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "latex".into(),
                    Any::String("E=mc^2".into()),
                )])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" After\u{fffc}!".into()),
                format: None,
            },
        ]),
    );
    let slice = Slice {
        kind: "slice".into(),
        workspace_id: "ws".into(),
        page_id: "doc".into(),
        content: vec![block],
    };
    let exported_plain = slice.item().text().unwrap_or_default();
    assert!(
        !exported_plain.contains('\u{fffc}'),
        "Slice::item() leaked U+FFFC: {exported_plain:?}"
    );
    assert_eq!(exported_plain, "Before E=mc^2 After!");

    let mention_plain = slice.plain_with_mentions(
        &|_| crate::directory::MentionUserState::Unknown,
        crate::i18n::Locale::En,
    );
    let exported = super::super_item_plain(&slice, mention_plain);
    assert!(
        !exported.contains('\u{fffc}'),
        "clipboard export leaked U+FFFC: {exported:?}"
    );
    assert_eq!(exported, "Before E=mc^2 After!");
}

#[test]
fn parse_markdown_blocks_assigns_unique_ids_and_parses_spaced_dividers_after_lists() {
    let md = concat!(
        "Intro paragraph\n",
        "- Parent item\n",
        "  - Child item\n",
        "- - -\n",
        "Middle paragraph\n",
        "* Another list\n",
        "* * *\n",
        "Outro paragraph",
    );
    let slice = parse_markdown_blocks(md).expect("slice");
    assert_eq!(slice.content.len(), 7);
    assert_eq!(slice.content[0].flavour, "affine:paragraph");
    assert_eq!(slice.content[1].flavour, "affine:list");
    assert_eq!(slice.content[1].children.len(), 1);
    assert_eq!(slice.content[2].flavour, "affine:divider");
    assert_eq!(slice.content[3].flavour, "affine:paragraph");
    assert_eq!(slice.content[4].flavour, "affine:list");
    assert_eq!(slice.content[5].flavour, "affine:divider");
    assert_eq!(slice.content[6].flavour, "affine:paragraph");

    fn collect_ids(blocks: &[SliceBlock], out: &mut Vec<String>) {
        for block in blocks {
            out.push(block.id.clone());
            collect_ids(&block.children, out);
        }
    }
    let mut ids = Vec::new();
    collect_ids(&slice.content, &mut ids);
    assert_eq!(ids.len(), 8);
    let unique: std::collections::BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), ids.len(), "duplicate block IDs: {ids:?}");
}

#[test]
fn table_markdown_export_roundtrips_backslashes_and_escaped_pipes() {
    let table = super::super_table_block(vec![
        vec!["C0", "C1", "C2", "C3", "C4", "C5"],
        vec![
            "a|b",
            r"a\|b",
            r"a\\b",
            r"$a \\ b$",
            r"`\\server\share`",
            "next",
        ],
    ]);
    let slice = Slice::new("", "", vec![table]);
    let md = slice.to_markdown();
    let reparsed = parse_markdown_blocks(&md).expect("reparsed table");
    assert_eq!(reparsed.content.len(), 1);
    let cells = reparsed.content[0].props["cells"]
        .as_object()
        .expect("cells object");
    assert_eq!(cells.len(), 12, "expected 2x6 table cells, got md={md:?}");
    let cell_text = |key: &str| {
        cells[key]["text"]["delta"][0]["insert"]
            .as_str()
            .unwrap_or("")
    };
    assert_eq!(cell_text("row-1:col-0"), "a|b");
    assert_eq!(cell_text("row-1:col-1"), r"a\|b");
    assert_eq!(cell_text("row-1:col-2"), r"a\\b");
    assert_eq!(
        cells["row-1:col-3"]["text"]["delta"][0]["attributes"]["latex"],
        json!(r"a \\ b"),
        "inline LaTeX must preserve \\\\: {cells:?}"
    );
    assert_eq!(cell_text("row-1:col-4"), r"\\server\share");
    assert_eq!(
        cells["row-1:col-4"]["text"]["delta"][0]["attributes"]["code"],
        json!(true)
    );
    assert_eq!(cell_text("row-1:col-5"), "next");
}

#[test]
fn multiline_quote_roundtrip_and_indented_list_continuation_preserve_structure() {
    let quote_slice = parse_markdown_blocks("> alpha\n> - x").expect("quote slice");
    assert_eq!(quote_slice.content.len(), 1);
    let exported = quote_slice.to_markdown();
    assert_eq!(exported, "> alpha\n> - x");
    let reparsed = parse_markdown_blocks(&exported).expect("reparsed quote");
    assert_eq!(reparsed.content.len(), 1);
    assert_eq!(reparsed.content[0].props["type"], json!("quote"));
    assert_eq!(reparsed.content[0].plain(), "alpha\n- x");

    let list_md = "- a\n  - b\n    continuation\n  - c";
    let list_slice = parse_markdown_blocks(list_md).expect("list slice");
    assert_eq!(list_slice.content.len(), 1);
    let a = &list_slice.content[0];
    assert_eq!(a.plain(), "a");
    assert_eq!(a.children.len(), 2, "c must stay under a: {a:?}");
    assert_eq!(a.children[0].plain(), "b");
    assert_eq!(a.children[0].children.len(), 1);
    assert_eq!(a.children[0].children[0].plain(), "continuation");
    assert_eq!(a.children[1].plain(), "c");
}
