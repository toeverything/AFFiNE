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
        ("v-table", "r2", 100.0),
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
                        if title_width > 100.0 { 24.0 } else { 0.0 }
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
        assert_eq!(peek.is_some(), title_width > 100.0);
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

#[test]
fn column_resize_drag_clamps_to_per_type_minimum_width() {
    use blocksuite_playground_doc::schema::DatabaseColumnSpec;
    use serde_json::json;
    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};

    let (mut doc, db_id) = super::tests::build_e2e_database_doc();
    doc.workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .add_database_column(
            &db_id,
            Some("v-table"),
            DatabaseColumnSpec {
                id: "c-check".into(),
                column_type: "checkbox".into(),
                name: "Done".into(),
                data: json!({}),
            },
            Some(0),
            99,
        )
        .unwrap();
    let (platform, app, window_handle, headless) =
        open_authoring_window(1280, 900, PlaygroundOptions::default(), doc);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    for (col_id, expected_min) in [("c-check", 34.0), ("c-status", 100.0)] {
        let resize_pt = app.update(|cx| {
            window_handle
                .update(cx, |v, w, _| {
                    super::tests::screen_pt_for_auth_hit(v, w, &db_id, |k| {
                        matches!(k, Hit::ResizeColumnHandle { column_id, .. } if column_id == col_id)
                    })
                })
                .unwrap()
        });
        app.update(|cx| {
            window_handle
                .update(cx, |v, w, cx| {
                    let down = MouseDownEvent {
                        button: MouseButton::Left,
                        position: resize_pt,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    };
                    v.page_mouse_down(&down, w, cx);
                    let moved = MouseMoveEvent {
                        position: point(resize_pt.x - px(240.0), resize_pt.y),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    };
                    v.root_mouse_move(&moved, w, cx);
                    let up = MouseUpEvent {
                        button: MouseButton::Left,
                        position: point(resize_pt.x - px(240.0), resize_pt.y),
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    };
                    v.root_mouse_up(&up, w, cx);
                })
                .unwrap();
        });
        tick();
        app.update(|cx| {
            window_handle
                .update(cx, |v, _, _| {
                    let db = super::tests::read_db(v, &db_id);
                    let w = db.views[0]
                        .columns
                        .iter()
                        .find(|c| c.id == col_id)
                        .and_then(|c| c.width);
                    assert_eq!(w, Some(expected_min), "col={col_id}");
                })
                .unwrap();
        });
    }
}

#[test]
fn narrow_checkbox_title_column_shifts_touch_row_menu_off_checkbox_ltr_and_rtl() {
    use blocksuite_editor::database::DatabaseHitKind;
    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use ui::Direction;

    for second_is_checkbox in [false, true] {
        let (col2_id, col2_type, col2_width) = if second_is_checkbox {
            ("c-flag2", "checkbox", 34)
        } else {
            ("c-note", "rich-text", 180)
        };
        for dir in [Direction::Ltr, Direction::Rtl] {
            let mut doc = crate::room_client::DocState::new("narrow-checkbox-title", 42).unwrap();
            doc.workspace.initialize_meta().unwrap();
            doc.workspace
                .create_page(HOME_PAGE_ID, "Narrow Checkbox Title", 1_773_000_000_000)
                .unwrap();
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "p-root",
                BlockSpec::Page {
                    title: "Narrow Checkbox Title".into(),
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
            page.add_block(
                "db-narrow",
                BlockSpec::Database(DatabaseSpec {
                    title: "Checklist".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "c-flag".into(),
                            column_type: "checkbox".into(),
                            name: "Flag".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: col2_id.into(),
                            column_type: col2_type.into(),
                            name: "Col2".into(),
                            data: json!({}),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({
                            "columns": [
                                { "id": "c-flag", "width": 34 },
                                { "id": col2_id, "width": col2_width }
                            ],
                            "header": { "titleColumn": "c-flag", "iconColumn": "type" }
                        }),
                    }],
                    cells: BTreeMap::new(),
                }),
                Some("p-note"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "r1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Row 1".into(),
                },
                Some("db-narrow"),
                None,
                4,
            )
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
            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    view.set_readonly_immediate(false, cx);
                    w.set_root_layout_direction(dir);
                })
                .unwrap();
            });
            frame();
            frame();

            let checkbox_state = |col: &str| {
                app.update(|cx| {
                    let view = win.read(cx).unwrap();
                    view.flow
                        .database_hits("db-narrow")
                        .iter()
                        .find_map(|h| match &h.kind {
                            DatabaseHitKind::ToggleCheckbox {
                                row_id,
                                column_id,
                                current,
                            } if row_id == "r1" && column_id == col => Some(*current),
                            _ => None,
                        })
                })
            };

            let (menu_screen, menu_pt, col1_pt, col2_pt, row_select_pt) = app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let col1 = view
                        .flow
                        .database_hits("db-narrow")
                        .iter()
                        .find(|h| {
                            matches!(
                                &h.kind,
                                DatabaseHitKind::ToggleCheckbox {
                                    row_id,
                                    column_id,
                                    ..
                                } if row_id == "r1" && column_id == "c-flag"
                            )
                        })
                        .expect("checkbox title cell hit");
                    let (col2_rect, col2_scrolls_x) = if second_is_checkbox {
                        let hit = view
                            .flow
                            .database_hits("db-narrow")
                            .iter()
                            .find(|h| {
                                matches!(
                                    &h.kind,
                                    DatabaseHitKind::ToggleCheckbox {
                                        row_id,
                                        column_id,
                                        ..
                                    } if row_id == "r1" && column_id == col2_id
                                )
                            })
                            .expect("second checkbox cell hit");
                        (hit.rect, hit.scrolls_x)
                    } else {
                        let hit = view
                            .database_authoring_hits("db-narrow")
                            .iter()
                            .find(|h| {
                                matches!(
                                    &h.kind,
                                    Hit::EditCell {
                                        row_id,
                                        column_id,
                                        ..
                                    } if row_id == "r1" && column_id == col2_id
                                )
                            })
                            .expect("second rich-text cell hit");
                        (hit.rect, hit.scrolls_x)
                    };
                    let menu = view
                        .database_authoring_hits("db-narrow")
                        .iter()
                        .find(|h| {
                            matches!(&h.kind, Hit::OpenRowMenu { row_id, .. } if row_id == "r1")
                        })
                        .expect("row menu hit");
                    let row_select = view
                        .database_authoring_hits("db-narrow")
                        .iter()
                        .find(|h| {
                            matches!(
                                &h.kind,
                                Hit::View(
                                    blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected {
                                        row_id,
                                    }
                                ) if row_id == "r1"
                            )
                        })
                        .expect("row selection checkbox hit");
                    let overlaps_x =
                        |a: blocksuite_editor::block_flow::FlowRect,
                         b: blocksuite_editor::block_flow::FlowRect| {
                            a.x < b.right() && a.right() > b.x
                        };
                    assert!(
                        !overlaps_x(menu.rect, col1.rect)
                            && !overlaps_x(menu.rect, col2_rect)
                            && !overlaps_x(menu.rect, row_select.rect),
                        "dir={dir:?} col2={col2_type}: More {:?} overlaps col1 {:?}, col2 {:?}, or row_select {:?}",
                        menu.rect,
                        col1.rect,
                        col2_rect,
                        row_select.rect
                    );
                    let to_screen = |rect, scrolls_x| {
                        view.database_clipped_local_rect_to_screen(
                            "db-narrow",
                            rect,
                            scrolls_x,
                            window,
                        )
                        .expect("visible screen rect")
                    };
                    let center = |screen: blocksuite_editor::block_flow::FlowRect| {
                        point(px(screen.x + screen.w / 2.0), px(screen.y + screen.h / 2.0))
                    };
                    let menu_screen = to_screen(menu.rect, menu.scrolls_x);
                    (
                        menu_screen,
                        center(menu_screen),
                        center(to_screen(col1.rect, col1.scrolls_x)),
                        center(to_screen(col2_rect, col2_scrolls_x)),
                        (dir == Direction::Rtl)
                            .then(|| center(to_screen(row_select.rect, row_select.scrolls_x))),
                    )
                })
                .unwrap()
            });

            // 1. Tapping More opens the row menu without entering cell edit or toggling checkboxes.
            tap(menu_pt);
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let state = view.flow.database_state.state_for("db-narrow");
                assert_eq!(
                    state.authoring.row_menu.as_ref().map(|m| m.row_id.as_str()),
                    Some("r1"),
                    "dir={dir:?} col2={col2_type}: tapping More must open r1 row menu"
                );
                assert!(state.authoring.active_cell.is_none());
                assert!(view.database_input.is_none());
                assert!(view.database_drag.is_none());
            });
            assert_eq!(checkbox_state("c-flag"), Some(false));
            if second_is_checkbox {
                assert_eq!(checkbox_state(col2_id), Some(false));
            }

            // Dismiss the row menu before testing direct data cell taps.
            tap(point(px(8.0), px(100.0)));
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                assert!(
                    view.flow
                        .database_state
                        .state_for("db-narrow")
                        .authoring
                        .row_menu
                        .is_none()
                );
            });

            if dir == Direction::Rtl {
                if !second_is_checkbox {
                    // Off-center tap near the left edge of More (+6px) still opens row menu with no drag.
                    tap(point(
                        px(menu_screen.x + 6.0),
                        px(menu_screen.y + menu_screen.h / 2.0),
                    ));
                    app.update(|cx| {
                        let view = win.read(cx).unwrap();
                        let state = view.flow.database_state.state_for("db-narrow");
                        assert_eq!(
                            state.authoring.row_menu.as_ref().map(|m| m.row_id.as_str()),
                            Some("r1"),
                            "RTL off-center tap on More must open r1 row menu"
                        );
                        assert!(view.database_drag.is_none());
                        assert!(state.authoring.active_cell.is_none());
                    });
                    tap(point(px(8.0), px(100.0)));
                }
                // Tapping the RTL row-selection gutter toggles r1 selection without opening row menu.
                tap(row_select_pt.expect("RTL row selection center"));
                let row_select_pt_after = app.update(|cx| {
                    win.update(cx, |view, window, _| {
                        let state = view.flow.database_state.state_for("db-narrow");
                        assert!(state.selected_rows.contains("r1"));
                        assert!(state.authoring.row_menu.is_none());
                        let hit = view
                            .database_authoring_hits("db-narrow")
                            .iter()
                            .find(|h| {
                                matches!(
                                    &h.kind,
                                    Hit::View(
                                        blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected {
                                            row_id,
                                        }
                                    ) if row_id == "r1"
                                )
                            })
                            .expect("row selection checkbox hit after select");
                        let screen = view
                            .database_clipped_local_rect_to_screen(
                                "db-narrow",
                                hit.rect,
                                hit.scrolls_x,
                                window,
                            )
                            .expect("visible row selection rect after select");
                        point(px(screen.x + screen.w / 2.0), px(screen.y + screen.h / 2.0))
                    })
                    .unwrap()
                });
                tap(row_select_pt_after);
                app.update(|cx| {
                    let view = win.read(cx).unwrap();
                    let state = view.flow.database_state.state_for("db-narrow");
                    assert!(!state.selected_rows.contains("r1"));
                    assert!(state.authoring.row_menu.is_none());
                });
            }

            // 2. Tapping column 1 toggles c-flag without opening row menu or affecting column 2.
            tap(col1_pt);
            assert_eq!(
                checkbox_state("c-flag"),
                Some(true),
                "dir={dir:?} col2={col2_type}: tapping col1 checkbox must toggle c-flag"
            );
            if second_is_checkbox {
                assert_eq!(checkbox_state(col2_id), Some(false));
            }
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let state = view.flow.database_state.state_for("db-narrow");
                assert!(state.authoring.row_menu.is_none());
                assert!(state.authoring.active_cell.is_none());
            });

            // 3. Tapping column 2 independently toggles c-flag2 or activates c-note.
            tap(col2_pt);
            if second_is_checkbox {
                assert_eq!(
                    checkbox_state(col2_id),
                    Some(true),
                    "dir={dir:?}: tapping second 34px checkbox must toggle c-flag2"
                );
                assert_eq!(checkbox_state("c-flag"), Some(true));
                app.update(|cx| {
                    let view = win.read(cx).unwrap();
                    assert!(
                        view.flow
                            .database_state
                            .state_for("db-narrow")
                            .authoring
                            .row_menu
                            .is_none()
                    );
                });
            } else {
                app.update(|cx| {
                    let view = win.read(cx).unwrap();
                    let state = view.flow.database_state.state_for("db-narrow");
                    assert!(state.authoring.row_menu.is_none());
                    assert!(
                        state
                            .focused_cell
                            .as_ref()
                            .is_some_and(|(row, col)| row == "r1" && col == col2_id)
                            || state
                                .authoring
                                .active_cell
                                .as_ref()
                                .is_some_and(
                                    |cell| cell.row_id == "r1" && cell.column_id == col2_id
                                ),
                        "dir={dir:?}: tapping rich-text col2 must target c-note"
                    );
                });
            }
        }
    }
}
