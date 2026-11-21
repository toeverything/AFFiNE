//! Multi-select picker placement and lifetime across cards of the same record.

use blocksuite_editor::{block_flow::FlowRect, database::DatabaseAuthoringHitKind};

use crate::PlaygroundMode;

use super::{
    tests::read_db,
    tests_dnd_grouped::multi_select_board,
    tests_dnd_motion::{mouse_down, mouse_up, spawn_view},
};

#[test]
fn kanban_multi_group_cell_picker_follows_the_source_card_lifetime() {
    for (group, other) in [("opt-todo", "opt-done"), ("opt-done", "opt-todo")] {
        for (removed, remaining) in [(group, other), (other, group)] {
            let (state, db_id) = multi_select_board();
            let (platform, app, win, hw) = spawn_view(1280, 800, PlaygroundMode::Page, state);
            let state_vector = || {
                app.update(|cx| {
                    win.read(cx)
                        .unwrap()
                        .page()
                        .unwrap()
                        .encode_state_vector_v1()
                        .unwrap()
                })
            };
            let click = |rect: FlowRect| {
                let x = rect.x + rect.w * 0.5;
                let y = rect.y + rect.h * 0.5;
                mouse_down(&hw, x, y);
                mouse_up(&hw, x, y);
                platform.run_until_parked();
                hw.request_frame();
            };
            let before = state_vector();
            let (source_cell, screen) = app.update(|cx| {
                win.update(cx, |v, w, _| {
                    let hits = v.flow.database_authoring_hits(&db_id);
                    let card = hits
                        .iter()
                        .find(|hit| matches!(
                            &hit.kind,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, origin_bucket_key, .. }
                                if row_id == "row-1" && origin_bucket_key == group
                        ))
                        .unwrap();
                    let cell = hits
                        .iter()
                        .find(|hit| matches!(
                            &hit.kind,
                            DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                                if row_id == "row-1" && column_id == "col-tags"
                                    && card.rect.contains(hit.rect.x, hit.rect.y)
                        ))
                        .unwrap();
                    let screen = v.database_local_rect_to_screen(&db_id, cell.rect, cell.scrolls_x, w)
                        .unwrap();
                    (cell.rect, screen)
                }).unwrap()
            });
            click(screen);
            assert_eq!(state_vector(), before, "opening a picker must not write");
            let option = app.update(|cx| {
                win.update(cx, |v, w, _| {
                    assert_eq!(
                        v.flow.database_popover_anchor(&db_id).unwrap().rect,
                        source_cell
                    );
                    assert!(
                        w.frame_snapshot()
                            .elements
                            .contains_key("overlay.database_popover")
                    );
                    let layout = v.flow_layout().unwrap();
                    let (_, picker) = v.database_popover_overlay(&layout, w).unwrap();
                    picker
                        .hits
                        .iter()
                        .find(|hit| {
                            matches!(
                                &hit.kind,
                                DatabaseAuthoringHitKind::SelectRemoveTag { option_id, .. }
                                    if option_id == removed
                            )
                        })
                        .unwrap()
                        .rect
                })
                .unwrap()
            });
            click(option);
            app.update(|cx| {
                win.update(cx, |v, w, _| {
                    let tags = read_db(v, &db_id)
                        .cell("row-1", "col-tags")
                        .unwrap()
                        .as_string_list();
                    assert_eq!(tags, [remaining]);
                    let authority = &v.flow.database_state.state_for(&db_id).authoring;
                    let picker_open = w
                        .frame_snapshot()
                        .elements
                        .contains_key("overlay.database_popover");
                    let anchor = v
                        .flow
                        .database_popover_anchor(&db_id)
                        .map(|anchor| anchor.rect);
                    if removed == group {
                        assert!(!picker_open, "{group} card was removed");
                        assert!(authority.active_cell.is_none());
                        assert!(authority.kanban_cell_origin.is_none());
                        assert_eq!(anchor, None);
                    } else {
                        assert!(picker_open, "{group} card remains");
                        assert!(authority.active_cell.is_some());
                        assert_eq!(authority.kanban_cell_origin.as_deref(), Some(group));
                        assert_eq!(anchor, Some(source_cell));
                    }
                })
                .unwrap()
            });
        }
    }
}
