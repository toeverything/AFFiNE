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
fn typing_and_ime_on_focused_table_cells_start_edit_and_replace_content() {
    use blocksuite_editor::database::DatabaseAuthoringHitKind as Hit;
    use ui::EntityInputHandler;

    let (doc, db) = fixture();
    let table = Table::open(doc, db, 800);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let type_text = |text: &str| {
        table.update(|view, window, cx| view.replace_text_in_range(None, text, window, cx));
    };
    let row_titles = || -> Vec<String> {
        table
            .read()
            .rows
            .into_iter()
            .map(|r| r.title.plain)
            .collect()
    };

    // 1. Esc after edit -> direct typing replaces cell content; subsequent typing appends;
    //    one undo restores the previous title.
    let initial_titles = row_titles();
    table.select_cell("r1", "title");
    type_text("c");
    type_text("d");
    table.key("escape", Modifiers::default());
    assert_eq!(row_titles()[0], "cd");
    table.undo();
    assert_eq!(row_titles(), initial_titles);

    // 2. Esc -> Down / Up / Space / Shift+Down range -> direct typing replaces the focused cell.
    for (label, nav_keys, typed, expected_row, expected) in [
        (
            "esc down type",
            &[("down", Modifiers::default())][..],
            "xy",
            1,
            "xy",
        ),
        (
            "space replaces selected",
            &[("up", Modifiers::default())][..],
            " ",
            0,
            " ",
        ),
        ("shift-down range type", &[("down", shift)][..], "z", 1, "z"),
    ] {
        table.select_cell("r1", "title");
        for &(k, m) in nav_keys {
            table.key(k, m);
        }
        type_text(typed);
        table.key("escape", Modifiers::default());
        assert_eq!(row_titles()[expected_row], expected, "{label}");
        table.undo();
        assert_eq!(row_titles(), initial_titles, "{label}: undo");
    }

    // 3. Direct typing on rich-text and number cells replaces their content.
    table.select_cell("r1", "c-note");
    type_text("New");
    table.key("escape", Modifiers::default());
    assert_eq!(
        table.read().cells[&("r1".into(), "c-note".into())].as_str(),
        Some("New")
    );
    table.undo();
    assert_eq!(
        table.read().cells[&("r1".into(), "c-note".into())].as_str(),
        Some("Initial note")
    );

    table.select_cell("r1", "amount");
    type_text("42");
    table.key("enter", Modifiers::default());
    assert_eq!(
        table.read().cells[&("r1".into(), "amount".into())].as_f64(),
        Some(42.0)
    );
    table.undo();
    assert_eq!(
        table.read().cells[&("r1".into(), "amount".into())].as_f64(),
        Some(1250.25)
    );

    // 4. IME composition on focused non-editing cell: cancel restores original with 0 writes;
    //    commit replaces original in one undo step.
    table.select_cell("r1", "title");
    table.update(|view, window, cx| {
        view.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
    });
    table.key("escape", Modifiers::default());
    assert_eq!(row_titles(), initial_titles);

    table.select_cell("r1", "title");
    table.update(|view, window, cx| {
        view.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        view.replace_text_in_range(None, "你", window, cx);
    });
    table.key("escape", Modifiers::default());
    assert_eq!(row_titles()[0], "你");
    table.undo();
    assert_eq!(row_titles(), initial_titles);

    // 5. Title cell Shift+Enter inserts a newline (preserved in accessibility text) while
    //    plain Enter commits and exits editing.
    table.click(|hit| matches!(hit, Hit::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "title"));
    table.key("a", undo_modifiers());
    type_text("ab");
    table.key("enter", shift);
    type_text("cd");
    table.key("escape", Modifiers::default());
    assert_eq!(row_titles()[0], "ab\ncd");
    let line_count = table.update(|view, window, _| {
        let layout = view.flow_layout().unwrap();
        let db_id = layout
            .blocks
            .iter()
            .find(|b| {
                matches!(
                    b.body.kind,
                    blocksuite_editor::block_flow::FlowKind::Database
                )
            })
            .unwrap()
            .block_id
            .clone();
        super::tests_inline_and_overflow::rendered_view_prims(view, window, &db_id)
            .iter()
            .find_map(|p| match p {
                blocksuite_editor::database::DatabasePrim::Rich { layout, .. } => {
                    Some(layout.lines().len())
                }
                _ => None,
            })
            .unwrap_or(0)
    });
    assert!(
        line_count >= 2,
        "title cell must wrap into two lines on Shift+Enter"
    );
    table.click(|hit| matches!(hit, Hit::EditCell { row_id, column_id, .. } if row_id == "r2" && column_id == "title"));
    table.key("enter", Modifiers::default());
    table.update(|view, _, _| assert!(view.database_input.is_none()));

    // 6. Select & multi-select direct typing opens the picker with the typed filter and
    //    leaves existing tags unchanged.
    for col_type in ["select", "multi-select"] {
        let col_id = format!("col-{col_type}");
        let initial_cell = if col_type == "multi-select" {
            DatabaseCellSpec::MultiSelect(vec!["opt-1".into()])
        } else {
            DatabaseCellSpec::Text("opt-1".into())
        };
        let (mut doc2, db2) = fixture();
        let page = doc2.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_database_column(
            &db2,
            Some("v-table"),
            DatabaseColumnSpec {
                id: col_id.clone(),
                column_type: col_type.into(),
                name: col_type.into(),
                data: json!({"options": [{"id": "opt-1", "value": "Alpha", "color": "blue"}]}),
            },
            Some(1),
            30,
        )
        .unwrap();
        page.set_database_cell_value(&db2, "r1", &col_id, initial_cell, 31)
            .unwrap();
        page.stop_capturing().unwrap();
        let t2 = Table::open(doc2, db2.clone(), 800);
        let before_cell = t2.read().cells[&("r1".into(), col_id.clone())].clone();
        t2.select_cell("r1", &col_id);
        t2.update(|view, window, cx| view.replace_text_in_range(None, "q", window, cx));
        t2.update(|view, _, _| {
            let state = view.flow.database_state.state_for(&db2);
            let active = state
                .authoring
                .active_cell
                .as_ref()
                .expect("select picker open");
            assert_eq!(active.column_id, col_id, "{col_type}");
            assert_eq!(active.select_filter, "q", "{col_type}");
        });
        assert_eq!(
            t2.read().cells[&("r1".into(), col_id.clone())],
            before_cell,
            "{col_type}: existing tags unchanged"
        );
    }

    // 7. Readonly refuses direct typing.
    table.select_cell("r2", "title");
    let before_ro = row_titles();
    table.update(|view, _, cx| view.set_database_mobile_readonly(true, cx));
    type_text("blocked");
    assert_eq!(row_titles(), before_ro);
}

#[test]
fn undo_to_body_clears_table_focus_and_escape_closes_page_find_first() {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::EntityInputHandler;

    let (mut doc, db) = fixture();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-undo-body",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        },
        Some("p-note"),
        None,
        20,
    )
    .unwrap();
    page.stop_capturing().unwrap();
    let table = Table::open(doc, db.clone(), 800);

    // 1. Type "abc" in body paragraph -> focus DB cell -> Esc -> Cmd+Z restores body caret
    //    and clears table focus -> typing "x" writes into body, leaving DB cell untouched.
    table.update(|view, window, cx| {
        view.select_document_range(
            crate::editor_session::DocumentSelection::caret(crate::editor_session::DocPoint::new(
                "p-undo-body",
                0,
            )),
            window,
            cx,
        );
        view.replace_text_in_range(None, "abc", window, cx);
    });
    let r1_before = table.read().rows[0].title.plain.clone();
    table.select_cell("r1", "title");
    table.undo();
    table.update(|view, window, cx| {
        assert_eq!(view.database_focused_cell(&db), None);
        view.replace_text_in_range(None, "x", window, cx);
    });
    assert_eq!(table.read().rows[0].title.plain, r1_before);
    let body_text = table.update(|view, _, _| {
        let snap = view.snapshot.as_ref().unwrap();
        match &snap.block("p-undo-body").unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            other => panic!("expected paragraph, got {other:?}"),
        }
    });
    assert_eq!(body_text, "x");

    // 2. Focused DB cell + open page find -> Escape closes page find and keeps DB cell focus.
    table.select_cell("r1", "title");
    table.key("f", undo_modifiers());
    table.update(|view, _, _| assert!(view.page_find.is_some()));
    table.key("escape", Modifiers::default());
    table.update(|view, _, _| {
        assert!(
            view.page_find.is_none(),
            "Escape must close page find first"
        );
        assert_eq!(view.database_focused_cell(&db), Some(("r1", "title")));
    });
}

#[test]
fn double_escape_selects_row_for_deletion_and_cut_and_inline_clipboard_work() {
    use blocksuite_editor::database::DatabaseAuthoringHitKind as Hit;
    use ui::EntityInputHandler;

    let (doc, db) = fixture();
    let table = Table::open(doc, db, 800);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let row_ids = || -> Vec<String> { table.read().rows.into_iter().map(|r| r.row_id).collect() };

    // 1. Double-Esc from editing -> row selection -> Backspace/Delete removes the row in 1 undo.
    for delete_key in ["backspace", "delete"] {
        table.click(|hit| matches!(hit, Hit::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "title"));
        table.key("escape", Modifiers::default());
        table.key("escape", Modifiers::default());
        table.key(delete_key, Modifiers::default());
        assert_eq!(row_ids(), ["r2"], "{delete_key}");
        table.undo();
        assert_eq!(row_ids(), ["r1", "r2"], "{delete_key}: undo");
    }

    // 2. Non-editing Cmd/Ctrl+X copies and clears single cell and multi-cell range in 1 undo.
    let before = table.read().cells;
    table.select_cell("r1", "amount");
    table.key("right", shift);
    table.key("x", undo_modifiers());
    table.clipboard(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("1250.25\tInitial note")
        );
    });
    let after_cut = table.read().cells;
    for col in ["amount", "c-note"] {
        assert!(
            after_cut
                .get(&("r1".into(), col.into()))
                .is_none_or(|v| *v == DatabaseCellValue::Null),
            "cut must clear {col}"
        );
    }
    table.undo();
    assert_eq!(table.read().cells, before);

    // 3. Inline editing Cmd/Ctrl+A, Cmd/Ctrl+C, Cmd/Ctrl+X operate strictly on cell text.
    table.click(|hit| matches!(hit, Hit::EditCell { row_id, column_id, .. } if row_id == "r2" && column_id == "c-note"));
    table.clipboard(|cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
    // Collapsed caret copy/cut keeps clipboard and text untouched.
    table.key("c", undo_modifiers());
    table.key("x", undo_modifiers());
    table.clipboard(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("sentinel")
        );
    });
    assert_eq!(
        table.read().cells[&("r2".into(), "c-note".into())].as_str(),
        Some("Ready")
    );
    // Select all -> copy -> cut -> undo restores cell text.
    table.key("a", undo_modifiers());
    table.key("c", undo_modifiers());
    table.clipboard(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("Ready")
        );
    });
    table.key("x", undo_modifiers());
    assert_eq!(
        table.read().cells[&("r2".into(), "c-note".into())].as_str(),
        Some("")
    );
    table.update(|view, window, cx| view.replace_text_in_range(None, "Done", window, cx));
    table.key("escape", Modifiers::default());
    assert_eq!(
        table.read().cells[&("r2".into(), "c-note".into())].as_str(),
        Some("Done")
    );
}
