//! End-to-end regression tests for the `Select` / `Multi-select` tag picker popover:
//! - cell-overlay positioning & 400 px desktop width with viewport clamping
//! - inline flex-wrap selected tag capsules + text input (including multi-line wrap & Backspace)
//! - `"Select tag or create one"` tips row & absence of right-side checkbox icons
//! - semantic snapshot IDs (`overlay.database_popover.select.*`)
//! - keyboard (`Up`/`Down`/`Enter`/`Escape`/`Backspace`), pointer, 1-step Undo, and read-only guard

use std::collections::BTreeMap;

use blocksuite_editor::database::{
    ActiveCellEditor, DatabaseAuthoringHitKind, DatabasePrim, SELECT_POPOVER_WIDTH,
};
use blocksuite_playground_doc::{
    read::DatabaseCellValue,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, point, px};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, room_client::DocState};

use super::{tests::read_db, tests_inline_and_popovers::open_authoring_window};

pub(super) fn seed_tag_picker_doc(selected_tags: Vec<&str>) -> (DocState, String) {
    let mut state = DocState::new("db-tag-picker-481", 98).expect("doc");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Tag Picker Parity", 1_773_000_000_000)
        .unwrap();
    let db_id = "db-tags".to_string();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Tag Picker Parity".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "s-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "s-doing", "value": "In Progress", "color": "var(--affine-tag-orange)" },
                                { "id": "s-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "col-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "t-ui", "value": "Design System", "color": "var(--affine-tag-purple)" },
                                { "id": "t-rust", "value": "Rust Engine", "color": "var(--affine-tag-teal)" },
                                { "id": "t-perf", "value": "Performance", "color": "var(--affine-tag-yellow)" },
                                { "id": "t-a11y", "value": "Accessibility", "color": "var(--affine-tag-pink)" },
                                { "id": "t-sync", "value": "Realtime Sync", "color": "var(--affine-tag-blue)" },
                                { "id": "t-mobile", "value": "Mobile Shell", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "title", "width": 180 },
                            { "id": "col-status", "width": 140 },
                            { "id": "col-tags", "width": 160 }
                        ]
                    }),
                }],
                cells: BTreeMap::from([(
                    "row-1".into(),
                    BTreeMap::from([
                        ("col-status".into(), DatabaseCellSpec::Text("s-todo".into())),
                        (
                            "col-tags".into(),
                            DatabaseCellSpec::MultiSelect(
                                selected_tags.into_iter().map(str::to_string).collect(),
                            ),
                        ),
                    ]),
                )]),
            }),
            Some("note-1"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "row-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Ship picker".into(),
            },
            Some(&db_id),
            None,
            4,
        )
        .unwrap();
        let _ = page.stop_capturing();
    }
    (state, db_id)
}

pub(super) fn key_event(key: &str) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::none(),
            key: key.into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn select_popover_geometry_inline_wrap_tips_no_checkbox_and_semantic_ids() {
    // Part 1: desktop single selected tag sits inline with input; popover covers anchor cell at 400 px.
    let (state, db_id) = seed_tag_picker_doc(vec!["t-ui"]);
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

    let cell_rect = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let hit = v
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                            if row_id == "row-1" && column_id == "col-tags"
                    )
                })
                .expect("tags cell hit");
            v.database_local_rect_to_screen(&db_id, hit.rect, hit.scrolls_x, w)
                .unwrap()
        })
        .unwrap()
    });
    headless.simulate_click(point(
        px(cell_rect.x + cell_rect.w * 0.5),
        px(cell_rect.y + cell_rect.h * 0.5),
    ));
    tick();

    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            assert!((ov.bounds.w - SELECT_POPOVER_WIDTH).abs() < 0.5);
            assert!((ov.bounds.x - cell_rect.x.round()).abs() <= 1.0);
            assert!((ov.bounds.y - cell_rect.y.round()).abs() <= 1.0);

            let icon_count = ov
                .prims
                .iter()
                .filter(|p| matches!(p, DatabasePrim::Icon { .. }))
                .count();
            // 1 selected tag close icon + 6 option `...` icons (no right-side checkbox icons).
            assert_eq!(
                icon_count, 7,
                "expected only selected-tag close and option more icons, no checkbox icons"
            );

            let snap = w.frame_snapshot();
            let root = snap
                .elements
                .get("overlay.database_popover.select")
                .unwrap();
            let input = snap
                .elements
                .get("overlay.database_popover.select.input")
                .unwrap();
            let chip = snap
                .elements
                .get("overlay.database_popover.select.selected.t-ui")
                .unwrap();
            let remove = snap
                .elements
                .get("overlay.database_popover.select.selected.t-ui.remove")
                .unwrap();
            let tips = snap
                .elements
                .get("overlay.database_popover.select.tips")
                .unwrap();
            let opt = snap
                .elements
                .get("overlay.database_popover.select.option.t-rust")
                .unwrap();
            let more = snap
                .elements
                .get("overlay.database_popover.select.option.t-rust.more")
                .unwrap();

            assert_eq!(tips.text.as_deref(), Some("Select tag or create one"));
            assert_eq!(chip.text.as_deref(), Some("Design System"));
            assert_eq!(opt.text.as_deref(), Some("Rust Engine"));
            assert!(input.focused);
            assert!((chip.bounds.y - input.bounds.y).abs() <= 1.0);
            assert!(input.bounds.x >= chip.bounds.right() - 4.0);
            assert!(tips.bounds.y >= input.bounds.bottom());
            assert!(opt.bounds.y >= tips.bounds.bottom());
            assert!(remove.bounds.width > 0.0 && more.bounds.width > 0.0);
            assert!((root.bounds.width - SELECT_POPOVER_WIDTH).abs() < 0.5);
        })
        .unwrap();
    });

    // Part 2: many selected tags wrap to multiple lines while keeping tips & options below.
    let (state_wrap, db_wrap) = seed_tag_picker_doc(vec![
        "t-ui", "t-rust", "t-perf", "t-a11y", "t-sync", "t-mobile",
    ]);
    let (platform_w, app_w, win_w, headless_w) = open_authoring_window(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Dark,
            ..Default::default()
        },
        state_wrap,
    );
    app_w.update(|cx| {
        win_w
            .update(cx, |v, _, cx| {
                v.update_database_authoring(
                    &db_wrap,
                    |auth| {
                        auth.active_cell = Some(ActiveCellEditor {
                            row_id: "row-1".into(),
                            column_id: "col-tags".into(),
                            col_type: "multi-select".into(),
                            draft: String::new(),
                            error: None,
                            select_filter: String::new(),
                            calendar_day_index: None,
                        });
                    },
                    cx,
                );
            })
            .unwrap();
    });
    platform_w.run_until_parked();
    headless_w.request_frame();
    platform_w.run_until_parked();

    app_w.update(|cx| {
        win_w
            .update(cx, |_, w, _| {
                let snap = w.frame_snapshot();
                let first = snap.elements["overlay.database_popover.select.selected.t-ui"].bounds;
                let last =
                    snap.elements["overlay.database_popover.select.selected.t-mobile"].bounds;
                let input = snap.elements["overlay.database_popover.select.input"].bounds;
                let tips = snap.elements["overlay.database_popover.select.tips"].bounds;
                assert!(
                    last.y > first.y,
                    "6 selected tags must wrap across multiple rows: {first:?} vs {last:?}"
                );
                assert!(input.y >= last.y);
                assert!(tips.y >= input.bottom());
            })
            .unwrap();
    });
}

#[test]
fn select_popover_keyboard_pointer_undo_and_readonly_guard() {
    let (state, db_id) = seed_tag_picker_doc(vec!["t-ui", "t-rust"]);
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
    let read_cell = |col: &str| {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                read_db(v, &db_id)
                    .cells
                    .get(&("row-1".into(), col.into()))
                    .map(DatabaseCellValue::as_string_list)
                    .unwrap_or_default()
            })
            .unwrap()
        })
    };
    let open_cell = |col: &str, ty: &str| {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.update_database_authoring(
                    &db_id,
                    |auth| {
                        auth.dismiss_popovers();
                        auth.active_cell = Some(ActiveCellEditor {
                            row_id: "row-1".into(),
                            column_id: col.into(),
                            col_type: ty.into(),
                            draft: String::new(),
                            error: None,
                            select_filter: String::new(),
                            calendar_day_index: None,
                        });
                    },
                    cx,
                );
            })
            .unwrap();
        });
        tick();
    };
    let send_key = |key: &str| {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.database_authoring_key_down(&key_event(key), w, cx));
            })
            .unwrap();
        });
        tick();
    };

    // 1. Multi-select: empty-input Backspace removes the last selected tag in 1 Undo step & stays open.
    open_cell("col-tags", "multi-select");
    send_key("backspace");
    assert_eq!(read_cell("col-tags"), vec!["t-ui"]);
    assert!(app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));

    // 2. Table-driven: pressing Enter on already-selected index 0 writes 0 CRDT updates
    //    (matching JS `TagManager.selectTag`: single closes & preserves, multi stays open & preserves).
    for (col, ty, expected, stays_open) in [
        ("col-status", "select", vec!["s-todo"], false),
        ("col-tags", "multi-select", vec!["t-ui"], true),
    ] {
        open_cell(col, ty);
        let sv_before = app.update(|cx| {
            win.update(cx, |v, _, _| {
                v.page().unwrap().encode_state_vector_v1().unwrap()
            })
            .unwrap()
        });
        send_key("enter");
        let sv_after = app.update(|cx| {
            win.update(cx, |v, _, _| {
                v.page().unwrap().encode_state_vector_v1().unwrap()
            })
            .unwrap()
        });
        assert_eq!(
            sv_after, sv_before,
            "{ty} Enter on already-selected row 0 must write 0 CRDT updates"
        );
        assert_eq!(read_cell(col), expected, "{ty} value must stay unchanged");
        assert_eq!(
            app.update(|cx| win.read(cx).unwrap().has_open_select_popover()),
            stays_open,
            "{ty} open state after Enter on already-selected row 0"
        );
    }

    // 3. Hovering option row 2 moves `select_active_index` without relayout (single-source highlight),
    //    and Enter selects row 2 ("t-perf") instead of row 0.
    let rev_before = app.update(|cx| {
        win.update(cx, |v, _, _| v.flow.database_state.revision())
            .unwrap()
    });
    let opt2_pt = app.update(|cx| {
        win.update(cx, |_, w, _| {
            let r =
                w.frame_snapshot().elements["overlay.database_popover.select.option.t-perf"].bounds;
            (r.x + 24.0, r.y + r.height * 0.5)
        })
        .unwrap()
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.update_database_hover(Some(opt2_pt), w, cx);
        })
        .unwrap();
    });
    tick();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert_eq!(
                v.flow.database_state.revision(),
                rev_before,
                "hovering select option must not bump BlockFlow revision"
            );
            assert_eq!(
                v.flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .select_active_index,
                2
            );
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let hover_quads = ov
                .prims
                .iter()
                .filter(|p| {
                    matches!(
                        p,
                        DatabasePrim::Quad {
                            fill: Some(c),
                            border: None,
                            radius,
                            ..
                        } if *c == v.theme.palette().hover && (*radius - 4.0).abs() < 0.1
                    )
                })
                .count();
            assert_eq!(
                hover_quads, 1,
                "only the single active hovered row is highlighted"
            );
        })
        .unwrap();
    });
    send_key("enter");
    assert_eq!(read_cell("col-tags"), vec!["t-ui", "t-perf"]);
    assert!(app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));

    // 4. Filter + IME preedit -> click/Enter to create clears `select.input` cleanly so further typing
    //    never restores the stale filter, and 1 Undo reverts the create+assign atomically.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_and_mark_text_in_range(None, "Release", None, w, cx);
        })
        .unwrap();
    });
    tick();
    let create_pt = app.update(|cx| {
        win.update(cx, |_, w, _| {
            let create = w
                .frame_snapshot()
                .elements
                .get("overlay.database_popover.select.create")
                .expect("create row snapshot");
            assert_eq!(create.text.as_deref(), Some("Create Release"));
            point(
                px(create.bounds.x + 24.0),
                px(create.bounds.y + create.bounds.height * 0.5),
            )
        })
        .unwrap()
    });
    headless.simulate_click(create_pt);
    tick();
    assert_eq!(read_cell("col-tags").len(), 3);
    assert!(app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));
    app.update(|cx| {
        win.update(cx, |_, w, _| {
            let input = &w.frame_snapshot().elements["overlay.database_popover.select.input"];
            assert_eq!(input.text.as_deref(), Some(""));
        })
        .unwrap();
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.replace_text_in_range(None, "z", w, cx);
        })
        .unwrap();
    });
    tick();
    app.update(|cx| {
        win.update(cx, |_, w, _| {
            let input = &w.frame_snapshot().elements["overlay.database_popover.select.input"];
            assert_eq!(
                input.text.as_deref(),
                Some("z"),
                "typing after create must start fresh and never restore old filter"
            );
        })
        .unwrap();
    });
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.history(false, w, cx).unwrap();
        })
        .unwrap();
    });
    tick();
    assert_eq!(read_cell("col-tags"), vec!["t-ui", "t-perf"]);

    // 4. Clicking remove `x` on selected tag removes it and keeps popover open.
    let remove_pt = app.update(|cx| {
        win.update(cx, |_, w, _| {
            let r = w.frame_snapshot().elements
                ["overlay.database_popover.select.selected.t-perf.remove"]
                .bounds;
            point(px(r.x + r.width * 0.5), px(r.y + r.height * 0.5))
        })
        .unwrap()
    });
    headless.simulate_click(remove_pt);
    tick();
    assert_eq!(read_cell("col-tags"), vec!["t-ui"]);
    assert!(app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));

    // 5. Escape closes popover without mutating.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(v.dismiss_database_transient_on_escape(w, cx));
        })
        .unwrap();
    });
    tick();
    assert!(!app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));

    // 6. Single-select: Down -> Enter picks "s-doing" and closes immediately; 1 Undo restores "s-todo".
    open_cell("col-status", "select");
    send_key("down");
    send_key("enter");
    assert_eq!(read_cell("col-status"), vec!["s-doing"]);
    assert!(!app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.history(false, w, cx).unwrap();
        })
        .unwrap();
    });
    tick();
    assert_eq!(read_cell("col-status"), vec!["s-todo"]);

    // 7. Read-only blocks opening the select popover.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.database_readonly = true;
            cx.notify();
        })
        .unwrap();
    });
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
        .expect("status cell rect");
    headless.simulate_click(point(px(status_pt.0), px(status_pt.1)));
    tick();
    assert!(!app.update(|cx| win.read(cx).unwrap().has_open_select_popover()));
}
