//! Integration tests for Kanban two-level keyboard navigation (`0.27.5` `hotkeys.ts` &
//! `selection.ts`): `Esc` 1/2/3 levels, `Backspace` card deletion (and `Delete` non-deletion) +
//! Undo, cell-level `Backspace` non-deletion, `ArrowUp`/`ArrowDown`/`ArrowLeft`/`ArrowRight`/`Tab`
//! navigation across cards/cells/lanes (including hidden cards), `Enter` progressive focus-in
//! (`Esc -> Enter -> x`), read-only protection, and Edgeless Active Note Kanban isolation.

#[cfg(test)]
mod tests {
    use blocksuite_editor::database::{
        DatabaseAuthoringHitKind, DatabaseLayoutOutput, DatabasePrim, layout_database_block,
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseData, DatabaseViewMode},
        schema::DatabaseCellSpec,
    };
    use serde_json::json;
    use ui::{
        EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
        point, px,
    };

    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
        database_authoring::{
            tests::{key_event, undo_modifiers},
            tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc},
            tests_kanban_and_richtext::undo_key_event,
        },
        room_client::DocState,
        showcase::seed_showcase_doc,
    };

    fn click_at(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        pt: Point<Pixels>,
    ) {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let mods = Modifiers::default();
                v.page_mouse_down(
                    &MouseDownEvent {
                        position: pt,
                        button: MouseButton::Left,
                        modifiers: mods,
                        click_count: 1,
                        first_mouse: false,
                    },
                    w,
                    cx,
                );
                v.root_mouse_up(
                    &MouseUpEvent {
                        position: pt,
                        button: MouseButton::Left,
                        modifiers: mods,
                        click_count: 1,
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
        });
    }

    fn send_key_at(app: &ui::ApplicationHandle, win: ui::WindowHandle<PlaygroundView>, name: &str) {
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let _ = v.editor_key_down(&key_event(name, None, Modifiers::default()), w, cx);
            })
            .unwrap();
        });
    }

    struct KanbanFixture {
        platform: std::rc::Rc<ui::HeadlessPlatform>,
        app: ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        headless: ui::HeadlessWindow,
        db_id: String,
    }

    impl KanbanFixture {
        fn open(readonly: bool) -> Self {
            let (mut state, db_id) = seed_authoring_doc(false);
            {
                let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.add_database_row_with_cells(
                    &db_id,
                    "row-2",
                    "Second Card",
                    vec![("col-done".into(), DatabaseCellSpec::Bool(true))],
                    49,
                )
                .unwrap();
                page.add_database_row_with_cells(
                    &db_id,
                    "row-3",
                    "Third Card",
                    vec![("col-done".into(), DatabaseCellSpec::Bool(false))],
                    50,
                )
                .unwrap();
                page.stop_capturing().unwrap();
            }
            Self::open_doc(
                state,
                db_id,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Light,
                    database_readonly: readonly,
                    ..Default::default()
                },
            )
        }

        fn open_doc(state: DocState, db_id: String, opts: PlaygroundOptions) -> Self {
            let (platform, app, win, headless) = open_authoring_window(1280, 800, opts, state);
            let fx = Self {
                platform,
                app,
                win,
                headless,
                db_id,
            };
            fx.tick();
            fx.app.update(|cx| {
                fx.win
                    .update(cx, |v, _, cx| {
                        v.set_database_active_view(&fx.db_id, "v-kanban", cx);
                    })
                    .unwrap();
            });
            fx.tick();
            fx
        }

        fn tick(&self) {
            self.platform.run_until_parked();
            self.headless.request_frame();
            self.platform.run_until_parked();
        }

        fn click_cell(&self, row_id: &str, col_id: &str) {
            let pt = self.app.update(|cx| {
                self.win
                    .update(cx, |v, w, _| {
                        let layout = v.flow_layout().unwrap();
                        let b = layout.block(&self.db_id).unwrap().rect();
                        let gx = v
                            .current_page_geometry(f32::from(w.viewport_size().width))
                            .column_x;
                        let hit = v
                            .flow
                            .database_authoring_hits(&self.db_id)
                            .iter()
                            .find(|h| {
                                matches!(
                                    &h.kind,
                                    DatabaseAuthoringHitKind::EditCell {
                                        row_id: r,
                                        column_id: c,
                                        ..
                                    } if r == row_id && c == col_id
                                )
                            })
                            .unwrap_or_else(|| panic!("missing EditCell hit ({row_id}, {col_id})"));
                        point(
                            px(gx + b.x + hit.rect.x + 12.0),
                            px(crate::TOPBAR_HEIGHT - v.scroll_y
                                + b.y
                                + hit.rect.y
                                + hit.rect.h * 0.5),
                        )
                    })
                    .unwrap()
            });
            self.click_screen(pt);
        }

        fn click_screen(&self, pt: Point<Pixels>) {
            click_at(&self.app, self.win, pt);
            self.tick();
        }

        fn key(&self, name: &str) {
            send_key_at(&self.app, self.win, name);
            self.tick();
        }

        fn type_text(&self, text: &str) {
            self.app.update(|cx| {
                self.win
                    .update(cx, |v, w, cx| {
                        v.replace_text_in_range(None, text, w, cx);
                    })
                    .unwrap();
            });
            self.tick();
        }

        fn undo(&self) {
            self.app.update(|cx| {
                self.win
                    .update(cx, |v, w, cx| {
                        let _ = v.editor_key_down(&undo_key_event(false), w, cx);
                    })
                    .unwrap();
            });
            self.tick();
        }

        fn data(&self) -> DatabaseData {
            self.app.update(|cx| {
                let v = self.win.read(cx).unwrap();
                let BlockContent::Database(db) = &v
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .block(&self.db_id)
                    .unwrap()
                    .content
                else {
                    panic!("expected database block");
                };
                db.clone()
            })
        }

        fn row_title(&self, row_id: &str) -> String {
            self.data()
                .rows
                .into_iter()
                .find(|r| r.row_id == row_id)
                .unwrap()
                .title
                .plain
        }

        fn state_snapshot(
            &self,
        ) -> (
            Option<(String, String)>,
            Option<String>,
            Vec<(String, String)>,
            bool,
        ) {
            self.app.update(|cx| {
                let v = self.win.read(cx).unwrap();
                let st = v.flow.database_state.state_for(&self.db_id);
                (
                    st.focused_cell.clone(),
                    st.focused_group.clone(),
                    st.selected_kanban_cards.iter().cloned().collect(),
                    st.authoring.active_cell.is_some(),
                )
            })
        }

        fn brand_border_quads(&self) -> Vec<(f32, f32, f32, f32, f32)> {
            self.app.update(|cx| {
                self.win
                    .update(cx, |v, w, _| {
                        let data = {
                            let snap = v.snapshot.as_ref().unwrap();
                            let BlockContent::Database(db) =
                                &snap.block(&self.db_id).unwrap().content
                            else {
                                panic!("expected database");
                            };
                            db.clone()
                        };
                        let ui_state = v.flow.database_state.state_for(&self.db_id).clone();
                        let out: DatabaseLayoutOutput = layout_database_block(
                            &data,
                            &ui_state,
                            800.0,
                            PlaygroundTheme::Light,
                            ui::Direction::Ltr,
                            blocksuite_editor::i18n::Locale::En,
                            blocksuite_editor::block_flow::FormFactor::Desktop,
                            v.is_database_write_readonly(),
                            0,
                            &|_| 0,
                            &v.page_titles,
                            w,
                        );
                        let brand = PlaygroundTheme::Light.palette().brand;
                        out.prims
                            .into_iter()
                            .filter_map(|p| match p {
                                DatabasePrim::Quad {
                                    rect,
                                    border: Some(b),
                                    radius,
                                    ..
                                } if b == brand => Some((rect.x, rect.y, rect.w, rect.h, radius)),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap()
            })
        }
    }

    #[test]
    fn kanban_esc_two_level_focus_out_and_outside_click_clear() {
        let fx = KanbanFixture::open(false);

        // Click title of row-1 -> editing mode (`active_cell = Some`).
        fx.click_cell("row-1", "title");
        fx.type_text("ab");
        let (cell, group, cards, editing) = fx.state_snapshot();
        assert!(editing);
        assert_eq!(cell, Some(("row-1".into(), "title".into())));
        assert_eq!(group.as_deref(), Some("false"));
        assert!(cards.is_empty());

        // 1st Esc -> Cell Selection (active_cell closed, cell border painted with radius 4).
        fx.key("escape");
        let (cell, group, cards, editing) = fx.state_snapshot();
        assert!(!editing);
        assert_eq!(cell, Some(("row-1".into(), "title".into())));
        assert_eq!(group.as_deref(), Some("false"));
        assert!(cards.is_empty());
        assert!(
            fx.brand_border_quads()
                .iter()
                .any(|q| (q.4 - 4.0).abs() < 0.01)
        );

        // 2nd Esc -> Card Selection (card border painted with radius 8).
        fx.key("escape");
        let (cell, _, cards, editing) = fx.state_snapshot();
        assert!(!editing);
        assert_eq!(cell, None);
        assert_eq!(cards, vec![("false".into(), "row-1".into())]);
        assert!(
            fx.brand_border_quads()
                .iter()
                .any(|q| (q.4 - 8.0).abs() < 0.01)
        );

        // 3rd Esc -> stays on Card Selection (`0.27.5` `selection.ts:272-287`, outside click clears).
        fx.key("escape");
        let (cell, _, cards, editing) = fx.state_snapshot();
        assert!(!editing);
        assert_eq!(cell, None);
        assert_eq!(cards, vec![("false".into(), "row-1".into())]);
        assert!(
            fx.brand_border_quads()
                .iter()
                .any(|q| (q.4 - 8.0).abs() < 0.01)
        );

        // Clicking empty board space -> clears selection.
        let empty_pt = fx.app.update(|cx| {
            fx.win
                .update(cx, |v, w, _| {
                    let layout = v.flow_layout().unwrap();
                    let b = layout.block(&fx.db_id).unwrap().rect();
                    let gx = v
                        .current_page_geometry(f32::from(w.viewport_size().width))
                        .column_x;
                    point(
                        px(gx + b.x + b.w - 10.0),
                        px(crate::TOPBAR_HEIGHT - v.scroll_y + b.y + b.h - 10.0),
                    )
                })
                .unwrap()
        });
        fx.click_screen(empty_pt);
        assert!(fx.state_snapshot().2.is_empty());
    }

    #[test]
    fn kanban_delete_card_after_two_escapes_undoes_and_cell_backspace_never_deletes_card() {
        let fx = KanbanFixture::open(false);
        assert_eq!(fx.data().rows.len(), 3);

        // 1. Cell Selection + Backspace/Delete must NOT delete the card.
        fx.click_cell("row-1", "title");
        fx.type_text("ab");
        fx.key("escape");
        fx.key("backspace");
        assert_eq!(fx.data().rows.len(), 3);
        fx.key("delete");
        assert_eq!(fx.data().rows.len(), 3);

        // 2. Card Selection: `Delete` does NOT delete (`0.27.5` binds `Backspace`), `Backspace` deletes (3 -> 2), Undo restores (2 -> 3).
        fx.key("escape");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-1".into())]
        );
        fx.key("delete");
        assert_eq!(fx.data().rows.len(), 3);
        fx.key("backspace");
        assert_eq!(fx.data().rows.len(), 2);
        assert!(!fx.data().rows.iter().any(|r| r.row_id == "row-1"));
        assert!(fx.state_snapshot().2.is_empty());

        fx.undo();
        assert_eq!(fx.data().rows.len(), 3);
        assert!(fx.data().rows.iter().any(|r| r.row_id == "row-1"));

        // 3. `Esc -> Esc -> Down -> Backspace` deletes the second card in the lane (`row-3`).
        fx.click_cell("row-1", "title");
        fx.key("escape");
        fx.key("escape");
        fx.key("down");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-3".into())]
        );
        fx.key("backspace");
        assert_eq!(fx.data().rows.len(), 2);
        assert!(!fx.data().rows.iter().any(|r| r.row_id == "row-3"));
    }

    #[test]
    fn kanban_arrow_navigation_across_lanes_skips_hidden_cards() {
        let (mut state, db_id) = seed_authoring_doc(false);
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            // Add `row-2` in `true` lane plus a hidden filtered-out card `row-hidden`.
            page.add_database_row_with_cells(
                &db_id,
                "row-2",
                "Done Card",
                vec![("col-done".into(), DatabaseCellSpec::Bool(true))],
                40,
            )
            .unwrap();
            page.add_database_row_with_cells(
                &db_id,
                "row-hidden",
                "Hidden",
                vec![("col-done".into(), DatabaseCellSpec::Bool(false))],
                41,
            )
            .unwrap();
            page.set_database_view_filter(
                &db_id,
                "v-kanban",
                Some(json!({
                    "type": "group",
                    "op": "and",
                    "conditions": [{
                        "type": "filter",
                        "left": { "type": "ref", "name": "title" },
                        "function": "isNot",
                        "args": [{ "type": "literal", "value": "Hidden" }]
                    }]
                })),
                42,
            )
            .unwrap();
            page.stop_capturing().unwrap();
        }
        let fx = KanbanFixture::open_doc(
            state,
            db_id,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        );

        // Card Selection: Left/Right moves between `false` and `true` lanes.
        fx.click_cell("row-1", "title");
        fx.key("escape");
        fx.key("escape");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-1".into())]
        );
        fx.key("right");
        assert_eq!(fx.state_snapshot().2, vec![("true".into(), "row-2".into())]);
        fx.key("left");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-1".into())]
        );
        fx.key("down");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-1".into())]
        );

        // Cell Selection: Down steps through cells within the card, and Right crosses lanes.
        fx.key("enter");
        assert_eq!(
            fx.state_snapshot().0,
            Some(("row-1".into(), "title".into()))
        );
        fx.key("down");
        assert_eq!(
            fx.state_snapshot().0.as_ref().map(|c| c.0.as_str()),
            Some("row-1")
        );
        assert_ne!(
            fx.state_snapshot().0.as_ref().map(|c| c.1.as_str()),
            Some("title")
        );
        fx.key("right");
        assert_eq!(
            fx.state_snapshot().0.as_ref().map(|c| c.0.as_str()),
            Some("row-2")
        );
        assert_eq!(fx.state_snapshot().1.as_deref(), Some("true"));
    }

    #[test]
    fn kanban_enter_progressive_entry_and_continue_typing() {
        let fx = KanbanFixture::open(false);

        // `ab -> Esc -> Enter -> x` continues editing `row-1` title to end with `abx`.
        fx.click_cell("row-1", "title");
        let before = fx.row_title("row-1");
        fx.type_text("ab");
        fx.key("escape");
        assert!(!fx.state_snapshot().3);
        assert_eq!(
            fx.state_snapshot().0,
            Some(("row-1".into(), "title".into()))
        );

        fx.key("enter");
        assert!(fx.state_snapshot().3);
        fx.type_text("x");
        fx.key("escape");
        let after = fx.row_title("row-1");
        assert_eq!(after, format!("{before}abx"));

        // Enter on Card Selection -> Cell Selection on first cell (`title`) -> Enter -> Editing.
        fx.key("escape");
        assert_eq!(
            fx.state_snapshot().2,
            vec![("false".into(), "row-1".into())]
        );
        fx.key("enter");
        assert_eq!(
            fx.state_snapshot().0,
            Some(("row-1".into(), "title".into()))
        );
        assert!(!fx.state_snapshot().3);
        fx.key("enter");
        assert!(fx.state_snapshot().3);
    }

    #[test]
    fn kanban_readonly_forbids_card_deletion_and_editing() {
        let fx = KanbanFixture::open(true);
        let initial_count = fx.data().rows.len();

        // Readonly emits no EditCell hit and keeps focus/edit closed when clicking the first card.
        let card_pt = fx.app.update(|cx| {
            fx.win
                .update(cx, |v, w, _| {
                    let layout = v.flow_layout().unwrap();
                    let b = layout.block(&fx.db_id).unwrap().rect();
                    let gx = v
                        .current_page_geometry(f32::from(w.viewport_size().width))
                        .column_x;
                    point(
                        px(gx + b.x + 80.0),
                        px(crate::TOPBAR_HEIGHT - v.scroll_y + b.y + 110.0),
                    )
                })
                .unwrap()
        });
        fx.click_screen(card_pt);
        assert!(!fx.state_snapshot().3);
        assert_eq!(fx.state_snapshot().0, None);

        // Even if focus state were present, readonly blocks deletion.
        let data = fx.data();
        fx.app.update(|cx| {
            fx.win
                .update(cx, |v, _, _| {
                    v.flow.database_state.focus_table_cell(
                        &fx.db_id,
                        &data,
                        ("row-1".into(), "title".into()),
                        Some("false"),
                    );
                })
                .unwrap();
        });
        fx.key("escape");
        fx.key("backspace");
        assert_eq!(fx.data().rows.len(), initial_count);

        // Page-level `page_readonly = true` (with `database_readonly = false`) also blocks deletion & edit.
        let fx_page_ro = KanbanFixture::open(false);
        let count_ro = fx_page_ro.data().rows.len();
        fx_page_ro.click_cell("row-1", "title");
        fx_page_ro.key("escape");
        fx_page_ro.app.update(|cx| {
            fx_page_ro
                .win
                .update(cx, |v, _, cx| {
                    v.set_page_readonly(true, cx);
                })
                .unwrap();
        });
        fx_page_ro.key("enter");
        assert!(!fx_page_ro.state_snapshot().3);
        fx_page_ro.key("escape");
        fx_page_ro.key("backspace");
        assert_eq!(fx_page_ro.data().rows.len(), count_ro);
    }

    #[test]
    fn kanban_isolates_table_typing_slash_and_mod_x() {
        let fx = KanbanFixture::open(false);
        fx.click_cell("row-1", "title");
        fx.key("escape");
        let before_title = fx.row_title("row-1");

        // Printable char, `/`, and `Mod+X` on focused Kanban cell must not edit, open row menu, or cut.
        fx.type_text("z");
        fx.app.update(|cx| {
            fx.win
                .update(cx, |v, w, cx| {
                    v.editor_key_down(&key_event("/", Some("/"), Modifiers::default()), w, cx);
                    v.editor_key_down(&key_event("x", Some("x"), undo_modifiers()), w, cx);
                })
                .unwrap();
        });
        fx.tick();
        assert!(!fx.state_snapshot().3);
        let has_menu = fx.app.update(|cx| {
            fx.win
                .read_with(cx, |v, _| {
                    v.flow
                        .database_state
                        .state_for(&fx.db_id)
                        .authoring
                        .row_menu
                        .is_some()
                })
                .unwrap()
        });
        assert!(!has_menu);
        assert_eq!(fx.row_title("row-1"), before_title);
    }

    #[test]
    fn kanban_inside_edgeless_active_note_isolates_keyboard_navigation() {
        let state = seed_showcase_doc().unwrap();
        let note_id = "showcase-note";
        let db_id = "showcase-database";

        let (platform, app, win, headless) = open_authoring_window(
            1280,
            800,
            PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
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
        tick();

        // Activate Note and switch showcase database to its Kanban view.
        let (first_row_id, initial_rows) = app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_camera(-80.0, -60.0, 1.0, cx);
                assert!(v.edgeless_begin_inline_edit(note_id, w, cx));
                let snap = v.snapshot.as_ref().unwrap();
                let BlockContent::Database(db) = &snap.block(db_id).unwrap().content else {
                    panic!("expected database");
                };
                let vid = db
                    .views
                    .iter()
                    .find(|view| view.mode == DatabaseViewMode::Kanban)
                    .expect("showcase kanban view")
                    .id
                    .clone();
                let rid = db.rows.first().expect("first row").row_id.clone();
                let count = db.rows.len();
                v.set_database_active_view(db_id, &vid, cx);
                v.editor_focus.focus(w, cx);
                (rid, count)
            })
            .unwrap()
        });
        tick();

        // Click title cell of `first_row_id` inside the Active Note.
        let cell_pt = app.update(|cx| {
            win.update(cx, |v, _, _| {
                let (_, layout, transform) = v.active_overlay_target().unwrap();
                let b = layout.block(db_id).unwrap().rect();
                let hit = v
                    .flow
                    .database_authoring_hits(db_id)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::EditCell {
                                row_id,
                                col_type,
                                ..
                            } if row_id == &first_row_id && col_type == "title"
                        )
                    })
                    .unwrap()
                    .rect;
                let sr = transform.unwrap().rect_to_screen(&hit.translated(b.x, b.y));
                point(px(sr.x + 12.0), px(sr.y + sr.h * 0.5))
            })
            .unwrap()
        });
        click_at(&app, win, cell_pt);
        tick();

        let send_key = |k: &str| {
            send_key_at(&app, win, k);
            tick();
        };

        // 1st Esc -> Cell Selection; 2nd Esc -> Card Selection; still inside Active Note.
        send_key("escape");
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            assert_eq!(
                v.edgeless
                    .authoring
                    .editing_spatial_block()
                    .map(|(id, _)| id),
                Some(note_id)
            );
            assert!(
                v.flow
                    .database_state
                    .state_for(db_id)
                    .focused_cell
                    .is_some()
            );
        });
        send_key("escape");
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            assert_eq!(
                v.edgeless
                    .authoring
                    .editing_spatial_block()
                    .map(|(id, _)| id),
                Some(note_id)
            );
            assert_eq!(
                v.flow
                    .database_state
                    .state_for(db_id)
                    .selected_kanban_cards
                    .len(),
                1
            );
        });

        // Backspace deletes card inside Active Note without deleting the Note itself.
        send_key("backspace");
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            let snap = v.snapshot.as_ref().unwrap();
            assert!(snap.block(note_id).is_some(), "Note must remain intact");
            let BlockContent::Database(db) = &snap.block(db_id).unwrap().content else {
                panic!("db");
            };
            assert_eq!(db.rows.len(), initial_rows - 1);
        });

        // Under `edgeless_readonly = true`, Kanban card deletion and editing are blocked too.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_readonly(true, w, cx);
                assert!(v.is_database_write_readonly());
                let data = v.database_data(db_id).unwrap().clone();
                v.flow.database_state.focus_table_cell(
                    db_id,
                    &data,
                    (first_row_id.clone(), "title".into()),
                    None,
                );
            })
            .unwrap();
        });
        tick();
        send_key("enter");
        send_key("escape");
        send_key("backspace");
        app.update(|cx| {
            let v = win.read(cx).unwrap();
            let BlockContent::Database(db) =
                &v.snapshot.as_ref().unwrap().block(db_id).unwrap().content
            else {
                panic!("db");
            };
            assert_eq!(db.rows.len(), initial_rows - 1);
            assert!(
                v.flow
                    .database_state
                    .state_for(db_id)
                    .authoring
                    .active_cell
                    .is_none()
            );
        });
    }

    #[test]
    fn kanban_multi_lane_empty_lane_skip_same_lane_and_closest_card_jump() {
        use blocksuite_playground_doc::schema::{
            BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        };

        let mut state = DocState::new("db-multi-kanban", 71).unwrap();
        state.workspace.initialize_meta().unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Multi-Lane", 1_773_000_000_000)
            .unwrap();
        let db_id = "db-multi-kanban".to_string();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "p-root",
                BlockSpec::Page {
                    title: "Multi-Lane".into(),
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
                    title: "Multi-Lane Board".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "title".into(),
                            column_type: "title".into(),
                            name: "Title".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "status".into(),
                            column_type: "select".into(),
                            name: "Status".into(),
                            data: json!({
                                "options": [
                                    {"id": "todo", "value": "Todo", "color": "var(--affine-tag-blue)"},
                                    {"id": "blocked", "value": "Blocked", "color": "var(--affine-tag-red)"},
                                    {"id": "review", "value": "Review", "color": "var(--affine-tag-orange)"},
                                    {"id": "done", "value": "Done", "color": "var(--affine-tag-green)"}
                                ]
                            }),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v-kanban".into(),
                        name: "Board".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": {"type": "groupBy", "columnId": "status", "name": "select"},
                            "columns": [{"id": "title", "width": 200}, {"id": "status", "width": 120}]
                        }),
                    }],
                    ..Default::default()
                }),
                Some("note-1"),
                None,
                3,
            )
            .unwrap();
            for (i, (id, title, lane)) in [
                ("t1", "Todo 1", "todo"),
                ("t2", "Todo 2", "todo"),
                ("d1", "Done 1", "done"),
                ("d2", "Done 2", "done"),
                ("d3", "Done 3", "done"),
            ]
            .into_iter()
            .enumerate()
            {
                page.add_database_row_with_cells(
                    &db_id,
                    id,
                    title,
                    vec![("status".into(), DatabaseCellSpec::Text(lane.into()))],
                    10 + i as u64,
                )
                .unwrap();
            }
            page.stop_capturing().unwrap();
        }

        let fx = KanbanFixture::open_doc(
            state,
            db_id,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        );

        // Enter Card Selection on `t1` in `todo`.
        fx.click_cell("t1", "title");
        fx.key("escape");
        fx.key("escape");
        assert_eq!(fx.state_snapshot().2, vec![("todo".into(), "t1".into())]);

        // Same-lane Down / Up wraps within `todo` (`t1 -> t2 -> t1 -> t2`).
        for (key, expected_row) in [("down", "t2"), ("down", "t1"), ("up", "t2")] {
            fx.key(key);
            assert_eq!(
                fx.state_snapshot().2,
                vec![("todo".into(), expected_row.into())],
                "same-lane {key}"
            );
        }

        // Cross-lane Right skips two consecutive empty lanes (`blocked`, `review`) and lands on
        // the vertically closest card in `done` (`d2`, same row height as `t2`).
        fx.key("right");
        assert_eq!(fx.state_snapshot().2, vec![("done".into(), "d2".into())]);

        // Step down to `d3` in `done`, then Left skips empty lanes back to `todo` (`t2`, closest
        // vertically to `d3` rather than wrapping to `t1`).
        fx.key("down");
        assert_eq!(fx.state_snapshot().2, vec![("done".into(), "d3".into())]);
        fx.key("left");
        assert_eq!(fx.state_snapshot().2, vec![("todo".into(), "t2".into())]);
    }
}
