//! End-to-end tests of Kanban order and `+ Add Group`, toolbar `Search`, and calendar resizing.

use std::collections::BTreeSet;

use blocksuite_editor::block_flow::FlowRect;

use blocksuite_editor::database::{self, DatabaseAuthoringHitKind, DatabaseViewAction};
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseData},
    session::{DatabaseRowGroupUpdate, PageDocSession},
};
use ui::Modifiers;
use y_octo::{Any, SessionReadValue, TypePath, TypeTarget};

use super::{
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_view_controls::Fixture,
};
use crate::PlaygroundTheme;

fn lane_keys(f: &Fixture) -> Vec<String> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .filter_map(|hit| match &hit.kind {
                DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. } => {
                    Some(bucket_key.clone())
                }
                _ => None,
            })
            .collect()
    })
}

fn group_order(db: &DatabaseData) -> Vec<String> {
    let view = db
        .views
        .iter()
        .find(|v| v.id == "v-kanban")
        .expect("kanban view");
    view.group_properties
        .iter()
        .map(|gp| gp.key.clone())
        .collect()
}

fn option_names(db: &DatabaseData) -> Vec<String> {
    let column = db.columns.iter().find(|c| c.id == "col-status").unwrap();
    column
        .select_options()
        .into_iter()
        .map(|o| o.value)
        .collect()
}

/// Rows the active view shows, read from the title cells, cards, or calendar events it lays out.
fn shown_rows(f: &Fixture) -> BTreeSet<String> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .filter_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::EditCell {
                    row_id, col_type, ..
                } if col_type == "title" => Some(row_id.clone()),
                DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                | DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } => {
                    Some(row_id.clone())
                }
                _ => None,
            })
            .collect()
    })
}

fn rows(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

#[test]
fn add_group_creates_a_lane_with_reopen_and_undo() {
    let f = Fixture::open(PlaygroundTheme::Light);
    f.switch_view("v-kanban");
    assert_eq!(
        lane_keys(&f),
        ["Ungroups", "opt-todo", "opt-doing", "opt-done"]
    );

    let db = f.db.clone();
    f.update(|v, _, cx| {
        let max_x = v
            .flow_layout()
            .unwrap()
            .block(&db)
            .unwrap()
            .body
            .code_scroll
            .unwrap()
            .max_x;
        v.scroll_database_x(&db, max_x, cx);
    });
    f.view_action(DatabaseViewAction::OpenAddGroup);
    f.type_text("QA Review");
    f.key("enter", Modifiers::default());
    assert_eq!(
        option_names(&f.db()),
        ["Todo", "Doing", "Done", "QA Review"]
    );
    assert_eq!(lane_keys(&f).len(), 5);
    assert_eq!(
        option_names(&f.reopened_db()).last().map(String::as_str),
        Some("QA Review")
    );
    f.undo();
    assert_eq!(option_names(&f.db()), ["Todo", "Doing", "Done"]);
    assert_eq!(lane_keys(&f).len(), 4);
}

fn lane_header_point(f: &Fixture, key: &str) -> (f32, f32) {
    f.update(|v, w, _| {
        let rect = v.kanban_lane_header(&f.db, key).unwrap();
        let screen = v
            .database_clipped_local_rect_to_screen(&f.db, rect, true, w)
            .unwrap();
        (screen.x + 24.0, screen.y + 14.0)
    })
}

fn board_peer(f: &Fixture) -> PageDocSession {
    let mut peer = PageDocSession::new("board-peer", 72_311).unwrap();
    let seed = f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
    peer.apply_remote_update_v1(&seed).unwrap();
    peer
}

fn apply_board_peer(f: &Fixture, update: &[u8]) {
    f.update(|v, _, cx| {
        v.page_mut()
            .unwrap()
            .apply_remote_update_v1(update)
            .unwrap();
        v.refresh_document();
        cx.notify();
    });
}

#[test]
fn kanban_first_lane_drag_keeps_ungrouped_first_after_reopen_and_undo() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = &f.db;
    let mut peer = board_peer(&f);
    let remove_defaults = peer
        .structural_edit(40, |page| {
            let views = TypeTarget::Path(TypePath::root("blocks").key(db).key("prop:views"));
            for item in page.inner().read_array(&views)? {
                let SessionReadValue::Map(id) = item else {
                    continue;
                };
                let view = TypeTarget::Identity(id);
                if matches!(
                    page.inner().get_map_value(&view, "id")?,
                    Some(SessionReadValue::Any(Any::String(ref id))) if id == "v-kanban"
                ) {
                    page.inner_mut().map_remove(&view, "groupProperties")?;
                    break;
                }
            }
            Ok(())
        })
        .unwrap()
        .unwrap();
    apply_board_peer(&f, &remove_defaults.update);

    f.switch_view("v-kanban");
    let has_group_properties = || {
        f.update(|v, _, _| {
            v.page().unwrap().export_slice_props(db).unwrap()["prop:views"]
                .as_array()
                .unwrap()
                .iter()
                .find(|view| view["id"] == "v-kanban")
                .unwrap()
                .get("groupProperties")
                .is_some()
        })
    };
    let before = ["Ungroups", "opt-todo", "opt-doing", "opt-done"];
    let after = ["Ungroups", "opt-doing", "opt-todo", "opt-done"];
    assert_eq!(lane_keys(&f), before);
    assert!(!has_group_properties());

    let (sx, sy) = lane_header_point(&f, "opt-doing");
    let (ex, ey) = lane_header_point(&f, "opt-todo");
    mouse_down(&f.hw, sx, sy);
    mouse_move(&f.hw, ex, ey, true);
    f.tick();
    assert_eq!(lane_keys(&f), before);
    f.update(|_, w, _| {
        assert!(
            w.frame_snapshot()
                .elements
                .contains_key("overlay.kanban_lane_drop_indicator")
        );
    });
    mouse_up(&f.hw, ex, ey);
    f.tick();
    assert_eq!(lane_keys(&f), after);
    let reopened = f.reopened_db();
    assert_eq!(group_order(&reopened), after);
    let view = reopened.views.iter().find(|v| v.id == "v-kanban").unwrap();
    let (_, visible, _) =
        database::resolve_grouped_view_buckets(view, &reopened, 0, &|_| 0, &Default::default())
            .unwrap();
    assert_eq!(
        visible.iter().map(|b| b.key.as_str()).collect::<Vec<_>>(),
        after
    );

    f.undo();
    assert_eq!(lane_keys(&f), before);
    assert!(!has_group_properties());
}

#[test]
fn kanban_lane_drop_keeps_preview_side_after_peer_reorder_without_extra_undo() {
    for (source, target, after, peer_moves) in [
        ("opt-todo", "opt-doing", true, false),
        ("opt-todo", "opt-doing", true, true),
        ("opt-doing", "opt-todo", false, true),
    ] {
        let f = Fixture::open(PlaygroundTheme::Light);
        let db = &f.db;
        f.update(|v, _, cx| {
            v.set_page_full_width(crate::HOME_PAGE_ID, true);
            cx.notify();
        });
        f.switch_view("v-kanban");
        let initial = ["Ungroups", "opt-todo", "opt-doing", "opt-done"];
        let reordered = ["Ungroups", "opt-doing", "opt-todo", "opt-done"];
        assert_eq!(lane_keys(&f), initial);
        f.update(|v, _, cx| {
            v.page_mut()
                .unwrap()
                .rename_database_column(db, "col-est", "Edited Estimate", 45)
                .unwrap()
                .unwrap();
            v.refresh_document();
            cx.notify();
        });
        let mut peer = board_peer(&f);
        let (sx, sy) = lane_header_point(&f, source);
        let (ex, ey) = lane_header_point(&f, target);
        mouse_down(&f.hw, sx, sy);
        mouse_move(&f.hw, ex, ey, true);
        f.tick();
        f.update(|v, w, _| {
            let Some(super::DatabaseDragState::KanbanLane(drag)) = &v.database_drag else {
                panic!("expected a lane drag");
            };
            let line = v.kanban_lane_drop_line(drag, w).unwrap();
            let header = v.kanban_lane_header(db, target).unwrap();
            let rect = v
                .database_local_rect_to_screen(db, header, true, w)
                .unwrap();
            let expected_x = if after { rect.right() - 2.0 } else { rect.x };
            assert!((line.x - expected_x).abs() < 0.1);
        });
        if peer_moves {
            let remote = peer
                .move_database_kanban_lane(
                    db,
                    "v-kanban",
                    &initial.map(String::from),
                    source,
                    (target, after),
                    60,
                )
                .unwrap()
                .unwrap();
            apply_board_peer(&f, &remote.update);
            assert_eq!(lane_keys(&f), reordered);
        }
        let encode = || f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
        let before_release = encode();
        mouse_up(&f.hw, ex, ey);
        f.tick();
        assert_eq!(lane_keys(&f), reordered);
        if peer_moves {
            assert_eq!(encode(), before_release);
        }
        f.undo();
        let column_name = f
            .db()
            .columns
            .into_iter()
            .find(|c| c.id == "col-est")
            .unwrap()
            .name;
        if peer_moves {
            assert_eq!(column_name, "Estimate");
            assert_eq!(lane_keys(&f), reordered);
        } else {
            assert_eq!(column_name, "Edited Estimate");
            assert_eq!(lane_keys(&f), initial);
        }
    }
}

#[test]
fn kanban_header_drag_reorders_lanes_and_reads_latest_peer_card_sort() {
    let f = Fixture::open_with_kanban_groups(
        PlaygroundTheme::Light,
        Some(serde_json::json!([
            { "key": "opt-todo" },
            { "key": "opt-doing", "id": "lane-2", "hide": false, "manuallyCardSort": ["r4", "r5"], "backgroundColor": "blue" },
            { "key": "opt-done" },
            { "key": "Ungroups" }
        ])),
    );
    f.switch_view("v-kanban");
    let before_lanes = ["opt-todo", "opt-doing", "opt-done", "Ungroups"];
    let expected_lanes = ["opt-doing", "opt-todo", "opt-done", "Ungroups"];

    let doing_cards = |data: &DatabaseData| {
        data.views
            .iter()
            .find(|view| view.id == "v-kanban")
            .unwrap()
            .group_properties
            .iter()
            .find(|lane| lane.key == "opt-doing")
            .unwrap()
            .manually_card_sort
            .clone()
    };
    let db = &f.db;
    let rendered_doing_cards = || {
        f.update(|v, _, _| {
            let mut cards: Vec<_> = v
                .flow
                .database_authoring_hits(db)
                .iter()
                .filter_map(|hit| match &hit.kind {
                    DatabaseAuthoringHitKind::KanbanCardDragRegion {
                        row_id,
                        origin_bucket_key,
                        ..
                    } if origin_bucket_key == "opt-doing" => Some((hit.rect.y, row_id.clone())),
                    _ => None,
                })
                .collect();
            cards.sort_by(|a, b| a.0.total_cmp(&b.0));
            cards
                .into_iter()
                .map(|(_, row_id)| row_id)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(lane_keys(&f), before_lanes);
    assert_eq!(group_order(&f.db()), before_lanes);
    assert_eq!(doing_cards(&f.db()), ["r4", "r5"]);
    assert_eq!(rendered_doing_cards(), ["r4", "r5"]);

    let encode_local = || f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
    let initial_update = encode_local();
    let mut peer = PageDocSession::new("board-peer", 72_311).unwrap();
    peer.apply_remote_update_v1(&initial_update).unwrap();

    let header_point = |key: &str| {
        let lane = f.hit_rect(|kind| {
            matches!(kind, DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. } if bucket_key == key)
        });
        f.update(|v, w, _| {
            let point = FlowRect::new(lane.x + 40.0, lane.y + 14.0, 1.0, 1.0);
            let screen = v.database_local_rect_to_screen(db, point, true, w).unwrap();
            assert!(screen.x >= 0.0 && screen.x < f32::from(w.viewport_size().width));
            (screen.x, screen.y)
        })
    };
    let (start_x, y) = header_point("opt-doing");
    let (end_x, _) = header_point("opt-todo");
    assert!(start_x - end_x > 100.0);

    mouse_down(&f.hw, start_x, y);
    mouse_move(&f.hw, end_x, y, true);
    f.tick();
    f.update(|v, w, _| {
        assert!(v.database_drag.is_some());
        assert!(
            v.flow
                .database_state
                .state_for(db)
                .authoring
                .lane_menu
                .is_none()
        );
        for id in [
            "overlay.kanban_lane_drop_indicator",
            "overlay.kanban_lane_drag_ghost",
        ] {
            assert!(w.frame_snapshot().elements.contains_key(id), "{id}");
        }
    });
    assert_eq!(encode_local(), initial_update);

    let sorted = ["r5".to_string(), "r4".to_string()];
    peer.move_database_grouped_card(
        db,
        "v-kanban",
        "r5",
        &before_lanes.map(String::from),
        Some("opt-doing"),
        "opt-doing",
        &["r4".to_string(), "r5".to_string()],
        &sorted,
        DatabaseRowGroupUpdate::None,
        78_122,
    )
    .unwrap()
    .unwrap();

    let to_local = f.update(|v, _, _| {
        peer.encode_diff_v1(&v.page().unwrap().encode_state_vector_v1().unwrap())
            .unwrap()
    });
    f.update(|v, _, cx| {
        v.page_mut()
            .unwrap()
            .apply_remote_update_v1(&to_local)
            .unwrap();
        v.refresh_document();
        cx.notify();
    });
    let props = || {
        f.update(|v, _, _| {
            v.page().unwrap().export_slice_props(db).unwrap()["prop:views"]
                .as_array()
                .unwrap()
                .iter()
                .find(|view| view["id"] == "v-kanban")
                .unwrap()["groupProperties"]
                .clone()
        })
    };
    let prior = props();

    mouse_up(&f.hw, end_x, y);
    f.tick();
    let after = props();
    assert_eq!(after[0], prior[1]);
    assert_eq!(after[0]["id"], "lane-2");
    assert_eq!(after[0]["backgroundColor"], "blue");
    assert_eq!(
        after[0]["manuallyCardSort"],
        serde_json::json!(["r5", "r4"])
    );
    f.undo();
    assert_eq!(props(), prior);
    let mut redo = super::tests::undo_modifiers();
    redo.shift = true;
    f.key("z", redo);
    assert_eq!(props(), after);

    let to_peer = f.update(|v, _, _| {
        v.page()
            .unwrap()
            .encode_diff_v1(&peer.encode_state_vector_v1().unwrap())
            .unwrap()
    });
    peer.apply_remote_update_v1(&to_peer).unwrap();

    assert_eq!(lane_keys(&f), expected_lanes);
    assert_eq!(rendered_doing_cards(), sorted);
    let read_db = |page: &PageDocSession| {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(db).unwrap().content else {
            panic!("expected a database");
        };
        data.clone()
    };
    let mut reopened_peer = PageDocSession::new("board-reopen", 72_312).unwrap();
    reopened_peer
        .apply_remote_update_v1(&peer.encode_update_v1().unwrap())
        .unwrap();
    for (name, data) in [
        ("local", f.db()),
        ("peer", read_db(&peer)),
        ("reopened local", f.reopened_db()),
        ("reopened peer", read_db(&reopened_peer)),
    ] {
        assert_eq!(group_order(&data), expected_lanes, "{name}");
        assert_eq!(doing_cards(&data), sorted, "{name}");
    }
}

#[test]
fn search_filters_table_kanban_and_calendar_rows_without_writing() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let all = rows(&["r1", "r2", "r3", "r4", "r5"]);
    assert_eq!(shown_rows(&f), all);
    let v1 = |f: &Fixture| f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
    let before = v1(&f);

    // 1. Table: titles match case-insensitively, option labels match, `Escape` clears.
    f.view_action(DatabaseViewAction::ToggleSearch);
    f.type_text("CARD T");
    assert_eq!(shown_rows(&f), rows(&["r2", "r3"]));
    f.key("escape", Modifiers::default());
    assert_eq!(shown_rows(&f), all);
    f.view_action(DatabaseViewAction::ToggleSearch);
    f.type_text("doing");
    assert_eq!(shown_rows(&f), rows(&["r4", "r5"]));
    f.key("enter", Modifiers::default());
    assert_eq!(
        shown_rows(&f),
        rows(&["r4", "r5"]),
        "`Enter` keeps the search"
    );

    // 2. Kanban and Calendar filter their cards and events the same way.
    for (view, query, expected) in [
        ("v-kanban", "five", rows(&["r5"])),
        ("v-cal", "one", rows(&["r1"])),
    ] {
        f.switch_view(view);
        assert_eq!(
            shown_rows(&f),
            all,
            "{view}: a view switch clears the search"
        );
        f.view_action(DatabaseViewAction::ToggleSearch);
        f.type_text(query);
        assert_eq!(shown_rows(&f), expected, "{view}");
        f.view_action(DatabaseViewAction::ClearSearch);
        assert_eq!(shown_rows(&f), all, "{view}");
    }
    assert_eq!(v1(&f), before, "search writes nothing");
}

#[test]
fn one_day_event_in_a_calendar_with_an_end_column_stretches_from_its_right_edge() {
    use super::tests_dnd_motion::{build_db_doc, spawn_view};
    let (doc, db) = build_db_doc("calendar", false);
    let (platform, app, win, hw) = spawn_view(1280, 800, crate::PlaygroundMode::Page, doc);
    let tick = || {
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
    };
    tick();
    let is_r2 = |k: &DatabaseAuthoringHitKind| matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } if row_id == "r2");
    let (center, width, day_w, start_ms) = app
        .update(|cx| {
            win.update(cx, |v, w, _| {
                let rect = v
                    .flow
                    .database_authoring_hits(&db)
                    .iter()
                    .find(|h| is_r2(&h.kind))
                    .unwrap()
                    .rect;
                let center = v
                    .database_authoring_hit_screen_center(&db, w, is_r2)
                    .unwrap();
                let data = super::tests::read_db(v, &db);
                let start = data.cells[&("r2".to_string(), "col-start".to_string())]
                    .as_i64()
                    .unwrap();
                assert!(
                    !data
                        .cells
                        .contains_key(&("r2".to_string(), "col-end".to_string()))
                );
                let day_w = v
                    .flow
                    .database_authoring_hits(&db)
                    .iter()
                    .find_map(|h| match h.kind {
                        DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } => Some(h.rect.w),
                        _ => None,
                    })
                    .unwrap();
                (center, rect.w, day_w, start)
            })
        })
        .unwrap();
    // The right edge of the one-day event is a resize handle.
    let edge = (center.0 + width * 0.5 - 2.0, center.1);
    mouse_move(&hw, edge.0, edge.1, false);
    tick();
    let hover_edge = app
        .update(|cx| {
            win.update(cx, |v, _, _| match &v.database_hover.target {
                Some(super::hover::DatabaseHoverTargetKind::CalendarEvent {
                    resize_edge, ..
                }) => *resize_edge,
                _ => None,
            })
        })
        .unwrap();
    assert_eq!(hover_edge, Some(true));
    // Dragging it two day cells to the right writes an end date two days later.
    mouse_down(&hw, edge.0, edge.1);
    tick();
    for step in 1..=4 {
        mouse_move(&hw, edge.0 + day_w * 2.0 * step as f32 / 4.0, edge.1, true);
        tick();
    }
    mouse_up(&hw, edge.0 + day_w * 2.0, edge.1);
    tick();
    let end = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                super::tests::read_db(v, &db)
                    .cells
                    .get(&("r2".to_string(), "col-end".to_string()))
                    .and_then(|c| c.as_i64())
            })
        })
        .unwrap();
    assert_eq!(end, Some(start_ms + 2 * 86_400_000));
}

#[test]
fn kanban_lane_drag_with_horizontal_scroll_and_cancel() {
    let f = Fixture::open_with_kanban_groups(
        PlaygroundTheme::Light,
        Some(serde_json::json!([{ "key": "opt-todo", "backgroundColor": "blue" }])),
    );
    f.switch_view("v-kanban");
    let db = &f.db;
    f.update(|v, _, cx| v.scroll_database_x(db, 130.0, cx));
    let header = |key: &str| {
        f.update(|v, w, _| {
            let rect = v.kanban_lane_header(db, key).unwrap();
            let visible = v
                .database_clipped_local_rect_to_screen(db, rect, true, w)
                .unwrap();
            let full = v.database_local_rect_to_screen(db, rect, true, w).unwrap();
            ((visible.x + visible.right()) * 0.5, full.y + 14.0)
        })
    };
    let encode = || f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
    let before = encode();

    for cancel in [true, false] {
        let (doing_x, y) = header("opt-doing");
        let (done_x, _) = header("opt-done");
        assert!(doing_x < done_x);
        mouse_down(&f.hw, doing_x, y);
        mouse_move(&f.hw, done_x, y, true);
        f.tick();
        f.update(|v, _, _| {
            assert!(matches!(&v.database_drag, Some(super::DatabaseDragState::KanbanLane(drag)) if drag.promoted));
        });
        if cancel {
            f.key("escape", Modifiers::default());
        }
        mouse_up(&f.hw, done_x, y);
        f.tick();
        if cancel {
            assert_eq!(encode(), before);
            f.update(|v, _, _| assert!(v.database_drag.is_none()));
        }
    }

    assert_eq!(
        group_order(&f.db()),
        ["opt-todo", "Ungroups", "opt-done", "opt-doing"]
    );
    f.update(|v, _, cx| {
        let max_x = v
            .flow_layout()
            .unwrap()
            .block(db)
            .unwrap()
            .body
            .code_scroll
            .unwrap()
            .max_x;
        v.scroll_database_x(db, max_x, cx);
    });
    for (from, to) in [("Ungroups", "opt-doing"), ("opt-doing", "Ungroups")] {
        let (from_x, y) = header(from);
        let (to_x, _) = header(to);
        let before = encode();
        mouse_down(&f.hw, from_x, y);
        mouse_move(&f.hw, to_x, y, true);
        f.tick();
        mouse_up(&f.hw, to_x, y);
        f.tick();
        assert_eq!(encode(), before);
    }
    f.undo();
    assert_eq!(group_order(&f.db()), ["opt-todo"]);
}

#[test]
fn clear_search_discards_hover_from_filtered_rows() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = &f.db;
    for by_key in [false, true] {
        f.view_action(DatabaseViewAction::ToggleSearch);
        f.type_text("Card Two");
        let row = f.hit_rect(|kind| {
            matches!(
                kind, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                    if row_id == "r2" && column_id == "title"
            )
        });
        let pt = f.update(|v, w, _| v.database_local_rect_to_screen(db, row, false, w).unwrap());
        mouse_move(&f.hw, pt.x + 26.0, pt.y + pt.h * 0.5, false);
        f.tick();
        f.update(|v, _, _| assert!(v.database_hover.target.is_some()));
        if by_key {
            f.key("escape", Modifiers::default());
        } else {
            f.view_action(DatabaseViewAction::ClearSearch);
        }
        f.update(|v, _, _| {
            assert!(v.database_hover.target.is_none(), "by Escape: {by_key}");
            assert!(v.flow.database_state.state_for(db).search_query.is_empty());
        });
    }
}
