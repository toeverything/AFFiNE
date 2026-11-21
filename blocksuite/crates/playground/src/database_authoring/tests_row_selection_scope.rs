//! End-to-end tests that Table row selection acts only on the rows the view shows: a search, a
//! filter, a hidden or collapsed group, or a peer that hides or deletes a checked row keeps it
//! out of the selection bar, select-all, `Delete`, and `Backspace`.

use blocksuite_editor::database::{DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction};
use blocksuite_playground_doc::read::DatabaseGroupBy;
use ui::Modifiers;

use super::{tests::screen_pt_for_db_hit, tests_view_controls::Fixture};
use crate::PlaygroundTheme;

fn ids(f: &Fixture) -> Vec<String> {
    f.db().rows.iter().map(|r| r.row_id.clone()).collect()
}

fn selected(f: &Fixture) -> Vec<String> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.flow
            .database_state
            .state_for(&db)
            .selected_rows
            .into_iter()
            .collect()
    })
}

/// The rows the selection bar `Delete` removes, or `None` when the bar is hidden.
fn bar_rows(f: &Fixture) -> Option<Vec<String>> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteSelectedRows {
                    row_ids,
                }) => Some(row_ids.clone()),
                _ => None,
            })
    })
}

fn select(f: &Fixture, row: &str) {
    f.view_action(DatabaseViewAction::ToggleRowSelected { row_id: row.into() });
}

fn search(f: &Fixture, query: &str) {
    f.view_action(DatabaseViewAction::ToggleSearch);
    f.type_text(query);
    f.key("enter", Modifiers::default());
}

fn clear_search(f: &Fixture) {
    f.view_action(DatabaseViewAction::ToggleSearch);
    f.view_action(DatabaseViewAction::ClearSearch);
}

#[test]
fn search_filter_and_peer_deletes_keep_hidden_rows_out_of_selection_bar_and_delete() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let all = ["r1", "r2", "r3", "r4", "r5"];

    // 1. A search hides a checked row: it leaves the selection, the bar counts the shown one,
    //    and `Backspace` deletes only that row.
    select(&f, "r1");
    select(&f, "r2");
    search(&f, "card two");
    assert_eq!(selected(&f), ["r2"]);
    assert_eq!(bar_rows(&f).as_deref(), Some(&["r2".to_string()][..]));
    f.key("backspace", Modifiers::default());
    assert_eq!(ids(&f), ["r1", "r3", "r4", "r5"]);
    f.undo();
    assert_eq!(ids(&f), all);

    // 2. With every checked row hidden, `Backspace` deletes nothing.
    clear_search(&f);
    select(&f, "r1");
    search(&f, "five");
    assert!(selected(&f).is_empty());
    assert_eq!(bar_rows(&f), None);
    f.key("backspace", Modifiers::default());
    assert_eq!(ids(&f), all);

    // 3. Select-all checks only the rows the search shows; the bar `Delete` removes them.
    clear_search(&f);
    search(&f, "card t");
    f.click(|k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleAllRowsSelected { .. })
        )
    });
    assert_eq!(selected(&f), ["r2", "r3"]);
    f.click(|k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteSelectedRows { .. })
        )
    });
    assert_eq!(ids(&f), ["r1", "r4", "r5"]);
    f.undo();
    assert_eq!(ids(&f), all);

    // 4. A view filter written to the document hides a checked row the same way.
    clear_search(&f);
    for row in ["r2", "r4", "r5"] {
        select(&f, row);
    }
    let db = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        let filter = serde_json::json!({
            "type": "group",
            "op": "and",
            "conditions": [{
                "type": "filter",
                "left": { "type": "ref", "name": "col-est" },
                "function": "greatThan",
                "args": [{ "type": "constant", "value": 4 }]
            }]
        });
        page.set_database_view_filter(&db, "v-table", Some(filter), 9)
            .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    assert_eq!(selected(&f), ["r2", "r4"], "`r5` estimates 1.5");

    // 5. A peer deletes a checked row: no stale id stays checked.
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        page.delete_database_row(&db, "r2", 10).unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    assert_eq!(selected(&f), ["r4"]);
    assert_eq!(bar_rows(&f).as_deref(), Some(&["r4".to_string()][..]));
}

/// Group the Table by `Status`, with `hide` set on the groups `hidden`.
fn group_table(f: &Fixture, hidden: &[&str]) {
    let db = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        let group_by = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-status".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        };
        page.set_database_view_group_by(&db, "v-table", Some(group_by), 20)
            .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    let props: Vec<_> = ["Ungroups", "opt-todo", "opt-doing", "opt-done"]
        .iter()
        .map(|key| serde_json::json!({ "key": key, "hide": hidden.contains(key) }))
        .collect();
    f.set_group_properties("v-table", serde_json::Value::Array(props));
}

fn reopened_ids(f: &Fixture) -> Vec<String> {
    f.reopened_db().rows.into_iter().map(|r| r.row_id).collect()
}

#[test]
fn hidden_and_collapsed_groups_keep_their_rows_out_of_select_all_and_delete() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let all = ["r1", "r2", "r3", "r4", "r5"];
    let delete_bar = |k: &DatabaseAuthoringHitKind| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteSelectedRows { .. })
        )
    };

    // 1. The hidden `Todo` group shows none of `r1..r3`: select-all checks `r4` and `r5`, and
    //    the bar `Delete` removes only them in one undo step.
    group_table(&f, &["opt-todo"]);
    f.click(|k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleAllRowsSelected { .. })
        )
    });
    assert_eq!(selected(&f), ["r4", "r5"]);
    assert_eq!(bar_rows(&f), Some(vec!["r4".into(), "r5".into()]));
    f.click(delete_bar);
    assert_eq!(reopened_ids(&f), ["r1", "r2", "r3"]);
    f.undo();
    assert_eq!(reopened_ids(&f), all);

    // 2. Rows checked in two groups, then a click collapses `Todo`: the bar, `Delete`, and
    //    `Backspace` act only on the checked row of the expanded `Doing` group.
    group_table(&f, &[]);
    let collapse_todo = |f: &Fixture| {
        let db = f.db.clone();
        let pt = f.update(|v, w, _| {
            screen_pt_for_db_hit(v, w, &db, |k| {
                matches!(k, DatabaseHitKind::ToggleGroup { group_key } if group_key == "opt-todo")
            })
        });
        f.hw.simulate_click(pt);
        f.tick();
    };
    for (step, delete) in [
        ("bar", None),
        ("backspace", Some("backspace")),
        ("delete", Some("delete")),
    ] {
        select(&f, "r2");
        select(&f, "r4");
        collapse_todo(&f);
        assert_eq!(bar_rows(&f), Some(vec!["r4".into()]), "{step}");
        match delete {
            None => f.click(delete_bar),
            Some(key) => f.key(key, Modifiers::default()),
        }
        assert_eq!(reopened_ids(&f), ["r1", "r2", "r3", "r5"], "{step}");
        f.undo();
        assert_eq!(reopened_ids(&f), all, "{step}");
        collapse_todo(&f);
    }
}
