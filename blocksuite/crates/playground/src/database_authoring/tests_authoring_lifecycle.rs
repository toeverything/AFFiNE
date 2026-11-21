//! Regression suite for Table `+ New record` 1-step Undo/Redo, deleted `@reference`
//! resolution and reference-title filtering, `set_mode` / outside-click `ColumnRename` /
//! `set_document` lifecycle closures, and Kanban `multi-select` cross-lane card drag.

use std::{cell::RefCell, rc::Rc};

use blocksuite_editor::database::{
    ActiveToolbarPanel, ColumnMenuState, DatabaseAuthoringHitKind, DatabaseHitKind,
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    wire::{DocMessage, RoomBinaryFrame, decode_binary_frame},
};
use serde_json::json;
use ui::{EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, point, px};
use y_octo::{TextDeltaOp, TextInsert};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    room_client::{self, RoomCommand, RoomConfig, RoomFrame, RoomProtocol},
    view_room::RoomRuntime,
};

use super::{
    tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc},
    tests_kanban_and_richtext::{linked_page_attrs, undo_key_event},
};

#[test]
fn table_undo_deleted_ref_filter_and_lifecycle_closures() {
    let (mut state, db_id) = seed_authoring_doc(false);
    state
        .workspace
        .create_page("page-spec", "Architecture Specification v2", 1_773_000_020)
        .unwrap();
    {
        let sub = state.workspace.ensure_page("page-spec").unwrap();
        sub.add_block(
            "spec-root",
            BlockSpec::Page {
                title: "Architecture Specification v2".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-outside",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Outside target".into(),
            },
            Some("note-1"),
            None,
            30,
        )
        .unwrap();
        let title_target = y_octo::TypeTarget::Path(
            y_octo::TypePath::root("blocks")
                .key("row-1")
                .key("prop:text"),
        );
        page.inner_mut()
            .text_apply_delta(
                &title_target,
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(linked_page_attrs("page-spec")),
                }],
            )
            .unwrap();
        page.set_database_view_filter(
            &db_id,
            "v-table",
            Some(json!({
                "type": "group",
                "op": "and",
                "conditions": [{
                    "type": "filter",
                    "left": { "type": "ref", "name": "title" },
                    "function": "contains",
                    "args": [{ "type": "literal", "value": "Architecture" }]
                }]
            })),
            35,
        )
        .unwrap();
        let _ = page.stop_capturing();
    }

    let (platform, app, win, headless) = open_authoring_window(
        1280,
        760,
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

    let matched_row1 = app.update(|cx| {
        win.update(cx, |v, _, _| {
            v.flow.database_authoring_hits(&db_id).iter().any(|h| {
                matches!(
                    &h.kind,
                    DatabaseAuthoringHitKind::EditCell { row_id, .. } if row_id == "row-1"
                )
            })
        })
        .unwrap()
    });
    assert!(
        matched_row1,
        "filter `title contains Architecture` must match LinkedPage reference title"
    );

    let deleted_label = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block(&db_id).unwrap().content else {
                panic!("expected db");
            };
            let mut titles = v.page_titles.clone();
            titles.remove("page-spec");
            blocksuite_editor::database::resolve_rich_text_plain(&db.rows[0].title, &titles)
        })
        .unwrap()
    });
    assert!(
        deleted_label.starts_with("@Deleted page"),
        "missing LinkedPage target must resolve to '@Deleted page' (got {deleted_label:?})"
    );

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.set_database_view_filter(&db_id, "v-table", None, 50)
                .unwrap();
            let _ = page.stop_capturing();
            v.refresh_document();
            v.env_rev += 1;
            cx.notify();
        })
        .unwrap();
    });
    tick();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let add_rect = v
                .database_hits(&db_id)
                .iter()
                .find(|h| matches!(h.kind, DatabaseHitKind::AddRow))
                .unwrap()
                .rect;
            v.click_database_point(&db_id, add_rect.x + 20.0, add_rect.y + 10.0, Some(w), cx);
            v.replace_text_in_range(None, "Task OneUndo", w, cx);
        })
        .unwrap();
    });
    tick();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.editor_key_down(&undo_key_event(false), w, cx)
        })
        .unwrap();
    });
    tick();
    let rows_after_undo = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let BlockContent::Database(db) =
                &v.snapshot.as_ref().unwrap().block(&db_id).unwrap().content
            else {
                panic!("expected db");
            };
            db.rows.len()
        })
        .unwrap()
    });
    assert_eq!(
        rows_after_undo, 1,
        "Table + New record + immediate typing must undo BOTH text and empty row in 1 step"
    );

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.editor_key_down(&undo_key_event(true), w, cx)
        })
        .unwrap();
    });
    tick();
    let redone_title = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let BlockContent::Database(db) =
                &v.snapshot.as_ref().unwrap().block(&db_id).unwrap().content
            else {
                panic!("expected db");
            };
            assert_eq!(db.rows.len(), 2);
            db.rows[1].title.plain.clone()
        })
        .unwrap()
    });
    assert_eq!(redone_title, "Task OneUndo");

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.update_database_authoring(
                &db_id,
                |a| a.toolbar_panel = Some(ActiveToolbarPanel::Sort),
                cx,
            );
            v.set_mode(PlaygroundMode::Edgeless, w, cx);
            assert!(
                v.flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .toolbar_panel
                    .is_none(),
                "set_mode(Edgeless) must dismiss Sort popover"
            );
            v.set_mode(PlaygroundMode::Page, w, cx);
            v.update_database_authoring(
                &db_id,
                |a| {
                    a.column_menu = Some(ColumnMenuState {
                        column_id: "col-note".into(),
                        rename_draft: "Notes".into(),
                        type_submenu_open: false,
                    });
                },
                cx,
            );
            v.sync_database_authoring_input(Some(w), cx);
            v.replace_text_in_range(Some(0..10), "Action Notes", w, cx);
        })
        .unwrap();
    });
    tick();

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let layout = v.flow_layout().unwrap();
            let p_rect = layout.block("p-outside").unwrap().rect();
            let gx = v
                .current_page_geometry(f32::from(w.viewport_size().width))
                .column_x;
            let pt = point(
                px(gx + p_rect.x + 12.0),
                px(crate::TOPBAR_HEIGHT - v.scroll_y + p_rect.y + 8.0),
            );
            v.page_mouse_down(
                &MouseDownEvent {
                    position: pt,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                },
                w,
                cx,
            );
        })
        .unwrap();
    });
    tick();

    let renamed = app.update(|cx| {
        win.update(cx, |v, _, _| {
            let BlockContent::Database(db) =
                &v.snapshot.as_ref().unwrap().block(&db_id).unwrap().content
            else {
                panic!("expected db");
            };
            db.columns
                .iter()
                .find(|c| c.id == "col-note")
                .unwrap()
                .name
                .clone()
        })
        .unwrap()
    });
    assert_eq!(
        renamed, "Action Notes",
        "outside click must commit dirty ColumnRename draft"
    );

    // Attach an outbound RoomLink + replica so we observe the exact CRDT update flushed when
    // `set_document` cancels IME preedit `"99"` while preserving committed scalar `"2500"`.
    let outbox: Rc<RefCell<Vec<Vec<u8>>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = outbox.clone();
    let (_tx, rx) = async_channel::unbounded();
    let link = room_client::RoomLink::from_parts(rx, move |cmd| {
        if let RoomCommand::Send(RoomFrame::Binary(bytes)) = cmd
            && let Ok(RoomBinaryFrame::Doc {
                doc_id,
                message: DocMessage::Update(update),
            }) = decode_binary_frame(&bytes)
            && doc_id == HOME_PAGE_ID
        {
            sink.borrow_mut().push(update);
        }
    });

    let mut replica = PageDocSession::new(HOME_PAGE_ID, 404).unwrap();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let init_v1 = v
                .state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_update_v1()
                .unwrap();
            replica.apply_remote_update_v1(&init_v1).unwrap();
            let room_name = v.state.workspace.room().to_string();
            v.room = Some(RoomRuntime {
                config: RoomConfig::new(&room_name, Some("ws://127.0.0.1:1")),
                link,
                protocol: RoomProtocol::new(&room_name),
                error: None,
            });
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
                .unwrap()
                .clone();
            v.scroll_database_x(&db_id, 220.0, cx);
            let clicked = v.try_click_database_authoring(
                &db_id,
                hit.rect.x - 220.0 + 8.0,
                hit.rect.y + 8.0,
                1,
                Some(w),
                cx,
            );
            assert!(clicked, "scrolled col-budget cell click must be handled");
            v.replace_text_in_range(Some(0..4), "2500", w, cx);
            v.replace_and_mark_text_in_range(None, "99", None, w, cx);
            let (fresh_doc, _) = seed_authoring_doc(false);
            v.set_document(fresh_doc, cx);
        })
        .unwrap();
    });

    for upd in outbox.borrow().iter() {
        replica.apply_remote_update_v1(upd).unwrap();
    }
    let snap_old = replica.read_page_snapshot().unwrap();
    let BlockContent::Database(db_old) = &snap_old.block(&db_id).unwrap().content else {
        panic!("expected db");
    };
    assert_eq!(
        db_old.cells[&("row-1".into(), "col-budget".into())].as_f64(),
        Some(2500.0),
        "set_document must cancel IME preedit '99' while preserving committed scalar '2500'"
    );
}

#[test]
fn kanban_multi_select_card_drag_preserves_unrelated_tags_and_undoes_in_one_step() {
    use blocksuite_playground_doc::read::DatabaseGroupBy;
    use ui::{MouseMoveEvent, MouseUpEvent};

    for (target, expected_after) in [
        ("opt-done", vec!["opt-x", "opt-done"]),
        ("Ungroups", vec!["opt-x"]),
    ] {
        let (mut state, db_id) = seed_authoring_doc(false);
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.change_database_column_type(&db_id, "col-status", "multi-select", 20)
                .unwrap();
            page.upsert_database_select_option_and_add_multi(
                &db_id,
                "col-status",
                "opt-x",
                "Extra",
                "var(--affine-tag-red)",
                "row-1",
                21,
            )
            .unwrap();
            page.set_database_view_group_by(
                &db_id,
                "v-kanban",
                Some(DatabaseGroupBy {
                    kind: "groupBy".into(),
                    column_id: "col-status".into(),
                    name: "multi-select".into(),
                    sort: None,
                    hide_empty: None,
                }),
                25,
            )
            .unwrap();
            let _ = page.stop_capturing();
        }
        let (platform, app, win, headless) = open_authoring_window(
            1280,
            760,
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
            win.update(cx, |v, _, cx| {
                v.set_database_active_view(&db_id, "v-kanban", cx)
            })
            .unwrap();
        });
        tick();

        let (from, to) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let b = layout.block(&db_id).unwrap().rect();
                let gx = v
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_x;
                let hits = v.flow.database_authoring_hits(&db_id);
                let card = hits
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::KanbanCardDragRegion {
                                row_id,
                                origin_bucket_key,
                                ..
                            } if row_id == "row-1" && origin_bucket_key == "opt-todo"
                        )
                    })
                    .expect("row-1 card in opt-todo lane");
                let lane = hits
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. }
                                if bucket_key == target
                        )
                    })
                    .expect("target lane");
                (
                    point(
                        px(gx + b.x + card.rect.x + 30.0),
                        px(crate::TOPBAR_HEIGHT - v.scroll_y + b.y + card.rect.y + 14.0),
                    ),
                    point(
                        px(gx + b.x + lane.rect.x + 80.0),
                        px(crate::TOPBAR_HEIGHT - v.scroll_y + b.y + lane.rect.y + 60.0),
                    ),
                )
            })
            .unwrap()
        });

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.page_mouse_down(
                    &MouseDownEvent {
                        position: from,
                        button: MouseButton::Left,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    w,
                    cx,
                );
                v.root_mouse_move(
                    &MouseMoveEvent {
                        position: to,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    },
                    w,
                    cx,
                );
                v.root_mouse_up(
                    &MouseUpEvent {
                        position: to,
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

        let after_drag: Vec<String> = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Database(db) =
                    &v.snapshot.as_ref().unwrap().block(&db_id).unwrap().content
                else {
                    panic!("expected db");
                };
                db.cells[&("row-1".into(), "col-status".into())].as_string_list()
            })
            .unwrap()
        });
        assert_eq!(after_drag, expected_after, "target={target}");

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.editor_key_down(&undo_key_event(false), w, cx)
            })
            .unwrap();
        });
        tick();

        let after_undo: Vec<String> = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let BlockContent::Database(db) =
                    &v.snapshot.as_ref().unwrap().block(&db_id).unwrap().content
                else {
                    panic!("expected db");
                };
                db.cells[&("row-1".into(), "col-status".into())].as_string_list()
            })
            .unwrap()
        });
        assert_eq!(after_undo, vec!["opt-todo", "opt-x"], "target={target}");
    }
}
