//! End-to-end tests of the typed Table cells that BlockSuite `0.27.5` selects before it edits:
//! a progress bar click selects its cell and only a drag sets the value (a record sheet press
//! still sets it at once), a checkbox click selects its cell so that `Enter` flips it, and a
//! link cell stores any text and shows a link only for a valid URL.

use blocksuite_editor::database::{
    DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, make_new_column_spec,
};
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue},
    schema::DatabaseCellSpec,
};
use ui::{
    EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, point, px,
};

use super::{
    tests::{screen_pt_for_auth_hit, screen_pt_for_db_hit},
    tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc},
    tests_kanban_and_richtext::undo_key_event,
    tests_view_controls::Fixture,
};
use crate::{PlaygroundOptions, PlaygroundTheme};

fn cell(f: &Fixture, row: &str, col: &str) -> Option<DatabaseCellValue> {
    f.db()
        .cells
        .get(&(row.to_string(), col.to_string()))
        .cloned()
}

fn focused(f: &Fixture) -> Option<(String, String)> {
    let db = f.db.clone();
    f.update(|v, _, _| {
        v.database_focused_cell(&db)
            .map(|(r, c)| (r.to_string(), c.to_string()))
    })
}

fn press_drag_release(f: &Fixture, from: ui::Point<ui::Pixels>, dx: &[f32]) {
    let input = |event| {
        f.hw.dispatch_input(event);
        f.tick();
    };
    input(PlatformInput::MouseDown(ui::MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
    let mut at = from;
    for &dx in dx {
        at = point(from.x + px(dx), from.y);
        input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
    }
    input(PlatformInput::MouseUp(ui::MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
    }));
}

#[test]
fn progress_click_selects_the_cell_and_only_a_drag_writes_one_undo_step() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let bar = f.update(|v, w, _| {
        screen_pt_for_auth_hit(
            v,
            w,
            &db,
            |k| matches!(k, DatabaseAuthoringHitKind::SetProgress { row_id, .. } if row_id == "r2"),
        )
    });
    let before = f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());

    // A click, also with a jitter under 4 px, selects the cell and writes nothing.
    let jitters: [&[f32]; 2] = [&[], &[3.0]];
    for dx in jitters {
        press_drag_release(&f, bar, dx);
        assert_eq!(
            cell(&f, "r2", "col-prog").and_then(|v| v.as_i64()),
            Some(45)
        );
        assert_eq!(focused(&f), Some(("r2".into(), "col-prog".into())));
    }
    assert_eq!(
        f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap()),
        before
    );

    // A drag sets the value on release in one undo step.
    press_drag_release(&f, bar, &[8.0, 30.0]);
    let dragged = cell(&f, "r2", "col-prog").and_then(|v| v.as_i64());
    assert!(dragged.is_some_and(|v| v > 45), "{dragged:?}");
    f.undo();
    assert_eq!(
        cell(&f, "r2", "col-prog").and_then(|v| v.as_i64()),
        Some(45)
    );
}

#[test]
fn checkbox_click_selects_the_cell_and_enter_flips_it_unless_read_only() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let done = |f: &Fixture| cell(f, "r2", "col-done").and_then(|v| v.as_bool());
    // A checked row gives way to the pressed cell, as in a BlockSuite area selection.
    f.view_action(DatabaseViewAction::ToggleRowSelected {
        row_id: "r1".into(),
    });
    let pt = f.update(|v, w, _| {
        screen_pt_for_db_hit(v, w, &db, |k| {
            matches!(k, DatabaseHitKind::ToggleCheckbox { row_id, column_id, .. }
                if row_id == "r2" && column_id == "col-done")
        })
    });
    f.hw.simulate_click(pt);
    f.tick();
    assert_eq!(done(&f), Some(true));
    assert_eq!(focused(&f), Some(("r2".into(), "col-done".into())));
    let selected_rows = f.update(|v, _, _| v.flow.database_state.state_for(&db).selected_rows);
    assert!(selected_rows.is_empty(), "{selected_rows:?}");

    // `Enter` flips the selected checkbox and keeps it selected; each flip is one undo step.
    f.key("enter", Modifiers::default());
    assert_eq!(done(&f), Some(false));
    assert_eq!(focused(&f), Some(("r2".into(), "col-done".into())));
    f.key("enter", Modifiers::default());
    assert_eq!(done(&f), Some(true));
    f.undo();
    assert_eq!(done(&f), Some(false));

    // A read-only page writes nothing on `Enter`.
    f.update(|v, _, cx| {
        v.page_readonly = true;
        cx.notify();
    });
    let before = f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
    f.key("enter", Modifiers::default());
    assert_eq!(
        f.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap()),
        before
    );
}

#[test]
fn checkbox_click_commits_an_open_cell_editor_and_takes_the_focus() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    f.click(|k| {
        matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
            if row_id == "r2" && column_id == "col-est")
    });
    f.update(|v, w, cx| {
        v.database_authoring_input_edit(w, cx, |a| {
            a.input.select_all();
            None
        })
    });
    f.type_text("12");
    let pt = f.update(|v, w, _| {
        screen_pt_for_db_hit(v, w, &db, |k| {
            matches!(k, DatabaseHitKind::ToggleCheckbox { row_id, column_id, .. }
                if row_id == "r3" && column_id == "col-done")
        })
    });
    f.hw.simulate_click(pt);
    f.tick();
    assert_eq!(
        cell(&f, "r2", "col-est").and_then(|v| v.as_f64()),
        Some(12.0)
    );
    assert_eq!(
        cell(&f, "r3", "col-done").and_then(|v| v.as_bool()),
        Some(true)
    );
    let editor_open = f.update(|v, _, _| {
        v.flow
            .database_state
            .state_for(&db)
            .authoring
            .active_cell
            .is_some()
            || v.database_input.is_some()
    });
    assert!(!editor_open);
    assert_eq!(focused(&f), Some(("r3".into(), "col-done".into())));
}

#[test]
fn link_cell_stores_any_text_and_links_only_valid_urls_that_the_host_opens() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        let spec = make_new_column_spec("col-link".into(), "Link".into(), "link");
        page.add_database_column(&db, Some("v-table"), spec, Some(1), 30)
            .unwrap();
        // `ftp` and `sftp` show as links but get no click target: the host opens neither.
        for (row, url) in [
            ("r1", "https://affine.pro"),
            ("r3", "ftp://files.example.org"),
            ("r4", "sftp://files.example.org/a"),
        ] {
            page.set_database_cell_value(
                &db,
                row,
                "col-link",
                DatabaseCellSpec::Text(url.into()),
                31,
            )
            .unwrap();
        }
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });

    // Typed text that is no URL is stored as typed and shows as plain text.
    for (typed, stored) in [
        ("TBD", "TBD"),
        ("affine.pro/docs", "https://affine.pro/docs"),
    ] {
        f.click(|k| {
            matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                if row_id == "r2" && column_id == "col-link")
        });
        f.update(|v, w, cx| {
            v.database_authoring_input_edit(w, cx, |a| {
                a.input.select_all();
                None
            })
        });
        f.type_text(typed);
        f.key("enter", Modifiers::default());
        assert_eq!(
            cell(&f, "r2", "col-link").and_then(|v| v.as_str().map(str::to_string)),
            Some(stored.to_string()),
            "{typed:?}"
        );
        let editor_error = f.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&db)
                .authoring
                .active_cell
                .and_then(|cell| cell.error)
        });
        assert_eq!(editor_error, None, "{typed:?}");
    }

    let links = f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .filter_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::OpenLinkUrl { url } => Some(url.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(links, ["https://affine.pro", "https://affine.pro/docs"]);

    // `TBD` gets no link target, so a click on it opens the cell editor.
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        page.set_database_cell_value(
            &db,
            "r2",
            "col-link",
            DatabaseCellSpec::Text("TBD".into()),
            40,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    let links = f.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&db)
            .iter()
            .filter(|h| matches!(h.kind, DatabaseAuthoringHitKind::OpenLinkUrl { .. }))
            .count()
    });
    assert_eq!(links, 1);
}

#[test]
fn progress_press_ends_an_open_cell_editor_and_a_record_sheet_press_sets_the_value() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let progress = |f: &Fixture| cell(f, "r2", "col-prog").and_then(|v| v.as_i64());

    // A press on a progress bar commits the open Number editor and moves the focus.
    f.click(|k| {
        matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
            if row_id == "r2" && column_id == "col-est")
    });
    f.update(|v, w, cx| {
        v.database_authoring_input_edit(w, cx, |a| {
            a.input.select_all();
            None
        })
    });
    f.type_text("12");
    let bar = f.update(|v, w, _| {
        screen_pt_for_auth_hit(
            v,
            w,
            &db,
            |k| matches!(k, DatabaseAuthoringHitKind::SetProgress { row_id, .. } if row_id == "r2"),
        )
    });
    press_drag_release(&f, bar, &[]);
    assert_eq!(
        cell(&f, "r2", "col-est").and_then(|v| v.as_f64()),
        Some(12.0)
    );
    assert_eq!(progress(&f), Some(45));
    let editor_open = f.update(|v, _, _| {
        v.flow
            .database_state
            .state_for(&db)
            .authoring
            .active_cell
            .is_some()
            || v.database_input.is_some()
    });
    assert!(!editor_open);
    assert_eq!(focused(&f), Some(("r2".into(), "col-prog".into())));

    // The record sheet edits a field at once: a press on its bar sets the value in one step.
    f.update(|v, _, cx| v.open_database_record_sheet(&db, "r2", cx));
    let track = f.update(|_, w, _| {
        w.frame_snapshot()
            .elements
            .iter()
            .find(|(id, _)| id.starts_with("overlay.database_record_sheet.progress."))
            .map(|(_, e)| point(px(e.bounds.x + 6.0), px(e.bounds.y + e.bounds.height * 0.5)))
            .expect("record sheet progress field")
    });
    press_drag_release(&f, track, &[]);
    let pressed = progress(&f);
    assert!(pressed.is_some_and(|v| v < 45), "{pressed:?}");
    f.undo();
    assert_eq!(progress(&f), Some(45));
}

#[test]
fn kanban_scalar_property_active_edit_insets_past_icon_ltr_and_rtl() {
    for dir in [ui::Direction::Ltr, ui::Direction::Rtl] {
        let (state, db_id) = seed_authoring_doc(false);
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                w.set_root_layout_direction(dir);
                v.set_database_active_view(&db_id, "v-kanban", cx);
            })
            .unwrap();
        });
        tick();

        let (prop_rect, click_pt) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let b = layout.block(&db_id).unwrap().rect();
                let gx = v
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_x;
                let hit = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::EditCell {
                                row_id,
                                column_id,
                                ..
                            } if row_id == "row-1" && column_id == "col-budget"
                        )
                    })
                    .expect("kanban col-budget EditCell hit");
                (
                    hit.rect,
                    point(
                        px(gx + b.x + hit.rect.x + hit.rect.w * 0.5),
                        px(crate::TOPBAR_HEIGHT - v.scroll_y + b.y + hit.rect.y + hit.rect.h * 0.5),
                    ),
                )
            })
            .unwrap()
        });

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.page_mouse_down(
                    &MouseDownEvent {
                        position: click_pt,
                        button: MouseButton::Left,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    w,
                    cx,
                );
                v.root_mouse_up(
                    &MouseUpEvent {
                        position: click_pt,
                        button: MouseButton::Left,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
        });
        tick();

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let (active_rect, _) = v
                    .flow
                    .database_active_cell_rect(&db_id)
                    .expect("active kanban scalar cell rect");
                assert!(
                    v.flow.database_active_cell_rich(&db_id).is_none(),
                    "number cell must use scalar inline editor ({dir:?})"
                );
                assert!(
                    active_rect.x >= prop_rect.x - 0.5
                        && active_rect.right() <= prop_rect.right() + 0.5,
                    "active_rect {active_rect:?} must stay inside prop_rect {prop_rect:?} ({dir:?})"
                );
                if dir == ui::Direction::Ltr {
                    let icon_right = prop_rect.x + 5.0 + 16.0;
                    assert!(
                        active_rect.x >= icon_right + 12.0 - 0.5,
                        "LTR scalar editor {active_rect:?} must clear icon right {icon_right} by 12px"
                    );
                } else {
                    let icon_left = prop_rect.right() - 5.0 - 16.0;
                    assert!(
                        active_rect.right() <= icon_left - 12.0 + 0.5,
                        "RTL scalar editor {active_rect:?} must clear icon left {icon_left} by 12px"
                    );
                }
                v.replace_text_in_range(Some(0..4), "9800", w, cx);
                v.editor_key_down(
                    &KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers::default(),
                            key: "enter".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
        });
        tick();

        let committed = app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.shared_page_snapshot().unwrap();
                let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                    panic!("expected db");
                };
                db.cells[&("row-1".into(), "col-budget".into())].as_f64()
            })
            .unwrap()
        });
        assert_eq!(
            committed,
            Some(9800.0),
            "scalar edit commit must persist updated budget ({dir:?})"
        );

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.editor_key_down(&undo_key_event(false), w, cx);
            })
            .unwrap();
        });
        tick();

        let undone = app.update(|cx| {
            win.read_with(cx, |v, _| {
                let snap = v.shared_page_snapshot().unwrap();
                let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                    panic!("expected db");
                };
                db.cells[&("row-1".into(), "col-budget".into())].as_f64()
            })
            .unwrap()
        });
        assert_eq!(
            undone,
            Some(1200.0),
            "undo must restore original budget ({dir:?})"
        );
    }
}
