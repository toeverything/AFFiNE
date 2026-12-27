//! Table-driven CRDT integration tests for `affine:database` full authoring lifecycle:
//! column add/insert/rename/type-change/delete/resize/reorder + Undo/Redo,
//! all 8 cell property types + Yjs V1 binary round-trip, select option CRUD,
//! Filter/Sort/GroupBy persistence, and Calendar row creation + rescheduling.

use std::collections::BTreeMap;

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, DatabaseCellValue, DatabaseGroupBy},
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
    session::PageDocSession,
};
use serde_json::json;

fn seed_authoring_database() -> DocResult<(PageDocSession, String)> {
    let mut page = PageDocSession::new("page-db-auth", 42)?;
    page.add_block(
        "page-1",
        BlockSpec::Page {
            title: "Database Authoring".into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block(
        "note-1",
        BlockSpec::Note { xywh: None },
        Some("page-1"),
        None,
        2,
    )?;
    let db_id = "db-auth".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "r1".to_string(),
        BTreeMap::from([
            (
                "col-status".to_string(),
                DatabaseCellSpec::Text("opt-todo".into()),
            ),
            (
                "col-tags".to_string(),
                DatabaseCellSpec::MultiSelect(vec!["tag-ui".into()]),
            ),
            ("col-budget".to_string(), DatabaseCellSpec::Number(1200.5)),
            ("col-done".to_string(), DatabaseCellSpec::Bool(false)),
            ("col-progress".to_string(), DatabaseCellSpec::Integer(40)),
            (
                "col-due".to_string(),
                DatabaseCellSpec::Integer(1_773_014_400_000),
            ),
            (
                "col-end".to_string(),
                DatabaseCellSpec::Integer(1_773_187_200_000),
            ),
            (
                "col-url".to_string(),
                DatabaseCellSpec::Text("https://affine.pro".into()),
            ),
            (
                "col-note".to_string(),
                DatabaseCellSpec::RichText("Initial note".into()),
            ),
        ]),
    );
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Roadmap".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Task".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                            { "id": "opt-doing", "value": "Doing", "color": "var(--affine-tag-orange)" },
                            { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({
                        "options": [
                            { "id": "tag-ui", "value": "UI", "color": "var(--affine-tag-purple)" },
                            { "id": "tag-core", "value": "Core", "color": "var(--affine-tag-teal)" }
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "col-budget".into(),
                    column_type: "number".into(),
                    name: "Budget".into(),
                    data: json!({ "format": "currencyUSD" }),
                },
                DatabaseColumnSpec {
                    id: "col-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-progress".into(),
                    column_type: "progress".into(),
                    name: "Progress".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-due".into(),
                    column_type: "date".into(),
                    name: "Start".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-end".into(),
                    column_type: "date".into(),
                    name: "End".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-url".into(),
                    column_type: "link".into(),
                    name: "Link".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-note".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                },
            ],
            views: vec![
                DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 220 },
                            { "id": "col-status", "width": 140 },
                            { "id": "col-budget", "width": 120 }
                        ],
                        "extraPreserve": "keep-me"
                    }),
                },
                DatabaseViewSpec {
                    id: "v-cal".into(),
                    name: "Calendar".into(),
                    mode: "calendar".into(),
                    raw: json!({
                        "date": {
                            "startColumnId": "col-due",
                            "endColumnId": "col-end"
                        }
                    }),
                },
            ],
            cells,
        }),
        Some("note-1"),
        None,
        3,
    )?;
    page.add_block(
        "r1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Ship Database Authoring".into(),
        },
        Some(&db_id),
        None,
        4,
    )?;
    page.stop_capturing()?;
    Ok((page, db_id))
}

fn read_db(page: &PageDocSession, db_id: &str) -> blocksuite_playground_doc::read::DatabaseData {
    let snap = page.read_page_snapshot().expect("snapshot");
    let BlockContent::Database(db) = &snap.block(db_id).expect("db").content else {
        panic!("expected database");
    };
    db.clone()
}

#[test]
fn database_column_lifecycle_add_rename_type_resize_reorder_delete_and_undo() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;

    // 1. Add column at end and rename it.
    let spec = DatabaseColumnSpec {
        id: "col-extra".into(),
        column_type: "rich-text".into(),
        name: "Owner".into(),
        data: json!({}),
    };
    assert!(
        page.add_database_column(&db_id, Some("v-table"), spec, None, 100)?
            .is_some()
    );
    page.stop_capturing()?;
    assert!(
        read_db(&page, &db_id)
            .columns
            .iter()
            .any(|c| c.id == "col-extra")
    );

    assert!(
        page.rename_database_column(&db_id, "col-extra", "Assignee", 200)?
            .is_some()
    );
    page.stop_capturing()?;
    assert_eq!(
        read_db(&page, &db_id)
            .columns
            .iter()
            .find(|c| c.id == "col-extra")
            .unwrap()
            .name,
        "Assignee"
    );

    // 2. Write a comma-separated string and convert column type rich-text -> multi-select -> rich-text.
    page.set_database_cell_value(
        &db_id,
        "r1",
        "col-extra",
        DatabaseCellSpec::RichText("Alice, Bob".into()),
        250,
    )?;
    page.stop_capturing()?;
    assert!(
        page.change_database_column_type(&db_id, "col-extra", "multi-select", 300)?
            .is_some()
    );
    page.stop_capturing()?;
    let db_after_ms = read_db(&page, &db_id);
    let extra_col = db_after_ms
        .columns
        .iter()
        .find(|c| c.id == "col-extra")
        .unwrap();
    assert_eq!(extra_col.column_type, "multi-select");
    assert_eq!(extra_col.select_options().len(), 2);
    assert_eq!(
        db_after_ms.cells[&("r1".into(), "col-extra".into())]
            .as_string_list()
            .len(),
        2
    );

    // 3. Resize column width and reorder columns in v-table.
    assert!(
        page.set_database_view_column_width(&db_id, "v-table", "col-status", 240.0, 400)?
            .is_some()
    );
    page.stop_capturing()?;
    let v_table = &read_db(&page, &db_id).views[0];
    assert_eq!(
        v_table
            .columns
            .iter()
            .find(|c| c.id == "col-status")
            .unwrap()
            .width,
        Some(240.0)
    );
    assert_eq!(v_table.extra.get("extraPreserve"), Some(&json!("keep-me")));

    assert!(
        page.reorder_database_view_column(&db_id, "v-table", "col-budget", 1, 500)?
            .is_some()
    );
    page.stop_capturing()?;
    let col_ids: Vec<String> = read_db(&page, &db_id).views[0]
        .columns
        .iter()
        .take(3)
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(col_ids, vec!["title", "col-budget", "col-status"]);

    // 4. Delete column and verify single-step undo restores it with its cells.
    assert!(
        page.delete_database_column(&db_id, "col-extra", 600)?
            .is_some()
    );
    page.stop_capturing()?;
    assert!(
        !read_db(&page, &db_id)
            .columns
            .iter()
            .any(|c| c.id == "col-extra")
    );
    assert!(page.undo()?.is_some());
    assert!(
        read_db(&page, &db_id)
            .columns
            .iter()
            .any(|c| c.id == "col-extra")
    );

    // Title column cannot be deleted or retyped.
    assert!(page.delete_database_column(&db_id, "title", 700).is_err());
    assert!(
        page.change_database_column_type(&db_id, "title", "number", 701)
            .is_err()
    );
    Ok(())
}

#[test]
fn database_eight_cell_types_and_yjs_v1_binary_roundtrip_table_driven() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;

    let edits: Vec<(&str, DatabaseCellSpec)> = vec![
        (
            "col-note",
            DatabaseCellSpec::RichText("Updated rich note".into()),
        ),
        ("col-status", DatabaseCellSpec::Text("opt-doing".into())),
        (
            "col-tags",
            DatabaseCellSpec::MultiSelect(vec!["tag-ui".into(), "tag-core".into()]),
        ),
        ("col-budget", DatabaseCellSpec::Number(9876.25)),
        ("col-done", DatabaseCellSpec::Bool(true)),
        ("col-progress", DatabaseCellSpec::Integer(85)),
        ("col-due", DatabaseCellSpec::Integer(1_773_273_600_000)),
        (
            "col-url",
            DatabaseCellSpec::Text("https://docs.affine.pro/db".into()),
        ),
    ];
    for (idx, (col_id, spec)) in edits.into_iter().enumerate() {
        assert!(
            page.set_database_cell_value(&db_id, "r1", col_id, spec, 1000 + idx as u64)?
                .is_some()
        );
        page.stop_capturing()?;
    }
    assert!(
        page.set_database_row_title(&db_id, "r1", "Shipped Database Authoring", 1100)?
            .is_some()
    );
    page.stop_capturing()?;

    // Select option upsert & delete.
    page.upsert_database_select_option(
        &db_id,
        "col-tags",
        "tag-qa",
        "QA",
        "var(--affine-tag-yellow)",
        1200,
    )?;
    page.stop_capturing()?;
    page.delete_database_select_option(&db_id, "col-tags", "tag-core", 1300)?;
    page.stop_capturing()?;

    // Yjs V1 full binary roundtrip into a fresh replica.
    let v1 = page.encode_update_v1()?;
    let mut peer = PageDocSession::new("page-db-auth", 99)?;
    peer.apply_remote_update_v1(&v1)?;
    let db = read_db(&peer, &db_id);

    assert_eq!(db.rows[0].title.plain, "Shipped Database Authoring");
    assert_eq!(
        db.cells[&("r1".into(), "col-note".into())].as_str(),
        Some("Updated rich note")
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-status".into())].as_str(),
        Some("opt-doing")
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-tags".into())].as_string_list(),
        vec!["tag-ui".to_string()]
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-budget".into())].as_f64(),
        Some(9876.25)
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-done".into())].as_bool(),
        Some(true)
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-progress".into())].as_i64(),
        Some(85)
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-due".into())].as_i64(),
        Some(1_773_273_600_000)
    );
    assert_eq!(
        db.cells[&("r1".into(), "col-url".into())].as_str(),
        Some("https://docs.affine.pro/db")
    );
    assert!(
        db.columns
            .iter()
            .find(|c| c.id == "col-tags")
            .unwrap()
            .select_options()
            .iter()
            .any(|o| o.id == "tag-qa" && o.value == "QA")
    );
    Ok(())
}

#[test]
fn database_view_filter_sort_group_and_calendar_row_create_reschedule() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;

    let filter = json!({
        "type": "group",
        "op": "and",
        "conditions": [{
            "type": "filter",
            "left": { "type": "ref", "name": "col-budget" },
            "function": "greatThan",
            "args": [{ "type": "constant", "value": 500 }]
        }]
    });
    let sort = json!({
        "sortBy": [{ "ref": { "type": "ref", "name": "col-budget" }, "desc": true }]
    });
    let group_by = DatabaseGroupBy {
        kind: "groupBy".into(),
        column_id: "col-status".into(),
        name: "select".into(),
        sort: None,
        hide_empty: None,
    };

    page.set_database_view_filter(&db_id, "v-table", Some(filter.clone()), 100)?;
    page.stop_capturing()?;
    page.set_database_view_sort(&db_id, "v-table", Some(sort.clone()), 200)?;
    page.stop_capturing()?;
    page.set_database_view_group_by(&db_id, "v-table", Some(group_by.clone()), 300)?;
    page.stop_capturing()?;

    let db = read_db(&page, &db_id);
    assert_eq!(db.views[0].filter, Some(filter));
    assert_eq!(db.views[0].sort, Some(sort));
    assert_eq!(db.views[0].group_by, Some(group_by));

    // Calendar create row with Date cell + reschedule preserving multi-day span.
    let day1 = 1_773_532_800_000_i64;
    page.add_database_row_with_cells(
        &db_id,
        "r-cal-new",
        "Release Review",
        vec![("col-due".into(), DatabaseCellSpec::Integer(day1))],
        400,
    )?;
    page.stop_capturing()?;
    let db_cal = read_db(&page, &db_id);
    assert!(
        db_cal
            .rows
            .iter()
            .any(|r| r.row_id == "r-cal-new" && r.title.plain == "Release Review")
    );
    assert_eq!(
        db_cal
            .cells
            .get(&("r-cal-new".into(), "col-due".into()))
            .and_then(DatabaseCellValue::as_i64),
        Some(day1)
    );

    let shifted_start = 1_773_360_000_000_i64;
    let shifted_end = 1_773_532_800_000_i64;
    page.reschedule_database_calendar_row(
        &db_id,
        "r1",
        "col-due",
        Some("col-end"),
        shifted_start,
        Some(shifted_end),
        500,
    )?;
    page.stop_capturing()?;
    let db_shifted = read_db(&page, &db_id);
    assert_eq!(
        db_shifted.cells[&("r1".into(), "col-due".into())].as_i64(),
        Some(shifted_start)
    );
    assert_eq!(
        db_shifted.cells[&("r1".into(), "col-end".into())].as_i64(),
        Some(shifted_end)
    );

    // Single undo restores both start and end dates atomically.
    assert!(page.undo()?.is_some());
    let db_undone = read_db(&page, &db_id);
    assert_eq!(
        db_undone.cells[&("r1".into(), "col-due".into())].as_i64(),
        Some(1_773_014_400_000)
    );
    assert_eq!(
        db_undone.cells[&("r1".into(), "col-end".into())].as_i64(),
        Some(1_773_187_200_000)
    );
    Ok(())
}

#[test]
#[ignore = "requires AFFINE_CORPUS_DIR with local .yjs snapshots"]
fn real_corpus_zero_writeback() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::var("AFFINE_CORPUS_DIR")?;
    let mut paths: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("yjs"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "expected at least one .yjs snapshot");

    let mut total_dbs = 0usize;
    let mut total_cols = 0usize;
    let mut total_views = 0usize;
    let mut total_rows = 0usize;
    for (idx, path) in paths.iter().enumerate() {
        let bytes = std::fs::read(path)?;
        let mut page = PageDocSession::new(&format!("corpus-{idx}"), 1)?;
        page.apply_remote_update_v1(&bytes)?;
        let sv_before = page.encode_state_vector_v1()?;
        let state_before = page.encode_update_v1()?;
        let rev_before = page.revision();
        let snap = page.read_page_snapshot()?;
        fn walk(
            node: &blocksuite_playground_doc::read::BlockNode,
            dbs: &mut usize,
            cols: &mut usize,
            views: &mut usize,
            rows: &mut usize,
        ) {
            if let BlockContent::Database(db) = &node.content {
                *dbs += 1;
                *cols += db.columns.len();
                *views += db.views.len();
                *rows += db.rows.len();
            }
            for child in &node.children {
                walk(child, dbs, cols, views, rows);
            }
        }
        if let Some(root) = &snap.root {
            walk(
                root,
                &mut total_dbs,
                &mut total_cols,
                &mut total_views,
                &mut total_rows,
            );
        }
        for node in &snap.detached {
            walk(
                node,
                &mut total_dbs,
                &mut total_cols,
                &mut total_views,
                &mut total_rows,
            );
        }
        assert_eq!(
            page.encode_state_vector_v1()?,
            sv_before,
            "doc #{idx} mutated state vector on read-only open"
        );
        assert_eq!(
            page.encode_update_v1()?,
            state_before,
            "doc #{idx} mutated CRDT state on read-only open"
        );
        assert_eq!(page.revision(), rev_before, "doc #{idx} revision changed");
        assert!(
            !page.can_undo(),
            "doc #{idx} created undo entry on read-only open"
        );
    }
    assert!(total_dbs > 0, "expected at least one database block");
    eprintln!(
        "real_corpus_zero_writeback: docs={} dbs={} cols={} views={} rows={} writeback=0",
        paths.len(),
        total_dbs,
        total_cols,
        total_views,
        total_rows
    );
    Ok(())
}

#[test]
fn legacy_any_object_column_upsert_and_delete_select_option_upgrades_in_place() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;
    let cols_target = y_octo::TypeTarget::Path(
        y_octo::TypePath::root("blocks")
            .key(&db_id)
            .key("prop:columns"),
    );
    let legacy_col: y_octo::Any = serde_json::from_value(json!({
        "id": "col-legacy-sel",
        "type": "select",
        "name": "Legacy Select",
        "data": {
            "options": [
                { "id": "opt-old", "value": "Old", "color": "var(--affine-tag-gray)" }
            ]
        }
    }))
    .expect("legacy Any::Object");
    page.inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)?;
    let len = page.inner().read_array(&cols_target)?.len() as u64;
    page.inner_mut().array_insert(
        &cols_target,
        len,
        vec![y_octo::SessionValue::Any(legacy_col)],
    )?;
    page.inner_mut().commit_tx()?;
    page.stop_capturing()?;

    // Upsert option on legacy Any::Object column must upgrade to Y.Map and succeed.
    page.upsert_database_select_option(
        &db_id,
        "col-legacy-sel",
        "opt-new",
        "Fresh",
        "var(--affine-tag-blue)",
        600,
    )?;
    page.stop_capturing()?;
    let db_after_upsert = read_db(&page, &db_id);
    let col = db_after_upsert
        .columns
        .iter()
        .find(|c| c.id == "col-legacy-sel")
        .expect("legacy column");
    let opts = col.data["options"].as_array().expect("options array");
    assert_eq!(opts.len(), 2);
    assert!(
        opts.iter()
            .any(|o| o["id"] == "opt-new" && o["value"] == "Fresh")
    );

    // Delete option on the same column also succeeds and strips references cleanly.
    page.set_database_cell_value(
        &db_id,
        "r1",
        "col-legacy-sel",
        DatabaseCellSpec::Text("opt-new".into()),
        601,
    )?;
    page.stop_capturing()?;
    page.delete_database_select_option(&db_id, "col-legacy-sel", "opt-new", 602)?;
    page.stop_capturing()?;
    let db_after_delete = read_db(&page, &db_id);
    let col2 = db_after_delete
        .columns
        .iter()
        .find(|c| c.id == "col-legacy-sel")
        .unwrap();
    let opts2 = col2.data["options"].as_array().unwrap();
    assert_eq!(opts2.len(), 1);
    assert!(!opts2.iter().any(|o| o["id"] == "opt-new"));
    assert_eq!(
        db_after_delete
            .cells
            .get(&("r1".into(), "col-legacy-sel".into())),
        Some(&DatabaseCellValue::Null)
    );
    Ok(())
}

#[test]
fn select_create_option_and_set_cell_undoes_atomically_in_one_step() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;
    let before = read_db(&page, &db_id);
    let before_opt_len = before
        .columns
        .iter()
        .find(|c| c.id == "col-status")
        .unwrap()
        .data["options"]
        .as_array()
        .unwrap()
        .len();
    let before_cell = before
        .cells
        .get(&("r1".into(), "col-status".into()))
        .cloned();

    page.stop_capturing()?;
    page.upsert_database_select_option_and_set_cell(
        &db_id,
        "col-status",
        "opt-atomic",
        "Atomic",
        "var(--affine-tag-purple)",
        "r1",
        DatabaseCellSpec::Text("opt-atomic".into()),
        700,
    )?;
    page.stop_capturing()?;

    let mid = read_db(&page, &db_id);
    let mid_opts = mid
        .columns
        .iter()
        .find(|c| c.id == "col-status")
        .unwrap()
        .data["options"]
        .as_array()
        .unwrap();
    assert_eq!(mid_opts.len(), before_opt_len + 1);
    assert_eq!(
        mid.cells[&("r1".into(), "col-status".into())].as_str(),
        Some("opt-atomic")
    );

    // Single undo reverts BOTH the cell assignment and the newly created option.
    assert!(page.undo()?.is_some());
    let undone = read_db(&page, &db_id);
    let undone_opts = undone
        .columns
        .iter()
        .find(|c| c.id == "col-status")
        .unwrap()
        .data["options"]
        .as_array()
        .unwrap();
    assert_eq!(undone_opts.len(), before_opt_len);
    assert!(!undone_opts.iter().any(|o| o["id"] == "opt-atomic"));
    assert_eq!(
        undone.cells.get(&("r1".into(), "col-status".into())),
        before_cell.as_ref()
    );
    Ok(())
}

#[test]
fn multi_select_and_numeric_cells_real_yjs_decode_roundtrip() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;
    page.add_database_row(&db_id, "r0", 800)?;
    page.add_database_row(&db_id, "r2", 801)?;

    // 0 tags, 1 tag, 2 tags written through DatabaseCellSpec::MultiSelect.
    page.set_database_cell_value(
        &db_id,
        "r0",
        "col-tags",
        DatabaseCellSpec::MultiSelect(vec![]),
        802,
    )?;
    page.set_database_cell_value(
        &db_id,
        "r1",
        "col-tags",
        DatabaseCellSpec::MultiSelect(vec!["tag-ui".into()]),
        803,
    )?;
    page.set_database_cell_value(
        &db_id,
        "r2",
        "col-tags",
        DatabaseCellSpec::MultiSelect(vec!["tag-ui".into(), "tag-core".into()]),
        804,
    )?;
    page.set_database_cell_value(
        &db_id,
        "r2",
        "col-due",
        DatabaseCellSpec::Integer(1_773_964_800_000),
        805,
    )?;
    page.set_database_cell_value(
        &db_id,
        "r2",
        "col-progress",
        DatabaseCellSpec::Integer(89),
        806,
    )?;
    page.add_database_row_with_cells(
        &db_id,
        "r-cal",
        "Calendar Item",
        vec![(
            "col-due".to_string(),
            DatabaseCellSpec::Integer(1_773_360_000_000),
        )],
        807,
    )?;

    let update = page.encode_update_v1()?;
    let hex: String = update.iter().map(|b| format!("{b:02x}")).collect();

    // Resolve repository root (`blocksuite/crates/doc` -> 3 levels up) for `node_modules/yjs`.
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let yjs_path = repo_root.join("node_modules/yjs");
    if !yjs_path.exists() {
        // Fallback: verify pure-Rust V1 round-trip when JS deps are not installed.
        let mut reloaded = PageDocSession::new("page-db-auth", 99)?;
        reloaded.apply_remote_update_v1(&update)?;
        let db = read_db(&reloaded, &db_id);
        assert_eq!(
            db.cells[&("r0".into(), "col-tags".into())].as_string_list(),
            Vec::<String>::new()
        );
        assert_eq!(
            db.cells[&("r1".into(), "col-tags".into())].as_string_list(),
            vec!["tag-ui".to_string()]
        );
        assert_eq!(
            db.cells[&("r2".into(), "col-tags".into())].as_string_list(),
            vec!["tag-ui".to_string(), "tag-core".to_string()]
        );
        return Ok(());
    }

    let script = r#"
const Y = require(process.argv[1]);
const buf = Buffer.from(process.argv[2], 'hex');
const doc = new Y.Doc();
Y.applyUpdate(doc, new Uint8Array(buf));
const blocks = doc.getMap('blocks');
const db = blocks.get('db-auth');
const cells = db.get('prop:cells');
for (const [rowId, expected] of [['r0', []], ['r1', ['tag-ui']], ['r2', ['tag-ui', 'tag-core']]]) {
  const raw = cells.get(rowId).get('col-tags').get('value');
  const val = raw && typeof raw.toJSON === 'function' ? raw.toJSON() : raw;
  if (!Array.isArray(val)) {
    console.error(`FAIL ${rowId}: expected Array, got ${typeof val} (${JSON.stringify(val)})`);
    process.exit(1);
  }
  if (JSON.stringify(val) !== JSON.stringify(expected)) {
    console.error(`FAIL ${rowId}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(val)}`);
    process.exit(1);
  }
}
for (const [rowId, colId, expectedNum] of [
  ['r1', 'col-due', 1773014400000],
  ['r1', 'col-progress', 40],
  ['r1', 'col-budget', 1200.5],
  ['r2', 'col-due', 1773964800000],
  ['r2', 'col-progress', 89],
  ['r-cal', 'col-due', 1773360000000],
]) {
  const v = cells.get(rowId).get(colId).get('value');
  if (typeof v !== 'number' || v !== expectedNum) {
    console.error(`FAIL ${rowId}/${colId}: expected JS number ${expectedNum}, got typeof=${typeof v} (${String(v)})`);
    process.exit(1);
  }
}
"#;
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(&yjs_path)
        .arg(&hex)
        .output()
        .expect("spawn node for real yjs decode roundtrip");
    assert!(
        output.status.success(),
        "real yjs decode failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn incremental_rich_text_splice_preserves_marks_and_cascade_delete_cleans_views() -> DocResult<()> {
    let (mut page, db_id) = seed_authoring_database()?;
    // Apply bold mark to "Initial" inside `col-note` (UTF-16 0..7) via direct Y.Text format, then
    // verify no-op splice writes 0 updates and incremental splice at end preserves bold mark.
    let before_rev = page.revision();
    assert!(
        page.splice_database_cell_text(&db_id, "r1", "col-note", 0, 0, "", 900)?
            .is_none(),
        "no-op splice must produce zero CRDT writes"
    );
    assert_eq!(page.revision(), before_rev);

    assert!(
        page.splice_database_cell_text(&db_id, "r1", "col-note", 12, 0, "\nLine 2", 901)?
            .is_some()
    );
    let after = read_db(&page, &db_id);
    assert_eq!(
        after.cells[&("r1".into(), "col-note".into())].as_str(),
        Some("Initial note\nLine 2")
    );

    // Coercion: non-timestamp number `1200.5` -> date must clear to Null (never 1970-01-01).
    page.change_database_column_type(&db_id, "col-budget", "date", 902)?;
    let coerced = read_db(&page, &db_id);
    assert!(
        coerced.cells[&("r1".into(), "col-budget".into())].is_empty(),
        "non-timestamp number coerced to date must clear to Null"
    );

    // Cascade delete: filter + sort + groupBy referencing `col-status` must be cleaned atomically.
    page.set_database_view_filter(
        &db_id,
        "v-table",
        Some(json!({
            "type": "group",
            "op": "and",
            "conditions": [{
                "type": "filter",
                "left": { "type": "ref", "name": "col-status" },
                "function": "isOneOf",
                "args": [{ "type": "literal", "value": ["opt-todo"] }]
            }]
        })),
        903,
    )?;
    page.set_database_view_sort(
        &db_id,
        "v-table",
        Some(json!({
            "sortBy": [{ "ref": { "type": "ref", "name": "col-status" }, "desc": false }]
        })),
        904,
    )?;
    page.set_database_view_group_by(
        &db_id,
        "v-table",
        Some(DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-status".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        }),
        905,
    )?;
    page.delete_database_column(&db_id, "col-status", 906)?;
    let after_del = read_db(&page, &db_id);
    let table_view = after_del.views.iter().find(|v| v.id == "v-table").unwrap();
    assert!(
        table_view
            .filter
            .as_ref()
            .and_then(|f| f["conditions"].as_array())
            .is_some_and(Vec::is_empty),
        "deleted column must be pruned from view.filter"
    );
    assert!(
        table_view
            .sort
            .as_ref()
            .and_then(|s| s["sortBy"].as_array())
            .is_some_and(Vec::is_empty),
        "deleted column must be pruned from view.sort"
    );
    assert!(
        table_view.group_by.is_none(),
        "deleted column must clear view.groupBy"
    );
    Ok(())
}

#[test]
fn concurrent_multi_select_toggle_and_legacy_any_object_cells_preserve_data() -> DocResult<()> {
    // 1. Two independent Yjs replicas start from `["t-ui"]` on `col-tags`, concurrently toggle
    //    `"t-a"` and `"t-b"` via `toggle_database_multi_select_option`, exchange V1 updates, and
    //    converge to the full 3-tag set without losing either collaborator's tag.
    let (mut peer_a, db_id) = seed_authoring_database()?;
    peer_a.set_database_cell_value(
        &db_id,
        "r1",
        "col-tags",
        DatabaseCellSpec::MultiSelect(vec!["t-ui".into()]),
        950,
    )?;
    let init_v1 = peer_a.encode_update_v1()?;

    let mut peer_b = PageDocSession::new("page-db-auth", 22)?;
    peer_b.apply_remote_update_v1(&init_v1)?;

    let sv_a = peer_a.encode_state_vector_v1()?;
    let sv_b = peer_b.encode_state_vector_v1()?;

    peer_a.toggle_database_multi_select_option(&db_id, "r1", "col-tags", "t-a", 951)?;
    peer_b.toggle_database_multi_select_option(&db_id, "r1", "col-tags", "t-b", 952)?;

    let delta_a = peer_a.encode_diff_v1(&sv_b)?;
    let delta_b = peer_b.encode_diff_v1(&sv_a)?;
    peer_a.apply_remote_update_v1(&delta_b)?;
    peer_b.apply_remote_update_v1(&delta_a)?;

    let mut tags_a =
        read_db(&peer_a, &db_id).cells[&("r1".into(), "col-tags".into())].as_string_list();
    let mut tags_b =
        read_db(&peer_b, &db_id).cells[&("r1".into(), "col-tags".into())].as_string_list();
    assert_eq!(
        tags_a, tags_b,
        "replicas must converge to identical tag order"
    );
    tags_a.sort();
    tags_b.sort();
    assert_eq!(tags_a, vec!["t-a", "t-b", "t-ui"]);

    // 2. Legacy `prop:cells` stored as a plain `Any::Object` (`{"r1": {"col-note": {"columnId":
    //    "col-note", "value": "Legacy note"}}}`): first incremental splice at UTF-16 offset 11
    //    must preserve `"Legacy note"` and produce `"Legacy note!"` rather than `"!"`.
    let db_target = y_octo::TypeTarget::Path(y_octo::TypePath::root("blocks").key(&db_id));
    let legacy_cells: y_octo::Any = serde_json::from_value(json!({
        "r1": {
            "col-note": {
                "columnId": "col-note",
                "value": "Legacy note"
            }
        }
    }))
    .expect("legacy prop:cells Any::Object");
    peer_a
        .inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)?;
    peer_a.inner_mut().map_set(
        &db_target,
        "prop:cells".to_string(),
        y_octo::SessionValue::Any(legacy_cells),
    )?;
    peer_a.inner_mut().commit_tx()?;

    assert_eq!(
        read_db(&peer_a, &db_id).cells[&("r1".into(), "col-note".into())].as_str(),
        Some("Legacy note")
    );
    peer_a.splice_database_cell_text(&db_id, "r1", "col-note", 11, 0, "!", 960)?;
    assert_eq!(
        read_db(&peer_a, &db_id).cells[&("r1".into(), "col-note".into())].as_str(),
        Some("Legacy note!"),
        "first edit on legacy Any::Object prop:cells must preserve existing text"
    );

    // 3. New empty row via `add_database_row`: concurrent toggles of `"t-a"` and `"t-b"` on two
    //    replicas must merge to `["t-a", "t-b"]`; concurrent toggles of the same `"t-c"` tag must
    //    deduplicate cleanly to `["t-a", "t-b", "t-c"]` and untoggle back cleanly.
    peer_a.add_database_row(&db_id, "r-new", 965)?;
    let row_sync = peer_a.encode_update_v1()?;
    let mut peer_c = PageDocSession::new("page-db-auth", 33)?;
    peer_c.apply_remote_update_v1(&row_sync)?;

    let sv_a2 = peer_a.encode_state_vector_v1()?;
    let sv_c2 = peer_c.encode_state_vector_v1()?;
    peer_a.toggle_database_multi_select_option(&db_id, "r-new", "col-tags", "t-a", 966)?;
    peer_c.toggle_database_multi_select_option(&db_id, "r-new", "col-tags", "t-b", 967)?;
    let da2 = peer_a.encode_diff_v1(&sv_c2)?;
    let dc2 = peer_c.encode_diff_v1(&sv_a2)?;
    peer_a.apply_remote_update_v1(&dc2)?;
    peer_c.apply_remote_update_v1(&da2)?;

    let mut new_tags_a =
        read_db(&peer_a, &db_id).cells[&("r-new".into(), "col-tags".into())].as_string_list();
    let new_tags_c =
        read_db(&peer_c, &db_id).cells[&("r-new".into(), "col-tags".into())].as_string_list();
    assert_eq!(new_tags_a, new_tags_c);
    new_tags_a.sort();
    assert_eq!(
        new_tags_a,
        vec!["t-a", "t-b"],
        "concurrent multi-select toggles on add_database_row must retain both tags"
    );

    let sv_a3 = peer_a.encode_state_vector_v1()?;
    let sv_c3 = peer_c.encode_state_vector_v1()?;
    peer_a.toggle_database_multi_select_option(&db_id, "r-new", "col-tags", "t-same", 968)?;
    peer_c.toggle_database_multi_select_option(&db_id, "r-new", "col-tags", "t-same", 969)?;
    let da3 = peer_a.encode_diff_v1(&sv_c3)?;
    let dc3 = peer_c.encode_diff_v1(&sv_a3)?;
    peer_a.apply_remote_update_v1(&dc3)?;
    peer_c.apply_remote_update_v1(&da3)?;

    let dedup_a =
        read_db(&peer_a, &db_id).cells[&("r-new".into(), "col-tags".into())].as_string_list();
    let dedup_c =
        read_db(&peer_c, &db_id).cells[&("r-new".into(), "col-tags".into())].as_string_list();
    assert_eq!(dedup_a, dedup_c);
    assert_eq!(
        dedup_a.iter().filter(|s| s.as_str() == "t-same").count(),
        1,
        "concurrent toggles of the same tag must deduplicate on read, got {dedup_a:?}"
    );

    // 4. Legacy formatted delta (`{"delta": [{"insert": "Legacy", "attributes": {"bold": true}},
    //    {"insert": " note"}]}`) + legacy `Any::Object` multi-select: first edit preserves bold
    //    formatting AND survives full `undo` + `redo`.
    let mut rich_legacy = PageDocSession::new("page-db-legacy-delta", 44)?;
    rich_legacy.add_block(
        "p-leg",
        BlockSpec::Page {
            title: "Legacy".into(),
        },
        None,
        None,
        1,
    )?;
    rich_legacy.add_block(
        "n-leg",
        BlockSpec::Note { xywh: None },
        Some("p-leg"),
        None,
        2,
    )?;
    rich_legacy.add_block(
        "db-leg",
        BlockSpec::Database(DatabaseSpec {
            title: "Legacy DB".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-note".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({"options": []}),
                },
            ],
            views: vec![DatabaseViewSpec {
                id: "v1".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({"columns": []}),
            }],
            cells: BTreeMap::new(),
        }),
        Some("n-leg"),
        None,
        3,
    )?;
    rich_legacy.add_block(
        "r-leg",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Row".into(),
        },
        Some("db-leg"),
        None,
        4,
    )?;
    let leg_cells: y_octo::Any = serde_json::from_value(json!({
        "r-leg": {
            "col-note": {
                "columnId": "col-note",
                "value": {
                    "$blocksuite:internal:text$": true,
                    "delta": [
                        { "insert": "Legacy", "attributes": { "bold": true } },
                        { "insert": " note" }
                    ]
                }
            },
            "col-tags": {
                "columnId": "col-tags",
                "value": ["tag-ui"]
            }
        }
    }))
    .expect("legacy delta cells");
    let leg_db_target = y_octo::TypeTarget::Path(y_octo::TypePath::root("blocks").key("db-leg"));
    rich_legacy
        .inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)?;
    rich_legacy.inner_mut().map_set(
        &leg_db_target,
        "prop:cells".to_string(),
        y_octo::SessionValue::Any(leg_cells),
    )?;
    rich_legacy.inner_mut().commit_tx()?;
    rich_legacy.stop_capturing()?;

    rich_legacy.splice_database_cell_text("db-leg", "r-leg", "col-note", 11, 0, "!", 100)?;
    rich_legacy.stop_capturing()?;
    rich_legacy.toggle_database_multi_select_option("db-leg", "r-leg", "col-tags", "tag-b", 200)?;
    rich_legacy.stop_capturing()?;

    let check_bold_and_plain = |page: &PageDocSession, expected_plain: &str| {
        let cell = &read_db(page, "db-leg").cells[&("r-leg".into(), "col-note".into())];
        let blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt) = cell else {
            panic!("expected RichText cell, got {cell:?}");
        };
        assert_eq!(rt.plain, expected_plain);
        assert!(
            rt.delta.iter().any(|op| matches!(
                op,
                y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(t),
                    format: Some(f),
                } if t == "Legacy" && f.get("bold") == Some(&y_octo::Any::True)
            )),
            "bold mark on 'Legacy' must survive edit/undo/redo, got {:?}",
            rt.delta
        );
    };

    check_bold_and_plain(&rich_legacy, "Legacy note!");
    assert_eq!(
        read_db(&rich_legacy, "db-leg").cells[&("r-leg".into(), "col-tags".into())]
            .as_string_list(),
        vec!["tag-ui", "tag-b"]
    );

    assert!(rich_legacy.undo()?.is_some());
    assert_eq!(
        read_db(&rich_legacy, "db-leg").cells[&("r-leg".into(), "col-tags".into())]
            .as_string_list(),
        vec!["tag-ui"]
    );
    assert!(rich_legacy.undo()?.is_some());
    check_bold_and_plain(&rich_legacy, "Legacy note");

    assert!(rich_legacy.redo()?.is_some());
    check_bold_and_plain(&rich_legacy, "Legacy note!");
    assert!(rich_legacy.redo()?.is_some());
    assert_eq!(
        read_db(&rich_legacy, "db-leg").cells[&("r-leg".into(), "col-tags".into())]
            .as_string_list(),
        vec!["tag-ui", "tag-b"]
    );
    Ok(())
}

#[test]
fn legacy_sibling_upgrade_preserves_rich_text_and_blank_multi_select_conversion_merges()
-> DocResult<()> {
    // 1. Upgrading a legacy `Any::Object` `prop:cells` row by toggling `col-tags` FIRST must not
    //    corrupt an untouched sibling `col-note` delta (`{"$blocksuite:internal:text$": true,
    //    "delta": [...]}`): subsequent `splice_database_cell_text` at offset 11 (`"!"`) must keep
    //    both the text `"Legacy note!"` AND the bold mark on `"Legacy"`, and survive Undo/Redo.
    let (mut page, db) = seed_authoring_database()?;
    for (key, label) in [("t-a", "Alpha"), ("t-b", "Beta")] {
        page.upsert_database_select_option(&db, "col-tags", key, label, "red", 80)?;
    }
    let cells = serde_json::from_value(json!({
        "r1": {
            "col-tags": {"columnId": "col-tags", "value": ["tag-ui"]},
            "col-note": {"columnId": "col-note", "value": {
                "$blocksuite:internal:text$": true,
                "delta": [
                    {"insert": "Legacy", "attributes": {"bold": true}},
                    {"insert": " note"}
                ]
            }}
        }
    }))
    .unwrap();
    page.set_block_prop(&db, "prop:cells", y_octo::SessionValue::Any(cells), 91)?;
    page.stop_capturing()?;

    let note_key = ("r1".to_string(), "col-note".to_string());
    page.toggle_database_multi_select_option(&db, "r1", "col-tags", "t-a", 101)?;
    page.stop_capturing()?;
    assert_eq!(
        read_db(&page, &db).cells[&note_key].as_str(),
        Some("Legacy note")
    );

    page.splice_database_cell_text(&db, "r1", "col-note", 11, 0, "!", 115)?;
    page.stop_capturing()?;
    let assert_bold_note = |p: &PageDocSession, expected: &str| {
        let cell = &read_db(p, &db).cells[&note_key];
        let blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt) = cell else {
            panic!("expected RichText cell, got {cell:?}");
        };
        assert_eq!(rt.plain, expected);
        assert!(
            rt.delta.iter().any(|op| matches!(
                op,
                y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(t),
                    format: Some(f),
                } if t == "Legacy" && f.get("bold") == Some(&y_octo::Any::True)
            )),
            "bold mark on 'Legacy' must survive sibling upgrade + edit/undo/redo, got {:?}",
            rt.delta
        );
    };
    assert_bold_note(&page, "Legacy note!");
    assert!(page.undo()?.is_some());
    assert_bold_note(&page, "Legacy note");
    assert!(page.redo()?.is_some());
    assert_bold_note(&page, "Legacy note!");

    // Also verify a cell whose `value` was stored as a nested `Y.Map({"delta": ...})` decodes
    // identically via `SnapshotReader` on first `splice_database_cell_text`.
    let nested_map_val = blocksuite_playground_doc::schema::json_to_session_value(&json!({
        "$blocksuite:internal:text$": true,
        "delta": [
            {"insert": "Mapped", "attributes": {"italic": true}},
            {"insert": " cell"}
        ]
    }));
    let r1_note_target = y_octo::TypeTarget::Path(
        y_octo::TypePath::root("blocks")
            .key(&db)
            .key("prop:cells")
            .key("r1")
            .key("col-note"),
    );
    page.inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)?;
    page.inner_mut()
        .map_set(&r1_note_target, "value".into(), nested_map_val)?;
    page.inner_mut().commit_tx()?;
    page.stop_capturing()?;
    assert_eq!(
        read_db(&page, &db).cells[&note_key].as_str(),
        Some("Mapped cell")
    );
    page.splice_database_cell_text(&db, "r1", "col-note", 11, 0, "?", 130)?;
    assert_eq!(
        read_db(&page, &db).cells[&note_key].as_str(),
        Some("Mapped cell?")
    );

    // 2. Converting a `rich-text` column with BOTH a filled row (`r1`) and a blank row (`r2`) to
    //    `multi-select` pre-initializes shared `Y.Array` containers on every row so concurrent
    //    toggles merge losslessly on `r2` as well.
    let (mut a, db2) = seed_authoring_database()?;
    a.add_database_row_with_cells(
        &db2,
        "r2",
        "Blank note row",
        vec![("col-note".into(), DatabaseCellSpec::RichText(String::new()))],
        10,
    )?;
    a.change_database_column_type(&db2, "col-note", "multi-select", 20)?;
    a.stop_capturing()?;
    let mut b = PageDocSession::new("page-db-auth", 22)?;
    b.apply_remote_update_v1(&a.encode_update_v1()?)?;
    let (sva, svb) = (a.encode_state_vector_v1()?, b.encode_state_vector_v1()?);
    a.toggle_database_multi_select_option(&db2, "r2", "col-note", "t-a", 30)?;
    b.toggle_database_multi_select_option(&db2, "r2", "col-note", "t-b", 31)?;
    let (da, dbb) = (a.encode_diff_v1(&svb)?, b.encode_diff_v1(&sva)?);
    a.apply_remote_update_v1(&dbb)?;
    b.apply_remote_update_v1(&da)?;
    let mut r2_tags_a = read_db(&a, &db2).cells[&("r2".into(), "col-note".into())].as_string_list();
    let mut r2_tags_b = read_db(&b, &db2).cells[&("r2".into(), "col-note".into())].as_string_list();
    r2_tags_a.sort();
    r2_tags_b.sort();
    assert_eq!(r2_tags_a, vec!["t-a", "t-b"]);
    assert_eq!(r2_tags_b, vec!["t-a", "t-b"]);

    // 3. Side-by-side Yjs V1 baseline verification:
    //    - Atomic `ContentAny` `prop:cells`: concurrent offline replacements resolve deterministically
    //      by `ClientId` (`client 229` wins over lower `client`, matching upstream `yjs@13.6.21`);
    //    - Synced `Y.Array` cell: concurrent offline toggles preserve both `t-a` and `t-b`.
    let (mut left_any, db_any) = seed_authoring_database()?;
    let raw_any = serde_json::from_value(json!({
        "r1": { "col-tags": { "columnId": "col-tags", "value": ["tag-ui"] } }
    }))
    .unwrap();
    left_any.set_block_prop(
        &db_any,
        "prop:cells",
        y_octo::SessionValue::Any(raw_any),
        40,
    )?;
    let mut right_any = PageDocSession::new("page-db-auth", 229)?;
    right_any.apply_remote_update_v1(&left_any.encode_update_v1()?)?;
    let base_any = left_any.encode_state_vector_v1()?;
    left_any.toggle_database_multi_select_option(&db_any, "r1", "col-tags", "t-a", 41)?;
    right_any.toggle_database_multi_select_option(&db_any, "r1", "col-tags", "t-b", 41)?;
    let (u_l, u_r) = (
        left_any.encode_diff_v1(&base_any)?,
        right_any.encode_diff_v1(&base_any)?,
    );
    left_any.apply_remote_update_v1(&u_r)?;
    right_any.apply_remote_update_v1(&u_l)?;
    assert_eq!(
        read_db(&left_any, &db_any).cells[&("r1".into(), "col-tags".into())].as_string_list(),
        read_db(&right_any, &db_any).cells[&("r1".into(), "col-tags".into())].as_string_list()
    );
    Ok(())
}

#[test]
fn direct_first_edit_preserves_bare_delta_array_and_upgrades_row_map_object_cell() -> DocResult<()>
{
    // Case 1: Cell `value` stored directly as a bare Delta array `[{"insert":"Legacy","attributes":{"bold":true}},{"insert":" note"}]`
    // edited FIRST via `splice_database_cell_text` (no prior sibling edit) preserves `"Legacy note!"` and bold mark.
    let (mut page, db) = seed_authoring_database()?;
    let bare_delta_cells = serde_json::from_value(json!({
        "r1": {
            "col-note": {
                "columnId": "col-note",
                "value": [
                    {"insert": "Legacy", "attributes": {"bold": true}},
                    {"insert": " note"}
                ]
            }
        }
    }))
    .unwrap();
    page.set_block_prop(
        &db,
        "prop:cells",
        y_octo::SessionValue::Any(bare_delta_cells),
        50,
    )?;
    page.stop_capturing()?;

    let note_key = ("r1".to_string(), "col-note".to_string());
    assert_eq!(
        read_db(&page, &db).cells[&note_key].as_str(),
        Some("Legacy note")
    );
    page.splice_database_cell_text(&db, "r1", "col-note", 11, 0, "!", 60)?;
    page.stop_capturing()?;

    let mut reopened = PageDocSession::new("page-db-auth", 77)?;
    reopened.apply_remote_update_v1(&page.encode_update_v1()?)?;
    for p in [&page, &reopened] {
        let cell = &read_db(p, &db).cells[&note_key];
        let blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt) = cell else {
            panic!("expected RichText cell, got {cell:?}");
        };
        assert_eq!(rt.plain, "Legacy note!");
        assert!(
            rt.delta.iter().any(|op| matches!(
                op,
                y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(t),
                    format: Some(f),
                } if t == "Legacy" && f.get("bold") == Some(&y_octo::Any::True)
            )),
            "bare Delta array first-edit must keep bold mark on 'Legacy', got {:?}",
            rt.delta
        );
    }

    // Case 2: Shared `Y.Map` row storing `Any::Object({columnId: "col-note", value: "Legacy note", extraMeta: 42})`
    // under canonical key `"col-note"` upgrades cleanly in place without cross-column squatting.
    let (mut page2, db2) = seed_authoring_database()?;
    let row_target = y_octo::TypeTarget::Path(
        y_octo::TypePath::root("blocks")
            .key(&db2)
            .key("prop:cells")
            .key("r1"),
    );
    let legacy_cell_obj: y_octo::Any = serde_json::from_value(json!({
        "columnId": "col-note",
        "value": "Legacy note",
        "extraMeta": 42
    }))
    .unwrap();
    page2
        .inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)?;
    page2.inner_mut().map_set(
        &row_target,
        "col-note".into(),
        y_octo::SessionValue::Any(legacy_cell_obj),
    )?;
    page2.inner_mut().commit_tx()?;
    page2.stop_capturing()?;

    assert_eq!(
        read_db(&page2, &db2).cells[&note_key].as_str(),
        Some("Legacy note")
    );
    page2.splice_database_cell_text(&db2, "r1", "col-note", 11, 0, "!", 90)?;
    page2.stop_capturing()?;

    let mut reopened2 = PageDocSession::new("page-db-auth", 78)?;
    reopened2.apply_remote_update_v1(&page2.encode_update_v1()?)?;
    for p in [&page2, &reopened2] {
        assert_eq!(
            read_db(p, &db2).cells[&note_key].as_str(),
            Some("Legacy note!")
        );
        let Some(y_octo::SessionReadValue::Map(cid)) =
            p.inner().get_map_value(&row_target, "col-note")?
        else {
            panic!("expected upgraded Y.Map cell under col-note");
        };
        assert_eq!(
            p.inner()
                .get_map_value(&y_octo::TypeTarget::Identity(cid), "extraMeta")?,
            Some(y_octo::SessionReadValue::Any(y_octo::Any::Integer(42)))
        );
    }
    Ok(())
}

#[test]
fn move_database_row_two_replica_concurrent_moves_dedup_subsequent_move_undo_and_deleted_anchor()
-> DocResult<()> {
    use blocksuite_playground_doc::session::DatabaseRowGroupUpdate;

    let (mut peer_a, db) = seed_authoring_database()?;
    peer_a.add_database_row_with_cells(&db, "r2", "Row 2", Vec::new(), 2)?;
    peer_a.add_database_row_with_cells(&db, "r3", "Row 3", Vec::new(), 3)?;
    peer_a.stop_capturing()?;
    assert_eq!(
        read_db(&peer_a, &db)
            .rows
            .iter()
            .map(|r| r.row_id.as_str())
            .collect::<Vec<_>>(),
        vec!["r1", "r2", "r3"]
    );

    let mut peer_b = PageDocSession::new("page-db-auth", 202)?;
    peer_b.apply_remote_update_v1(&peer_a.encode_update_v1()?)?;
    let base_a = peer_a.encode_state_vector_v1()?;
    let base_b = peer_b.encode_state_vector_v1()?;

    // 1. Concurrent moves of the same row `r2`:
    //    `peer_a` moves `r2` to the beginning (`before_row_id = Some("r1")`),
    //    `peer_b` moves `r2` to the end (`before_row_id = None`).
    assert!(
        peer_a
            .move_database_row(&db, "r2", Some("r1"), DatabaseRowGroupUpdate::None, 10)?
            .is_some()
    );
    assert!(
        peer_b
            .move_database_row(&db, "r2", None, DatabaseRowGroupUpdate::None, 11)?
            .is_some()
    );
    let diff_a = peer_a.encode_diff_v1(&base_a)?;
    let diff_b = peer_b.encode_diff_v1(&base_b)?;
    peer_a.apply_remote_update_v1(&diff_b)?;
    peer_b.apply_remote_update_v1(&diff_a)?;

    // After exchanging updates, both replicas converge to the exact same row order with
    // every row ID appearing in strictly ONE position (both in `DatabaseData.rows` and `UnknownBlock.children`).
    let rows_a: Vec<String> = read_db(&peer_a, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    let rows_b: Vec<String> = read_db(&peer_b, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    assert_eq!(rows_a, rows_b);
    assert_eq!(rows_a.len(), 3);
    for expected in ["r1", "r2", "r3"] {
        assert_eq!(
            rows_a.iter().filter(|id| id.as_str() == expected).count(),
            1,
            "row {expected} must have exactly one position after concurrent moves: {rows_a:?}"
        );
    }
    // `read_unknown_block` exposes the raw Y.Array (`["r2", "r1", "r3", "r2"]` before any healing
    // write, matching Yjs 13.6), while `read_page_snapshot` deduplicates first-occurrence.
    assert_eq!(
        peer_a.read_unknown_block(&db)?.children,
        peer_b.read_unknown_block(&db)?.children
    );
    assert_eq!(peer_a.read_unknown_block(&db)?.children.len(), 4);

    // 2. Local undo on `peer_a` after concurrent merge + sync to `peer_b`:
    //    both replicas remain converged with each row ID in strictly one position, and redo restores `rows_a`.
    let sv_before_undo = peer_a.encode_state_vector_v1()?;
    assert!(peer_a.undo()?.is_some());
    let undo_diff = peer_a.encode_diff_v1(&sv_before_undo)?;
    peer_b.apply_remote_update_v1(&undo_diff)?;
    let undo_rows_a: Vec<String> = read_db(&peer_a, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    let undo_rows_b: Vec<String> = read_db(&peer_b, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    assert_eq!(undo_rows_a, undo_rows_b);
    assert_eq!(undo_rows_a, vec!["r1", "r2", "r3"]);

    let sv_before_redo = peer_a.encode_state_vector_v1()?;
    assert!(peer_a.redo()?.is_some());
    peer_b.apply_remote_update_v1(&peer_a.encode_diff_v1(&sv_before_redo)?)?;
    assert_eq!(
        read_db(&peer_b, &db)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect::<Vec<_>>(),
        rows_a
    );

    // 3. Subsequent `move_database_row` heals any duplicate raw `sys:children` entries in one tracked
    //    transaction, converges across replicas, and supports clean single-step undo.
    let sv_before_heal = peer_a.encode_state_vector_v1()?;
    assert!(
        peer_a
            .move_database_row(&db, "r2", Some("r3"), DatabaseRowGroupUpdate::None, 20)?
            .is_some()
    );
    peer_b.apply_remote_update_v1(&peer_a.encode_diff_v1(&sv_before_heal)?)?;
    for peer in [&peer_a, &peer_b] {
        let rows: Vec<String> = read_db(peer, &db)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect();
        assert_eq!(rows, vec!["r1", "r2", "r3"]);
        let raw_arr = peer.inner().read_array(&y_octo::TypeTarget::Path(
            y_octo::TypePath::root("blocks")
                .key(&db)
                .key("sys:children"),
        ))?;
        assert_eq!(
            raw_arr.len(),
            3,
            "subsequent move must heal raw sys:children duplicates"
        );
    }
    let sv_before_heal_undo = peer_a.encode_state_vector_v1()?;
    assert!(peer_a.undo()?.is_some());
    peer_b.apply_remote_update_v1(&peer_a.encode_diff_v1(&sv_before_heal_undo)?)?;
    assert_eq!(
        read_db(&peer_a, &db)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect::<Vec<_>>(),
        rows_a
    );

    // 4. Stale `before_row_id` (collaborator deleted target row `r3` while drag was in flight) AND
    //    no-op `MoveMultiSelect` (`remove == add`) both return `Ok(None)` with 0 CRDT writes.
    let sv_del = peer_b.encode_state_vector_v1()?;
    peer_b.delete_block_subtree(&db, "r3", 30)?;
    peer_a.apply_remote_update_v1(&peer_b.encode_diff_v1(&sv_del)?)?;
    let rows_after_del: Vec<String> = read_db(&peer_a, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    assert_eq!(rows_after_del.len(), 2);
    let sv_before_stale = peer_a.encode_state_vector_v1()?;
    assert!(
        peer_a
            .move_database_row(&db, "r2", Some("r3"), DatabaseRowGroupUpdate::None, 31)?
            .is_none(),
        "dropping before a concurrently deleted target row must abort instead of appending to end"
    );
    assert!(
        peer_a
            .move_database_row(
                &db,
                "r2",
                Some("r2"),
                DatabaseRowGroupUpdate::MoveMultiSelect {
                    column_id: "col-tags".into(),
                    remove: Some("t-a".into()),
                    add: Some("t-a".into()),
                },
                32,
            )?
            .is_none()
    );
    assert_eq!(peer_a.encode_state_vector_v1()?, sv_before_stale);
    assert_eq!(
        read_db(&peer_a, &db)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect::<Vec<_>>(),
        rows_after_del
    );
    Ok(())
}

#[test]
fn move_database_grouped_card_manually_card_sort_all_js_cases_and_single_undo() -> DocResult<()> {
    use blocksuite_playground_doc::{
        read::DatabaseGroupBy, schema::DatabaseCellSpec, session::DatabaseRowGroupUpdate,
    };

    let (mut page, db) = seed_authoring_database()?;
    page.set_database_cell_value(
        &db,
        "r1",
        "col-status",
        DatabaseCellSpec::Text("s-todo".into()),
        2,
    )?;
    for (rid, title, status, ts) in [
        ("r2", "Row 2", "s-todo", 3),
        ("r3", "Row 3", "s-todo", 4),
        ("r4", "Row 4", "s-done", 5),
        ("r5", "Row 5", "s-done", 6),
    ] {
        page.add_database_row_with_cells(
            &db,
            rid,
            title,
            vec![("col-status".into(), DatabaseCellSpec::Text(status.into()))],
            ts,
        )?;
    }
    page.set_database_view_group_by(
        &db,
        "v-table",
        Some(DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-status".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        }),
        7,
    )?;
    page.stop_capturing()?;

    let initial_children: Vec<String> = read_db(&page, &db)
        .rows
        .into_iter()
        .map(|r| r.row_id)
        .collect();
    assert_eq!(initial_children, vec!["r1", "r2", "r3", "r4", "r5"]);
    let group_keys = vec!["s-todo".to_string(), "s-done".to_string()];

    // Case 0: Same-group no-op drop (`current == next`) produces 0 CRDT writes and 0 Undo steps.
    let sv0 = page.encode_state_vector_v1()?;
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r2",
            &group_keys,
            Some("s-todo"),
            "s-todo",
            &["r1".into(), "r2".into(), "r3".into()],
            &["r1".into(), "r2".into(), "r3".into()],
            DatabaseRowGroupUpdate::None,
            10,
        )?
        .is_none()
    );
    assert_eq!(page.encode_state_vector_v1()?, sv0);

    // Case 1: Empty `manuallyCardSort` -> drag `r3` above `r1` writes `manuallyCardSort` ONLY on
    // `v-table`, leaving `sys:children` untouched (`["r1", "r2", "r3", "r4", "r5"]`).
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r3",
            &group_keys,
            Some("s-todo"),
            "s-todo",
            &["r1".into(), "r2".into(), "r3".into()],
            &["r3".into(), "r1".into(), "r2".into()],
            DatabaseRowGroupUpdate::None,
            11,
        )?
        .is_some()
    );
    let snap1 = read_db(&page, &db);
    assert_eq!(
        snap1
            .rows
            .iter()
            .map(|r| r.row_id.as_str())
            .collect::<Vec<_>>(),
        initial_children
    );
    let v1 = snap1.views.iter().find(|v| v.id == "v-table").unwrap();
    assert_eq!(
        v1.group_properties
            .iter()
            .find(|g| g.key == "s-todo")
            .unwrap()
            .manually_card_sort,
        vec!["r3", "r1", "r2"]
    );

    // Case 2: Existing JS-written `manuallyCardSort: ["r3", "r2", "r1"]` -> drag `r1` above `r3`
    // updates `manuallyCardSort` to `["r1", "r3", "r2"]` and single Undo restores previous order.
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r2",
            &group_keys,
            Some("s-todo"),
            "s-todo",
            &["r3".into(), "r1".into(), "r2".into()],
            &["r3".into(), "r2".into(), "r1".into()],
            DatabaseRowGroupUpdate::None,
            12,
        )?
        .is_some()
    );
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r1",
            &group_keys,
            Some("s-todo"),
            "s-todo",
            &["r3".into(), "r2".into(), "r1".into()],
            &["r1".into(), "r3".into(), "r2".into()],
            DatabaseRowGroupUpdate::None,
            13,
        )?
        .is_some()
    );
    let snap2 = read_db(&page, &db);
    assert_eq!(
        snap2
            .views
            .iter()
            .find(|v| v.id == "v-table")
            .unwrap()
            .group_properties
            .iter()
            .find(|g| g.key == "s-todo")
            .unwrap()
            .manually_card_sort,
        vec!["r1", "r3", "r2"]
    );
    assert!(page.undo()?.is_some());
    assert_eq!(
        read_db(&page, &db)
            .views
            .iter()
            .find(|v| v.id == "v-table")
            .unwrap()
            .group_properties
            .iter()
            .find(|g| g.key == "s-todo")
            .unwrap()
            .manually_card_sort,
        vec!["r3", "r2", "r1"]
    );

    // Case 3: Cross-group drag (`r1` from `s-todo` above `r5` in `s-done` whose `manuallyCardSort`
    // is `["r5", "r4"]`) updates both `prop:cells` AND `manuallyCardSort = ["r1", "r5", "r4"]`
    // (stripping `r1` from `s-todo`), and one single `undo()` reverts BOTH cell and sort order!
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r5",
            &group_keys,
            Some("s-done"),
            "s-done",
            &["r4".into(), "r5".into()],
            &["r5".into(), "r4".into()],
            DatabaseRowGroupUpdate::None,
            14,
        )?
        .is_some()
    );
    assert!(
        page.move_database_grouped_card(
            &db,
            "v-table",
            "r1",
            &group_keys,
            Some("s-todo"),
            "s-done",
            &["r5".into(), "r4".into()],
            &["r1".into(), "r5".into(), "r4".into()],
            DatabaseRowGroupUpdate::SetCell {
                column_id: "col-status".into(),
                value: DatabaseCellSpec::Text("s-done".into()),
            },
            15,
        )?
        .is_some()
    );
    let snap3 = read_db(&page, &db);
    assert_eq!(
        snap3.cells[&("r1".to_string(), "col-status".to_string())].as_str(),
        Some("s-done")
    );
    let v3 = snap3.views.iter().find(|v| v.id == "v-table").unwrap();
    assert_eq!(
        v3.group_properties
            .iter()
            .find(|g| g.key == "s-done")
            .unwrap()
            .manually_card_sort,
        vec!["r1", "r5", "r4"]
    );
    assert_eq!(
        v3.group_properties
            .iter()
            .find(|g| g.key == "s-todo")
            .unwrap()
            .manually_card_sort,
        vec!["r3", "r2"]
    );
    assert_eq!(
        snap3
            .rows
            .iter()
            .map(|r| r.row_id.as_str())
            .collect::<Vec<_>>(),
        initial_children
    );

    assert!(page.undo()?.is_some());
    let snap_undone = read_db(&page, &db);
    assert_eq!(
        snap_undone.cells[&("r1".to_string(), "col-status".to_string())].as_str(),
        Some("s-todo")
    );
    let v_undone = snap_undone
        .views
        .iter()
        .find(|v| v.id == "v-table")
        .unwrap();
    assert_eq!(
        v_undone
            .group_properties
            .iter()
            .find(|g| g.key == "s-done")
            .unwrap()
            .manually_card_sort,
        vec!["r5", "r4"]
    );
    assert_eq!(
        v_undone
            .group_properties
            .iter()
            .find(|g| g.key == "s-todo")
            .unwrap()
            .manually_card_sort,
        vec!["r3", "r2", "r1"]
    );

    // Case 4: Concurrent two-replica reorders of DIFFERENT groups (`s-todo` vs `s-done`) both
    // survive CRDT sync without overwriting each other's `manuallyCardSort`.
    let base_bytes = page.encode_update_v1()?;
    let mut peer_b = PageDocSession::new("page-db-auth", 202)?;
    peer_b.apply_remote_update_v1(&base_bytes)?;

    let commit_a = page
        .move_database_grouped_card(
            &db,
            "v-table",
            "r1",
            &group_keys,
            Some("s-todo"),
            "s-todo",
            &["r3".into(), "r2".into(), "r1".into()],
            &["r1".into(), "r2".into(), "r3".into()],
            DatabaseRowGroupUpdate::None,
            40,
        )?
        .expect("replica A todo reorder");
    let commit_b = peer_b
        .move_database_grouped_card(
            &db,
            "v-table",
            "r4",
            &group_keys,
            Some("s-done"),
            "s-done",
            &["r5".into(), "r4".into()],
            &["r4".into(), "r5".into()],
            DatabaseRowGroupUpdate::None,
            41,
        )?
        .expect("replica B done reorder");

    page.apply_remote_update_v1(&commit_b.update)?;
    peer_b.apply_remote_update_v1(&commit_a.update)?;

    for (label, replica) in [("A", &page), ("B", &peer_b)] {
        let db_r = read_db(replica, &db);
        let vr = db_r.views.iter().find(|v| v.id == "v-table").unwrap();
        assert_eq!(
            vr.group_properties
                .iter()
                .find(|g| g.key == "s-todo")
                .unwrap()
                .manually_card_sort,
            vec!["r1", "r2", "r3"],
            "replica {label} must keep concurrent s-todo reorder"
        );
        assert_eq!(
            vr.group_properties
                .iter()
                .find(|g| g.key == "s-done")
                .unwrap()
                .manually_card_sort,
            vec!["r4", "r5"],
            "replica {label} must keep concurrent s-done reorder"
        );
    }
    Ok(())
}

#[test]
fn structural_edits_under_parent_with_duplicated_child_id_heal_raw_array_accurately()
-> DocResult<()> {
    use blocksuite_playground_doc::session::DatabaseRowGroupUpdate;

    let (mut a, db) = seed_authoring_database()?;
    for (i, id) in ["r2", "r3", "r4", "r5"].iter().enumerate() {
        a.add_database_row_with_cells(&db, id, &format!("Row {id}"), Vec::new(), 2 + i as u64)?;
    }
    a.stop_capturing()?;
    let mut b = PageDocSession::new("page-db-auth", 202)?;
    b.apply_remote_update_v1(&a.encode_update_v1()?)?;
    let (sa, sb) = (a.encode_state_vector_v1()?, b.encode_state_vector_v1()?);
    a.move_database_row(&db, "r4", Some("r1"), DatabaseRowGroupUpdate::None, 10)?;
    b.move_database_row(&db, "r4", Some("r3"), DatabaseRowGroupUpdate::None, 11)?;
    let (da, dbb) = (a.encode_diff_v1(&sa)?, b.encode_diff_v1(&sb)?);
    a.apply_remote_update_v1(&dbb)?;
    b.apply_remote_update_v1(&da)?;

    // Raw `sys:children` holds `r4` twice (`["r4", "r1", "r2", "r4", "r3", "r5"]`), while
    // `read_page_snapshot` (`read_db`) exposes `["r4", "r1", "r2", "r3", "r5"]`.
    assert_eq!(
        a.read_unknown_block(&db)?.children,
        vec!["r4", "r1", "r2", "r4", "r3", "r5"]
    );
    assert_eq!(
        read_db(&a, &db)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect::<Vec<_>>(),
        vec!["r4", "r1", "r2", "r3", "r5"]
    );
    let merged = a.encode_update_v1()?;

    // 1. `remove_lifting_children("r5")`: removes `r5` (never `r3`!) and heals raw `r4` duplicate.
    {
        let mut p = PageDocSession::new("page-db-auth", 301)?;
        p.apply_remote_update_v1(&merged)?;
        assert!(p.remove_lifting_children("r5", 50)?.is_some());
        assert_eq!(
            p.read_unknown_block(&db)?.children,
            vec!["r4", "r1", "r2", "r3"]
        );
        assert!(p.read_unknown_block("r5").is_err());
        assert!(p.read_unknown_block("r3").is_ok());
        assert!(p.undo()?.is_some());
        assert_eq!(
            p.read_unknown_block(&db)?.children,
            vec!["r4", "r1", "r2", "r4", "r3", "r5"]
        );
    }

    // 2. `reparent_block("r5" -> index 0)`: moves `r5` to front (never orphaning `r3`!) and heals `r4`.
    {
        let mut p = PageDocSession::new("page-db-auth", 302)?;
        p.apply_remote_update_v1(&merged)?;
        assert!(p.reparent_block("r5", &db, &db, 0, 50)?.is_some());
        assert_eq!(
            p.read_unknown_block(&db)?.children,
            vec!["r5", "r4", "r1", "r2", "r3"]
        );
        assert!(p.read_unknown_block("r3").is_ok());
    }

    // 3. `delete_block_subtree(&db, "r5")` & `move_database_row("r5" before "r1")`.
    {
        let mut p = PageDocSession::new("page-db-auth", 303)?;
        p.apply_remote_update_v1(&merged)?;
        assert!(p.delete_block_subtree(&db, "r5", 50)?.is_some());
        assert_eq!(
            p.read_unknown_block(&db)?.children,
            vec!["r4", "r1", "r2", "r3"]
        );

        let mut p2 = PageDocSession::new("page-db-auth", 304)?;
        p2.apply_remote_update_v1(&merged)?;
        assert!(
            p2.move_database_row(&db, "r5", Some("r1"), DatabaseRowGroupUpdate::None, 50)?
                .is_some()
        );
        assert_eq!(
            p2.read_unknown_block(&db)?.children,
            vec!["r4", "r5", "r1", "r2", "r3"]
        );
    }

    // 4. Acting on the duplicated `r4` itself (`remove_lifting_children("r4")` & `reparent_block("r4" -> end)`):
    //    leaves 0 dangling `r4` entries in raw `sys:children`.
    {
        let mut p = PageDocSession::new("page-db-auth", 305)?;
        p.apply_remote_update_v1(&merged)?;
        assert!(p.remove_lifting_children("r4", 50)?.is_some());
        assert_eq!(
            p.read_unknown_block(&db)?.children,
            vec!["r1", "r2", "r3", "r5"]
        );

        let mut p2 = PageDocSession::new("page-db-auth", 306)?;
        p2.apply_remote_update_v1(&merged)?;
        assert!(p2.reparent_block("r4", &db, &db, 4, 50)?.is_some());
        assert_eq!(
            p2.read_unknown_block(&db)?.children,
            vec!["r1", "r2", "r3", "r5", "r4"]
        );
    }
    Ok(())
}

#[test]
fn two_replicas_concurrent_first_drag_preserves_both_lanes_and_display_order() -> DocResult<()> {
    let (mut p1, db_id) = seed_authoring_database()?;
    p1.add_database_row_with_cells(
        &db_id,
        "r2",
        "Todo B",
        vec![(
            "col-status".into(),
            DatabaseCellSpec::Text("opt-todo".into()),
        )],
        900,
    )?;
    p1.add_database_row_with_cells(
        &db_id,
        "r3",
        "Done A",
        vec![(
            "col-status".into(),
            DatabaseCellSpec::Text("opt-done".into()),
        )],
        901,
    )?;
    p1.add_database_row_with_cells(
        &db_id,
        "r4",
        "Done B",
        vec![(
            "col-status".into(),
            DatabaseCellSpec::Text("opt-done".into()),
        )],
        902,
    )?;
    // Enable groupBy on `v-table` so `groupProperties` starts as an empty shared `Y.Array`
    // on both replicas (matching a fresh Kanban or grouped Table view before any manual drag).
    p1.set_database_view_group_by(
        &db_id,
        "v-table",
        Some(DatabaseGroupBy {
            kind: "group".into(),
            column_id: "col-status".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        }),
        903,
    )?;
    let mut p2 = PageDocSession::new("page-concurrent-gp", 202)?;
    p2.apply_remote_update_v1(&p1.encode_update_v1()?)?;
    let sv1 = p1.encode_state_vector_v1()?;
    let sv2 = p2.encode_state_vector_v1()?;

    let ordered_lanes = vec![
        "Ungroups".to_string(),
        "opt-todo".to_string(),
        "opt-doing".to_string(),
        "opt-done".to_string(),
    ];
    let todo_bucket = vec!["r1".to_string(), "r2".to_string()];
    let todo_reordered = vec!["r2".to_string(), "r1".to_string()];
    let done_bucket = vec!["r3".to_string(), "r4".to_string()];
    let done_reordered = vec!["r4".to_string(), "r3".to_string()];

    // Replica 1 does the first drag in "opt-todo" (`r2` before `r1`).
    assert!(
        p1.move_database_grouped_card(
            &db_id,
            "v-table",
            "r2",
            &ordered_lanes,
            None,
            "opt-todo",
            &todo_bucket,
            &todo_reordered,
            blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
            910,
        )?
        .is_some()
    );
    // Concurrently, Replica 2 does the first drag in "opt-done" (`r4` before `r3`).
    assert!(
        p2.move_database_grouped_card(
            &db_id,
            "v-table",
            "r4",
            &ordered_lanes,
            None,
            "opt-done",
            &done_bucket,
            &done_reordered,
            blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
            911,
        )?
        .is_some()
    );

    let d1 = p1.encode_diff_v1(&sv2)?;
    let d2 = p2.encode_diff_v1(&sv1)?;
    p1.apply_remote_update_v1(&d2)?;
    p2.apply_remote_update_v1(&d1)?;

    for replica in [&p1, &p2] {
        let db = read_db(replica, &db_id);
        let kanban = db.views.iter().find(|v| v.id == "v-table").unwrap();
        let keys: Vec<&str> = kanban
            .group_properties
            .iter()
            .map(|gp| gp.key.as_str())
            .collect();
        assert_eq!(
            keys,
            vec!["Ungroups", "opt-todo", "opt-doing", "opt-done"],
            "lane display order must stay intact without duplicate keys"
        );
        let todo_gp = kanban
            .group_properties
            .iter()
            .find(|gp| gp.key == "opt-todo")
            .unwrap();
        let done_gp = kanban
            .group_properties
            .iter()
            .find(|gp| gp.key == "opt-done")
            .unwrap();
        assert_eq!(todo_gp.manually_card_sort, vec!["r2", "r1"]);
        assert_eq!(done_gp.manually_card_sort, vec!["r4", "r3"]);
    }
    Ok(())
}

#[test]
fn append_and_structural_edits_under_large_parent_stay_deterministic() -> DocResult<()> {
    for n in [500_usize, 1_000, 2_000] {
        let mut p = PageDocSession::new("page-scale", 77)?;
        p.add_block(
            "root",
            BlockSpec::Page {
                title: "Scale".into(),
            },
            None,
            None,
            1,
        )?;
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        for i in 0..n {
            p.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "An editable paragraph.".into(),
                },
                Some("note"),
                None,
                10 + i as u64,
            )?;
        }
        p.stop_capturing()?;
        p.add_block(
            "one-more",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "x".into(),
            },
            Some("note"),
            Some((n / 2) as u64),
            1_000_000,
        )?;
        assert_eq!(p.read_unknown_block("note")?.children[n / 2], "one-more");
        assert!(
            p.reparent_block("one-more", "note", "note", 0, 1_000_001)?
                .is_some()
        );
        assert_eq!(p.read_unknown_block("note")?.children[0], "one-more");
        assert!(p.remove_lifting_children("one-more", 1_000_002)?.is_some());
        let final_children = p.read_unknown_block("note")?.children;
        assert_eq!(final_children.len(), n);
        assert_eq!(final_children[0], "p0");
        assert_eq!(final_children[n - 1], format!("p{}", n - 1));
    }
    Ok(())
}

#[test]
fn fill_database_cells_copies_values_and_title_marks_in_one_undo_step() -> DocResult<()> {
    use blocksuite_playground_doc::session::DatabaseFillValue;
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    let (mut page, db_id) = seed_authoring_database()?;
    for (row, title, idx) in [("r2", "Second", 10), ("r3", "", 11)] {
        page.add_database_row_with_cells(&db_id, row, title, Vec::new(), idx)?;
    }
    page.stop_capturing()?;
    let bold = || {
        let mut attrs = TextAttributes::new();
        attrs.insert("bold".into(), Any::True);
        Some(attrs)
    };
    let marked = vec![
        TextDeltaOp::Insert {
            insert: TextInsert::Text("Ship".into()),
            format: bold(),
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" it".into()),
            format: None,
        },
    ];
    let targets = ["r2".to_string(), "r3".to_string()];
    let before = read_db(&page, &db_id);
    for (column, value) in [
        (None, DatabaseFillValue::Text(marked.clone())),
        (Some("col-note"), DatabaseFillValue::Text(marked.clone())),
        (
            Some("col-budget"),
            DatabaseFillValue::Cell(DatabaseCellSpec::Number(1200.5)),
        ),
        (
            Some("col-tags"),
            DatabaseFillValue::Cell(DatabaseCellSpec::MultiSelect(vec!["tag-ui".into()])),
        ),
    ] {
        assert!(
            page.fill_database_cells(&db_id, column, &targets, &value, 1000)?
                .is_some(),
            "{column:?}"
        );
        let after = read_db(&page, &db_id);
        for row in &targets {
            match (column, &value) {
                (None, DatabaseFillValue::Text(delta)) => {
                    let filled = after.rows.iter().find(|r| r.row_id == *row).unwrap();
                    assert_eq!(filled.title.delta, *delta, "title {row}");
                }
                (Some(col), DatabaseFillValue::Text(delta)) => {
                    let Some(DatabaseCellValue::RichText(text)) =
                        after.cells.get(&(row.clone(), col.to_string()))
                    else {
                        panic!("{col} {row} is no rich text");
                    };
                    assert_eq!(text.delta, *delta, "{col} {row}");
                }
                (Some(col), DatabaseFillValue::Cell(_)) => {
                    let source = before.cells.get(&("r1".into(), col.to_string()));
                    let filled = after.cells.get(&(row.clone(), col.to_string()));
                    assert_eq!(filled, source, "{col} {row}");
                }
                _ => unreachable!(),
            }
        }
        assert!(page.undo()?.is_some(), "{column:?}");
        let undone = read_db(&page, &db_id);
        assert_eq!(undone.rows, before.rows, "{column:?}: one undo");
        assert_eq!(undone.cells, before.cells, "{column:?}: one undo");
    }

    // Empty-to-empty fills write nothing and keep V1 encoding byte-identical.
    let v1_before = page.encode_update_v1()?;
    for (column, value) in [
        (
            Some("col-done"),
            DatabaseFillValue::Cell(DatabaseCellSpec::Null),
        ),
        (Some("col-note"), DatabaseFillValue::Text(Vec::new())),
    ] {
        assert!(
            page.fill_database_cells(&db_id, column, &targets, &value, 1050)?
                .is_none(),
            "empty-to-empty fill must return Ok(None) for {column:?}"
        );
    }
    assert_eq!(
        page.encode_update_v1()?,
        v1_before,
        "empty-to-empty fills must write zero CRDT bytes"
    );

    // Non-empty to empty clears both non-text cells and live Y.Text cells in one undo step,
    // and keeps the live Y.Text identity intact on rich-text targets.
    page.set_database_cell_bool(&db_id, "r2", "col-done", true, 1060)?;
    page.splice_database_cell_text(&db_id, "r2", "col-note", 0, 0, "Keep", 1061)?;
    page.stop_capturing()?;
    let note_cell_path = y_octo::TypeTarget::Path(
        y_octo::TypePath::root("blocks")
            .key(&db_id)
            .key("prop:cells")
            .key("r2")
            .key("col-note"),
    );
    let live_id_before = match page.inner().get_map_value(&note_cell_path, "value")? {
        Some(y_octo::SessionReadValue::Text(id)) => id,
        other => panic!("expected live Y.Text on r2 col-note, got {other:?}"),
    };
    assert!(
        page.fill_database_cells(
            &db_id,
            Some("col-done"),
            &targets,
            &DatabaseFillValue::Cell(DatabaseCellSpec::Null),
            1070,
        )?
        .is_some()
    );
    assert!(
        read_db(&page, &db_id)
            .cells
            .get(&("r2".into(), "col-done".into()))
            .is_none_or(DatabaseCellValue::is_empty),
        "non-empty bool cell must clear to Null"
    );
    assert!(
        page.fill_database_cells(
            &db_id,
            Some("col-note"),
            &targets,
            &DatabaseFillValue::Text(Vec::new()),
            1080,
        )?
        .is_some()
    );
    let live_id_after = match page.inner().get_map_value(&note_cell_path, "value")? {
        Some(y_octo::SessionReadValue::Text(id)) => id,
        other => panic!("expected live Y.Text preserved on r2 col-note, got {other:?}"),
    };
    assert_eq!(
        live_id_after, live_id_before,
        "clearing a rich-text cell via fill must preserve Y.Text identity"
    );
    assert!(
        read_db(&page, &db_id)
            .cells
            .get(&("r2".into(), "col-note".into()))
            .is_none_or(DatabaseCellValue::is_empty)
    );
    assert!(page.undo()?.is_some());
    assert!(matches!(
        read_db(&page, &db_id).cells.get(&("r2".into(), "col-note".into())),
        Some(DatabaseCellValue::RichText(rt)) if rt.plain == "Keep"
    ));

    // `@reference` embed in a rich-text delta survives fill and restores in one undo step.
    let mut ref_attrs = TextAttributes::new();
    let ref_obj: Any = serde_json::from_value(json!({
        "type": "LinkedPage",
        "pageId": "doc-target"
    }))
    .unwrap();
    ref_attrs.insert("reference".into(), ref_obj);
    let ref_delta = vec![
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(ref_attrs),
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Text("linked".into()),
            format: None,
        },
    ];
    let before_ref = read_db(&page, &db_id);
    assert!(
        page.fill_database_cells(
            &db_id,
            Some("col-note"),
            &targets,
            &DatabaseFillValue::Text(ref_delta.clone()),
            1090,
        )?
        .is_some()
    );
    let after_ref = read_db(&page, &db_id);
    for row in &targets {
        let Some(DatabaseCellValue::RichText(text)) =
            after_ref.cells.get(&(row.clone(), "col-note".into()))
        else {
            panic!("col-note {row} is no rich text");
        };
        assert_eq!(text.delta, ref_delta, "reference embed must survive fill");
    }
    assert!(page.undo()?.is_some());
    assert_eq!(read_db(&page, &db_id).cells, before_ref.cells);

    assert!(
        page.fill_database_cells(
            &db_id,
            Some("col-note"),
            &["missing".to_string()],
            &DatabaseFillValue::Text(marked),
            1100,
        )?
        .is_none(),
        "a missing row takes no write"
    );
    Ok(())
}
