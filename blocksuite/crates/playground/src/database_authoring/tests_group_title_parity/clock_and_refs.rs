//! Regressions for W21-J R3 P1-2 & Guard P2-1:
//! - `date-relative` group `+` uses real wall-clock `flow_state.clock_ms` (not monotonic `now_ms`)
//! - Unaliased `@Doc` page reference `rich-text` group `+` resolves real `page_titles`, expands
//!   collapsed group, focuses title, and undoes in one step
//! - Kanban lane header `+` applies view filter defaults and pre-fills title draft

use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        DatabaseAuthoringHitKind, DatabaseHitKind, KANBAN_LANE_HEADER_HEIGHT,
        group_header_ops_rects,
    },
};
use blocksuite_playground_doc::{
    read::DatabaseCellValue,
    schema::{DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
};
use serde_json::json;
use ui::{Direction, Modifiers, MouseMoveEvent, PlatformInput, point, px};
use y_octo::{TextDeltaOp, TextInsert, TypePath, TypeTarget};

use super::{
    linked_page_attrs,
    sticky_header::{add_row, seed_db_doc},
    undo_key_event,
    wide_and_rtl::open_custom_database,
};
use crate::HOME_PAGE_ID;

#[test]
fn desktop_table_date_relative_group_add_uses_wall_clock_ms() {
    let wall_clock_ms: i64 = 1_781_524_800_000; // 2026-06-15T12:00:00Z
    let db_id = "db-date-rel".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "r-today".into(),
        BTreeMap::from([("c-date".into(), DatabaseCellSpec::Integer(wall_clock_ms))]),
    );
    let mut doc = seed_db_doc(
        "w21j-r3-date-rel",
        52,
        &db_id,
        DatabaseSpec {
            title: "Schedule".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    name: "Task".into(),
                    column_type: "title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "c-date".into(),
                    name: "Due".into(),
                    column_type: "date".into(),
                    data: json!({}),
                },
            ],
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": [
                        {"id": "title", "width": 200},
                        {"id": "c-date", "width": 180}
                    ],
                    "groupBy": {
                        "type": "groupBy",
                        "columnId": "c-date",
                        "name": "date-relative",
                        "hideEmpty": true
                    }
                }),
            }],
        },
        &[],
    );
    add_row(&mut doc, &db_id, "r-today", "Today Task", 4);
    let _ = doc
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .stop_capturing();

    let (_platform, app, win, hw) = open_custom_database(doc, 1000, 760, Direction::Ltr);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_calendar_clock(Some(std::rc::Rc::new(move || (wall_clock_ms, 0))));
            v.flow.database_state.mark_dirty(&db_id);
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();

    let add_pt = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let toggle = v
                    .database_hits(&db_id)
                    .iter()
                    .find(|h| {
                        matches!(&h.kind, DatabaseHitKind::ToggleGroup { group_key } if group_key == "today")
                    })
                    .expect("today ToggleGroup");
                let (add_r, _) = group_header_ops_rects(toggle.rect, false);
                let sr = v
                    .database_local_rect_to_screen(&db_id, add_r, false, w)
                    .expect("today + screen rect");
                point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
            })
        })
        .expect("today + point");

    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(
                db.rows.len(),
                2,
                "clicking + on 'today' group must insert row using clock_ms"
            );
            let new_row = db
                .rows
                .iter()
                .find(|r| r.row_id != "r-today")
                .expect("inserted row");
            let seeded = db
                .cell(&new_row.row_id, "c-date")
                .and_then(DatabaseCellValue::as_f64)
                .expect("seeded date cell");
            assert!(
                (seeded - wall_clock_ms as f64).abs() < 86_400_000.0,
                "seeded date must be 2026-06-15 (~{wall_clock_ms}), not 1970: got {seeded}"
            );
        })
        .unwrap();
    });
}

#[test]
fn desktop_table_richtext_unaliased_page_ref_group_add_uses_page_titles_and_expands() {
    let db_id = "db-ref-group".to_string();
    let mut doc = seed_db_doc(
        "w21j-r3-ref-group",
        53,
        &db_id,
        DatabaseSpec {
            title: "Linked Notes".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    name: "Task".into(),
                    column_type: "title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "c-note".into(),
                    name: "Ref".into(),
                    column_type: "rich-text".into(),
                    data: json!({}),
                },
            ],
            cells: BTreeMap::new(),
            views: vec![DatabaseViewSpec {
                id: "v-table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "columns": [
                        {"id": "title", "width": 200},
                        {"id": "c-note", "width": 200}
                    ],
                    "groupBy": {
                        "type": "groupBy",
                        "columnId": "c-note",
                        "name": "text",
                        "hideEmpty": false
                    }
                }),
            }],
        },
        &[("p-roadmap", "Roadmap")],
    );
    add_row(&mut doc, &db_id, "r-1", "Item 1", 4);
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.set_database_cell_value(
        &db_id,
        "r-1",
        "c-note",
        DatabaseCellSpec::RichText(String::new()),
        5,
    )
    .unwrap();
    let target = TypeTarget::Path(
        TypePath::root("blocks")
            .key(&db_id)
            .key("prop:cells")
            .key("r-1")
            .key("c-note")
            .key("value"),
    );
    page.inner_mut()
        .text_apply_delta(
            &target,
            &[TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(linked_page_attrs("p-roadmap")),
            }],
        )
        .unwrap();
    let _ = page.stop_capturing();

    let (_platform, app, win, hw) = open_custom_database(doc, 1000, 760, Direction::Ltr);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.page_titles.insert("p-roadmap".into(), "Roadmap".into());
            v.flow.database_state.mark_dirty(&db_id);
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();

    let (add_pt, key) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let key = v
                    .database_hits(&db_id)
                    .iter()
                    .find_map(|h| match &h.kind {
                        DatabaseHitKind::ToggleGroup { group_key }
                            if !group_key.is_empty() && group_key != "Ungroups" =>
                        {
                            Some(group_key.clone())
                        }
                        _ => None,
                    })
                    .expect("Roadmap rich-text group");
                v.flow.database_state.toggle_group(&db_id, &key);
                cx.notify();
                let toggle = v
                    .database_hits(&db_id)
                    .iter()
                    .find(|h| {
                        matches!(&h.kind, DatabaseHitKind::ToggleGroup { group_key } if group_key == &key)
                    })
                    .expect("collapsed Roadmap ToggleGroup");
                let (add_r, _) = group_header_ops_rects(toggle.rect, false);
                let sr = v
                    .database_local_rect_to_screen(&db_id, add_r, false, w)
                    .expect("Roadmap + screen rect");
                (point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5)), key)
            })
        })
        .expect("Roadmap + point");

    hw.request_frame();
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(
                db.rows.len(),
                2,
                "clicking + on @Doc rich-text group must insert row via page_titles"
            );
            let new_row = db
                .rows
                .iter()
                .find(|r| r.row_id != "r-1")
                .expect("inserted row");
            assert_eq!(
                db.cell(&new_row.row_id, "c-note")
                    .and_then(DatabaseCellValue::as_str),
                Some("Roadmap"),
                "new row must inherit resolved page_titles label 'Roadmap'"
            );
            let ui_state = v.flow.database_state.state_for(&db_id);
            assert!(
                !ui_state.collapsed_groups.contains(&key),
                "collapsed group must auto-expand"
            );
            assert!(
                ui_state
                    .authoring
                    .active_cell
                    .as_ref()
                    .is_some_and(|ed| ed.col_type == "title"),
                "new row title must enter inline editing"
            );
            v.dismiss_database_transient_on_escape(w, cx);
            let _ = v.editor_key_down(&undo_key_event(false), w, cx);
        })
        .unwrap();
    });
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(db.rows.len(), 1, "one Undo must remove the inserted row");
        })
        .unwrap();
    });
}

#[test]
fn desktop_kanban_header_add_applies_filter_defaults_and_title_draft() {
    let db_id = "db-kanban-filter".to_string();
    let mut cells = BTreeMap::new();
    cells.insert(
        "r-1".into(),
        BTreeMap::from([
            ("c-status".into(), DatabaseCellSpec::Text("opt-todo".into())),
            ("c-tag".into(), DatabaseCellSpec::Text("opt-p1".into())),
        ]),
    );
    let mut doc = seed_db_doc(
        "w21j-r3-kanban-filter",
        54,
        &db_id,
        DatabaseSpec {
            title: "Board".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    name: "Task".into(),
                    column_type: "title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "c-status".into(),
                    name: "Status".into(),
                    column_type: "select".into(),
                    data: json!({"options": [{"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)"}]}),
                },
                DatabaseColumnSpec {
                    id: "c-tag".into(),
                    name: "Priority".into(),
                    column_type: "select".into(),
                    data: json!({"options": [{"id": "opt-p1", "value": "P1", "color": "var(--affine-tag-red)"}]}),
                },
            ],
            cells,
            views: vec![DatabaseViewSpec {
                id: "v-kanban".into(),
                name: "Kanban".into(),
                mode: "kanban".into(),
                raw: json!({
                    "columns": [
                        {"id": "title", "width": 200},
                        {"id": "c-status", "width": 160},
                        {"id": "c-tag", "width": 160}
                    ],
                    "filter": {
                        "type": "group",
                        "op": "and",
                        "conditions": [
                            {"type": "filter", "left": {"type": "ref", "name": "title"}, "function": "contains", "args": [{"type": "literal", "value": "Sprint"}]},
                            {"type": "filter", "left": {"type": "ref", "name": "c-tag"}, "function": "isOneOf", "args": [{"type": "literal", "value": ["opt-p1"]}]}
                        ]
                    }
                }),
            }],
        },
        &[],
    );
    add_row(&mut doc, &db_id, "r-1", "Sprint Seed", 4);
    let _ = doc
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .stop_capturing();

    let (_platform, app, win, hw) = open_custom_database(doc, 1000, 760, Direction::Ltr);

    let add_pt = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let lane_rect =
                    v.flow
                        .database_authoring_hits(&db_id)
                        .iter()
                        .find_map(|h| match &h.kind {
                            DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                                bucket_key, ..
                            } if bucket_key == "opt-todo" => Some(h.rect),
                            _ => None,
                        })
                        .expect("Todo kanban lane");
                let (add_r, _) = group_header_ops_rects(
                    FlowRect::new(
                        lane_rect.x,
                        lane_rect.y,
                        lane_rect.w,
                        KANBAN_LANE_HEADER_HEIGHT,
                    ),
                    false,
                );
                let sr = v
                    .database_local_rect_to_screen(&db_id, add_r, true, w)
                    .expect("Kanban header + screen rect");
                point(px(sr.x + sr.w * 0.5), px(sr.y + sr.h * 0.5))
            })
        })
        .expect("Kanban header + point");

    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: add_pt,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    hw.request_frame();
    hw.simulate_click(add_pt);
    hw.request_frame();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let db = v.database_data(&db_id).expect("db");
            assert_eq!(db.rows.len(), 2, "Kanban header + must insert a card");
            let new_row = db
                .rows
                .iter()
                .find(|r| r.row_id != "r-1")
                .expect("inserted card");
            assert_eq!(
                new_row.title.plain, "Sprint",
                "Kanban header + must apply title filter default"
            );
            assert_eq!(
                db.cell(&new_row.row_id, "c-tag")
                    .and_then(DatabaseCellValue::as_str),
                Some("opt-p1"),
                "Kanban header + must apply non-group filter default"
            );
            let active = v
                .flow
                .database_state
                .state_for(&db_id)
                .authoring
                .active_cell
                .clone()
                .expect("focused title cell");
            assert_eq!(
                active.draft, "Sprint",
                "Kanban header + must pre-fill active_cell title draft"
            );
        })
        .unwrap();
    });
}
