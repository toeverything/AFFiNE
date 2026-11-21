//! Regression tests verifying that dragging cards/rows into a non-first lane on a fresh Kanban or
//! grouped Table view (without pre-populated `groupProperties` entries for preceding lanes)
//! materializes missing lane keys in display order so the target lane never jumps to position 0.

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::read::DatabaseGroupBy;

use crate::{HOME_PAGE_ID, PlaygroundMode};

use super::tests_dnd_motion::{
    build_db_doc, mouse_down, mouse_move, mouse_up, spawn_view, trigger_undo,
};

#[test]
fn kanban_and_grouped_table_drag_into_non_first_lane_preserves_lane_order() {
    // 1. Fresh Kanban (no stored groupProperties entries): intra-Doing drag (`r5` above `r4`) and
    //    cross-lane Todo->Doing drag (`r1` above `r4`) must keep lane order unchanged.
    for (dragged, above, expected_todo, expected_doing) in [
        ("r5", "r4", vec!["r1", "r2", "r3"], vec!["r5", "r4"]),
        ("r1", "r4", vec!["r2", "r3"], vec!["r1", "r4", "r5"]),
    ] {
        let (doc, db_id) = build_db_doc("kanban", false);
        let (platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, doc);
        let lane_order = || -> Vec<String> {
            app.update(|cx| {
                let v = win.read(cx).unwrap();
                let mut lanes: Vec<(f32, String)> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. } => {
                            Some((h.rect.x, bucket_key.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                lanes.sort_by(|a, b| a.0.total_cmp(&b.0));
                lanes.dedup_by(|a, b| a.1 == b.1);
                lanes.into_iter().map(|(_, k)| k).collect()
            })
        };
        let lane_cards = |bucket: &str| -> Vec<String> {
            app.update(|cx| {
                let v = win.read(cx).unwrap();
                let mut cards: Vec<(f32, String)> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::KanbanCardDragRegion {
                            row_id,
                            origin_bucket_key,
                            ..
                        } if origin_bucket_key == bucket => Some((h.rect.y, row_id.clone())),
                        _ => None,
                    })
                    .collect();
                cards.sort_by(|a, b| a.0.total_cmp(&b.0));
                cards.into_iter().map(|(_, id)| id).collect()
            })
        };
        let before_lanes = lane_order();
        assert_eq!(&before_lanes[..3], &["Ungroups", "opt-todo", "opt-doing"]);
        let from = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&db_id, w, |k| {
                        matches!(
                            k,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                            if row_id == dragged
                        )
                    })
                })
            })
            .unwrap()
            .unwrap();
        let to = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&db_id, w, |k| {
                        matches!(
                            k,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                            if row_id == above
                        )
                    })
                })
            })
            .unwrap()
            .unwrap();
        mouse_down(&hw, from.0, from.1);
        mouse_move(&hw, (from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5, true);
        hw.request_frame();
        mouse_move(&hw, to.0 + 6.0, to.1 - 8.0, true);
        hw.request_frame();
        mouse_up(&hw, to.0 + 6.0, to.1 - 8.0);
        hw.request_frame();
        platform.advance_clock(std::time::Duration::from_millis(220));
        platform.run_until_parked();
        hw.request_frame();

        assert_eq!(lane_order(), before_lanes);
        assert_eq!(lane_cards("opt-todo"), expected_todo);
        assert_eq!(lane_cards("opt-doing"), expected_doing);

        trigger_undo(&app, &win);
        hw.request_frame();
        assert_eq!(lane_order(), before_lanes);
    }

    // 1b. Partial stored `groupProperties` (`[{"key":"opt-todo"}]` only, so `opt-todo` leads):
    //     dragging `r5` above `r4` inside `opt-doing` keeps `before_lanes` unchanged and
    //     materializes all four lane keys in that exact display order.
    {
        let (mut pdoc, pdb_id) = build_db_doc("kanban", false);
        {
            let page = pdoc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.move_database_grouped_card(
                &pdb_id,
                "v-kanban",
                "r1",
                &["opt-todo".to_string()],
                Some("opt-todo"),
                "opt-todo",
                &["r1".into(), "r2".into(), "r3".into()],
                &["r2".into(), "r1".into(), "r3".into()],
                blocksuite_playground_doc::session::DatabaseRowGroupUpdate::None,
                40,
            )
            .unwrap();
            page.stop_capturing().unwrap();
        }
        let (pp, papp, pwin, phw) = spawn_view(1280, 800, PlaygroundMode::Page, pdoc);
        let plane_order = || -> Vec<String> {
            papp.update(|cx| {
                let v = pwin.read(cx).unwrap();
                let mut lanes: Vec<(f32, String)> = v
                    .flow
                    .database_authoring_hits(&pdb_id)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. } => {
                            Some((h.rect.x, bucket_key.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                lanes.sort_by(|a, b| a.0.total_cmp(&b.0));
                lanes.dedup_by(|a, b| a.1 == b.1);
                lanes.into_iter().map(|(_, k)| k).collect()
            })
        };
        let pbefore = plane_order();
        assert_eq!(&pbefore[..3], &["opt-todo", "Ungroups", "opt-doing"]);
        let pfrom = papp
            .update(|cx| {
                pwin.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&pdb_id, w, |k| {
                        matches!(
                            k,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                            if row_id == "r5"
                        )
                    })
                })
            })
            .unwrap()
            .unwrap();
        let pto = papp
            .update(|cx| {
                pwin.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&pdb_id, w, |k| {
                        matches!(
                            k,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                            if row_id == "r4"
                        )
                    })
                })
            })
            .unwrap()
            .unwrap();
        mouse_down(&phw, pfrom.0, pfrom.1);
        mouse_move(&phw, (pfrom.0 + pto.0) * 0.5, (pfrom.1 + pto.1) * 0.5, true);
        phw.request_frame();
        mouse_move(&phw, pto.0 + 6.0, pto.1 - 8.0, true);
        phw.request_frame();
        mouse_up(&phw, pto.0 + 6.0, pto.1 - 8.0);
        phw.request_frame();
        pp.advance_clock(std::time::Duration::from_millis(220));
        pp.run_until_parked();
        phw.request_frame();
        assert_eq!(plane_order(), pbefore);
    }

    // 2. Fresh grouped Table (`hide_empty: true`, no stored groupProperties): dragging `r1` from
    //    `opt-todo` to the lower half of `r4` in `opt-doing` keeps `Todo` group above `Doing` group
    //    (`r2, r3, r4, r1, r5`) and materializes `Ungroups` + `opt-todo` ahead of `opt-doing`.
    let (mut tdoc, tdb_id) = build_db_doc("table", false);
    {
        let page = tdoc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.set_database_view_group_by(
            &tdb_id,
            "v-table",
            Some(DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-status".into(),
                name: "select".into(),
                sort: None,
                hide_empty: Some(true),
            }),
            50,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let (tp, tapp, twin, thw) = spawn_view(1280, 800, PlaygroundMode::Page, tdoc);
    let table_rows = || -> Vec<String> {
        tapp.update(|cx| {
            let v = twin.read(cx).unwrap();
            super::dnd_table::collect_table_row_rects(v.flow.database_authoring_hits(&tdb_id))
                .into_iter()
                .map(|(id, _)| id.to_string())
                .collect()
        })
    };
    assert_eq!(table_rows(), vec!["r1", "r2", "r3", "r4", "r5"]);
    let hit_title = |rid: &str| -> (f32, f32) {
        tapp.update(|cx| {
            twin.update(cx, |v, w, _| {
                v.database_authoring_hit_screen_center(&tdb_id, w, |k| {
                    matches!(
                        k,
                        DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                        if row_id == rid && column_id == "title"
                    )
                })
            })
        })
        .unwrap()
        .unwrap()
    };
    let r1_title = hit_title("r1");
    let r4_title = hit_title("r4");
    let gutter_x = r1_title.0 - 123.0;
    mouse_down(&thw, gutter_x, r1_title.1);
    mouse_move(&thw, gutter_x, (r1_title.1 + r4_title.1) * 0.5, true);
    thw.request_frame();
    mouse_move(&thw, gutter_x, r4_title.1 + 12.0, true);
    thw.request_frame();
    mouse_up(&thw, gutter_x, r4_title.1 + 12.0);
    thw.request_frame();
    tp.advance_clock(std::time::Duration::from_millis(220));
    tp.run_until_parked();
    thw.request_frame();

    assert_eq!(table_rows(), vec!["r2", "r3", "r4", "r1", "r5"]);
    let gp_keys: Vec<String> = tapp.update(|cx| {
        let v = twin.read(cx).unwrap();
        let db = v.database_snapshot_data(&tdb_id).unwrap();
        db.views
            .iter()
            .find(|vw| vw.id == "v-table")
            .unwrap()
            .group_properties
            .iter()
            .map(|gp| gp.key.clone())
            .collect()
    });
    assert_eq!(&gp_keys[..3], &["Ungroups", "opt-todo", "opt-doing"]);
}
