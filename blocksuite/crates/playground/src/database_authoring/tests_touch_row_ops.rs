use std::time::Duration;

use blocksuite_editor::database::DatabaseAuthoringHitKind as Hit;
use ui::{
    HeadlessWindow, Pixels, PlatformInput, Point, TouchEvent, TouchId, TouchPhase, point, px,
};

use crate::{FormFactor, HOME_PAGE_ID, PlaygroundOptions, PointerKind};

use super::{
    tests_hover_and_cursors_ops::build_regression_doc,
    tests_inline_and_popovers::open_authoring_window,
};

fn touch(window: &HeadlessWindow, phase: TouchPhase, position: Point<Pixels>) {
    window.dispatch_input(PlatformInput::Touch(TouchEvent {
        id: TouchId(1),
        phase,
        position,
        predicted_position: None,
        force: None,
        timestamp_ms: None,
    }));
}

#[test]
fn touch_row_ops_target_the_visible_record_and_leave_cell_editing_and_scroll_available() {
    for (view_id, row_id, title_width) in [
        ("v-table", "r1", 200.0),
        ("v-table", "r2", 65.0),
        ("v-kanban", "r2", 200.0),
    ] {
        let (mut doc, db) = build_regression_doc();
        doc.workspace
            .page_mut(HOME_PAGE_ID)
            .unwrap()
            .set_database_view_column_width(&db, "v-table", "title", title_width, 200)
            .unwrap();
        let (platform, app, win, input) = open_authoring_window(
            390,
            860,
            PlaygroundOptions {
                form_factor: FormFactor::Phone,
                pointer_kind: PointerKind::Touch,
                ..Default::default()
            },
            doc,
        );
        let frame = || {
            input.request_frame();
            platform.run_until_parked();
        };
        let tap = |position| {
            platform.advance_clock(Duration::from_millis(301));
            touch(&input, TouchPhase::Started, position);
            touch(&input, TouchPhase::Ended, position);
            frame();
        };
        let is_menu =
            |kind: &Hit| matches!(kind, Hit::OpenRowMenu { row_id: row, .. } if row == row_id);
        let is_peek =
            |kind: &Hit| matches!(kind, Hit::OpenRowPeek { row_id: row } if row == row_id);
        let action = |matches_hit: &dyn Fn(&Hit) -> bool| {
            app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let hit = view
                        .database_authoring_hits(&db)
                        .iter()
                        .find(|h| matches_hit(&h.kind))?;
                    let rect = view.database_clipped_local_rect_to_screen(
                        &db,
                        hit.rect,
                        hit.scrolls_x,
                        window,
                    )?;
                    Some(point(px(rect.x + rect.w / 2.0), px(rect.y + rect.h / 2.0)))
                })
                .unwrap()
            })
        };
        let scroll_to_row = || {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let hit = view
                        .database_authoring_hits(&db)
                        .iter()
                        .find(|h| is_menu(&h.kind))
                        .unwrap_or_else(|| panic!("missing More hit for {view_id}/{row_id}"));
                    let scroll = if view_id == "v-table" {
                        if title_width > 65.0 { 24.0 } else { 0.0 }
                    } else {
                        hit.rect.x - 220.0
                    };
                    view.scroll_database_x(&db, scroll, cx);
                })
                .unwrap();
            });
            frame();
        };
        let check_closed = || {
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                assert!(view.database_record_sheet().is_none());
                assert!(
                    view.flow
                        .database_state
                        .state_for(&db)
                        .authoring
                        .row_menu
                        .is_none()
                );
                assert!(view.database_input.is_none());
            });
        };
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_readonly_immediate(false, cx);
                view.set_database_active_view(&db, view_id, cx);
            })
            .unwrap();
        });
        frame();
        scroll_to_row();

        let menu = action(&is_menu).unwrap();
        touch(&input, TouchPhase::Started, menu);
        platform.advance_clock(Duration::from_millis(550));
        frame();
        touch(&input, TouchPhase::Ended, menu);
        frame();
        check_closed();

        touch(&input, TouchPhase::Started, menu);
        for dx in [20.0, 40.0, 65.0] {
            platform.advance_clock(Duration::from_millis(16));
            touch(&input, TouchPhase::Moved, point(menu.x - px(dx), menu.y));
        }
        touch(&input, TouchPhase::Ended, point(menu.x - px(65.0), menu.y));
        frame();
        check_closed();
        scroll_to_row();

        let peek = action(&is_peek);
        assert_eq!(peek.is_some(), title_width > 65.0);
        if let Some(peek) = peek {
            tap(peek);
        } else {
            tap(action(&is_menu).unwrap());
            let expand = app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let (_, overlay) = view
                        .database_popover_overlay(&view.flow_layout().unwrap(), window)
                        .unwrap();
                    assert_eq!(overlay.hits.len(), 2);
                    let rect = overlay.hits.iter().find(|h| is_peek(&h.kind)).unwrap().rect;
                    point(px(rect.x + rect.w / 2.0), px(rect.y + rect.h / 2.0))
                })
                .unwrap()
            });
            tap(expand);
        }
        frame();
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            assert_eq!(view.database_record_sheet().unwrap().row_id, row_id);
            assert!(view.database_input.is_none());
            assert!(view.database_drag.is_none());
        });
        tap(point(px(8.0), px(100.0)));
        check_closed();

        tap(action(&is_menu).unwrap());
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let state = view.flow.database_state.state_for(&db);
            let menu = state.authoring.row_menu.as_ref().unwrap();
            assert_eq!(menu.row_id, row_id);
            assert_eq!(menu.origin_bucket_key.is_some(), view_id == "v-kanban");
            assert!(view.database_input.is_none());
            assert!(view.database_drag.is_none());
        });
        tap(point(px(8.0), px(100.0)));
        check_closed();

        let title = app.update(|cx| {
            win.update(cx, |view, window, _| {
                let hit = view.database_authoring_hits(&db).iter().find(|h| {
                    matches!(&h.kind, Hit::EditCell { row_id: row, column_id, .. } if row == row_id && column_id == "title")
                }).unwrap();
                let rect = view.database_clipped_local_rect_to_screen(&db, hit.rect, hit.scrolls_x, window).unwrap();
                point(px(rect.x + 10.0), px(rect.y + 16.0))
            }).unwrap()
        });
        tap(title);
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let state = view.flow.database_state.state_for(&db);
            assert!(view.database_record_sheet().is_none());
            assert!(state.authoring.row_menu.is_none());
            assert!(
                state
                    .focused_cell
                    .as_ref()
                    .is_some_and(|(row, col)| row == row_id && col == "title")
                    || state
                        .authoring
                        .active_cell
                        .as_ref()
                        .is_some_and(|cell| cell.row_id == row_id && cell.column_id == "title")
            );
        });

        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_readonly_immediate(true, cx);
            })
            .unwrap();
        });
        frame();
        assert!(action(&is_menu).is_none());
        assert!(action(&is_peek).is_none());
    }
}

#[test]
fn database_view_tools_open_on_phone_without_pointer_hover() {
    use blocksuite_editor::database::{ActiveToolbarPanel, DatabaseViewAction};

    let (doc, db) = build_regression_doc();
    let (platform, app, win, input) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            form_factor: FormFactor::Phone,
            pointer_kind: PointerKind::Touch,
            ..Default::default()
        },
        doc,
    );
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.set_readonly_immediate(false, cx);
            view.set_database_active_view(&db, "v-table", cx);
        })
        .unwrap();
    });
    input.request_frame();
    platform.run_until_parked();
    let (filter_x, filter_y) = app.update(|cx| {
        win.update(cx, |view, window, _| {
            let filter = view.database_authoring_hit_screen_center(&db, window, |kind| {
                matches!(kind, Hit::ToolbarToggleFilter)
            });
            for pred in [
                Hit::ToolbarToggleSort,
                Hit::View(DatabaseViewAction::ToggleSearch),
                Hit::View(DatabaseViewAction::ToggleViewOptions),
            ] {
                assert!(
                    view.database_authoring_hit_screen_center(&db, window, |hit| hit == &pred)
                        .is_some()
                );
            }
            filter.expect("Filter trigger is tappable without hover")
        })
        .unwrap()
    });
    let position = point(px(filter_x), px(filter_y));
    touch(&input, TouchPhase::Started, position);
    touch(&input, TouchPhase::Ended, position);
    input.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        assert_eq!(
            win.read(cx)
                .unwrap()
                .flow
                .database_state
                .state_for(&db)
                .authoring
                .toolbar_panel,
            Some(ActiveToolbarPanel::Filter)
        );
    });
}
