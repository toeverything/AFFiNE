//! Regression tests for the Database tag/select option `...` menu (JS `0.27.5` parity).

use blocksuite_editor::database::{DatabaseAuthoringHitKind, DatabasePrim};
use ui::{EntityInputHandler, point, px};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::{
    tests::read_db,
    tests_inline_and_popovers::open_authoring_window,
    tests_select_popover::{key_event, seed_tag_picker_doc},
};

#[test]
fn select_option_menu_capture_evidence_light_and_dark() {
    let out_dir = std::env::var_os("W18N_SHOT_OUT_DIR").map(std::path::PathBuf::from);
    let prefix = std::env::var("W18N_SHOT_PREFIX").unwrap_or_else(|_| "after".into());

    for (theme, suffix) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
        let (platform, app, win, headless) = open_authoring_window(
            760,
            620,
            PlaygroundOptions {
                theme,
                ..PlaygroundOptions::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        tick();

        let status_pt = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&db_id, w, |k| {
                        matches!(
                            k,
                            DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                                if row_id == "row-1" && column_id == "col-status"
                        )
                    })
                })
                .unwrap()
            })
            .expect("status cell");
        headless.simulate_click(point(px(status_pt.0), px(status_pt.1)));
        tick();

        let more_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
                let hit = ov
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::SelectOptionMenu { option_id }
                                if option_id == "s-todo"
                        )
                    })
                    .expect("todo option more button");
                point(
                    px(hit.rect.x + hit.rect.w * 0.5),
                    px(hit.rect.y + hit.rect.h * 0.5),
                )
            })
            .unwrap()
        });
        headless.simulate_click(more_pt);
        tick();

        let img = app
            .update(|cx| win.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render option menu image");
        assert!(img.width() > 0 && img.height() > 0);
        if let Some(dir) = out_dir.as_ref() {
            std::fs::create_dir_all(dir).expect("create shot dir");
            let path = dir.join(format!("{prefix}-{suffix}.png"));
            img.save(&path).expect("save option menu png");
        }
    }
}

#[test]
fn select_option_menu_matches_js_delete_colors_rename_blur_and_readonly() {
    use DatabaseAuthoringHitKind as Hit;
    let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
    let (platform, app, win, headless) = open_authoring_window(
        760,
        620,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..PlaygroundOptions::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    let read_options = || {
        app.update(|cx| {
            read_db(win.read(cx).unwrap(), &db_id)
                .columns
                .into_iter()
                .find(|c| c.id == "col-status")
                .unwrap()
                .select_options()
        })
    };
    let open_todo_menu = || {
        let cell_pt = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(&db_id, w, |k| {
                        matches!(
                            k,
                            Hit::EditCell { row_id, column_id, .. }
                                if row_id == "row-1" && column_id == "col-status"
                        )
                    })
                })
                .unwrap()
            })
            .expect("status cell");
        headless.simulate_click(point(px(cell_pt.0), px(cell_pt.1)));
        tick();
        let more_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, ov) = v
                    .database_popover_overlay(&v.flow_layout().unwrap(), w)
                    .unwrap();
                let hit = ov
                    .hits
                    .iter()
                    .find(|h| {
                        matches!(&h.kind, Hit::SelectOptionMenu { option_id } if option_id == "s-todo")
                    })
                    .expect("todo more");
                point(
                    px(hit.rect.x + hit.rect.w * 0.5),
                    px(hit.rect.y + hit.rect.h * 0.5),
                )
            })
            .unwrap()
        });
        headless.simulate_click(more_pt);
        tick();
    };

    // 1. Structure: 10 JS colors (Red..White), 20x20 circular swatches, Delete row, no Save name button,
    // and selected checkmark matching legacy `--affine-tag-blue`.
    open_todo_menu();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let (_, ov) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            assert!(
                !ov.hits
                    .iter()
                    .any(|h| matches!(h.kind, Hit::SelectSaveOption { color: None })),
                "option menu must not have a non-JS Save name button"
            );
            let color_hits: Vec<_> = ov
                .hits
                .iter()
                .filter(|h| matches!(h.kind, Hit::SelectSaveOption { color: Some(_) }))
                .collect();
            assert_eq!(color_hits.len(), 10, "expected exact 10 JS colors");
            let swatches: Vec<_> = ov
                .prims
                .iter()
                .filter(|p| {
                    matches!(
                        p,
                        DatabasePrim::Quad { rect, radius, .. }
                            if (rect.w - 20.0).abs() < 0.5
                                && (rect.h - 20.0).abs() < 0.5
                                && (*radius - 10.0).abs() < 0.5
                    )
                })
                .collect();
            assert_eq!(
                swatches.len(),
                10,
                "expected 10 circular 20x20 color swatches"
            );

            let mut frame = w.frame_snapshot().clone();
            ui_kit::apply_snapshot_meta(&mut frame);
            assert!(
                frame
                    .elements
                    .contains_key("overlay.database_popover.select.option_menu.delete")
            );
            let expected_names = [
                "Red", "Magenta", "Orange", "Yellow", "Green", "Teal", "Blue", "Purple", "Grey",
                "White",
            ];
            for (i, expected) in expected_names.iter().enumerate() {
                let id = format!("overlay.database_popover.select.option_menu.color.{i}");
                let node = frame
                    .elements
                    .get(&id)
                    .unwrap_or_else(|| panic!("missing color row {i}"));
                assert_eq!(node.text.as_deref(), Some(*expected));
                let state_json = serde_json::to_value(&node.state).unwrap();
                let is_selected = state_json
                    .get("selected")
                    .and_then(|val| val.as_bool())
                    .unwrap_or(false);
                assert_eq!(
                    is_selected,
                    *expected == "Blue",
                    "legacy --affine-tag-blue must mark Blue as selected"
                );
            }
        })
        .unwrap();
    });

    // 2. Clicking padding inside the option menu must NOT click through or dismiss it.
    let pad_pt = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let (_, ov) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            point(px(ov.bounds.x + 2.0), px(ov.bounds.y + 40.0))
        })
        .unwrap()
    });
    headless.simulate_click(pad_pt);
    tick();
    assert!(app.update(|cx| {
        win.read(cx)
            .unwrap()
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .option_menu
            .as_deref()
            == Some("s-todo")
    }));

    // 3. Rename via outside-click blur commits the new name in 1 undo step.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..4), "Backlog", w, cx);
        })
        .unwrap();
    });
    tick();
    headless.simulate_click(point(px(40.0), px(120.0)));
    tick();
    assert_eq!(read_options()[0].value, "Backlog");
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
            .unwrap();
    });
    tick();
    assert_eq!(read_options()[0].value, "Todo");

    // 4. Rename via Enter + recolor to White commits and marks White as selected.
    open_todo_menu();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..4), "Queued", w, cx);
            assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
        })
        .unwrap();
    });
    tick();
    assert_eq!(read_options()[0].value, "Queued");

    // Reopen and pick White color.
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectOptionMenu { option_id } if option_id == "s-todo"),
    ));
    tick();
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectSaveOption { color: Some(c) } if c.contains("white")),
    ));
    tick();
    assert_eq!(read_options()[0].color, "var(--affine-v2-chip-label-white)");

    // 5. Delete option removes `s-todo` cleanly.
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectOptionMenu { option_id } if option_id == "s-todo"),
    ));
    tick();
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectDeleteOption { option_id, .. } if option_id == "s-todo"),
    ));
    tick();
    assert_eq!(read_options().len(), 2);

    // 6. Read-only guard: toggling readonly while option menu is open blocks blur commit.
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectOptionMenu { option_id } if option_id == "s-doing"),
    ));
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..11), "Blocked", w, cx);
            v.database_readonly = true;
            cx.notify();
        })
        .unwrap();
    });
    tick();
    headless.simulate_click(point(px(40.0), px(120.0)));
    tick();
    assert_eq!(
        read_options()[0].value,
        "In Progress",
        "read-only guard must prevent blur rename commit"
    );
}

fn popover_hit_pt(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    pred: impl Fn(&DatabaseAuthoringHitKind) -> bool,
) -> ui::Point<ui::Pixels> {
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let (_, ov) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            let hit = ov.hits.iter().find(|h| pred(&h.kind)).expect("popover hit");
            point(
                px(hit.rect.x + hit.rect.w * 0.5),
                px(hit.rect.y + hit.rect.h * 0.5),
            )
        })
        .unwrap()
    })
}

fn open_option_menu(
    platform: &std::rc::Rc<ui::HeadlessPlatform>,
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    headless: &ui::HeadlessWindow,
    db_id: &str,
    col: &str,
    opt: &str,
) {
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let open_col = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.flow
                .database_state
                .state_for(db_id)
                .authoring
                .active_cell
                .as_ref()
                .map(|c| c.column_id.clone())
        })
        .unwrap()
    });
    if open_col.as_deref().is_some_and(|c| c != col) {
        headless.simulate_click(point(px(40.0), px(120.0)));
        tick();
    }
    if open_col.as_deref() != Some(col) {
        let pt = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    v.database_authoring_hit_screen_center(db_id, w, |k| {
                        matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "row-1" && column_id == col)
                    })
                })
                .unwrap()
            })
            .expect("cell");
        headless.simulate_click(point(px(pt.0), px(pt.1)));
        tick();
    }
    headless.simulate_click(popover_hit_pt(app, win, |k| {
        matches!(k, DatabaseAuthoringHitKind::SelectOptionMenu { option_id } if option_id == opt)
    }));
    tick();
}

fn shift_tab_event() -> ui::KeyDownEvent {
    super::tests::key_event(
        "tab",
        None,
        ui::Modifiers {
            shift: true,
            ..Default::default()
        },
    )
}

#[test]
fn select_option_menu_tab_swallows_navigation_and_peer_rename_is_preserved() {
    use DatabaseAuthoringHitKind as Hit;

    let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
    let (platform, app, win, headless) =
        open_authoring_window(760, 620, PlaygroundOptions::default(), state);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    let read_todo = || {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                read_db(v, &db_id)
                    .columns
                    .into_iter()
                    .find(|c| c.id == "col-status")
                    .unwrap()
                    .select_options()
                    .into_iter()
                    .find(|o| o.id == "s-todo")
                    .unwrap()
            })
            .unwrap()
        })
    };

    // 1. Tab / Shift+Tab inside option_menu must not step cells or drop draft.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..4), "Draft", w, cx);
            assert!(v.database_authoring_key_down(&key_event("tab"), w, cx));
            assert!(v.database_authoring_key_down(&shift_tab_event(), w, cx));
            let auth = &v.flow.database_state.state_for(&db_id).authoring;
            assert_eq!(auth.option_menu.as_deref(), Some("s-todo"));
            assert_eq!(
                auth.active_cell.as_ref().map(|c| c.column_id.as_str()),
                Some("col-status")
            );
            assert_eq!(
                auth.active_cell.as_ref().map(|c| c.select_filter.as_str()),
                Some("Draft")
            );
        })
        .unwrap();
    });

    // clear_active_cell invariant clears option_menu and option_menu_name too.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let auth = v.flow.database_state.authoring_mut(&db_id);
            auth.clear_active_cell();
            assert!(auth.option_menu.is_none());
            assert!(auth.option_menu_name.is_empty());
        })
        .unwrap();
    });
    tick();

    // 2. Peer rename while option_menu is open: untyped Enter keeps "Peer name" with 0 writes.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    let commits_before = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let page = v.page_mut().unwrap();
            page.upsert_database_select_option(
                &db_id,
                "col-status",
                "s-todo",
                "Peer name",
                "var(--affine-tag-blue)",
                200,
            )
            .unwrap();
            let _ = page.stop_capturing();
            v.refresh_document();
            v.local_commits()
        })
        .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
        })
        .unwrap();
    });
    tick();
    assert_eq!(read_todo().value, "Peer name");
    assert_eq!(
        app.update(|cx| win.update(cx, |v, _, _| v.local_commits()).unwrap()),
        commits_before,
        "untyped Enter must produce 0 CRDT writes"
    );

    // 3. Peer rename + color pick keeps live peer name; empty draft + color pick still recolors.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.page_mut()
                .unwrap()
                .upsert_database_select_option(
                    &db_id,
                    "col-status",
                    "s-todo",
                    "Peer v2",
                    "var(--affine-tag-blue)",
                    300,
                )
                .unwrap();
            v.refresh_document();
        })
        .unwrap();
    });
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectSaveOption { color: Some(c) } if c.contains("white")),
    ));
    tick();
    assert_eq!(read_todo().value, "Peer v2");
    assert_eq!(read_todo().color, "var(--affine-v2-chip-label-white)");

    // Clear input to empty, then click Red: color updates while live "Peer v2" is preserved.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..7), "", w, cx);
        })
        .unwrap();
    });
    tick();
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectSaveOption { color: Some(c) } if c.contains("red")),
    ));
    tick();
    assert_eq!(read_todo().value, "Peer v2");
    assert_eq!(read_todo().color, "var(--affine-v2-chip-label-red)");
}

#[test]
fn select_option_menu_ime_preedit_color_escape_delete_and_multiselect_undo() {
    use DatabaseAuthoringHitKind as Hit;
    use blocksuite_playground_doc::read::DatabaseCellValue;

    let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
    let (platform, app, win, headless) =
        open_authoring_window(760, 620, PlaygroundOptions::default(), state);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    tick();

    let assert_parent_filter_clean = || {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert!(auth.option_menu.is_none());
                assert_eq!(
                    auth.active_cell.as_ref().map(|c| c.select_filter.as_str()),
                    Some("")
                );
                let input = &v
                    .database_input
                    .as_ref()
                    .expect("parent filter")
                    .anchored
                    .input;
                assert!(!input.composing(), "composing must be cleared");
                assert_eq!(input.text(), "", "parent filter text must reset to empty");
            })
            .unwrap();
        });
    };

    // 1. IME preedit "ni" + color click: "ni" never written, only color updates, late unmark clean.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_and_mark_text_in_range(None, "ni", None, w, cx);
            assert!(
                v.database_input
                    .as_ref()
                    .unwrap()
                    .anchored
                    .input
                    .composing()
            );
        })
        .unwrap();
    });
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectSaveOption { color: Some(c) } if c.contains("red")),
    ));
    tick();
    assert_parent_filter_clean();
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.unmark_text(w, cx)).unwrap();
    });
    tick();
    assert_parent_filter_clean();
    let todo = app.update(|cx| {
        win.update(cx, |v, _, _| {
            read_db(v, &db_id)
                .columns
                .into_iter()
                .find(|c| c.id == "col-status")
                .unwrap()
                .select_options()
                .into_iter()
                .find(|o| o.id == "s-todo")
                .unwrap()
        })
        .unwrap()
    });
    assert_eq!(
        todo.value, "Todo",
        "uncommitted IME preedit must not be saved"
    );
    assert_eq!(todo.color, "var(--affine-v2-chip-label-red)");

    // 2. Escape during IME composition cancels rename and clears composing cleanly.
    open_option_menu(
        &platform,
        &app,
        win,
        &headless,
        &db_id,
        "col-status",
        "s-todo",
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(Some(0..4), "Temp", w, cx);
            v.replace_and_mark_text_in_range(None, "ka", None, w, cx);
            assert!(v.dismiss_database_transient_on_escape(w, cx));
        })
        .unwrap();
    });
    tick();
    assert_parent_filter_clean();

    // 3. Multi-select Delete during IME cleans schema + row array, and undo/redo restores both.
    open_option_menu(&platform, &app, win, &headless, &db_id, "col-tags", "t-ui");
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_and_mark_text_in_range(None, "del", None, w, cx);
        })
        .unwrap();
    });
    headless.simulate_click(popover_hit_pt(
        &app,
        win,
        |k| matches!(k, Hit::SelectDeleteOption { option_id, .. } if option_id == "t-ui"),
    ));
    tick();
    assert_parent_filter_clean();
    let read_tags_state = || {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let db = read_db(v, &db_id);
                let has_opt = db
                    .columns
                    .iter()
                    .find(|c| c.id == "col-tags")
                    .unwrap()
                    .select_options()
                    .iter()
                    .any(|o| o.id == "t-ui");
                let cell = db.cell("row-1", "col-tags").cloned();
                (has_opt, cell)
            })
            .unwrap()
        })
    };
    assert_eq!(
        read_tags_state(),
        (false, Some(DatabaseCellValue::MultiSelect(vec![])))
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
            .unwrap()
    });
    tick();
    assert_eq!(
        read_tags_state(),
        (
            true,
            Some(DatabaseCellValue::MultiSelect(vec!["t-ui".into()]))
        )
    );
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
            .unwrap()
    });
    tick();
    assert_eq!(
        read_tags_state(),
        (false, Some(DatabaseCellValue::MultiSelect(vec![])))
    );
}

#[cfg(test)]
mod nav_and_scroll {
    use super::*;

    #[test]
    fn select_option_menu_keyboard_nav_ime_and_short_viewport_scroll_clipping() {
        use DatabaseAuthoringHitKind as Hit;

        let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
        let (platform, app, win, headless) = open_authoring_window(
            800,
            320,
            PlaygroundOptions {
                hide_chrome: true,
                ..PlaygroundOptions::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        tick();

        let read_options = || {
            app.update(|cx| {
                read_db(win.read(cx).unwrap(), &db_id)
                    .columns
                    .into_iter()
                    .find(|c| c.id == "col-status")
                    .unwrap()
                    .select_options()
            })
        };

        // 1. Short-viewport (800x320) scroll clipping, scrollbar thumb, wheel bounds, and keyboard snap.
        open_option_menu(
            &platform,
            &app,
            win,
            &headless,
            &db_id,
            "col-status",
            "s-todo",
        );
        let check_bounds_contained = |label: &str| {
            app.update(|cx| {
                win.update(cx, |v, w, _| {
                    let (_, ov) = v
                        .database_popover_overlay(&v.flow_layout().unwrap(), w)
                        .unwrap();
                    assert!(
                        ov.select_scroll_limit > 0.0,
                        "{label}: expected short-viewport scroll overflow"
                    );
                    for hit in &ov.hits {
                        assert!(
                            hit.rect.y >= ov.bounds.y - 0.5
                                && hit.rect.bottom() <= ov.bounds.bottom() + 0.5
                                && hit.rect.x >= ov.bounds.x - 0.5
                                && hit.rect.right() <= ov.bounds.right() + 0.5,
                            "{label}: hit {:?} overflowed popover bounds {:?}",
                            hit.rect,
                            ov.bounds
                        );
                    }
                    for prim in &ov.prims {
                        let rect = match prim {
                            DatabasePrim::Quad { rect, .. } | DatabasePrim::Icon { rect, .. } => {
                                Some(*rect)
                            }
                            DatabasePrim::Text { clip, .. } => *clip,
                            _ => None,
                        };
                        if let Some(r) = rect {
                            assert!(
                                r.y >= ov.bounds.y - 0.5 && r.bottom() <= ov.bounds.bottom() + 0.5,
                                "{label}: prim rect {:?} overflowed popover bounds {:?}",
                                r,
                                ov.bounds
                            );
                        }
                    }
                    let color_hits = ov
                        .hits
                        .iter()
                        .filter(|h| matches!(h.kind, Hit::SelectSaveOption { color: Some(_) }))
                        .count();
                    assert!(
                        color_hits >= 1,
                        "{label}: expected at least 1 visible color row"
                    );
                    let has_thumb = ov.prims.iter().any(|p| {
                        matches!(
                            p,
                            DatabasePrim::Quad { rect, radius, .. }
                                if (rect.w - 4.0).abs() < 0.5 && (*radius - 2.0).abs() < 0.5
                        )
                    });
                    assert!(has_thumb, "{label}: expected 4px scrollbar thumb");
                    (ov.bounds, ov.select_scroll_limit)
                })
                .unwrap()
            })
        };

        let (bounds, limit) = check_bounds_contained("initial-short");

        // Table-driven wheel clamping: negative dy scrolls down to `limit`, positive returns to `0.0`.
        for (dy, expected_min, expected_max) in [
            (-15.0_f32, 14.0, 16.0),
            (-999.0_f32, limit - 0.5, limit + 0.5),
            (999.0_f32, 0.0, 0.5),
        ] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let _ = v.scroll_open_select_popover(dy, w, cx);
                })
                .unwrap();
            });
            tick();
            let scroll_y = app.update(|cx| {
                win.read(cx)
                    .unwrap()
                    .flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .select_scroll_y
            });
            assert!(
                scroll_y >= expected_min && scroll_y <= expected_max,
                "wheel dy={dy} -> scroll_y={scroll_y} outside [{expected_min}, {expected_max}]"
            );
            check_bounds_contained("wheel-scroll");
        }

        // Clicking outside below the popover bottom edge must NOT hit any color row.
        let below_y = (bounds.bottom() + 6.0).min(318.0);
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, ov) = v
                    .database_popover_overlay(&v.flow_layout().unwrap(), w)
                    .unwrap();
                assert!(
                    ov.target_at(bounds.x + bounds.w * 0.5, below_y).is_none(),
                    "outside point below popover must not match any option menu target"
                );
            })
            .unwrap();
        });

        // 2. Table-driven keyboard traversal (Down/Up clamping + auto-scroll snap + typing reset).
        let nav_cases: &[(&str, usize, Option<usize>, bool)] = &[
            ("down", 1, Some(0), false),  // Delete
            ("down", 10, Some(10), true), // White (scrolled into view)
            ("down", 2, Some(10), true),  // Clamped at White, never wraps to Delete
            ("up", 10, Some(0), false),   // Back to Delete
            ("up", 2, None, false),       // Back to input, stays None
        ];
        for &(key, count, expected_active, expect_scrolled) in nav_cases {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    for _ in 0..count {
                        assert!(v.database_authoring_key_down(&key_event(key), w, cx));
                    }
                })
                .unwrap();
            });
            tick();
            let (active, scroll_y) = app.update(|cx| {
                let auth = &win
                    .read(cx)
                    .unwrap()
                    .flow
                    .database_state
                    .state_for(&db_id)
                    .authoring;
                (auth.option_menu_active_index, auth.select_scroll_y)
            });
            assert_eq!(active, expected_active, "after {count}x {key}");
            if expect_scrolled {
                assert!(
                    scroll_y > 0.0,
                    "expected keyboard nav to scroll White into view"
                );
                check_bounds_contained("keyboard-scrolled");
            }
        }

        // 3. IME composing must block Down/Up/Enter from moving active index or firing menu action.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.replace_and_mark_text_in_range(None, "zh", None, w, cx);
                assert!(!v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(!v.database_authoring_key_down(&key_event("enter"), w, cx));
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert_eq!(auth.option_menu.as_deref(), Some("s-todo"));
                assert_eq!(auth.option_menu_active_index, None);
                v.unmark_text(w, cx);
            })
            .unwrap();
        });
        tick();

        // 4. Returning to rename input via click, cursor keys,
        // Cmd+A, start-of-input Backspace, end-of-input Delete, or same-text replace must
        // unconditionally clear `option_menu_active_index` (and restore the blue focus border),
        // so Enter renames rather than deleting.
        let input_border = || {
            app.update(|cx| {
                win.update(cx, |v, w, _| {
                    let (_, ov) = v
                        .database_popover_overlay(&v.flow_layout().unwrap(), w)
                        .unwrap();
                    let input_rect = ov.text_input_rect.unwrap();
                    ov.prims.iter().find_map(|p| match p {
                        DatabasePrim::Quad { rect, border, .. } if *rect == input_rect => *border,
                        _ => None,
                    })
                })
                .unwrap()
            })
        };
        let focused_input_border = input_border();
        let focus_delete = || {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                    let auth = &v.flow.database_state.state_for(&db_id).authoring;
                    assert_eq!(auth.option_menu_active_index, Some(0));
                })
                .unwrap();
            });
            tick();
            // While Delete is focused, input border drops brand blue.
            assert_ne!(
                input_border(),
                focused_input_border,
                "input must not show brand focus ring while Delete is active"
            );
        };
        // 4a. Real pointer click back into the rename input clears Delete focus.
        focus_delete();
        let input_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let (_, ov) = v
                    .database_popover_overlay(&v.flow_layout().unwrap(), w)
                    .unwrap();
                let r = ov.text_input_rect.unwrap();
                point(px(r.x + 10.0), px(r.y + r.h * 0.5))
            })
            .unwrap()
        });
        headless.simulate_click(input_pt);
        tick();
        app.update(|cx| {
            assert_eq!(
                win.read(cx)
                    .unwrap()
                    .flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .option_menu_active_index,
                None
            );
        });
        // 4b. Cursor/selection keys (Left, Home, Cmd+A, start Backspace, end Delete) + same-text replace.
        let cmd_a = super::super::tests::key_event(
            "a",
            None,
            ui::Modifiers {
                platform: true,
                control: true,
                ..Default::default()
            },
        );
        for ev in [
            key_event("left"),
            key_event("home"),
            key_event("backspace"),
            key_event("end"),
            key_event("delete"),
            cmd_a,
        ] {
            focus_delete();
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let _ = v.database_authoring_key_down(&ev, w, cx);
                    assert_eq!(
                        v.flow
                            .database_state
                            .state_for(&db_id)
                            .authoring
                            .option_menu_active_index,
                        None
                    );
                })
                .unwrap();
            });
            tick();
        }
        // Same-text replace clears Delete focus too.
        focus_delete();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let cur = v
                    .database_input
                    .as_ref()
                    .unwrap()
                    .anchored
                    .input
                    .text()
                    .to_string();
                v.replace_text_in_range(Some(0..cur.len()), &cur, w, cx);
                assert_eq!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .option_menu_active_index,
                    None
                );
                v.replace_text_in_range(Some(0..cur.len()), "Renamed", w, cx);
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
            })
            .unwrap();
        });
        tick();
        assert_eq!(read_options().len(), 3);
        assert_eq!(read_options()[0].value, "Renamed");

        // 5. Scrolling focused color (`Red`) out of view makes Enter swallow + clear
        // focus instead of applying an invisible color; visible Down+Enter applies `Red`.
        headless.simulate_click(popover_hit_pt(
            &app,
            win,
            |k| matches!(k, Hit::SelectOptionMenu { option_id } if option_id == "s-todo"),
        ));
        tick();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert_eq!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .option_menu_active_index,
                    Some(1)
                );
                let _ = v.scroll_open_select_popover(-999.0, w, cx);
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert_eq!(auth.option_menu.as_deref(), Some("s-todo"));
                assert_eq!(auth.option_menu_active_index, None);
            })
            .unwrap();
        });
        tick();
        assert_ne!(read_options()[0].color, "var(--affine-v2-chip-label-red)");
        // Now navigate down to Red (auto-scrolls Red back into view) and Enter commits Red.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
            })
            .unwrap();
        });
        tick();
        assert_eq!(read_options()[0].color, "var(--affine-v2-chip-label-red)");

        // 6. Keyboard Down to Delete (Some(0)) + Enter deletes option and Undo restores it.
        headless.simulate_click(popover_hit_pt(
            &app,
            win,
            |k| matches!(k, Hit::SelectOptionMenu { option_id } if option_id == "s-todo"),
        ));
        tick();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
            })
            .unwrap();
        });
        tick();
        assert_eq!(read_options().len(), 2);
        app.update(|cx| {
            win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
                .unwrap();
        });
        tick();
        assert_eq!(read_options().len(), 3);

        // 7. Escape closes option_menu and keeps parent tag picker input open.
        open_option_menu(
            &platform,
            &app,
            win,
            &headless,
            &db_id,
            "col-status",
            "s-doing",
        );
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.dismiss_database_transient_on_escape(w, cx));
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert!(auth.option_menu.is_none());
                assert_eq!(auth.option_menu_active_index, None);
                assert!(auth.active_cell.is_some());
                assert!(v.database_input.is_some());
            })
            .unwrap();
        });
    }

    #[test]
    fn select_option_menu_ultra_short_viewports_guard_invisible_actions_and_never_render_empty_colors()
     {
        use DatabaseAuthoringHitKind as Hit;
        use blocksuite_editor::{
            block_flow::FlowRect,
            database::{DatabasePopoverGeometry, layout_database_popover_overlay},
        };

        let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
        let (platform, app, win, headless) = open_authoring_window(
            800,
            320,
            PlaygroundOptions {
                hide_chrome: true,
                ..PlaygroundOptions::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        tick();
        open_option_menu(
            &platform,
            &app,
            win,
            &headless,
            &db_id,
            "col-status",
            "s-todo",
        );

        // 1. 82px (input only, no Delete) & 126px (Delete only, no colors) guard unreachable items.
        for (effective_h, downs, expect_active) in
            [(82.0_f32, 1usize, None), (126.0_f32, 2usize, Some(0))]
        {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.window_size.1 = effective_h;
                    v.flow
                        .database_state
                        .authoring_mut(&db_id)
                        .option_menu_active_index = None;
                    for _ in 0..downs {
                        assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                    }
                    assert_eq!(
                        v.flow
                            .database_state
                            .state_for(&db_id)
                            .authoring
                            .option_menu_active_index,
                        expect_active,
                        "effective_h={effective_h}"
                    );
                })
                .unwrap();
            });
            tick();
        }
        // Reset to 82px and verify Enter never deletes s-todo even if Delete was previously focused.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.window_size.1 = 82.0;
                v.flow
                    .database_state
                    .authoring_mut(&db_id)
                    .option_menu_active_index = Some(0);
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert_eq!(auth.option_menu.as_deref(), Some("s-todo"));
                assert_eq!(auth.option_menu_active_index, None);
                v.window_size.1 = 320.0;
            })
            .unwrap();
        });
        tick();

        // Shrinking from a tall viewport (color focused on Red) to 126px (Delete only, no colors)
        // must clear focus on Down rather than clamping back onto Delete and deleting on Enter.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.window_size.1 = 320.0;
                v.flow
                    .database_state
                    .authoring_mut(&db_id)
                    .option_menu_active_index = None;
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert_eq!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .option_menu_active_index,
                    Some(1)
                );
                v.window_size.1 = 126.0;
                assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                assert_eq!(
                    v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .option_menu_active_index,
                    None
                );
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
                let opts = v
                    .database_data(&db_id)
                    .unwrap()
                    .columns
                    .iter()
                    .find(|c| c.id == "col-status")
                    .unwrap()
                    .select_options();
                assert!(opts.iter().any(|o| o.id == "s-todo"));
                v.window_size.1 = 320.0;
            })
            .unwrap();
        });
        tick();
        open_option_menu(
            &platform,
            &app,
            win,
            &headless,
            &db_id,
            "col-status",
            "s-todo",
        );

        // 2. Ultra-short color list (135px viewport / ~30px color band) must keep at
        // least 1 complete clickable color row at every legal scroll offset (including 15px).
        for scroll_y in [0.0_f32, 15.0, 17.0, 34.0, 150.0, 999.0] {
            app.update(|cx| {
                win.update(cx, |v, w, _| {
                    v.flow.database_state.authoring_mut(&db_id).select_scroll_y = scroll_y;
                    let geometry = DatabasePopoverGeometry {
                        anchor: FlowRect::new(100.0, 60.0, 112.0, 36.0),
                        viewport: FlowRect::new(0.0, 0.0, 800.0, 135.0),
                        avoid_keyboard: true,
                        fit_option_menu_to_viewport: true,
                        show_copy_link: true,
                    };
                    let state = v.flow.database_state.state_for(&db_id);
                    let ov = layout_database_popover_overlay(
                        v.database_data(&db_id).unwrap(),
                        &state,
                        320.0,
                        geometry,
                        &[],
                        v.theme,
                        w.layout_direction(),
                        v.locale,
                        v.form_factor,
                        false,
                        0,
                        &|_| 0,
                        &v.page_titles,
                        w.mouse_position(),
                        w,
                    )
                    .expect("135px option menu overlay");
                    let color_hits = ov
                        .hits
                        .iter()
                        .filter(|h| matches!(h.kind, Hit::SelectSaveOption { color: Some(_) }))
                        .count();
                    assert!(
                        color_hits >= 1,
                        "scroll_y={scroll_y}: ultra-short color list must never be empty"
                    );
                })
                .unwrap();
            });
        }

        // 3. Keyboard Down across all 11 items (Delete + 10 colors through White) must keep every
        // active item visible without bounce-back on ultra-short bands (30/48/50/53 px).
        for viewport_h in [135.0_f32, 153.0, 155.0, 158.0] {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.window_size.1 = viewport_h;
                    {
                        let auth = v.flow.database_state.authoring_mut(&db_id);
                        auth.option_menu_active_index = None;
                        auth.select_scroll_y = 0.0;
                    }
                    for step in 0..=10usize {
                        assert!(v.database_authoring_key_down(&key_event("down"), w, cx));
                        let active = v
                            .flow
                            .database_state
                            .state_for(&db_id)
                            .authoring
                            .option_menu_active_index;
                        assert_eq!(active, Some(step), "viewport_h={viewport_h} step={step}");
                        assert!(
                            v.option_menu_action_visible(&db_id, step, w),
                            "viewport_h={viewport_h} step={step} must stay visible after Down"
                        );
                    }
                })
                .unwrap();
            });
            tick();
        }
        // Pressing Enter on White at viewport_h=158 (visible_list_h=53) commits White color.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event("enter"), w, cx));
                let white = v
                    .database_data(&db_id)
                    .unwrap()
                    .columns
                    .iter()
                    .find(|c| c.id == "col-status")
                    .unwrap()
                    .select_options()
                    .into_iter()
                    .find(|o| o.id == "s-todo")
                    .unwrap()
                    .color;
                assert_eq!(white, "var(--affine-v2-chip-label-white)");
            })
            .unwrap();
        });
    }
}
