use blocksuite_playground_doc::{
    read::DatabaseCellValue,
    schema::{DatabaseCellSpec, DatabaseColumnSpec},
};
use serde_json::json;
use ui::{ClipboardItem, Modifiers};

use crate::HOME_PAGE_ID;

use super::{
    tests::undo_modifiers,
    tests_title_menus_and_keys::{Table, fixture},
};

#[test]
fn table_clipboard_roundtrips_empty_cells_and_restores_them_in_one_undo() {
    let (mut doc, db) = fixture();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_database_column(
        &db,
        Some("v-table"),
        DatabaseColumnSpec {
            id: "source".into(),
            column_type: "rich-text".into(),
            name: "Source".into(),
            data: json!({}),
        },
        Some(1),
        24,
    )
    .unwrap();
    page.set_database_cell_value(
        &db,
        "r1",
        "source",
        DatabaseCellSpec::RichText("A".into()),
        25,
    )
    .unwrap();
    page.set_database_cell_value(
        &db,
        "r2",
        "source",
        DatabaseCellSpec::RichText(String::new()),
        26,
    )
    .unwrap();
    page.stop_capturing().unwrap();
    let table = Table::open(doc, db, 800);
    let before = table.read().cells;
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };

    for (target_row, target_range, plain_text, text, expected) in [
        ("r1", true, true, "A\n\"\"", ["A", ""]),
        ("r1", false, false, "A\n\"\"", ["A", ""]),
        ("r2", false, true, "\"\"", ["Initial note", ""]),
        ("r2", false, false, "\"\"", ["Initial note", ""]),
    ] {
        table.select_cell("r2", "c-note");
        table.key("c", undo_modifiers());
        table.clipboard(|cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("Ready")
            );
        });
        table.select_cell(target_row, "source");
        if target_row == "r1" {
            table.key("down", shift);
        }
        table.key("c", undo_modifiers());
        table.clipboard(|cx| {
            let item = cx.read_from_clipboard().unwrap();
            assert_eq!(item.text().as_deref(), Some(text));
            assert!(item.metadata().is_some());
            if plain_text {
                cx.write_to_clipboard(ClipboardItem::new_string(item.text().unwrap()));
            }
        });
        table.select_cell(target_row, "c-note");
        if target_range {
            table.key("down", shift);
        }
        table.key("v", undo_modifiers());
        let after = table.read().cells;
        for (row, note) in ["r1", "r2"].into_iter().zip(expected) {
            assert_eq!(after[&(row.into(), "c-note".into())].as_str(), Some(note));
        }
        table.undo();
        assert_eq!(table.read().cells, before);
    }
}

#[test]
fn select_and_multi_select_clipboard_preserve_comma_labels_and_option_ids() {
    for column_type in ["select", "multi-select"] {
        let (mut doc, db) = fixture();
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_database_column(
            &db,
            Some("v-table"),
            DatabaseColumnSpec {
                id: "sales".into(),
                column_type: column_type.into(),
                name: "Region".into(),
                data: json!({"options": [
                    {"id": "combined", "value": "Sales, APAC", "color": "blue"},
                    {"id": "sales", "value": "Sales", "color": "red"},
                    {"id": "apac", "value": "APAC", "color": "green"},
                ]}),
            },
            Some(1),
            25,
        )
        .unwrap();
        page.add_database_column(
            &db,
            Some("v-table"),
            DatabaseColumnSpec {
                id: "destination".into(),
                column_type: column_type.into(),
                name: "Destination".into(),
                data: json!({"options": [
                    {"id": "target-combined", "value": "Sales, APAC", "color": "blue"},
                    {"id": "target-sales", "value": "Sales", "color": "red"},
                    {"id": "target-apac", "value": "APAC", "color": "green"},
                ]}),
            },
            Some(2),
            26,
        )
        .unwrap();
        let (source, target) = if column_type == "multi-select" {
            (
                DatabaseCellSpec::MultiSelect(vec!["combined".into()]),
                DatabaseCellSpec::MultiSelect(vec!["sales".into(), "apac".into()]),
            )
        } else {
            (
                DatabaseCellSpec::Text("combined".into()),
                DatabaseCellSpec::Text("apac".into()),
            )
        };
        page.set_database_cell_value(&db, "r1", "sales", source, 26)
            .unwrap();
        page.set_database_cell_value(&db, "r2", "sales", target, 27)
            .unwrap();
        page.stop_capturing().unwrap();
        let table = Table::open(doc, db, 800);
        let before = table.read().cells;
        for (src, dst) in [("r1", "r2"), ("r2", "r1")] {
            table.select_cell(src, "sales");
            table.key("c", undo_modifiers());
            table.select_cell(dst, "sales");
            table.key("v", undo_modifiers());
            assert_eq!(
                table.read().cells[&(dst.into(), "sales".into())],
                before[&(src.into(), "sales".into())]
            );
            table.undo();
            assert_eq!(table.read().cells, before);
        }
        let multi = column_type == "multi-select";
        let cell = |ids: &[&str]| {
            if multi {
                DatabaseCellValue::MultiSelect(ids.iter().map(|id| id.to_string()).collect())
            } else {
                DatabaseCellValue::Text(ids[0].to_string())
            }
        };
        // (source row, copied text, cell after a table paste, cell after a plain-text paste)
        for (src, text, copied, typed) in [
            (
                "r1",
                "Sales, APAC",
                cell(&["target-combined"]),
                cell(&["target-sales", "target-apac"]),
            ),
            (
                "r2",
                if multi { "Sales,APAC" } else { "APAC" },
                cell(&["target-sales", "target-apac"][usize::from(!multi)..]),
                cell(&["target-sales", "target-apac"][usize::from(!multi)..]),
            ),
        ] {
            table.select_cell(src, "sales");
            table.key("c", undo_modifiers());
            table.clipboard(|cx| {
                let item = cx.read_from_clipboard().unwrap();
                assert_eq!(item.text().as_deref(), Some(text));
                assert!(item.metadata().is_some());
            });
            table.select_cell("r2", "destination");
            table.key("v", undo_modifiers());
            assert_eq!(
                table.read().cells[&("r2".into(), "destination".into())],
                copied
            );
            table.undo();
            assert_eq!(table.read().cells, before);
            table.select_cell("r2", "destination");
            table.paste_text(text);
            assert_eq!(
                table.read().cells[&("r2".into(), "destination".into())],
                typed
            );
            table.undo();
            assert_eq!(table.read().cells, before);
        }
        // Foreign text splits at every comma, even where an option holds the
        // whole text or a prefix of it.
        let columns = table.read().columns;
        table.select_cell("r2", "destination");
        table.paste_text("Sales, APAC, EMEA");
        let after = table.read();
        let options = after
            .columns
            .iter()
            .find(|column| column.id == "destination")
            .unwrap()
            .select_options();
        let labels: Vec<_> = after.cells[&("r2".into(), "destination".into())]
            .as_string_list()
            .iter()
            .map(|id| {
                &options
                    .iter()
                    .find(|option| option.id == *id)
                    .unwrap()
                    .value
            })
            .cloned()
            .collect();
        let expected: &[&str] = if multi {
            &["Sales", "APAC", "EMEA"]
        } else {
            &["Sales"]
        };
        assert_eq!(labels, expected);
        table.undo();
        assert_eq!(table.read().cells, before);
        assert_eq!(table.read().columns, columns);
    }
}

#[test]
fn cross_column_paste_matches_visible_labels_and_undoes_new_options() {
    for (source_type, target_type, target_has_design, plain_text, expected) in [
        (
            "multi-select",
            "multi-select",
            true,
            false,
            &["Design", "Research"][..],
        ),
        (
            "multi-select",
            "multi-select",
            true,
            true,
            &["Design", "Research"][..],
        ),
        (
            "multi-select",
            "multi-select",
            false,
            false,
            &["Design", "Research"][..],
        ),
        ("select", "multi-select", false, true, &["Design"][..]),
        ("multi-select", "select", false, false, &["Design"][..]),
        ("select", "select", false, false, &["Design"][..]),
    ] {
        let (mut doc, db) = fixture();
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let mut target_options =
            vec![json!({"id": "shared", "value": "Archived", "color": "gray"})];
        if target_has_design {
            target_options.push(json!({"id": "target-design", "value": "Design", "color": "red"}));
        }
        for (index, (id, column_type, options)) in [
            (
                "source",
                source_type,
                vec![
                    json!({"id": "shared", "value": "Design", "color": "blue"}),
                    json!({"id": "research", "value": "Research", "color": "green"}),
                ],
            ),
            ("target", target_type, target_options),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_database_column(
                &db,
                Some("v-table"),
                DatabaseColumnSpec {
                    id: id.into(),
                    column_type: column_type.into(),
                    name: id.into(),
                    data: json!({"options": options, "extension": "keep"}),
                },
                Some(index + 1),
                24,
            )
            .unwrap();
        }
        let source = if source_type == "select" {
            DatabaseCellSpec::Text("shared".into())
        } else {
            DatabaseCellSpec::MultiSelect(vec!["shared".into(), "research".into()])
        };
        page.set_database_cell_value(&db, "r1", "source", source, 25)
            .unwrap();
        let old_target = || {
            if target_type == "select" {
                DatabaseCellSpec::Text("shared".into())
            } else {
                DatabaseCellSpec::MultiSelect(vec!["shared".into()])
            }
        };
        for row in ["r1", "r2"] {
            page.set_database_cell_value(&db, row, "target", old_target(), 26)
                .unwrap();
        }
        page.stop_capturing().unwrap();

        let table = Table::open(doc, db, 800);
        let before = table.read();
        table.select_cell("r1", "source");
        table.key("c", undo_modifiers());
        table.clipboard(|cx| {
            let item = cx.read_from_clipboard().unwrap();
            let text = item.text().unwrap();
            assert_eq!(
                text,
                if source_type == "select" {
                    "Design"
                } else {
                    "Design,Research"
                }
            );
            if plain_text {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        });
        table.select_cell("r1", "target");
        table.key(
            "down",
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        table.key("v", undo_modifiers());
        let after = table.read();
        let target_column = after
            .columns
            .iter()
            .find(|column| column.id == "target")
            .unwrap();
        let options = target_column.select_options();
        assert_eq!(options.len(), 1 + expected.len());
        assert_eq!(options[0].value, "Archived");
        assert_eq!(target_column.data["extension"], "keep");
        for row in ["r1", "r2"] {
            let ids = after.cells[&(row.into(), "target".into())].as_string_list();
            let labels: Vec<_> = ids
                .iter()
                .map(|id| {
                    options
                        .iter()
                        .find(|option| option.id == *id)
                        .unwrap()
                        .value
                        .as_str()
                })
                .collect();
            assert_eq!(labels, expected);
            if target_has_design {
                assert_eq!(ids[0], "target-design");
            }
        }
        table.undo();
        let restored = table.read();
        assert_eq!(restored.cells, before.cells);
        assert_eq!(restored.columns, before.columns);
    }
}

/// Add a `source` column with `source_labels` (all set on `r1`) and an empty
/// `target` column.
fn comma_label_table(source_type: &str, target_type: &str, source_labels: &[&str]) -> Table {
    let (mut doc, db) = fixture();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    let options: Vec<_> = source_labels
        .iter()
        .enumerate()
        .map(|(i, label)| json!({"id": format!("o{i}"), "value": label, "color": "blue"}))
        .collect();
    for (index, (id, column_type, options)) in [
        ("source", source_type, options),
        ("target", target_type, Vec::new()),
    ]
    .into_iter()
    .enumerate()
    {
        page.add_database_column(
            &db,
            Some("v-table"),
            DatabaseColumnSpec {
                id: id.into(),
                column_type: column_type.into(),
                name: id.into(),
                data: json!({ "options": options }),
            },
            Some(index + 1),
            24,
        )
        .unwrap();
    }
    let ids: Vec<String> = (0..source_labels.len()).map(|i| format!("o{i}")).collect();
    let source = if source_type == "select" {
        DatabaseCellSpec::Text(ids[0].clone())
    } else {
        DatabaseCellSpec::MultiSelect(ids)
    };
    page.set_database_cell_value(&db, "r1", "source", source, 25)
        .unwrap();
    page.stop_capturing().unwrap();
    Table::open(doc, db, 800)
}

/// Read the labels of the `r2` `target` cell and the `target` option count.
fn target_labels(table: &Table) -> (Vec<String>, usize) {
    let data = table.read();
    let options = data
        .columns
        .iter()
        .find(|column| column.id == "target")
        .unwrap()
        .select_options();
    let labels = data
        .cells
        .get(&("r2".into(), "target".into()))
        .map(|cell| {
            cell.as_string_list()
                .iter()
                .map(|id| {
                    options
                        .iter()
                        .find(|option| option.id == *id)
                        .unwrap()
                        .value
                        .clone()
                })
                .collect()
        })
        .unwrap_or_default();
    (labels, options.len())
}

#[test]
fn comma_labels_paste_into_columns_without_the_option_as_one_label() {
    // (source type, target type, source labels)
    for (source_type, target_type, source_labels) in [
        ("select", "select", &["Sales, APAC"][..]),
        ("select", "multi-select", &["Sales, APAC"][..]),
        ("multi-select", "multi-select", &["Sales, APAC"][..]),
        ("multi-select", "select", &["Sales, APAC"][..]),
        ("multi-select", "multi-select", &["Design", "Rust"][..]),
        ("multi-select", "multi-select", &["Sales, APAC", "Rust"][..]),
    ] {
        let table = comma_label_table(source_type, target_type, source_labels);
        let before = table.read();
        table.select_cell("r1", "source");
        table.key("c", undo_modifiers());
        table.select_cell("r2", "target");
        table.key("v", undo_modifiers());
        let expected = if target_type == "select" {
            &source_labels[..1]
        } else {
            source_labels
        };
        assert_eq!(
            target_labels(&table),
            (
                expected.iter().map(|label| label.to_string()).collect(),
                expected.len()
            ),
            "{source_type} -> {target_type}"
        );
        table.undo();
        let restored = table.read();
        assert_eq!(restored.cells, before.cells);
        assert_eq!(restored.columns, before.columns);
    }
}

#[test]
fn table_copy_keeps_a_comma_label_and_later_foreign_text_splits_it() {
    let table = comma_label_table("select", "multi-select", &["Sales, APAC"]);
    let before = table.read();
    table.select_cell("r1", "source");
    table.key("c", undo_modifiers());
    let copied = table.clipboard(|cx| cx.read_from_clipboard().unwrap());
    let one = (vec!["Sales, APAC".to_string()], 1);
    let two = (vec!["Sales".to_string(), "APAC".to_string()], 2);
    let foreign_html = ClipboardItem::new_string_with_json_metadata(
        "Sales, APAC".into(),
        json!({ "text/html": "<p>Sales, APAC</p>" }),
    );
    // Each step pastes into `r2` `target`, then one undo restores the table.
    // A paste event is how the Web brings the clipboard item.
    for (step, item, paste_event, expected) in [
        ("table copy, key", copied.clone(), false, &one),
        ("table copy, paste event", copied, true, &one),
        (
            "foreign text, key",
            ClipboardItem::new_string("Sales, APAC".into()),
            false,
            &two,
        ),
        ("foreign HTML, paste event", foreign_html, true, &two),
    ] {
        table.select_cell("r2", "target");
        if paste_event {
            table.paste_event(item);
        } else {
            table.clipboard(|cx| cx.write_to_clipboard(item));
            table.key("v", undo_modifiers());
        }
        assert_eq!(&target_labels(&table), expected, "{step}");
        table.undo();
        let restored = table.read();
        assert_eq!(restored.cells, before.cells, "{step}");
        assert_eq!(restored.columns, before.columns, "{step}");
    }
}
