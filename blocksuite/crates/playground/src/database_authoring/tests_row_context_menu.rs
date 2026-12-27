//! End-to-end tests of the right click and `/` entries of the database row and card menus:
//! Table rows (single and multi-row menu), Kanban cards, and Calendar events.

use blocksuite_editor::database::{DatabaseAuthoringHitKind as Hit, RowMenuAnchor, RowMenuState};
use ui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

use super::{tests::screen_pt_for_auth_hit, tests_view_controls::Fixture};
use crate::PlaygroundTheme;

fn right_click(f: &Fixture, pred: impl Fn(&Hit) -> bool) {
    let db = f.db.clone();
    let position = f.update(|v, w, _| screen_pt_for_auth_hit(v, w, &db, pred));
    f.hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::none(),
    }));
    for down in [true, false] {
        f.hw.dispatch_input(if down {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            })
        } else {
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
            })
        });
    }
    f.tick();
}

fn cell(row: &'static str, column: &'static str) -> impl Fn(&Hit) -> bool {
    move |k| matches!(k, Hit::EditCell { row_id, column_id, .. } if row_id == row && column_id == column)
}

/// The open row menu, its item kinds, whether the editor context menu is open, and the
/// checked rows.
fn menu_state(f: &Fixture) -> (Option<RowMenuState>, Vec<Hit>, bool, Vec<String>) {
    let db = f.db.clone();
    f.update(|v, w, _| {
        let st = v.flow.database_state.state_for(&db);
        let items = v
            .flow_layout()
            .and_then(|layout| v.database_popover_overlay(&layout, w))
            .map(|(_, ov)| ov.hits.into_iter().map(|h| h.kind).collect())
            .unwrap_or_default();
        (
            st.authoring.row_menu,
            items,
            v.overlays.context_menu().is_some(),
            st.selected_rows.into_iter().collect(),
        )
    })
}

fn ids(f: &Fixture) -> Vec<String> {
    f.db().rows.iter().map(|r| r.row_id.clone()).collect()
}

#[test]
fn right_click_and_slash_open_table_row_menus_without_duplicate() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let all = ["r1", "r2", "r3", "r4", "r5"];

    // 1. A right click on a cell selects the row and opens the single-row menu at that cell.
    right_click(&f, cell("r2", "col-est"));
    let (menu, items, editor_menu, selected) = menu_state(&f);
    let menu = menu.expect("row menu");
    assert_eq!(menu.row_id, "r2");
    assert_eq!(menu.anchor, RowMenuAnchor::Cell("col-est".into()));
    assert!(!menu.multi_row);
    assert!(!editor_menu, "the editor Copy/Cut/Paste menu stays closed");
    assert_eq!(selected, ["r2"]);
    let row = || "r2".to_string();
    assert_eq!(
        items,
        [
            Hit::OpenRowPeek { row_id: row() },
            Hit::RowMenuInsertAbove { row_id: row() },
            Hit::RowMenuInsertBelow { row_id: row() },
            Hit::RowMenuDelete { row_id: row() },
        ]
    );
    let db = f.db.clone();
    let (bounds, cell_box) = f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
        let rect = v
            .flow
            .database_authoring_hits(&db)
            .iter()
            .find(|h| cell("r2", "col-est")(&h.kind))
            .map(|h| h.rect)
            .unwrap();
        let cell_box = v.database_local_rect_to_screen(&db, rect, true, w).unwrap();
        (ov.bounds, cell_box)
    });
    assert_eq!(bounds.x, cell_box.x.round(), "menu starts at the cell");
    assert!(bounds.y >= cell_box.bottom(), "menu opens below the cell");

    // 2. With a second row checked, a right click on a checked row opens the multi-row menu.
    f.key("escape", Modifiers::default());
    f.view_action(
        blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected {
            row_id: "r3".into(),
        },
    );
    right_click(&f, cell("r3", "title"));
    let (menu, items, _, selected) = menu_state(&f);
    let rows = vec!["r2".to_string(), "r3".to_string()];
    assert!(menu.expect("multi-row menu").multi_row);
    assert_eq!(selected, rows);
    assert_eq!(items, [Hit::RowMenuCopyRows, Hit::RowMenuDeleteRows]);
    f.click(|k| *k == Hit::RowMenuCopyRows);
    let copied = f.update(|v, _, cx| {
        (
            cx.read_from_clipboard().and_then(|item| item.text()),
            v.overlays.context_toast_message().map(str::to_string),
        )
    });
    let text = copied.0.expect("copied rows");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("Card Two\t") && lines[1].starts_with("Card Three\t"));
    assert_eq!(copied.1.as_deref(), Some("2 rows copied to clipboard"));
    assert!(menu_state(&f).0.is_none());

    // 3. `Delete Rows` deletes both rows in one undo step.
    right_click(&f, cell("r2", "title"));
    f.click(|k| *k == Hit::RowMenuDeleteRows);
    assert_eq!(ids(&f), ["r1", "r4", "r5"]);
    f.undo();
    assert_eq!(ids(&f), all);

    // 4. A right click on an unchecked row replaces the row selection with that row.
    f.view_action(
        blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected {
            row_id: "r1".into(),
        },
    );
    f.view_action(
        blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected {
            row_id: "r5".into(),
        },
    );
    right_click(&f, cell("r4", "title"));
    let (menu, _, _, selected) = menu_state(&f);
    assert!(!menu.expect("row menu").multi_row);
    assert_eq!(selected, ["r4"]);

    // 5. `/` on a focused cell selects its row and opens the row menu at the cell; `/` on a
    //    row selection does nothing.
    f.key("escape", Modifiers::default());
    f.key("enter", Modifiers::default());
    let slash = |f: &Fixture| {
        let event = super::tests::key_event("/", Some("/"), Modifiers::default());
        f.update(|v, w, cx| v.editor_key_down(&event, w, cx))
    };
    slash(&f);
    let (menu, _, _, selected) = menu_state(&f);
    let menu = menu.expect("row menu");
    assert_eq!(
        (menu.row_id.as_str(), menu.anchor),
        ("r4", RowMenuAnchor::Cell("title".into()))
    );
    assert_eq!(selected, ["r4"]);
    f.key("escape", Modifiers::default());
    assert!(menu_state(&f).0.is_none());
    slash(&f);
    assert!(menu_state(&f).0.is_none(), "a row selection takes no `/`");
}

#[test]
fn right_click_opens_kanban_card_menu_and_no_menu_on_calendar_events() {
    let f = Fixture::open(PlaygroundTheme::Light);

    f.switch_view("v-kanban");
    right_click(&f, cell("r1", "title"));
    let (menu, items, editor_menu, selected) = menu_state(&f);
    let menu = menu.expect("card menu");
    assert_eq!(menu.origin_bucket_key.as_deref(), Some("opt-todo"));
    assert_eq!(menu.anchor, RowMenuAnchor::Cell("title".into()));
    assert!(!editor_menu);
    assert!(selected.is_empty(), "a card has no Table row selection");
    let row = || "r1".to_string();
    assert_eq!(
        items,
        [
            Hit::OpenRowPeek { row_id: row() },
            Hit::RowMenuOpenMoveTo,
            Hit::RowMenuInsertAbove { row_id: row() },
            Hit::RowMenuInsertBelow { row_id: row() },
            Hit::RowMenuDelete { row_id: row() },
        ]
    );
    f.key("escape", Modifiers::default());

    f.switch_view("v-cal");
    right_click(
        &f,
        |k| matches!(k, Hit::CalendarDragEventStart { row_id, .. } if row_id == "r2"),
    );
    let (menu, items, editor_menu, _) = menu_state(&f);
    assert!(menu.is_none() && items.is_empty() && !editor_menu);
}

/// A Table grouped by a multi-select column with a checkbox column: `row-1` shows in the
/// `opt-todo` and `opt-done` groups, `row-2` only in `opt-todo`.
fn grouped_twin_table() -> (crate::room_client::DocState, String) {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    };
    use serde_json::json;

    let mut state = crate::room_client::DocState::new("row-menu-twin", 78).unwrap();
    state
        .workspace
        .create_page(crate::HOME_PAGE_ID, "Twin rows", 1)
        .unwrap();
    let db_id = "db-twin".to_string();
    let page = state.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "Twin rows".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "p-note",
        BlockSpec::Note { xywh: None },
        Some("p-root"),
        None,
        2,
    )
    .unwrap();
    let column = |id: &str, ty: &str, data| DatabaseColumnSpec {
        id: id.into(),
        column_type: ty.into(),
        name: id.into(),
        data,
    };
    let tags = |ids: &[&str]| {
        BTreeMap::from([(
            "col-tags".to_string(),
            DatabaseCellSpec::MultiSelect(ids.iter().map(|id| id.to_string()).collect()),
        )])
    };
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Twin".into(),
            columns: vec![
                column("title", "title", json!({})),
                column(
                    "col-tags",
                    "multi-select",
                    json!({ "options": [
                        { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                        { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                    ] }),
                ),
                column("col-done", "checkbox", json!({})),
            ],
            views: vec![DatabaseViewSpec {
                id: "v-table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "groupBy": { "type": "groupBy", "columnId": "col-tags", "name": "multi-select" },
                    "columns": [
                        { "id": "title", "width": 180 },
                        { "id": "col-tags", "width": 160 },
                        { "id": "col-done", "width": 90 }
                    ]
                }),
            }],
            cells: BTreeMap::from([
                ("row-1".to_string(), tags(&["opt-todo", "opt-done"])),
                ("row-2".to_string(), tags(&["opt-todo"])),
            ]),
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    for (idx, (rid, title)) in [("row-1", "Twin"), ("row-2", "Single")]
        .into_iter()
        .enumerate()
    {
        page.add_block(
            rid,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: title.into(),
            },
            Some(&db_id),
            None,
            10 + idx as u64,
        )
        .unwrap();
    }
    page.stop_capturing().unwrap();
    (state, db_id)
}

#[test]
fn right_click_and_slash_anchor_checkbox_cells_in_the_group_of_a_twin_row() {
    use blocksuite_editor::database::DatabaseHitKind;
    use ui::{point, px};

    let (doc, db) = grouped_twin_table();
    let (platform, app, win, hw) =
        super::tests_dnd_motion::spawn_view(1280, 800, crate::PlaygroundMode::Page, doc);
    let tick = || {
        hw.request_frame();
        platform.run_until_parked();
    };
    tick();
    // The `col-done` cells of `row-1`, in display order, as (block-local y, screen rect).
    let checkbox_cells = || {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                v.flow
                    .database_hits(&db)
                    .iter()
                    .filter(|h| {
                        matches!(&h.kind, DatabaseHitKind::ToggleCheckbox { row_id, column_id, .. }
                            if row_id == "row-1" && column_id == "col-done")
                    })
                    .map(|h| {
                        let screen = v
                            .database_local_rect_to_screen(&db, h.rect, h.scrolls_x, w)
                            .unwrap();
                        (h.rect.y + 1.0, screen)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap()
        })
    };
    let menu = || {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let st = v.flow.database_state.state_for(&db);
                let layout = v.flow_layout().unwrap();
                let bounds = v
                    .database_popover_overlay(&layout, w)
                    .map(|(_, ov)| ov.bounds);
                (st.authoring.row_menu, bounds)
            })
            .unwrap()
        })
    };
    let cells = checkbox_cells();
    assert_eq!(cells.len(), 2, "row-1 shows in two groups");
    let (local_y, second) = cells[1];
    let group = app.update(|cx| win.read(cx).unwrap().table_group_at(&db, local_y));
    assert!(group.is_some());

    // 1. A right click on the checkbox cell of the second group opens the row menu at it.
    let position = point(px(second.x + second.w * 0.5), px(second.y + second.h * 0.5));
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::none(),
    }));
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Right,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    tick();
    let (row_menu, bounds) = menu();
    let row_menu = row_menu.expect("row menu");
    assert_eq!(
        (
            row_menu.row_id.as_str(),
            &row_menu.anchor,
            &row_menu.table_group_key
        ),
        ("row-1", &RowMenuAnchor::Cell("col-done".into()), &group)
    );
    let cells = checkbox_cells();
    let bounds = bounds.expect("menu popover");
    assert_eq!(
        bounds.x,
        cells[1].1.x.round(),
        "menu starts at the second cell"
    );
    assert!(bounds.y >= cells[1].1.bottom() && bounds.y < cells[1].1.bottom() + 12.0);

    // 2. `/` on the focused checkbox cell of the second group opens the menu at that cell.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let escape = super::tests::key_event("escape", None, Modifiers::default());
            v.editor_key_down(&escape, w, cx);
            let data = v.database_snapshot_data(&db).unwrap();
            let state = &mut v.flow.database_state;
            state.clear_table_focus(&db);
            state.focus_table_cell(
                &db,
                &data,
                ("row-1".into(), "col-done".into()),
                group.as_deref(),
            );
            cx.notify();
        })
        .unwrap()
    });
    tick();
    assert!(menu().0.is_none());
    let slash = super::tests::key_event("/", Some("/"), Modifiers::default());
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.editor_key_down(&slash, w, cx))
            .unwrap()
    });
    tick();
    let (row_menu, bounds) = menu();
    let row_menu = row_menu.expect("row menu");
    assert_eq!(
        (&row_menu.anchor, &row_menu.table_group_key),
        (&RowMenuAnchor::Cell("col-done".into()), &group)
    );
    let cells = checkbox_cells();
    let bounds = bounds.expect("menu popover");
    assert_eq!(bounds.x, cells[1].1.x.round());
    assert!(bounds.y >= cells[1].1.bottom() && bounds.y < cells[1].1.bottom() + 12.0);
}

#[test]
fn right_click_table_column_header_opens_column_menu_instead_of_generic_context_menu() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let status_col = f
        .db()
        .columns
        .iter()
        .find(|c| c.name == "Status")
        .expect("Status column")
        .id
        .clone();
    let col_menu_and_ctx = || {
        f.update(|v, _, _| {
            let st = v.flow.database_state.state_for(&db);
            (
                st.authoring.column_menu.map(|m| m.column_id),
                v.overlays.context_menu().is_some(),
            )
        })
    };

    // 1. Right-click Title column header -> opens column_menu for "title", NOT generic context menu.
    right_click(
        &f,
        |k| matches!(k, Hit::OpenColumnMenu { column_id } if column_id == "title"),
    );
    assert_eq!(
        col_menu_and_ctx(),
        (Some("title".to_string()), false),
        "right-clicking Title header must open its column menu instead of generic Copy/Cut/Paste"
    );

    // 2. Right-click Status column header -> switches column_menu to Status, NOT generic context menu.
    let target = status_col.clone();
    right_click(
        &f,
        move |k| matches!(k, Hit::OpenColumnMenu { column_id } if *column_id == target),
    );
    assert_eq!(
        col_menu_and_ctx(),
        (Some(status_col.clone()), false),
        "right-clicking Status header must open its column menu instead of generic Copy/Cut/Paste"
    );

    // 3. Read-only mode must not open column menu on right click.
    f.update(|v, _, cx| {
        v.dismiss_all_database_authoring(None, cx);
        v.page_readonly = true;
        cx.notify();
    });
    f.tick();
    let target = status_col.clone();
    right_click(
        &f,
        move |k| matches!(k, Hit::OpenColumnMenu { column_id } if *column_id == target),
    );
    assert_eq!(
        col_menu_and_ctx().0,
        None,
        "readonly table must not open column menu on right-click"
    );
}
