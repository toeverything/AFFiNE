use std::path::{Path, PathBuf};

use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseData, DatabaseViewMode},
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
    session::{PageDocSession, any_to_normalized_json},
};
use serde_json::{Value, json};
use y_octo::{Any, SessionValue};

use super::{
    ColumnMenuState, DatabaseFlowState,
    column_actions::{ColumnAction, handle_column_action},
    view_layout::set_layout,
    view_tabs::{ViewMenuAction, ViewMenuState, handle_view_menu, rename_view},
    wire_entries::set_view_nested_field,
};

#[path = "../../../doc/tests/support/yjs.rs"]
mod yjs;

fn project() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn seed(cases: &[Value], shared_view: bool, shared_cell: bool) -> PageDocSession {
    let mut page = PageDocSession::new("database", 5).unwrap();
    page.add_block(
        "db",
        BlockSpec::Database(DatabaseSpec {
            columns: vec![DatabaseColumnSpec {
                id: "source".into(),
                name: "Source".into(),
                column_type: "number".into(),
                data: json!({}),
            }],
            views: vec![DatabaseViewSpec {
                id: "view".into(),
                name: "View".into(),
                mode: "table".into(),
                raw: json!({}),
            }],
            ..Default::default()
        }),
        None,
        None,
        1,
    )
    .unwrap();
    page.add_database_row("db", "row", 2).unwrap();

    let update = yjs::seed(
        &project(),
        r#"
        import { readFileSync } from 'node:fs';
        import * as Y from 'yjs';
        const { base, cases, sharedView, sharedCell } = JSON.parse(readFileSync(0, 'utf8'));
        const doc = new Y.Doc();
        Y.applyUpdate(doc, Uint8Array.from(base));
        const db = doc.getMap('blocks').get('db');
        const fields = Object.fromEntries(cases.map((value, index) => [String(index), value]));
        const view = { id: 'view', name: 'View', mode: 'table', ...fields, card: fields, sort: cases[1] };
        const views = db.get('prop:views');
        views.delete(0, 1);
        views.insert(0, [sharedView ? new Y.Map(Object.entries(view)) : view]);
        const row = new Y.Map();
        db.get('prop:cells').set('row', row);
        const cell = { columnId: 'source', value: 1, ...fields };
        row.set('source', sharedCell ? new Y.Map(Object.entries(cell)) : cell);
        process.stdout.write(JSON.stringify(Array.from(Y.encodeStateAsUpdate(doc))));
        "#,
        &json!({
            "base": page.encode_update_v1().unwrap(), "cases": cases,
            "sharedView": shared_view, "sharedCell": shared_cell,
        }),
    );
    page.apply_remote_update_v1(&update).unwrap();
    page
}

fn data(page: &PageDocSession) -> DatabaseData {
    let snapshot = page.read_page_snapshot().unwrap();
    let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
        panic!("expected a database");
    };
    data.clone()
}

fn flow() -> DatabaseFlowState {
    let mut flow = DatabaseFlowState::default();
    flow.authoring_mut("db").view_menu = Some(ViewMenuState {
        view_id: "view".into(),
        name_draft: "View".into(),
        initial_name: "View".into(),
        settings: true,
    });
    flow
}

fn assert_fields(page: &PageDocSession, parents: &[Value], cases: &[Value]) {
    let checks = json!(
        cases
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let mut path = parents.to_vec();
                path.push(json!(index.to_string()));
                json!([path, value])
            })
            .collect::<Vec<_>>()
    );
    assert_checks(page, &checks);
}

fn assert_checks(page: &PageDocSession, checks: &Value) {
    yjs::assert_native_map_arrays(page.inner(), checks);
    yjs::assert_map_arrays(&project(), &page.encode_update_v1().unwrap(), checks);
}

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_view_duplication() {
    let cases = yjs::array_cases();
    for shared in [false, true] {
        let mut page = seed(&cases, shared, false);
        let data = data(&page);
        assert!(
            handle_view_menu(
                &mut page,
                &mut flow(),
                "db",
                &data,
                &ViewMenuAction::Duplicate,
                3
            )
            .unwrap()
            .doc_mutated
        );
        assert_fields(
            &page,
            &[json!("blocks"), json!("db"), json!("prop:views"), json!(1)],
            &cases,
        );
    }
}

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_view_patch() {
    let cases = yjs::array_cases();
    let mut page = seed(&cases, false, false);
    assert!(rename_view(&mut page, "db", "view", "Renamed", 3).unwrap());
    let parents = [json!("blocks"), json!("db"), json!("prop:views"), json!(0)];
    assert_fields(&page, &parents, &cases);
    page.structural_edit(4, |page| {
        set_view_nested_field(
            page,
            "db",
            "view",
            "card",
            "title",
            SessionValue::Any(Any::Null),
        )
    })
    .unwrap()
    .unwrap();
    let mut nested = parents.to_vec();
    nested.push(json!("card"));
    assert_fields(&page, &nested, &cases);
}

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_view_layout_change() {
    let cases = yjs::array_cases();
    let mut page = seed(&cases, false, false);
    let data = data(&page);
    assert!(
        set_layout(
            &mut page,
            &mut flow(),
            "db",
            &data,
            &data.views[0],
            &DatabaseViewMode::Calendar,
            3
        )
        .unwrap()
        .doc_mutated
    );
    assert_checks(
        &page,
        &json!([[["blocks", "db", "prop:views", 0, "sort"], cases[1]]]),
    );
}

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_column_duplication() {
    let cases = yjs::array_cases();
    for shared in [false, true] {
        let mut page = seed(&cases, true, shared);
        let original = data(&page);
        let mut flow = flow();
        flow.authoring_mut("db").column_menu = Some(ColumnMenuState {
            column_id: "source".into(),
            rename_draft: "Source".into(),
            type_submenu_open: false,
        });
        assert!(
            handle_column_action(
                &mut page,
                &mut flow,
                "db",
                &original,
                &original.views[0],
                &ColumnAction::Duplicate,
                3
            )
            .unwrap()
            .doc_mutated
        );
        let updated = data(&page);
        let copy = updated
            .columns
            .iter()
            .find(|column| column.id != "source")
            .unwrap();
        let parents = [
            json!("blocks"),
            json!("db"),
            json!("prop:cells"),
            json!("row"),
            json!(copy.id),
        ];
        assert_fields(&page, &parents, &cases);
    }
}
