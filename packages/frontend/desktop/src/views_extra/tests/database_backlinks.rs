use std::collections::BTreeMap;

use affine_store::workspace_db::WorkspaceDbTableName;
use blocksuite_editor::database::parse_date_input_ms;
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue},
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{Modifiers, MouseButton};
use ui_tokens::ThemeMode;
use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

use super::Shell;
use crate::{
    DesktopAppState, DesktopRoute, DocInspectorTab, DocViewMode,
    doc_store::{DatabaseCellEdit, DesktopDocStore},
    views_extra::journals::LocalZone,
};

pub(super) const TARGET: &str = "doc-sync";
pub(super) const PARENT: &str = "doc-arch";
pub(super) const DATABASE: &str = "db-roadmap";
pub(super) const ROW: &str = "row-sync";
/// 2026-12-04 00:00 UTC.
const DUE_MS: f64 = 1_796_342_400_000.0;

fn column(id: &str, kind: &str, name: &str, data: serde_json::Value) -> DatabaseColumnSpec {
    DatabaseColumnSpec {
        id: id.into(),
        column_type: kind.into(),
        name: name.into(),
        data,
    }
}

fn roadmap_columns() -> Vec<DatabaseColumnSpec> {
    let options = |items: &[(&str, &str, &str)]| json!({"options": items.iter().map(|(id, value, color)| json!({"id": id, "value": value, "color": color})).collect::<Vec<_>>()});
    vec![
        column("col-title", "title", "Title", json!({})),
        column(
            "col-status",
            "select",
            "Status",
            options(&[
                ("opt-todo", "Todo", "var(--affine-tag-blue)"),
                ("opt-done", "Done", "var(--affine-tag-green)"),
            ]),
        ),
        column("col-phase", "select", "Phase", options(&[])),
        column(
            "col-tags",
            "multi-select",
            "Tags",
            options(&[
                ("opt-rust", "Rust", "var(--affine-tag-purple)"),
                ("opt-ui", "UI", "var(--affine-tag-orange)"),
            ]),
        ),
        column("col-estimate", "number", "Estimate", json!({})),
        column("col-done", "checkbox", "Done", json!({})),
        column("col-due", "date", "Due", json!({})),
        column("col-notes", "rich-text", "Notes", json!({})),
        column("col-url", "link", "URL", json!({})),
        column("col-progress", "progress", "Progress", json!({})),
        column("col-cover", "image", "Cover", json!({})),
    ]
}

/// Adds the `Roadmap` database to `doc`: its row `ROW` links to `TARGET` and holds a value in
/// each column, and its row `<db>-plain` has plain text only.
fn add_database(store: &mut DesktopDocStore, doc: &str, db: &str, title: &str) {
    let cells = BTreeMap::from([
        (
            "col-status".into(),
            DatabaseCellSpec::Text("opt-todo".into()),
        ),
        (
            "col-tags".into(),
            DatabaseCellSpec::MultiSelect(vec!["opt-rust".into()]),
        ),
        ("col-estimate".into(), DatabaseCellSpec::Number(3.0)),
        ("col-done".into(), DatabaseCellSpec::Bool(false)),
        ("col-due".into(), DatabaseCellSpec::Number(DUE_MS)),
        (
            "col-notes".into(),
            DatabaseCellSpec::RichText("Ship the panel".into()),
        ),
        (
            "col-url".into(),
            DatabaseCellSpec::Text("https://affine.pro".into()),
        ),
        ("col-progress".into(), DatabaseCellSpec::Integer(40)),
    ]);
    let linked = if db == DATABASE {
        ROW.to_owned()
    } else {
        format!("{db}-linked")
    };
    add_database_rows(
        store,
        doc,
        db,
        title,
        roadmap_columns(),
        BTreeMap::from([(linked.clone(), cells)]),
        (TARGET, &[linked]),
    );
}

/// Adds a database to `doc` whose `linked` rows reference `page_id`, followed by one plain row.
fn add_database_rows(
    store: &mut DesktopDocStore,
    doc: &str,
    db: &str,
    title: &str,
    columns: Vec<DatabaseColumnSpec>,
    cells: BTreeMap<String, BTreeMap<String, DatabaseCellSpec>>,
    (page_id, linked): (&str, &[String]),
) {
    let entry = store.docs.get_mut(doc).unwrap();
    let note = entry.note_id.clone();
    let mut reference = AHashMap::default();
    reference.insert("type".to_owned(), Any::String("LinkedPage".into()));
    reference.insert("pageId".to_owned(), Any::String(page_id.into()));
    let format = BTreeMap::from([("reference".to_owned(), Any::Object(Box::new(reference)))]);
    let (db, title, plain) = (db.to_owned(), title.to_owned(), format!("{db}-plain"));
    let linked = linked.to_vec();
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, move |page| {
            page.add_block(
                &db,
                BlockSpec::Database(DatabaseSpec {
                    title: title.clone(),
                    columns: columns.clone(),
                    views: vec![DatabaseViewSpec {
                        id: "view-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({"columns": []}),
                    }],
                    cells: cells.clone(),
                }),
                Some(&note),
                None,
                101,
            )?;
            for row in linked.iter().chain([&plain]) {
                page.add_block(
                    row,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&db),
                    None,
                    102,
                )?;
                let (text, format) = if row == &plain {
                    ("Plain row", None)
                } else {
                    (" ", Some(format.clone()))
                };
                page.inner_mut().text_apply_delta(
                    &TypeTarget::Path(TypePath::root("blocks").key(row).key("prop:text")),
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(text.into()),
                        format,
                    }],
                )?;
            }
            Ok(())
        })
        .unwrap();
    entry.refresh_snapshot();
    store.index_doc_links(doc);
}

pub(super) fn backlink_state(theme: ThemeMode) -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
    add_database(&mut state.store, PARENT, DATABASE, "Roadmap");
    let trashed = state.store.trashed_docs()[0].id.clone();
    add_database(&mut state.store, &trashed, "db-trashed", "Archive");
    state
}

pub(super) fn cell(store: &DesktopDocStore, column: &str) -> DatabaseCellValue {
    let snapshot = &store.get_doc(PARENT).unwrap().snapshot();
    let Some(BlockContent::Database(data)) = snapshot.block(DATABASE).map(|node| &node.content)
    else {
        panic!("missing database");
    };
    data.cells
        .get(&(ROW.to_owned(), column.to_owned()))
        .cloned()
        .unwrap_or(DatabaseCellValue::Null)
}

#[test]
fn database_backlinks_list_only_linked_rows_of_live_documents_with_sorted_cells() {
    let mut state = backlink_state(ThemeMode::Light);
    let store = &mut state.store;
    let rows = store.database_backlinks(TARGET);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(
        (
            row.doc_id.as_str(),
            row.database_id.as_str(),
            row.row_id.as_str()
        ),
        (PARENT, DATABASE, ROW)
    );
    assert_eq!(row.database_name, "Roadmap");
    let title = store.get_doc(PARENT).unwrap().meta.title.clone();
    assert_eq!(row.doc_title, title);
    let names: Vec<_> = row
        .cells
        .iter()
        .map(|(column, _)| column.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Done", "Due", "Estimate", "Notes", "Phase", "Progress", "Status", "Tags", "URL"
        ]
    );
    for doc in [PARENT, "doc-board"] {
        assert!(store.database_backlinks(doc).is_empty(), "{doc}");
    }
}

#[test]
fn database_backlinks_match_references_with_a_query_or_fragment_after_the_document() {
    for suffix in ["?blockIds=p-focus", "#p-focus"] {
        let mut state = backlink_state(ThemeMode::Light);
        add_database_rows(
            &mut state.store,
            PARENT,
            "db-anchor",
            "Anchors",
            roadmap_columns(),
            BTreeMap::new(),
            (&format!("{TARGET}{suffix}"), &["anchor-row".into()]),
        );
        let rows: Vec<_> = (state.store.database_backlinks(TARGET).into_iter())
            .map(|row| format!("{}/{}/{}", row.doc_id, row.database_id, row.row_id))
            .collect();
        assert_eq!(
            rows,
            [
                format!("{PARENT}/db-anchor/anchor-row"),
                format!("{PARENT}/{DATABASE}/{ROW}"),
            ],
            "{suffix}"
        );
        state.open_doc_in_active_pane(TARGET);
        state.inspector_tab = Some(DocInspectorTab::Info);
        let app = Shell::with_state(1280, state);
        for row in &rows {
            assert!(
                app.contains(&format!("desktop.inspector.database.{row}")),
                "{suffix} {row}"
            );
        }
    }
}

#[test]
fn database_backlinks_limit_candidates_before_sorting_and_filtering_templates() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let store = &mut state.store;
    let many: Vec<String> = (0..99).map(|i| format!("zeta-{i:03}")).collect();
    add_database_rows(
        store,
        PARENT,
        "db-zeta",
        "Zeta",
        roadmap_columns(),
        BTreeMap::new(),
        (TARGET, &many),
    );
    add_database_rows(
        store,
        "doc-board",
        "db-alpha",
        "Alpha",
        roadmap_columns(),
        BTreeMap::new(),
        (TARGET, &["alpha-0".into()]),
    );
    add_database_rows(
        store,
        "doc-journal-today",
        "db-beta",
        "Beta",
        roadmap_columns(),
        BTreeMap::new(),
        (TARGET, &["beta-0".into()]),
    );
    let rows = store.database_backlinks(TARGET);
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0].database_name, "Alpha");
    assert_eq!(rows[1].row_id, "zeta-000");
    assert_eq!(rows.last().map(|row| row.row_id.as_str()), Some("zeta-098"));

    let db = store.directory.db_mut();
    let template = [("isTemplate", Some(json!(true)))];
    if db
        .patch_db_row_fields(WorkspaceDbTableName::DocProperties, "doc-board", &template)
        .unwrap()
        .is_none()
    {
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-board", "isTemplate": true}),
        )
        .unwrap();
    }
    let rows = store.database_backlinks(TARGET);
    assert_eq!(rows.len(), 99);
    assert!(rows.iter().all(|row| row.database_name == "Zeta"));
}

#[test]
fn database_backlinks_keep_discovery_order_for_equal_database_names() {
    for names in [["Å", "A\u{030a}"], ["A\u{030a}", "Å"]] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let store = &mut state.store;
        for (id, name, doc, rows) in [
            ("db-z", names[0], PARENT, &["row-z", "row-y"][..]),
            ("db-a", names[1], PARENT, &["row-b"][..]),
            ("db-board", names[0], "doc-board", &["row-a"][..]),
        ] {
            let rows: Vec<_> = rows.iter().map(|row| (*row).to_owned()).collect();
            add_database_rows(
                store,
                doc,
                id,
                name,
                roadmap_columns(),
                BTreeMap::new(),
                (TARGET, &rows),
            );
        }
        let rows = store.database_backlinks(TARGET);
        let actual: Vec<_> = rows.iter().map(|row| row.row_id.as_str()).collect();
        assert_eq!(actual, ["row-z", "row-y", "row-b", "row-a"], "{names:?}");
    }
}

#[test]
fn database_backlink_cell_edits_write_the_parent_document_in_one_undo_step() {
    let cases = [
        (
            "col-notes",
            DatabaseCellEdit::RichText("Ship the inspector panel".into()),
            "Ship the inspector panel",
        ),
        (
            "col-estimate",
            DatabaseCellEdit::Value(DatabaseCellSpec::Number(5.5)),
            "5.5",
        ),
        (
            "col-done",
            DatabaseCellEdit::Value(DatabaseCellSpec::Bool(true)),
            "true",
        ),
        (
            "col-due",
            DatabaseCellEdit::Value(DatabaseCellSpec::Null),
            "",
        ),
        (
            "col-url",
            DatabaseCellEdit::Value(DatabaseCellSpec::Text("https://example.com".into())),
            "https://example.com",
        ),
        (
            "col-progress",
            DatabaseCellEdit::Value(DatabaseCellSpec::Integer(75)),
            "75",
        ),
        (
            "col-status",
            DatabaseCellEdit::Value(DatabaseCellSpec::Text("opt-done".into())),
            "opt-done",
        ),
        (
            "col-tags",
            DatabaseCellEdit::ToggleOption("opt-ui".into()),
            "opt-rust,opt-ui",
        ),
        (
            "col-status",
            DatabaseCellEdit::DeleteOption("opt-todo".into()),
            "",
        ),
    ];
    let render = |value: &DatabaseCellValue| match value {
        DatabaseCellValue::Bool(value) => value.to_string(),
        DatabaseCellValue::MultiSelect(items) => items.join(","),
        DatabaseCellValue::Null => String::new(),
        other => other
            .as_str()
            .map(str::to_owned)
            .or_else(|| other.as_f64().map(|n| n.to_string()))
            .unwrap_or_default(),
    };
    for (column, edit, expected) in cases {
        let mut state = backlink_state(ThemeMode::Light);
        let store = &mut state.store;
        let row = store.database_backlinks(TARGET).remove(0);
        let before = cell(store, column);
        let revision = store.get_doc(PARENT).unwrap().revision;
        assert!(store.edit_database_backlink_cell(&row, column, edit, 500));
        assert_eq!(render(&cell(store, column)), expected, "{column}");
        assert!(
            store.get_doc(PARENT).unwrap().revision > revision,
            "{column}"
        );
        let entry = store.docs.get_mut(PARENT).unwrap();
        entry.try_session_mut().unwrap().undo().unwrap();
        entry.refresh_snapshot();
        assert_eq!(
            cell(store, column),
            before,
            "{column}: one undo step restores it"
        );
    }

    let mut state = backlink_state(ThemeMode::Light);
    state.store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
        "readonly.affine",
        "ws-readonly",
        0,
    ));
    let row = state.store.database_backlinks(TARGET).remove(0);
    assert!(!state.store.edit_database_backlink_cell(
        &row,
        "col-done",
        DatabaseCellEdit::Value(DatabaseCellSpec::Bool(true)),
        500
    ));
}

#[test]
fn database_backlink_option_edits_create_rename_recolor_and_delete_in_one_undo_step() {
    let options = |store: &DesktopDocStore, column: &str| {
        let snapshot = &store.get_doc(PARENT).unwrap().snapshot();
        let Some(BlockContent::Database(data)) = snapshot.block(DATABASE).map(|node| &node.content)
        else {
            panic!("missing database");
        };
        let column = data.columns.iter().find(|c| c.id == column).unwrap();
        column
            .select_options()
            .into_iter()
            .map(|option| (option.value, option.color))
            .collect::<Vec<_>>()
    };
    for (column, expected_cell) in [("col-phase", false), ("col-tags", true)] {
        let mut state = backlink_state(ThemeMode::Light);
        let store = &mut state.store;
        let row = store.database_backlinks(TARGET).remove(0);
        let before = options(store, column);
        assert!(store.edit_database_backlink_cell(
            &row,
            column,
            DatabaseCellEdit::CreateOption("Beta".into()),
            500
        ));
        let after = options(store, column);
        assert_eq!(after.len(), before.len() + 1, "{column}");
        assert_eq!(after.last().unwrap().0, "Beta", "{column}");
        let selected = cell(store, column).as_string_list();
        assert_eq!(
            selected.len(),
            if expected_cell { 2 } else { 1 },
            "{column}"
        );
        let entry = store.docs.get_mut(PARENT).unwrap();
        entry.try_session_mut().unwrap().undo().unwrap();
        entry.refresh_snapshot();
        assert_eq!(options(store, column), before, "{column}: one undo step");
    }

    let mut state = backlink_state(ThemeMode::Light);
    let store = &mut state.store;
    let row = store.database_backlinks(TARGET).remove(0);
    assert!(store.edit_database_backlink_cell(
        &row,
        "col-status",
        DatabaseCellEdit::UpdateOption {
            id: "opt-todo".into(),
            value: "Backlog".into(),
            color: "var(--affine-tag-red)".into(),
        },
        500
    ));
    assert_eq!(
        options(store, "col-status")[0],
        ("Backlog".to_owned(), "var(--affine-tag-red)".to_owned())
    );
    assert_eq!(
        cell(store, "col-status"),
        DatabaseCellValue::Text("opt-todo".into())
    );
}

pub(super) fn backlink_shell(dialog: bool) -> (&'static str, Shell) {
    let mut state = backlink_state(ThemeMode::Light);
    state.open_doc_in_active_pane(TARGET);
    state.inspector_tab = Some(DocInspectorTab::Info);
    let app = Shell::with_state(1280, state);
    let prefix = if dialog {
        app.open_page_information();
        "desktop.header.info"
    } else {
        "desktop.inspector"
    };
    app.collapse_properties_section(prefix);
    (prefix, app)
}

#[test]
fn database_backlink_sections_toggle_write_cells_and_open_the_database_from_both_entries() {
    for dialog in [false, true] {
        let (prefix, app) = backlink_shell(dialog);
        let key = format!("{PARENT}/{DATABASE}/{ROW}");
        let header = format!("{prefix}.database.{key}");
        let done = format!("{prefix}.database.{key}.cell.col-done");
        let cover = format!("{prefix}.database.{key}.cell.col-cover");
        assert!(app.contains(&header), "{prefix}");
        assert!(!app.contains(&done), "{prefix}: rows start collapsed");

        app.click(&header);
        assert!(app.contains(&done), "{prefix}");
        assert!(
            !app.contains(&cover),
            "{prefix}: unsupported columns stay hidden"
        );
        app.click(&format!("{done}.value"));
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-done"),
                DatabaseCellValue::Bool(true)
            );
        });

        app.click(&format!("{prefix}.database.{key}.cell.col-status.value"));
        let picker = format!("{prefix}.database.{key}.cell.col-status.picker");
        assert!(app.contains(&picker), "{prefix}");
        app.click(&format!(
            "{prefix}.database.{key}.cell.col-status.option.opt-done"
        ));
        assert!(
            !app.contains(&picker),
            "{prefix}: a single select closes the picker"
        );
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-status"),
                DatabaseCellValue::Text("opt-done".into())
            );
        });

        let cell_id =
            |column: &str, part: &str| format!("{prefix}.database.{key}.cell.{column}.{part}");
        app.click(&cell_id("col-due", "value"));
        let typed = "2026-12-25";
        app.input(|input| input.replace_text_in_range(Some(0..10), typed));
        app.key("enter");
        let zone = LocalZone::system();
        let local_midnight = parse_date_input_ms(typed, &|ms| zone.offset_minutes(ms));
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-due").as_i64(),
                local_midnight,
                "{prefix}"
            );
        });

        app.click(&cell_id("col-phase", "value"));
        app.click(&cell_id("col-phase", "search.0"));
        app.input(|input| input.replace_text_in_range(None, "Beta"));
        app.click(&cell_id("col-phase", "create"));
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-phase").as_string_list().len(),
                1,
                "{prefix}: the first option of an empty column is created and selected"
            );
        });

        app.click(&header);
        assert!(!app.contains(&done), "{prefix}");

        app.click(&format!("{header}.ref"));
        assert_eq!(app.route(), DesktopRoute::Doc(PARENT.into()), "{prefix}");
        if dialog {
            assert!(!app.contains("desktop.header.dialog"));
        }
    }
}

#[test]
fn database_backlink_panel_renders_nothing_without_linked_rows() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    add_database(&mut state.store, PARENT, DATABASE, "Roadmap");
    state.open_doc_in_active_pane("doc-board");
    state.inspector_tab = Some(DocInspectorTab::Info);
    let app = Shell::with_state(1280, state);
    app.update(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .keys()
                .any(|id| id.contains(".database.")),
        );
    });
}

#[test]
fn database_backlink_link_cells_edit_and_open_only_links_of_the_workspace_origin() {
    // Document links at the workspace origin, with and without a view mode, and the same
    // paths at another origin. A mode of `None` keeps the mode the document opens in.
    let edgeless = Some(DocViewMode::Edgeless);
    let page = Some(DocViewMode::Page);
    let parent = Some(PARENT);
    let origin = "https://app.affine.pro";
    let external = "https://example.org";
    let path = "/workspace/{ws}/{parent}";
    let query = "/desktop/?workspace={ws}&doc={parent}";
    let cases = [
        (origin, path, "", parent, None),
        (origin, path, "?mode=edgeless", parent, edgeless),
        ("", query, "&mode=edgeless", parent, edgeless),
        ("", path, "#notes", parent, None),
        ("", path, "?mode=edgeless#notes", parent, edgeless),
        ("", path, "?commentId=c1", parent, None),
        ("", query, "#notes", parent, None),
        ("", query, "&mode=edgeless#notes", parent, edgeless),
        ("", query, "&commentId=c1", parent, None),
        (external, path, "?commentId=c1#notes", None, None),
        ("", "/workspace/{ws}/doc-board", "", Some("doc-board"), None),
        ("", path, "?blockIds={db}&commentId=c1#notes", parent, page),
        (external, path, "", None, None),
        (external, path, "?blockIds={db}", None, None),
        (external, "/docs", "", None, None),
    ];
    const ORIGINAL_URL: &str = "https://affine.pro";
    let key = format!("{PARENT}/{DATABASE}/{ROW}");
    for dialog in [false, true] {
        let (prefix, app) = backlink_shell(dialog);
        let header = format!("{prefix}.database.{key}");
        let url = |part: &str| format!("{header}.cell.col-url.{part}");
        let initial_mode = app.update(|shell, _, _| shell.state.split.active().active_mode());
        for (index, (origin, path, suffix, opened, mode)) in cases.into_iter().enumerate() {
            if index != 0 {
                app.update(|shell, window, cx| {
                    shell.close_header_overlay(window, cx);
                    let scope = shell.state.current_scope();
                    let pane = shell.state.split.active_mut();
                    pane.push_tab(scope, DesktopRoute::Doc(TARGET.into()), initial_mode);
                    assert!(pane.close_tab(0));
                    window.blur(cx);
                    let store = &mut shell.state.store;
                    let row = store.database_backlinks(TARGET).remove(0);
                    assert!(store.edit_database_backlink_cell(
                        &row,
                        "col-url",
                        DatabaseCellEdit::Value(DatabaseCellSpec::Text(ORIGINAL_URL.into())),
                        500,
                    ));
                    cx.notify();
                });
                app.window.request_frame();
                if dialog {
                    app.open_page_information();
                }
                app.collapse_properties_section(prefix);
            }
            assert_eq!(app.route(), DesktopRoute::Doc(TARGET.into()));
            app.update(|shell, _, _| {
                assert_eq!(shell.state.split.active().active_mode(), initial_mode);
                assert_eq!(
                    cell(&shell.state.store, "col-url"),
                    DatabaseCellValue::Text(ORIGINAL_URL.into())
                );
            });
            assert!(
                !app.contains(&url("open")),
                "{prefix}: the row starts collapsed"
            );
            app.click(&header);
            assert!(app.contains(&url("open")), "{prefix}");
            app.click(&url("edit"));
            app.window.request_frame();
            let (workspace, tabs) = app.update(|shell, _, _| {
                let tabs = shell.state.split.active().tabs.len();
                (shell.state.store.active_workspace().id.clone(), tabs)
            });
            let link = format!("{origin}{path}{suffix}")
                .replace("{ws}", &workspace)
                .replace("{parent}", PARENT)
                .replace("{db}", DATABASE);
            let old = ORIGINAL_URL.encode_utf16().count();
            app.input(|input| input.replace_text_in_range(Some(0..old), &link));
            app.key("enter");
            app.update(|shell, _, _| {
                assert_eq!(
                    cell(&shell.state.store, "col-url"),
                    DatabaseCellValue::Text(link.clone()),
                    "{prefix} {link}"
                );
            });
            assert!(
                !app.contains(&url("value")),
                "{prefix}: the field closes after a commit"
            );
            app.click(&url("open"));
            let expected = opened.unwrap_or(TARGET);
            assert_eq!(
                app.route(),
                DesktopRoute::Doc(expected.into()),
                "{prefix} {link}"
            );
            app.update(|shell, _, _| {
                let pane = shell.state.split.active();
                assert_eq!(pane.tabs.len(), tabs, "{prefix} {link}");
                if let Some(mode) = mode {
                    assert_eq!(pane.active_mode(), mode, "{prefix} {link}");
                }
            });
            if dialog && opened.is_some() {
                assert!(!app.contains("desktop.header.dialog"), "{link}");
            }
        }
    }
}

#[test]
fn database_backlink_header_link_opens_the_database_with_link_modifiers() {
    let header = format!("desktop.inspector.database.{PARENT}/{DATABASE}/{ROW}.ref");
    let (_, app) = backlink_shell(false);
    let tabs = app.update(|shell, _, _| shell.state.split.active().tabs.len());
    app.press(
        &header,
        MouseButton::Left,
        Modifiers {
            control: true,
            ..Modifiers::default()
        },
    );
    app.update(|shell, _, _| {
        let pane = shell.state.split.active();
        assert_eq!(pane.tabs.len(), tabs + 1);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(PARENT.into()));
        assert_eq!(pane.active_mode(), DocViewMode::Page);
    });

    let (_, app) = backlink_shell(false);
    app.press(
        &header,
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    app.window.request_frame();
    app.update(|shell, _, cx| {
        assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(PARENT));
        assert_eq!(shell.state.peek_view.mode, Some(DocViewMode::Page));
        assert_eq!(app_route_doc(shell), Some(TARGET.to_owned()));
        assert_eq!(shell.state.peek_view.pending_selection, None);
        let peek = shell.editor_host().peek_entity().unwrap();
        assert_eq!(peek.read(cx).block_selection(), [DATABASE]);
    });
}

fn app_route_doc(shell: &crate::DesktopShellView) -> Option<String> {
    shell
        .state
        .split
        .active()
        .active_route()
        .doc_id()
        .map(str::to_owned)
}
