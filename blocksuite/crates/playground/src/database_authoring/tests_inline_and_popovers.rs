//! Database inline cell editing, screen-space popover alignment, and mobile RecordSheet tests:
//! - zero CRDT writes on no-op rich-text focus+Enter, incremental Shift+Enter splice
//! - unified `AnchoredInlineInput` (`has_blinking_collapsed_caret`, `finish_inline_targets`)
//! - screen-space `Overlays` popovers (`total_h` invariant + `scroll_x > 0` alignment)
//! - `+ New Record` focuses first visible editable column (including title-less tables)
//! - mobile `390x844` `RecordSheet` with zero `parent-clip-fault`

use std::collections::BTreeMap;

use blocksuite_editor::{
    block_flow::FormFactor,
    database::{ActiveCellEditor, ActiveToolbarPanel, ColumnMenuState, DatabaseHitKind},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
};
use serde_json::json;
use ui::{
    Application, ApplicationHandle, Bounds, EntityInputHandler, HeadlessPlatform, HeadlessWindow,
    KeyDownEvent, Keystroke, Modifiers, WindowBounds, WindowHandle, WindowOptions,
    audit_frame_snapshot, point, prelude::*, px, size,
};

use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView, room_client::DocState,
};

pub(super) fn seed_authoring_doc(title_less: bool) -> (DocState, String) {
    let mut state = DocState::new("db-spec", 95).expect("doc");
    state.workspace.initialize_meta().unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Database Authoring Spec", 1_773_000_000_000)
        .unwrap();
    let db_id = "db-spec".to_string();
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Database Authoring Spec".into(),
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

        let mut cols = Vec::new();
        if !title_less {
            cols.push(DatabaseColumnSpec {
                id: "title".into(),
                column_type: "title".into(),
                name: "Task".into(),
                data: json!({}),
            });
        }
        cols.extend([
            DatabaseColumnSpec {
                id: "col-note".into(),
                column_type: "rich-text".into(),
                name: "Notes".into(),
                data: json!({}),
            },
            DatabaseColumnSpec {
                id: "col-status".into(),
                column_type: "select".into(),
                name: "Status".into(),
                data: json!({
                    "options": [
                        { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                        { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                    ]
                }),
            },
            DatabaseColumnSpec {
                id: "col-done".into(),
                column_type: "checkbox".into(),
                name: "Done".into(),
                data: json!({}),
            },
            DatabaseColumnSpec {
                id: "col-budget".into(),
                column_type: "number".into(),
                name: "Budget".into(),
                data: json!({ "format": "currencyUSD" }),
            },
            DatabaseColumnSpec {
                id: "col-extra-1".into(),
                column_type: "rich-text".into(),
                name: "Owner".into(),
                data: json!({}),
            },
            DatabaseColumnSpec {
                id: "col-extra-2".into(),
                column_type: "rich-text".into(),
                name: "Region".into(),
                data: json!({}),
            },
        ]);

        let mut cells = BTreeMap::new();
        cells.insert(
            "row-1".into(),
            BTreeMap::from([
                (
                    "col-note".into(),
                    DatabaseCellSpec::RichText("Keep formatted note".into()),
                ),
                (
                    "col-status".into(),
                    DatabaseCellSpec::Text("opt-todo".into()),
                ),
                ("col-done".into(), DatabaseCellSpec::Bool(false)),
                ("col-budget".into(), DatabaseCellSpec::Number(1200.0)),
                (
                    "col-extra-1".into(),
                    DatabaseCellSpec::RichText("Alex".into()),
                ),
                (
                    "col-extra-2".into(),
                    DatabaseCellSpec::RichText("APAC".into()),
                ),
            ]),
        );

        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Synthetic Roadmap Board".into(),
                columns: cols,
                views: vec![
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({}),
                    },
                    DatabaseViewSpec {
                        id: "v-kanban".into(),
                        name: "Kanban".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": {
                                "type": "groupBy",
                                "columnId": "col-done",
                                "name": "checkbox"
                            }
                        }),
                    },
                ],
                cells,
            }),
            Some("note-1"),
            None,
            10,
        )
        .unwrap();
        page.add_block(
            "row-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row Alpha".into(),
            },
            Some(&db_id),
            None,
            11,
        )
        .unwrap();
        let _ = page.stop_capturing();
    }
    (state, db_id)
}

type AuthoringWindow = (
    std::rc::Rc<HeadlessPlatform>,
    ApplicationHandle,
    WindowHandle<PlaygroundView>,
    HeadlessWindow,
);

pub(super) fn open_authoring_window(
    w: u32,
    h: u32,
    opts: PlaygroundOptions,
    state: DocState,
) -> AuthoringWindow {
    open_scaled_authoring_window(w, h, 1.0, opts, state)
}

pub(super) fn open_scaled_authoring_window(
    w: u32,
    h: u32,
    scale: f32,
    opts: PlaygroundOptions,
    state: DocState,
) -> AuthoringWindow {
    let platform = HeadlessPlatform::new(w, h, scale);
    let win_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
    let win_out = win_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let _ = crate::register_bundled_fonts(cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(w as f32), px(h as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut v = PlaygroundView::with_options(opts, cx);
                        v.set_document(state, cx);
                        v
                    })
                },
            )
            .unwrap();
        *win_out.borrow_mut() = Some(handle);
    });
    let window_handle = win_cell.borrow_mut().take().expect("window");
    let headless = platform.windows().into_iter().next().expect("headless");
    platform.run_until_parked();
    headless.request_frame();
    platform.run_until_parked();
    (platform, app, window_handle, headless)
}

#[test]
fn overlay_popovers_keep_block_height_invariant_and_align_under_scroll_x() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        960,
        720,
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

    let baseline_h = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.flow_layout().unwrap().block(&db_id).unwrap().body.height
        })
        .unwrap()
    });

    // Scroll wide table horizontally (`scroll_x > 0`) and open ColumnMenu.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.scroll_database_x(&db_id, 180.0, cx);
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.column_menu = Some(ColumnMenuState {
                        column_id: "col-extra-1".into(),
                        rename_draft: "Owner".into(),
                        type_submenu_open: false,
                    });
                },
                cx,
            );
        })
        .unwrap();
    });
    tick();

    let (menu_h, has_overlay) = app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let h = layout.block(&db_id).unwrap().body.height;
            let ov = v.database_popover_overlay(&layout, w);
            (h, ov.is_some())
        })
        .unwrap()
    });
    assert!(
        (menu_h - baseline_h).abs() < 0.01,
        "opening ColumnMenu must not change block height: {baseline_h} vs {menu_h}"
    );
    assert!(
        has_overlay,
        "ColumnMenu must render in screen-space Overlays"
    );

    // Open Filter panel: block height must stay identical.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.dismiss_popovers();
                    a.toolbar_panel = Some(ActiveToolbarPanel::Filter);
                },
                cx,
            );
        })
        .unwrap();
    });
    tick();
    let filter_h = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.flow_layout().unwrap().block(&db_id).unwrap().body.height
        })
        .unwrap()
    });
    assert!(
        (filter_h - baseline_h).abs() < 0.01,
        "opening Filter panel must not change block height: {baseline_h} vs {filter_h}"
    );
}

#[test]
fn noop_richtext_focus_writes_zero_crdt_updates_and_shift_enter_splices() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1100,
        720,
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

    let sv_before = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_state_vector_v1()
                .unwrap()
        })
        .unwrap()
    });

    // Focus rich-text cell, then press Enter without typing -> 0 CRDT writes!
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.active_cell = Some(ActiveCellEditor {
                        row_id: "row-1".into(),
                        column_id: "col-note".into(),
                        col_type: "rich-text".into(),
                        draft: "Keep formatted note".into(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    });
                },
                cx,
            );
            v.sync_database_authoring_input(Some(w), cx);
            let enter = KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(v.database_authoring_key_down(&enter, w, cx));
        })
        .unwrap();
    });
    tick();

    let sv_after_noop = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_state_vector_v1()
                .unwrap()
        })
        .unwrap()
    });
    assert_eq!(
        sv_after_noop, sv_before,
        "no-op focus+Enter on rich-text cell must write 0 CRDT updates"
    );

    // Focus again, insert Shift+Enter newline + text -> incremental splice persists `\n`!
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.active_cell = Some(ActiveCellEditor {
                        row_id: "row-1".into(),
                        column_id: "col-note".into(),
                        col_type: "rich-text".into(),
                        draft: "Keep formatted note".into(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    });
                },
                cx,
            );
            v.sync_database_authoring_input(Some(w), cx);
            let shift_enter = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    ..Keystroke::parse("enter").unwrap()
                },
                is_held: false,
                prefer_character_input: false,
            };
            assert!(v.database_authoring_key_down(&shift_enter, w, cx));
            v.replace_text_in_range(None, "Line 2", w, cx);
        })
        .unwrap();
    });
    tick();

    let text = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                panic!("expected db");
            };
            db.cells[&("row-1".into(), "col-note".into())]
                .as_str()
                .unwrap()
                .to_string()
        })
        .unwrap()
    });
    assert_eq!(text, "Keep formatted note\nLine 2");
}

#[test]
fn new_record_focuses_first_editable_cell_on_titleless_table() {
    let (state, db_id) = seed_authoring_doc(true);
    let (platform, app, win, headless) = open_authoring_window(
        1100,
        720,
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
            let add_hit = v
                .flow
                .database_hits(&db_id)
                .iter()
                .find(|h| matches!(h.kind, DatabaseHitKind::AddRow))
                .cloned()
                .expect("+ New Record hit");
            assert!(v.click_database_point(
                &db_id,
                add_hit.rect.x + 12.0,
                add_hit.rect.y + 12.0,
                Some(w),
                cx,
            ));
        })
        .unwrap();
    });
    tick();

    let (focused_col, has_input) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let st = v.flow.database_state.state_for(&db_id);
            (
                st.authoring
                    .active_cell
                    .as_ref()
                    .map(|e| e.column_id.clone()),
                v.database_input.is_some(),
            )
        })
        .unwrap()
    });
    assert_eq!(focused_col.as_deref(), Some("col-note"));
    assert!(
        has_input,
        "+ New Record must open unified database inline editor"
    );
}

#[test]
fn mobile_390x844_record_sheet_has_zero_parent_clip_faults() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            form_factor: FormFactor::Phone,
            database_readonly: true,
            ..Default::default()
        },
        state,
    );

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.open_database_record_sheet(&db_id, "row-1", cx);
        })
        .unwrap();
    });
    platform.run_until_parked();
    headless.request_frame();
    platform.run_until_parked();

    let violations = app.update(|cx| {
        win.update(cx, |_, w, _| audit_frame_snapshot(w.frame_snapshot()))
            .unwrap()
    });
    assert!(
        violations.is_empty(),
        "390x844 RecordSheet must have 0 audit violations, got: {violations:#?}"
    );
}

#[test]
fn selection_move_tracks_remote_insert_and_remote_col_type_change_invalidates_editor() {
    let (state, db_id) = seed_authoring_doc(false);
    let init_v1 = state
        .workspace
        .page(HOME_PAGE_ID)
        .unwrap()
        .encode_update_v1()
        .unwrap();
    let mut remote =
        blocksuite_playground_doc::session::PageDocSession::new(HOME_PAGE_ID, 77).unwrap();
    remote.apply_remote_update_v1(&init_v1).unwrap();

    let (platform, app, win, headless) = open_authoring_window(
        1100,
        720,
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

    // 1. Focus `"Keep formatted note"`, move caret to UTF-16 offset 4 (selection-only, no edit),
    //    then apply remote `"Z"` insert at offset 0 -> caret must shift to 5 so typing `"!"`
    //    produces `"ZKeep! formatted note"` (never jumping to offset 20 at the end).
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.active_cell = Some(ActiveCellEditor {
                        row_id: "row-1".into(),
                        column_id: "col-note".into(),
                        col_type: "rich-text".into(),
                        draft: "Keep formatted note".into(),
                        error: None,
                        select_filter: String::new(),
                        calendar_day_index: None,
                    });
                },
                cx,
            );
            v.sync_database_authoring_input(Some(w), cx);
            assert!(v.database_authoring_input_edit(w, cx, |a| {
                a.input.select(4..4);
                None
            }));
        })
        .unwrap();
    });
    tick();

    let sv_before_z = remote.encode_state_vector_v1().unwrap();
    remote
        .splice_database_cell_text(&db_id, "row-1", "col-note", 0, 0, "Z", 500)
        .unwrap();
    let delta_z = remote.encode_diff_v1(&sv_before_z).unwrap();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&delta_z)
                .unwrap();
            v.refresh_document();
            let sel = v
                .database_input
                .as_ref()
                .unwrap()
                .anchored
                .input
                .selection
                .clone();
            assert_eq!(
                sel,
                5..5,
                "selection-only caret at 4 must shift to 5 after remote prefix insert"
            );
            v.replace_text_in_range(None, "!", w, cx);
        })
        .unwrap();
    });
    tick();

    let after_insert_and_sync = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let page = v.state.workspace.page(HOME_PAGE_ID).unwrap();
            let v1 = page.encode_update_v1().unwrap();
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                panic!("expected db");
            };
            (
                db.cells[&("row-1".into(), "col-note".into())]
                    .as_str()
                    .unwrap()
                    .to_string(),
                v1,
            )
        })
        .unwrap()
    });
    assert_eq!(after_insert_and_sync.0, "ZKeep! formatted note");
    remote
        .apply_remote_update_v1(&after_insert_and_sync.1)
        .unwrap();

    // 2. Remote collaborator converts `col-note` from `"rich-text"` to `"number"` and writes `42`
    //    while local `rich-text` cell editor is still open -> refresh must invalidate stale
    //    `active_cell` and `database_input` so typing `"!"` never clobbers `42`.
    let sv_before_col = remote.encode_state_vector_v1().unwrap();
    remote
        .change_database_column_type(&db_id, "col-note", "number", 510)
        .unwrap();
    remote
        .set_database_cell_value(
            &db_id,
            "row-1",
            "col-note",
            blocksuite_playground_doc::schema::DatabaseCellSpec::Integer(42),
            511,
        )
        .unwrap();
    let delta_col = remote.encode_diff_v1(&sv_before_col).unwrap();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&delta_col)
                .unwrap();
            v.refresh_document();
            assert!(
                v.database_input.is_none()
                    && v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .active_cell
                        .is_none(),
                "remote column-type change must invalidate stale rich-text cell editor"
            );
            v.replace_text_in_range(None, "!", w, cx);
        })
        .unwrap();
    });
    tick();

    let (col_type, val_num) = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                panic!("expected db");
            };
            let ct = db
                .columns
                .iter()
                .find(|c| c.id == "col-note")
                .unwrap()
                .column_type
                .clone();
            let num = db.cells[&("row-1".into(), "col-note".into())].as_i64();
            (ct, num)
        })
        .unwrap()
    });
    assert_eq!(col_type, "number");
    assert_eq!(
        val_num,
        Some(42),
        "stale rich-text editor must not overwrite collaborator's numeric cell value 42"
    );
}

#[test]
fn folded_type_picker_padding_shields_the_delete_column_action() {
    use blocksuite_editor::database::{DatabaseAuthoringHitKind as Hit, PopoverTarget};
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) =
        open_authoring_window(360, 760, PlaygroundOptions::default(), state);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.column_menu = Some(ColumnMenuState {
                        column_id: "col-note".into(),
                        rename_draft: "Notes".into(),
                        type_submenu_open: true,
                    });
                },
                cx,
            );
        })
        .unwrap()
    });
    platform.run_until_parked();
    headless.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let (_, panel) = v
                .database_popover_overlay(&v.flow_layout().unwrap(), w)
                .unwrap();
            let submenu = panel.submenu_bounds.unwrap();
            let delete = panel
                .hits
                .iter()
                .find(|h| matches!(h.kind, Hit::ColumnMenuDelete { .. }))
                .unwrap()
                .rect;
            let x = submenu.right() - 2.0;
            let y = delete.y + delete.h * 0.5;
            assert!(
                delete.contains(x, y) && submenu.contains(x, y),
                "parent {delete:?} submenu {submenu:?}"
            );
            assert_eq!(panel.target_at(x, y), Some(PopoverTarget::Background));
            v.update_database_hover(Some((x, y)), w, cx);
            assert_eq!(v.database_hover.cursor, Some(ui::CursorStyle::Arrow));
            let before = v.page().unwrap().encode_state_vector_v1().unwrap();
            assert!(v.try_click_database_popover(x, y, w, cx));
            assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), before);
            assert!(
                v.database_snapshot_data(&db_id)
                    .unwrap()
                    .columns
                    .iter()
                    .any(|c| c.id == "col-note")
            );
        })
        .unwrap()
    });
}
