use blocksuite_editor::database::{
    ColumnAction, DatabaseAuthoringHitKind as Hit, DatabaseViewAction, NumberFormat, ViewMenuAction,
};
use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseData},
    schema::{DatabaseCellSpec, DatabaseColumnSpec},
};
use serde_json::json;
use ui::{
    App, ClipboardItem, EntityInputHandler, Modifiers, PlatformInput, ScrollDelta, ScrollEvent,
    ScrollSource, TouchPhase, Window, point, px,
};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundView, room_client::DocState};

use super::{
    tests::{build_e2e_database_doc, key_event, read_db, screen_pt_for_auth_hit, undo_modifiers},
    tests_inline_and_popovers::open_authoring_window,
};

pub(super) fn fixture() -> (DocState, String) {
    let (mut doc, db) = build_e2e_database_doc();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_database_column(
        &db,
        Some("v-table"),
        DatabaseColumnSpec {
            id: "amount".into(),
            column_type: "number".into(),
            name: "Amount".into(),
            data: json!({"format": "number", "decimal": 2, "extension": "keep"}),
        },
        Some(2),
        10,
    )
    .unwrap();
    page.set_database_cell_value(&db, "r1", "amount", DatabaseCellSpec::Number(1250.25), 11)
        .unwrap();
    page.set_database_cell_value(
        &db,
        "r1",
        "c-note",
        DatabaseCellSpec::RichText("Initial note".into()),
        12,
    )
    .unwrap();
    page.add_database_row_with_cells(
        &db,
        "r2",
        "Review design",
        vec![
            ("amount".into(), DatabaseCellSpec::Number(75.5)),
            ("c-note".into(), DatabaseCellSpec::RichText("Ready".into())),
        ],
        13,
    )
    .unwrap();
    page.stop_capturing().unwrap();
    (doc, db)
}

pub(super) struct Table {
    platform: std::rc::Rc<ui::HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    input: ui::HeadlessWindow,
    db: String,
}

impl Table {
    fn new() -> Self {
        let (doc, db) = fixture();
        Self::open(doc, db, 800)
    }

    pub(super) fn open(doc: DocState, db: String, height: u32) -> Self {
        let (platform, app, win, input) =
            open_authoring_window(1280, height, PlaygroundOptions::default(), doc);
        let table = Self {
            platform,
            app,
            win,
            input,
            db,
        };
        table.frame();
        table
    }

    fn frame(&self) {
        self.platform.run_until_parked();
        self.input.request_frame();
        self.platform.run_until_parked();
    }

    pub(super) fn read(&self) -> DatabaseData {
        self.app
            .update(|cx| read_db(self.win.read(cx).unwrap(), &self.db))
    }

    pub(super) fn click(&self, kind: impl Fn(&Hit) -> bool) {
        let point = self.app.update(|cx| {
            self.win
                .update(cx, |view, window, _| {
                    screen_pt_for_auth_hit(view, window, &self.db, kind)
                })
                .unwrap()
        });
        self.input.simulate_click(point);
        self.frame();
    }

    pub(super) fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        let result = self.app.update(|cx| self.win.update(cx, f).unwrap());
        self.frame();
        result
    }

    pub(super) fn key(&self, key: &str, modifiers: Modifiers) {
        self.update(|view, window, cx| {
            view.editor_key_down(&key_event(key, None, modifiers), window, cx)
        });
    }

    pub(super) fn undo(&self) {
        self.key("z", undo_modifiers());
    }

    pub(super) fn clipboard<R>(&self, f: impl FnOnce(&mut App) -> R) -> R {
        self.app.update(f)
    }

    pub(super) fn select_cell(&self, row: &str, column: &str) {
        self.click(|hit| {
            matches!(hit, Hit::EditCell { row_id, column_id, .. }
            if row_id == row && column_id == column)
        });
        self.key("escape", Modifiers::default());
    }

    /// Paste `item` the way a browser `paste` event brings it.
    pub(super) fn paste_event(&self, item: ClipboardItem) {
        self.update(|view, window, cx| view.paste(item, window, cx));
    }

    pub(super) fn paste_text(&self, text: &str) {
        self.clipboard(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text.into())));
        self.key("v", undo_modifiers());
    }

    fn set_stored_columns(&self, columns: serde_json::Value) {
        use blocksuite_playground_doc::schema::json_to_session_value;
        use y_octo::{SessionReadValue, TypePath, TypeTarget};

        self.update(|view, _, cx| {
            let page = view.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let views = TypeTarget::Path(TypePath::root("blocks").key(&self.db).key("prop:views"));
            page.structural_edit(20, |page| {
                let Some(SessionReadValue::Map(id)) = page.inner().read_array_at(&views, 0)? else {
                    panic!("expected shared Table view map");
                };
                page.inner_mut().map_set(
                    &TypeTarget::Identity(id),
                    "columns".to_string(),
                    json_to_session_value(&columns),
                )?;
                Ok(())
            })
            .unwrap();
            view.refresh_document();
            cx.notify();
        });
    }

    fn popover(&self) -> blocksuite_editor::database::DatabasePopoverOverlay {
        self.update(|view, window, _| {
            view.database_popover_overlay(&view.flow_layout().unwrap(), window)
                .unwrap()
                .1
        })
    }

    fn open_number_menu(&self) {
        self.click(|hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "amount"));
    }

    fn open_view_menu(&self) {
        self.click(|hit| matches!(hit, Hit::OpenViewMenu { .. }));
    }
}

#[test]
fn database_view_settings_undo_layout_properties_and_calendar_date_columns() {
    use blocksuite_playground_doc::read::DatabaseViewMode;
    let table = Table::new();
    let original = table.read().views[0].clone();

    table.open_view_menu();
    table.click(|hit| *hit == Hit::ViewMenu(ViewMenuAction::EditView));
    table.click(|hit| *hit == Hit::ToolbarProperties);
    table.click(|hit| matches!(hit, Hit::SetColumnHidden { column_id, hidden: true } if column_id == "amount"));
    assert!(
        table.read().views[0]
            .columns
            .iter()
            .any(|col| col.id == "amount" && col.hide == Some(true))
    );
    table.key("escape", Modifiers::default());
    table.undo();
    assert_eq!(table.read().views[0], original);

    table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
    table.click(|hit| *hit == Hit::ToolbarProperties);
    table.click(|hit| *hit == Hit::SetAllPropertiesHidden { hidden: true });
    let hidden_db = table.read();
    for col in &hidden_db.columns {
        let hidden = hidden_db.views[0]
            .columns
            .iter()
            .any(|entry| entry.id == col.id && entry.hide == Some(true));
        assert_eq!(hidden, col.column_type != "title", "{}", col.name);
    }
    table.key("escape", Modifiers::default());
    table.undo();
    assert_eq!(table.read().views[0], original);

    table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
    table.click(|hit| {
        *hit == Hit::SetViewLayout {
            mode: DatabaseViewMode::Calendar,
        }
    });
    let changed = table.read();
    assert_eq!(changed.views[0].mode, DatabaseViewMode::Calendar);
    assert_eq!(changed.views[0].id, original.id);
    assert_eq!(changed.views[0].name, original.name);
    assert_eq!(changed.views[0].filter, original.filter);

    for end in [false, true] {
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::OpenCalendarDate { end }));
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::CreateCalendarDateColumn { end }));
        let calendar = table.read();
        assert!(calendar.views[0].columns.is_empty());
        let mapping = calendar.views[0].date.as_ref().unwrap();
        let column_id = if end {
            &mapping.end_column_id
        } else {
            &mapping.start_column_id
        };
        assert!(
            calendar
                .columns
                .iter()
                .any(|col| Some(&col.id) == column_id.as_ref() && col.column_type == "date")
        );
        table.key("escape", Modifiers::default());
        table.undo();
        let restored = table.read();
        assert_eq!(restored.views, changed.views);
        assert_eq!(restored.columns, changed.columns);
    }
    table.undo();
    assert_eq!(table.read().views[0], original);
}

#[test]
fn legacy_calendar_layout_switch_keeps_the_first_table_cell_editable() {
    use blocksuite_editor::database::DatabaseHitKind;
    use blocksuite_playground_doc::{
        read::DatabaseViewMode,
        schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec},
    };

    let (mut doc, _) = build_e2e_database_doc();
    let db = "legacy-calendar";
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_block(
        db,
        BlockSpec::Database(DatabaseSpec {
            columns: vec![DatabaseColumnSpec {
                id: "col-date".into(),
                column_type: "date".into(),
                name: "Date".into(),
                data: json!({}),
            }],
            views: vec![DatabaseViewSpec {
                id: "view-calendar".into(),
                name: "Calendar View".into(),
                mode: "calendar".into(),
                raw: json!({
                    "columns": [{"id": "title"}, {"id": "col-date"}],
                    "date": {"startColumnId": "col-date"},
                    "header": {"titleColumn": "title", "iconColumn": "type"}
                }),
            }],
            ..DatabaseSpec::default()
        }),
        Some("p-note"),
        Some(0),
        5,
    )
    .unwrap();
    let table = Table::open(doc, db.into(), 900);
    let switch_layout = |mode: DatabaseViewMode| {
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
        table.click(|hit| matches!(hit, Hit::SetViewLayout { mode: target } if *target == mode));
        assert_eq!(table.read().views[0].mode, mode);
    };

    switch_layout(DatabaseViewMode::Table);
    assert!(table.read().rows.is_empty());
    let add = table.update(|view, window, _| {
        super::tests::screen_pt_for_db_hit(view, window, db, |hit| *hit == DatabaseHitKind::AddRow)
    });
    table.input.simulate_click(add);
    table.frame();
    let rows = table.read().rows;
    assert_eq!(rows.len(), 1);
    let row = &rows[0].row_id;
    table.click(|hit| {
        matches!(hit, Hit::EditCell { row_id, column_id, col_type }
        if row_id == row && column_id == "title" && col_type == "title")
    });
    table.update(|view, window, cx| view.replace_text_in_range(None, "First event", window, cx));
    table.key("escape", Modifiers::default());
    assert_eq!(table.read().rows[0].title.plain, "First event");

    switch_layout(DatabaseViewMode::Calendar);
    assert_eq!(
        table.read().views[0]
            .card
            .as_ref()
            .unwrap()
            .title_column_id
            .as_deref(),
        Some("title")
    );
    switch_layout(DatabaseViewMode::Table);
    assert_eq!(table.read().rows[0].title.plain, "First event");
}

#[test]
fn database_column_menu_inserts_relative_to_the_display_order_and_undoes() {
    let table = Table::new();
    table.update(|view, _, cx| {
        let page = view.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.reorder_database_view_column(&table.db, "v-table", "amount", 1, 20)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    let before = table.read();
    for right in [false, true] {
        table.open_number_menu();
        table.click(|hit| match hit {
            Hit::ColumnMenuInsertLeft { column_id } => !right && column_id == "amount",
            Hit::ColumnMenuInsertRight { column_id } => right && column_id == "amount",
            _ => false,
        });
        let after = table.read();
        assert_eq!(after.columns.len(), before.columns.len() + 1);
        let added = after
            .columns
            .iter()
            .find(|col| before.columns.iter().all(|old| old.id != col.id))
            .unwrap();
        let id_at = |id: &str| {
            after.views[0]
                .columns
                .iter()
                .position(|c| c.id == id)
                .unwrap()
        };
        let (left, right) = if right {
            ("amount", added.id.as_str())
        } else {
            (added.id.as_str(), "amount")
        };
        assert_eq!(id_at(left) + 1, id_at(right));
        table.undo();
        assert_eq!(table.read().columns, before.columns);
        assert_eq!(table.read().views, before.views);
    }
}

#[cfg(test)]
mod properties_and_view_options {
    use super::*;

    #[test]
    fn database_properties_pin_title_and_map_reorder_past_omitted_view_entries() {
        use blocksuite_editor::{database::DatabasePrim, theme::IconPaint};

        let table = Table::new();
        table.set_stored_columns(json!([
            { "id": "type" }, { "id": "c-status" }, { "id": "removed-column" },
            { "id": "c-note" }, { "id": "amount" },
        ]));
        let before = table.read();
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
        table.click(|hit| *hit == Hit::ToolbarProperties);

        let overlay = table.popover();
        let first_toggle = overlay
            .hits
            .iter()
            .find(|hit| matches!(hit.kind, Hit::SetColumnHidden { .. }))
            .unwrap();
        assert!(
            matches!(&first_toggle.kind, Hit::SetColumnHidden { column_id, .. } if column_id == "c-status")
        );
        let eye = IconPaint::named("ViewIcon");
        assert!(overlay.prims.iter().any(|prim| matches!(prim,
            DatabasePrim::Icon { rect, icon, .. }
                if icon.svg_str() == eye.svg_str() && (rect.y - (first_toggle.rect.y - 23.0)).abs() < 0.1
        )), "the pinned title eye is in the row above the first editable column");
        assert!(overlay.hits.iter().all(|hit| match &hit.kind {
            Hit::ReorderProperty {
                column_id,
                to_index,
            } => column_id != "title" && *to_index != 0,
            _ => true,
        }));

        for kind in [
            Hit::ReorderProperty {
                column_id: "title".into(),
                to_index: 1,
            },
            Hit::ReorderProperty {
                column_id: "c-status".into(),
                to_index: 0,
            },
        ] {
            table.update(|view, _, cx| {
                let hit = blocksuite_editor::database::DatabaseAuthoringHit {
                    rect: first_toggle.rect,
                    kind,
                    scrolls_x: false,
                };
                view.dispatch_database_authoring_hit(&table.db, &hit, 0.0, None, cx);
            });
            assert_eq!(table.read().views, before.views);
        }
        table.click(|hit| matches!(hit, Hit::ReorderProperty { column_id, to_index: 2 } if column_id == "c-status"));
        let moved = table.read();
        let displayed: Vec<_> = moved.views[0]
            .columns
            .iter()
            .filter(|col| col.id != "type" && col.id != "title" && col.id != "removed-column")
            .map(|col| col.id.as_str())
            .collect();
        assert_eq!(&displayed[..3], ["c-note", "c-status", "amount"]);
        assert!(
            moved.views[0]
                .columns
                .iter()
                .any(|col| col.id == "removed-column")
        );
        table.key("escape", Modifiers::default());
        table.undo();
        assert_eq!(table.read().views, before.views);
    }

    #[test]
    fn database_title_menu_inserts_left_and_right_when_title_is_absent_from_stored_order() {
        let table = Table::new();
        table.set_stored_columns(json!([
            { "id": "type" }, { "id": "removed-column" }, { "id": "amount" }, { "id": "c-status" },
        ]));
        let before = table.read();
        for insert_right in [false, true] {
            table.click(
                |hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "title"),
            );
            let menu_hits = table.popover().hits;
            assert!(
                menu_hits
                    .iter()
                    .any(|hit| matches!(hit.kind, Hit::ColumnMenuInsertLeft { ref column_id } if column_id == "title")),
                "title menu must include Insert Left Column"
            );
            assert!(
                menu_hits
                    .iter()
                    .any(|hit| matches!(hit.kind, Hit::ColumnMenuInsertRight { ref column_id } if column_id == "title")),
                "title menu must include Insert Right Column"
            );
            table.click(|hit| match hit {
                Hit::ColumnMenuInsertLeft { column_id } => !insert_right && column_id == "title",
                Hit::ColumnMenuInsertRight { column_id } => insert_right && column_id == "title",
                _ => false,
            });
            let inserted = table.read();
            let added = inserted
                .columns
                .iter()
                .find(|col| before.columns.iter().all(|old| old.id != col.id))
                .unwrap();
            assert_eq!(added.column_type, "multi-select");
            assert_eq!(added.name, "Column");
            let displayed: Vec<_> = inserted.views[0]
                .columns
                .iter()
                .filter(|entry| inserted.columns.iter().any(|col| col.id == entry.id))
                .map(|entry| entry.id.as_str())
                .collect();
            let expected_prefix = if insert_right {
                ["title", added.id.as_str(), "amount"]
            } else {
                [added.id.as_str(), "title", "amount"]
            };
            assert_eq!(&displayed[..3], expected_prefix);

            // Verify rendered header hit X order & frozen-column layout stay sound when title shifts right.
            let rendered_header_ids: Vec<String> = table.update(|view, _, _| {
                let mut cols: Vec<_> = view
                    .flow
                    .database_authoring_hits(&table.db)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        Hit::OpenColumnMenu { column_id } => Some((h.rect.x, column_id.clone())),
                        _ => None,
                    })
                    .collect();
                cols.sort_by(|a, b| a.0.total_cmp(&b.0));
                cols.into_iter().map(|(_, id)| id).collect()
            });
            assert_eq!(
                rendered_header_ids
                    .iter()
                    .take(3)
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                expected_prefix
            );
            table.undo();
            assert_eq!(table.read().views, before.views);
            assert_eq!(table.read().columns, before.columns);
        }
    }

    #[test]
    fn implicit_title_with_empty_prop_columns_supports_insert_move_and_undo() {
        for stored_title in [true, false] {
            let mut doc = DocState::new("slash-db-implicit-title", 79).unwrap();
            doc.workspace.initialize_meta().unwrap();
            doc.workspace
                .create_page(HOME_PAGE_ID, "Slash DB", 1_773_000_000_000)
                .unwrap();
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "p-root",
                blocksuite_playground_doc::schema::BlockSpec::Page {
                    title: "Slash DB".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            let view_cols = if stored_title {
                json!([{ "id": "title", "width": 260 }])
            } else {
                json!([])
            };
            page.add_block(
                "db-slash",
                blocksuite_playground_doc::schema::BlockSpec::Database(
                    blocksuite_playground_doc::schema::DatabaseSpec {
                        title: "Untitled".into(),
                        columns: Vec::new(),
                        views: vec![blocksuite_playground_doc::schema::DatabaseViewSpec {
                            id: "v-table".into(),
                            name: "Table View".into(),
                            mode: "table".into(),
                            raw: json!({
                                "columns": view_cols,
                                "header": { "titleColumn": "title", "iconColumn": "type" }
                            }),
                        }],
                        cells: std::collections::BTreeMap::new(),
                    },
                ),
                Some("p-root"),
                None,
                2,
            )
            .unwrap();
            page.stop_capturing().unwrap();

            let table = Table::open(doc, "db-slash".into(), 800);
            let before = table.read();

            // Insert Left relative to implicit `title` creates Multi-select `"Column"` before `title`.
            table.click(
                |hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "title"),
            );
            table.click(
                |hit| matches!(hit, Hit::ColumnMenuInsertLeft { column_id } if column_id == "title"),
            );
            let after_left = table.read();
            let left_id = after_left.columns[0].id.clone();
            assert_eq!(after_left.columns[0].name, "Column");
            assert_eq!(after_left.columns[0].column_type, "multi-select");
            assert_eq!(
                after_left.views[0]
                    .columns
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect::<Vec<_>>(),
                vec![left_id.as_str(), "title"]
            );

            // Move `"Column"` right across `title` swaps them.
            table.click(
                |hit| matches!(hit, Hit::OpenColumnMenu { column_id } if *column_id == left_id),
            );
            table.click(
                |hit| matches!(hit, Hit::ColumnMenuMoveRight { column_id } if *column_id == left_id),
            );
            let after_move = table.read();
            assert_eq!(
                after_move.views[0]
                    .columns
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["title", left_id.as_str()]
            );

            // Insert Right on implicit `title` lands between `title` and `"Column"` as `"Column 2"`.
            table.click(
                |hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "title"),
            );
            table.click(
                |hit| matches!(hit, Hit::ColumnMenuInsertRight { column_id } if column_id == "title"),
            );
            let after_right = table.read();
            let right_col = after_right
                .columns
                .iter()
                .find(|c| c.id != left_id)
                .unwrap();
            assert_eq!(right_col.name, "Column 2");
            assert_eq!(
                after_right.views[0]
                    .columns
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["title", right_col.id.as_str(), left_id.as_str()]
            );

            // Undoing all 3 steps restores empty `columns` and original view order.
            table.undo();
            table.undo();
            table.undo();
            assert_eq!(table.read().columns, before.columns);
            assert_eq!(table.read().views, before.views);
        }
    }

    #[test]
    fn create_property_uses_type_english_label_prefix_while_add_column_keeps_column() {
        let table = Table::new();
        for _ in 0..2 {
            table.update(|view, _, cx| {
                view.flow
                    .database_state
                    .authoring_mut(&table.db)
                    .toolbar_panel =
                    Some(blocksuite_editor::database::ActiveToolbarPanel::NewProperty);
                cx.notify();
            });
            table.frame();
            table.click(
                |hit| matches!(hit, Hit::CreateProperty { column_type } if column_type == "number"),
            );
        }
        table.update(|v, _, cx| {
            let layout = v.flow_layout().expect("flow layout");
            let block = layout.block(&table.db).expect("database block");
            let add_hit = v
                .flow
                .database_authoring_hits(&table.db)
                .iter()
                .find(|h| h.kind == Hit::AddColumn)
                .expect("AddColumn hit");
            let sx = (add_hit.rect.x + add_hit.rect.w - block.body.width + 40.0).max(0.0);
            v.scroll_database_x(&table.db, sx, cx);
        });
        table.click(|hit| *hit == Hit::AddColumn);
        let db = table.read();
        let names: Vec<&str> = db.columns.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Number"), "expected Number in {names:?}");
        assert!(
            names.contains(&"Number 2"),
            "expected Number 2 in {names:?}"
        );
        assert!(names.contains(&"Column"), "expected Column in {names:?}");
    }

    #[test]
    fn database_column_menu_hides_edge_moves_and_moves_around_title() {
        let table = Table::new();
        table.set_stored_columns(json!([
            { "id": "title" },
            { "id": "amount" },
            { "id": "c-status", "hide": true },
            { "id": "c-note" },
            { "id": "c-prog", "hide": true },
            { "id": "c-due", "hide": true },
        ]));

        // First visible column ("title") hides MoveLeft, shows MoveRight.
        table.click(|hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "title"));
        let title_hits = table.popover().hits;
        assert!(
            title_hits
                .iter()
                .all(|h| !matches!(h.kind, Hit::ColumnMenuMoveLeft { .. }))
        );
        assert!(title_hits.iter().any(
            |h| matches!(h.kind, Hit::ColumnMenuMoveRight { ref column_id } if column_id == "title")
        ));

        // Middle visible column ("amount") shows both MoveLeft and MoveRight.
        table.open_number_menu();
        let mid_hits = table.popover().hits;
        assert!(mid_hits.iter().any(
            |h| matches!(h.kind, Hit::ColumnMenuMoveLeft { ref column_id } if column_id == "amount")
        ));
        assert!(
            mid_hits
                .iter()
                .any(|h| matches!(h.kind, Hit::ColumnMenuMoveRight { ref column_id } if column_id == "amount"))
        );

        // Moving "amount" left moves it before "title" (no frozen pinning).
        table.click(
            |hit| matches!(hit, Hit::ColumnMenuMoveLeft { column_id } if column_id == "amount"),
        );
        let after_move = table.read();
        let vis_ids: Vec<_> = after_move.views[0]
            .columns
            .iter()
            .filter(|c| c.hide != Some(true))
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(vis_ids, vec!["amount", "title", "c-note"]);

        // Now "amount" is first visible (no MoveLeft) and "c-note" is last visible (no MoveRight).
        table.open_number_menu();
        let moved_hits = table.popover().hits;
        assert!(
            moved_hits
                .iter()
                .all(|h| !matches!(h.kind, Hit::ColumnMenuMoveLeft { .. }))
        );
        table
            .click(|hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "c-note"));
        let last_hits = table.popover().hits;
        assert!(
            last_hits
                .iter()
                .all(|h| !matches!(h.kind, Hit::ColumnMenuMoveRight { .. }))
        );
        assert!(last_hits.iter().any(
            |h| matches!(h.kind, Hit::ColumnMenuMoveLeft { ref column_id } if column_id == "c-note")
        ));
    }

    #[test]
    fn calendar_hide_all_keeps_title_visible_in_properties_and_in_the_settings_count() {
        use blocksuite_editor::{
            block_flow::{InlineAlign, InlineBaseline, InlineStyle, layout_inline},
            database::DatabasePrim,
            theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
        };

        let table = Table::new();
        table.update(|view, _, cx| view.set_database_active_view(&table.db, "v-cal", cx));
        table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
        table.click(|hit| *hit == Hit::ToolbarProperties);
        table.click(|hit| *hit == Hit::SetAllPropertiesHidden { hidden: false });
        table.click(|hit| *hit == Hit::SetAllPropertiesHidden { hidden: true });
        let hidden = table.read();
        assert!(
            hidden.views[1]
                .card
                .as_ref()
                .unwrap()
                .visible_property_ids
                .is_empty()
        );
        let overlay = table.popover();
        assert_eq!(
            overlay
                .hits
                .iter()
                .filter(|hit| matches!(hit.kind, Hit::SetColumnHidden { hidden: false, .. }))
                .count(),
            hidden.columns.len() - 1
        );
        assert!(overlay.hits.iter().all(|hit| !matches!(
            &hit.kind, Hit::SetColumnHidden { column_id, .. } if column_id == "title"
        )));
        let eye = IconPaint::named("ViewIcon");
        assert_eq!(
            overlay
                .prims
                .iter()
                .filter(|prim| matches!(
                    prim, DatabasePrim::Icon { icon, .. } if icon.svg_str() == eye.svg_str()
                ))
                .count(),
            1
        );

        table.click(|hit| *hit == Hit::View(DatabaseViewAction::ToggleViewOptions));
        let options = table.popover();
        let properties = options
            .hits
            .iter()
            .find(|hit| hit.kind == Hit::ToolbarProperties)
            .unwrap();
        table.update(|view, window, _| {
            let detail = options
                .prims
                .iter()
                .find_map(|prim| match prim {
                    DatabasePrim::Text {
                        y,
                        layout,
                        clip: Some(clip),
                        ..
                    } if *y == properties.rect.y
                        && (clip.x - properties.rect.x - 106.0).abs() < 0.1 =>
                    {
                        Some((layout, clip))
                    }
                    _ => None,
                })
                .unwrap();
            let style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                view.theme.palette().text_secondary,
            );
            let expected = layout_inline(
                "1 shown",
                &style,
                detail.1.w,
                detail.1.h,
                InlineBaseline::Of(&style),
                InlineAlign::Left,
                window,
            );
            assert!((detail.0.content_width() - expected.content_width()).abs() < 0.01);
        });
    }

    #[test]
    fn filter_settings_back_button_uses_the_left_header_slot() {
        let table = Table::new();
        let options = Hit::View(DatabaseViewAction::ToggleViewOptions);
        table.click(|hit| hit == &options);
        table.click(|hit| *hit == Hit::ToolbarToggleFilter);
        let filter = table.popover();
        let back = filter.hits.iter().find(|hit| hit.kind == options).unwrap();
        assert!((back.rect.x - filter.bounds.x - 6.0).abs() < 0.01);
        assert!((back.rect.y - filter.bounds.y - 4.0).abs() < 0.01);
        table.click(|hit| hit == &options);
        assert!(
            table
                .popover()
                .hits
                .iter()
                .any(|hit| hit.kind == Hit::ToolbarProperties)
        );
    }
}

#[test]
fn database_header_title_edit_and_view_menu_actions_undo() {
    let table = Table::new();
    table.click(|hit| matches!(hit, Hit::EditDatabaseTitle));
    table.update(|view, window, cx| {
        view.replace_and_mark_text_in_range(Some(0..11), "huà", None, window, cx);
        assert_eq!(view.marked_text_range(window, cx), Some(0..3));
        assert_eq!(read_db(view, &table.db).title.plain, "E2E Roadmap");
        view.replace_text_in_range(None, "计划🧭", window, cx);
    });
    table.key("enter", Modifiers::default());
    assert_eq!(table.read().title.plain, "计划🧭");
    table.undo();
    assert_eq!(table.read().title.plain, "E2E Roadmap");

    table.open_view_menu();
    table.key("a", undo_modifiers());
    table.update(|view, window, cx| view.replace_text_in_range(None, "Delivery", window, cx));
    table.key("enter", Modifiers::default());
    assert_eq!(table.read().views[0].name, "Delivery");
    table.undo();
    assert_eq!(table.read().views[0].name, "Table");

    for (action, first, count) in [
        (ViewMenuAction::MoveRight, "v-cal", 2),
        (ViewMenuAction::Duplicate, "v-table", 3),
        (ViewMenuAction::Delete, "v-cal", 1),
    ] {
        table.open_view_menu();
        table.click(|hit| *hit == Hit::ViewMenu(action));
        let db = table.read();
        assert_eq!(db.views.len(), count);
        assert_eq!(db.views[0].id, first);
        if action == ViewMenuAction::Delete {
            table.open_view_menu();
            table.update(|view, window, _| {
                let layout = view.flow_layout().unwrap();
                let (_, overlay) = view.database_popover_overlay(&layout, window).unwrap();
                assert!(
                    !overlay
                        .hits
                        .iter()
                        .any(|hit| hit.kind == Hit::ViewMenu(ViewMenuAction::Delete))
                );
            });
            table.key("escape", Modifiers::default());
        }
        table.undo();
        assert_eq!(table.read().views.len(), 2);
        table.update(|view, _, cx| view.set_database_active_view(&table.db, "v-table", cx));
    }

    table.update(|view, _, cx| view.set_page_readonly(true, cx));
    table.update(|view, window, cx| {
        let hit = view
            .database_authoring_hits(&table.db)
            .iter()
            .find(|hit| hit.kind == Hit::EditDatabaseTitle)
            .cloned()
            .unwrap();
        assert!(!view.try_click_database_authoring(
            &table.db,
            hit.rect.x + 2.0,
            hit.rect.y + 2.0,
            1,
            Some(window),
            cx
        ));
        assert!(view.database_input.is_none());
    });
}

#[test]
fn number_menu_preserves_cell_values_and_applies_column_actions() {
    let table = Table::new();
    for (format, wire) in [
        (NumberFormat::Percent, "percent"),
        (NumberFormat::WithCommas, "numberWithCommas"),
        (NumberFormat::Currency, "currencyUSD"),
        (NumberFormat::Number, "number"),
    ] {
        table.open_number_menu();
        table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::ToggleNumberFormat));
        table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::SetNumberFormat(format)));
        let db = table.read();
        let amount = db.columns.iter().find(|col| col.id == "amount").unwrap();
        assert_eq!(
            amount.data,
            json!({"format": wire, "decimal": 2, "extension": "keep"})
        );
        assert_eq!(
            db.cells[&("r1".into(), "amount".into())].as_f64(),
            Some(1250.25)
        );
    }
    table.undo();
    assert_eq!(
        table
            .read()
            .columns
            .iter()
            .find(|col| col.id == "amount")
            .unwrap()
            .data["format"],
        "currencyUSD"
    );

    table.open_number_menu();
    table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::Duplicate));
    let db = table.read();
    let duplicate = db
        .columns
        .iter()
        .find(|col| col.name == "Amount(1)")
        .unwrap();
    assert_eq!(duplicate.data["format"], "currencyUSD");
    assert_eq!(
        db.cells[&("r2".into(), duplicate.id.clone())].as_f64(),
        Some(75.5)
    );
    table.undo();
    assert!(
        !table
            .read()
            .columns
            .iter()
            .any(|col| col.name == "Amount(1)")
    );

    for descending in [true, false] {
        table.open_number_menu();
        table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::Sort { descending }));
        let view = &table.read().views[0];
        let sort = view.sort.as_ref().unwrap();
        assert_eq!(sort["sortBy"][0]["ref"]["name"], "amount");
        assert_eq!(sort["sortBy"][0]["desc"], descending);
    }
    let before = table.read().views[0].filter.clone();
    table.open_number_menu();
    table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::Filter));
    let read = table.read();
    let rules = read.views[0].filter.as_ref().unwrap()["conditions"]
        .as_array()
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(
        rules[0],
        json!({
            "type": "filter",
            "left": {"type": "ref", "name": "amount"},
            "function": blocksuite_editor::database::default_operator_for_column_type("number"),
            "args": [],
        })
    );
    table.update(|view, _, _| {
        let auth = view.flow.database_state.state_for(&table.db).authoring;
        assert_eq!(auth.filter_draft.column_id, "amount");
        assert_eq!(
            auth.toolbar_panel,
            Some(blocksuite_editor::database::ActiveToolbarPanel::Filter)
        );
    });
    table.undo();
    assert_eq!(table.read().views[0].filter, before);
}

#[test]
fn keyboard_range_copy_paste_clear_select_all_and_insert_row() {
    let table = Table::new();
    table.click(|hit| matches!(hit, Hit::EditCell { row_id, column_id, .. } if row_id == "r1" && column_id == "amount"));
    table.key("escape", Modifiers::default());
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    table.key("right", shift);
    table.key("down", shift);
    table.key("c", undo_modifiers());
    table.clipboard(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("1250.25\tInitial note\n75.5\tReady")
        )
    });
    table.clipboard(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("1\tStart\n2\tFinish".into()))
    });
    table.key("v", undo_modifiers());
    for (row, number, note) in [("r1", 1.0, "Start"), ("r2", 2.0, "Finish")] {
        let db = table.read();
        assert_eq!(
            db.cells[&(row.into(), "amount".into())].as_f64(),
            Some(number)
        );
        assert_eq!(
            db.cells[&(row.into(), "c-note".into())].as_str(),
            Some(note)
        );
    }
    table.key("backspace", Modifiers::default());
    let db = table.read();
    for row in ["r1", "r2"] {
        for col in ["amount", "c-note"] {
            assert!(
                db.cells
                    .get(&(row.into(), col.into()))
                    .is_none_or(|value| *value == DatabaseCellValue::Null)
            );
        }
    }
    table.undo();
    assert_eq!(
        table.read().cells[&("r2".into(), "amount".into())].as_f64(),
        Some(2.0)
    );
    table.undo();
    assert_eq!(
        table.read().cells[&("r2".into(), "amount".into())].as_f64(),
        Some(75.5)
    );

    table.key("enter", shift);
    let db = table.read();
    assert_eq!(db.rows.len(), 3);
    let inserted = &db.rows[2].row_id;
    table.update(|view, _, _| {
        assert_eq!(
            view.database_focused_cell(&table.db),
            Some((inserted.as_str(), "title"))
        )
    });
    table.key("escape", Modifiers::default());
    table.key("a", undo_modifiers());
    table.update(|view, _, _| {
        assert_eq!(
            view.flow
                .database_state
                .state_for(&table.db)
                .selected_rows
                .len(),
            3
        )
    });
    table.undo();
    assert_eq!(table.read().rows.len(), 2);
}

#[test]
fn view_menu_actions_commit_unsubmitted_name_in_one_undo_step() {
    let table = Table::new();
    for (view_id, action, position, shadow) in [
        ("v-table", ViewMenuAction::MoveRight, 1, None),
        ("v-cal", ViewMenuAction::MoveLeft, 0, None),
        ("v-table", ViewMenuAction::Duplicate, 1, Some(0)),
    ] {
        table.update(|view, _, cx| view.set_database_active_view(&table.db, view_id, cx));
        let before = table.read().views;
        table.open_view_menu();
        table.key("a", undo_modifiers());
        table.update(|view, window, cx| view.replace_text_in_range(None, "Milestones", window, cx));
        assert_eq!(table.read().views, before);
        table.click(|hit| *hit == Hit::ViewMenu(action));
        let after = table.read().views;
        assert_eq!(after[position].name, "Milestones");
        if let Some(original) = shadow {
            assert_eq!(after[original].id, view_id);
            assert_eq!(after[original].name, "Milestones");
            assert_ne!(after[position].id, view_id);
        } else {
            assert_eq!(after[position].id, view_id);
        }
        table.undo();
        assert_eq!(table.read().views, before);
    }
}

#[test]
fn paste_grows_from_focus_and_clips_or_tiles_rectangles_in_one_undo_step() {
    let table = Table::new();
    let before = table.read().cells;
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    for (extension, source, numbers, notes) in [
        (
            &[][..],
            "1\tChanged A\n2\tChanged B",
            [1.0, 2.0],
            ["Changed A", "Changed B"],
        ),
        (
            &["down"][..],
            "1\tChanged A\n2\tChanged B",
            [1.0, 2.0],
            ["Initial note", "Ready"],
        ),
        (&["right", "down"][..], "7", [7.0, 7.0], ["7", "7"]),
    ] {
        table.select_cell("r1", "amount");
        for direction in extension {
            table.key(direction, shift);
        }
        table.paste_text(source);
        let after = table.read().cells;
        for (i, row) in ["r1", "r2"].into_iter().enumerate() {
            assert_eq!(
                after[&(row.into(), "amount".into())].as_f64(),
                Some(numbers[i])
            );
            assert_eq!(
                after[&(row.into(), "c-note".into())].as_str(),
                Some(notes[i])
            );
        }
        table.undo();
        assert_eq!(table.read().cells, before);
    }
}

#[test]
fn short_window_column_menu_scrolls_to_duplicate_and_delete() {
    let (doc, db) = fixture();
    let table = Table::open(doc, db, 360);
    table.open_number_menu();
    let position = table.update(|view, window, _| {
        let layout = view.flow_layout().unwrap();
        let (_, overlay) = view.database_popover_overlay(&layout, window).unwrap();
        assert_eq!(f32::from(window.viewport_size().height), 360.0);
        assert!(overlay.bounds.bottom() <= 360.0);
        assert!(
            !overlay
                .hits
                .iter()
                .any(|hit| hit.kind == Hit::ColumnAction(ColumnAction::Duplicate))
        );
        point(
            px(overlay.bounds.x + 45.0),
            px(overlay.bounds.bottom() - 18.0),
        )
    });
    for _ in 0..4 {
        table
            .input
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-48.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        table.frame();
    }
    table.update(|view, window, _| {
        let layout = view.flow_layout().unwrap();
        let (_, overlay) = view.database_popover_overlay(&layout, window).unwrap();
        assert!(
            overlay
                .hits
                .iter()
                .any(|hit| matches!(hit.kind, Hit::ColumnMenuDelete { .. })
                    && hit.rect.bottom() <= 360.0)
        );
    });
    table.click(|hit| *hit == Hit::ColumnAction(ColumnAction::Duplicate));
    assert!(
        table
            .read()
            .columns
            .iter()
            .any(|column| column.name == "Amount(1)")
    );
}

#[cfg(test)]
mod view_menu_hover_tests {
    use blocksuite_editor::{
        block_flow::{FlowRect, FormFactor},
        database::{DatabasePrim, RowMenuState},
    };
    use ui::{
        AppContext, Bounds, IntoElement, MouseMoveEvent, Render, WindowBounds, WindowOptions, div,
        prelude::*, size,
    };

    use super::*;

    fn count_error_red_pixels(img: &image::RgbaImage, rect: FlowRect) -> usize {
        let x0 = (rect.x.floor().max(0.0) as u32).min(img.width());
        let y0 = (rect.y.floor().max(0.0) as u32).min(img.height());
        let x1 = (rect.right().ceil().max(0.0) as u32).min(img.width());
        let y1 = (rect.bottom().ceil().max(0.0) as u32).min(img.height());
        let mut count = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let [r, g, b, _] = img.get_pixel(x, y).0;
                if r > g.saturating_add(70) && r > b.saturating_add(70) {
                    count += 1;
                }
            }
        }
        count
    }

    fn hsla_to_rgb8(color: ui::Hsla) -> [u8; 3] {
        let rgb: ui::Rgba = color.into();
        [
            (rgb.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.b * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    }

    fn pixel_matches_rgb(pixel: [u8; 4], target: [u8; 3], tol: u8) -> bool {
        pixel[0].abs_diff(target[0]) <= tol
            && pixel[1].abs_diff(target[1]) <= tol
            && pixel[2].abs_diff(target[2]) <= tol
    }

    fn count_dividers(overlay: &blocksuite_editor::database::DatabasePopoverOverlay) -> usize {
        overlay
            .prims
            .iter()
            .filter(|prim| {
                matches!(
                    prim,
                    DatabasePrim::Quad {
                        rect,
                        fill: Some(_),
                        border: None,
                        ..
                    } if (rect.h - 1.0).abs() < 0.01
                )
            })
            .count()
    }

    fn delete_icon_color(
        overlay: &blocksuite_editor::database::DatabasePopoverOverlay,
        del_hit: FlowRect,
    ) -> ui::Hsla {
        overlay
            .prims
            .iter()
            .find_map(|prim| match prim {
                DatabasePrim::Icon { rect, color, .. }
                    if del_hit.contains(rect.x + 1.0, rect.y + 1.0) =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .expect("delete icon primitive")
    }

    fn has_error_bg_quad(
        overlay: &blocksuite_editor::database::DatabasePopoverOverlay,
        del_hit: FlowRect,
        error_bg: ui::Hsla,
    ) -> bool {
        overlay.prims.iter().any(|prim| {
            matches!(
                prim,
                DatabasePrim::Quad {
                    rect,
                    fill: Some(fill),
                    border: None,
                    ..
                } if (rect.x - del_hit.x).abs() < 0.01
                    && (rect.y - del_hit.y).abs() < 0.01
                    && (rect.w - del_hit.w).abs() < 0.01
                    && (rect.h - del_hit.h).abs() < 0.01
                    && *fill == error_bg
            )
        })
    }

    fn maybe_save_db_menu_evidence(img: &image::RgbaImage, filename: &str) {
        if let Ok(dir) = std::env::var("DB_MENU_EVIDENCE_DIR") {
            let out = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&out);
            let _ = img.save(out.join(filename));
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum DbMenuCase {
        ViewTab,
        ViewSettings,
        ColumnMenu,
        RowMenuTable,
        RowMenuKanban,
    }

    impl DbMenuCase {
        const ALL: [Self; 5] = [
            Self::ViewTab,
            Self::ViewSettings,
            Self::ColumnMenu,
            Self::RowMenuTable,
            Self::RowMenuKanban,
        ];

        fn open_on(
            self,
            view: &mut PlaygroundView,
            db: &str,
            window: &mut Window,
            cx: &mut ui::Context<PlaygroundView>,
        ) -> Option<ui::Point<ui::Pixels>> {
            view.flow
                .database_state
                .authoring_mut(db)
                .dismiss_popovers();
            let click_target = |view: &PlaygroundView, pred: &dyn Fn(&Hit) -> bool| {
                let hit = view
                    .flow
                    .database_authoring_hits(db)
                    .iter()
                    .rev()
                    .find(|h| pred(&h.kind))
                    .expect("database menu trigger hit");
                let r = view
                    .database_local_rect_to_screen(db, hit.rect, hit.scrolls_x, window)
                    .expect("trigger rect in window");
                point(px(r.x + r.w * 0.5), px(r.y + r.h * 0.5))
            };
            let pt = match self {
                Self::ViewTab => Some(click_target(view, &|h| {
                    matches!(h, Hit::OpenViewMenu { .. })
                })),
                Self::ViewSettings => Some(click_target(view, &|h| {
                    *h == Hit::View(DatabaseViewAction::ToggleViewOptions)
                })),
                Self::ColumnMenu => Some(click_target(
                    view,
                    &|h| matches!(h, Hit::OpenColumnMenu { column_id } if column_id == "amount"),
                )),
                Self::RowMenuTable => {
                    view.flow.database_state.authoring_mut(db).row_menu = Some(RowMenuState {
                        row_id: "r1".into(),
                        origin_bucket_key: None,
                        move_to_open: false,
                        move_to_scroll_y: 0,
                    });
                    None
                }
                Self::RowMenuKanban => {
                    view.flow.database_state.authoring_mut(db).row_menu = Some(RowMenuState {
                        row_id: "r1".into(),
                        origin_bucket_key: Some("opt-todo".into()),
                        move_to_open: false,
                        move_to_scroll_y: 0,
                    });
                    None
                }
            };
            cx.notify();
            pt
        }

        fn is_delete_hit(self, hit: &Hit) -> bool {
            match self {
                Self::ViewTab | Self::ViewSettings => *hit == Hit::ViewMenu(ViewMenuAction::Delete),
                Self::ColumnMenu => matches!(hit, Hit::ColumnMenuDelete { .. }),
                Self::RowMenuTable | Self::RowMenuKanban => {
                    matches!(hit, Hit::RowMenuDelete { .. })
                }
            }
        }

        fn expected_desktop_dividers(self) -> usize {
            match self {
                Self::ColumnMenu => 5,
                Self::RowMenuTable => 1,
                Self::ViewTab | Self::RowMenuKanban => 2,
                Self::ViewSettings => 4,
            }
        }

        fn expected_bottom_pad(self) -> Option<f32> {
            match self {
                Self::ViewTab | Self::ViewSettings => Some(6.0),
                Self::RowMenuTable | Self::RowMenuKanban => Some(4.0),
                Self::ColumnMenu => None,
            }
        }
    }

    #[test]
    fn database_menus_align_desktop_hover_error_bg_and_touch_static_red_icon_without_dividers() {
        for theme in [crate::PlaygroundTheme::Light, crate::PlaygroundTheme::Dark] {
            let error_color = theme.css_var("--affine-v2-status-error").unwrap();
            let error_bg = theme.css_var("--affine-background-error-color").unwrap();
            let error_bg_rgb = hsla_to_rgb8(error_bg);
            let palette = theme.palette();

            for form_factor in [FormFactor::Desktop, FormFactor::Tablet] {
                let touch = form_factor.is_touch_form_factor();
                let (doc, db) = fixture();
                let (platform, app, win, input) = open_authoring_window(
                    1280,
                    800,
                    PlaygroundOptions {
                        theme,
                        form_factor,
                        ..Default::default()
                    },
                    doc,
                );
                let table = Table {
                    platform,
                    app,
                    win,
                    input,
                    db,
                };
                table.frame();

                let move_pointer = |table: &Table, x: f32, y: f32| {
                    table
                        .input
                        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x), px(y)),
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }));
                    table.frame();
                };

                for case in DbMenuCase::ALL {
                    if let Some(pt) =
                        table.update(|view, window, cx| case.open_on(view, &table.db, window, cx))
                    {
                        table.input.simulate_click(pt);
                        table.frame();
                    }
                    move_pointer(&table, 8.0, 8.0);

                    let rest_overlay = table.popover();
                    assert!(
                        rest_overlay.hits.iter().all(|h| {
                            h.rect.y >= rest_overlay.bounds.y
                                && h.rect.bottom() <= rest_overlay.bounds.bottom()
                        }),
                        "all hits must fit inside bounds ({theme:?}, {form_factor:?}, {case:?})"
                    );
                    let del_hit = rest_overlay
                        .hits
                        .iter()
                        .find(|h| case.is_delete_hit(&h.kind))
                        .expect("delete hit")
                        .rect;
                    if let Some(pad) = case.expected_bottom_pad() {
                        assert!(
                            (rest_overlay.bounds.bottom() - del_hit.bottom() - pad).abs() < 0.01,
                            "bottom padding mismatch ({theme:?}, {form_factor:?}, {case:?})"
                        );
                    }

                    let expected_dividers = if touch {
                        0
                    } else {
                        case.expected_desktop_dividers()
                    };
                    assert_eq!(
                        count_dividers(&rest_overlay),
                        expected_dividers,
                        "group divider count mismatch ({theme:?}, {form_factor:?}, {case:?})"
                    );

                    let icon_rect = FlowRect::new(del_hit.x, del_hit.y, 25.0, del_hit.h);
                    let label_rect =
                        FlowRect::new(del_hit.x + 25.0, del_hit.y, del_hit.w - 25.0, del_hit.h);
                    let rest_img = table
                        .app
                        .update(|cx| table.win.update(cx, |_, w, _| w.render_to_image()))
                        .unwrap()
                        .expect("render rest image");

                    if touch {
                        assert_eq!(
                            delete_icon_color(&rest_overlay, del_hit),
                            error_color,
                            "touch delete icon must be statically error red ({theme:?}, {case:?})"
                        );
                        assert!(
                            !has_error_bg_quad(&rest_overlay, del_hit, error_bg),
                            "touch delete item must not paint hover error bg ({theme:?}, {case:?})"
                        );
                        assert!(
                            count_error_red_pixels(&rest_img, icon_rect) > 5,
                            "touch delete icon must render error-red pixels ({theme:?}, {case:?})"
                        );
                        assert_eq!(
                            count_error_red_pixels(&rest_img, label_rect),
                            0,
                            "touch delete label must keep primary text color ({theme:?}, {case:?})"
                        );
                        if matches!(case, DbMenuCase::ViewSettings | DbMenuCase::ViewTab) {
                            let tag = if matches!(theme, crate::PlaygroundTheme::Light) {
                                "light"
                            } else {
                                "dark"
                            };
                            let menu_tag = if matches!(case, DbMenuCase::ViewSettings) {
                                "view_settings"
                            } else {
                                "view_tab"
                            };
                            maybe_save_db_menu_evidence(
                                &rest_img,
                                &format!("touch_{menu_tag}_{tag}.png"),
                            );
                        }
                    } else {
                        assert_eq!(
                            delete_icon_color(&rest_overlay, del_hit),
                            palette.icon,
                            "desktop delete icon must use normal color at rest ({theme:?}, {case:?})"
                        );
                        assert!(
                            !has_error_bg_quad(&rest_overlay, del_hit, error_bg),
                            "desktop delete item must not show error bg at rest ({theme:?}, {case:?})"
                        );
                        assert_eq!(
                            count_error_red_pixels(&rest_img, del_hit),
                            0,
                            "desktop delete row must render zero red pixels at rest ({theme:?}, {case:?})"
                        );

                        // Hover Delete row: icon + label turn error red, row background turns `--affine-background-error-color`.
                        move_pointer(
                            &table,
                            del_hit.x + del_hit.w * 0.5,
                            del_hit.y + del_hit.h * 0.5,
                        );
                        let hover_overlay = table.popover();
                        assert_eq!(
                            delete_icon_color(&hover_overlay, del_hit),
                            error_color,
                            "desktop delete icon must turn error red on hover ({theme:?}, {case:?})"
                        );
                        assert!(
                            has_error_bg_quad(&hover_overlay, del_hit, error_bg),
                            "desktop delete hover must paint --affine-background-error-color ({theme:?}, {case:?})"
                        );
                        let hover_img = table
                            .app
                            .update(|cx| table.win.update(cx, |_, w, _| w.render_to_image()))
                            .unwrap()
                            .expect("render hover image");
                        assert!(
                            count_error_red_pixels(&hover_img, label_rect) > 10,
                            "desktop delete label must turn error red on hover ({theme:?}, {case:?})"
                        );
                        let bg_sample_x = ((del_hit.right() - 10.0).floor().max(0.0) as u32)
                            .min(hover_img.width() - 1);
                        let bg_sample_y = ((del_hit.y + del_hit.h * 0.5).floor().max(0.0) as u32)
                            .min(hover_img.height() - 1);
                        let bg_pixel = hover_img.get_pixel(bg_sample_x, bg_sample_y).0;
                        assert!(
                            pixel_matches_rgb(bg_pixel, error_bg_rgb, 3),
                            "desktop delete hover bg pixel {bg_pixel:?} must match --affine-background-error-color {error_bg_rgb:?} ({theme:?}, {case:?})"
                        );
                        if matches!(case, DbMenuCase::ViewSettings | DbMenuCase::ViewTab) {
                            let tag = if matches!(theme, crate::PlaygroundTheme::Light) {
                                "light"
                            } else {
                                "dark"
                            };
                            let menu_tag = if matches!(case, DbMenuCase::ViewSettings) {
                                "view_settings"
                            } else {
                                "view_tab"
                            };
                            maybe_save_db_menu_evidence(
                                &hover_img,
                                &format!("desktop_{menu_tag}_hover_{tag}.png"),
                            );
                        }
                    }
                }

                // Verify desktop click & 1-step undo on divider-shifted Duplicate and Delete.
                if !touch {
                    for case in [DbMenuCase::ViewTab, DbMenuCase::ViewSettings] {
                        if let Some(pt) = table
                            .update(|view, window, cx| case.open_on(view, &table.db, window, cx))
                        {
                            table.input.simulate_click(pt);
                            table.frame();
                        }
                        let overlay = table.popover();
                        let dup_hit = overlay
                            .hits
                            .iter()
                            .find(|h| h.kind == Hit::ViewMenu(ViewMenuAction::Duplicate))
                            .unwrap()
                            .rect;
                        table.input.simulate_click(point(
                            px(dup_hit.x + dup_hit.w * 0.5),
                            px(dup_hit.y + dup_hit.h * 0.5),
                        ));
                        table.frame();
                        assert_eq!(table.read().views.len(), 3);
                        table.undo();
                        assert_eq!(table.read().views.len(), 2);

                        if let Some(pt) = table
                            .update(|view, window, cx| case.open_on(view, &table.db, window, cx))
                        {
                            table.input.simulate_click(pt);
                            table.frame();
                        }
                        let del_hit = table
                            .popover()
                            .hits
                            .iter()
                            .find(|h| h.kind == Hit::ViewMenu(ViewMenuAction::Delete))
                            .unwrap()
                            .rect;
                        table.input.simulate_click(point(
                            px(del_hit.x + del_hit.w * 0.5),
                            px(del_hit.y + del_hit.h * 0.5),
                        ));
                        table.frame();
                        assert_eq!(table.read().views.len(), 1);
                        table.undo();
                        assert_eq!(table.read().views.len(), 2);
                    }
                }
            }
        }
    }

    struct OffsetHost {
        editor: ui::Entity<PlaygroundView>,
        dx: f32,
        dy: f32,
    }

    impl Render for OffsetHost {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .pl(px(self.dx))
                .pt(px(self.dy))
                .child(self.editor.clone())
        }
    }

    #[test]
    fn offset_host_database_menus_highlight_delete_at_window_coords_not_sidebar() {
        const DX: f32 = 260.0;
        const DY: f32 = 52.0;

        for theme in [crate::PlaygroundTheme::Light, crate::PlaygroundTheme::Dark] {
            let error_color = theme.css_var("--affine-v2-status-error").unwrap();
            let error_bg = theme.css_var("--affine-background-error-color").unwrap();
            let error_bg_rgb = hsla_to_rgb8(error_bg);
            let palette = theme.palette();

            let (doc, db) = fixture();
            let platform = ui::HeadlessPlatform::new(1440, 860, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app.update(|cx| {
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1440.0), px(860.0)));
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let editor = cx.new(|cx| {
                            let mut view = PlaygroundView::with_options(
                                PlaygroundOptions {
                                    theme,
                                    hide_chrome: true,
                                    ..Default::default()
                                },
                                cx,
                            );
                            view.set_document(doc, cx);
                            view
                        });
                        cx.new(|_| OffsetHost {
                            editor,
                            dx: DX,
                            dy: DY,
                        })
                    },
                )
                .unwrap()
            });
            let hw = platform.windows().into_iter().next().unwrap();
            let editor = app.update(|cx| win.read(cx).unwrap().editor.clone());
            let frame = || {
                platform.run_until_parked();
                hw.request_frame();
                platform.run_until_parked();
            };
            frame();
            frame();

            app.update(|cx| {
                editor.read_with(cx, |view, _| {
                    assert_eq!(view.view_window_offset(), (DX, DY));
                });
            });

            let move_pointer = |x: f32, y: f32| {
                hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(x), px(y)),
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
                frame();
            };

            for case in DbMenuCase::ALL {
                let open_pt = app
                    .update(|cx| {
                        win.update(cx, |_, window, cx| {
                            editor.update(cx, |view, cx| case.open_on(view, &db, window, cx))
                        })
                    })
                    .unwrap();
                frame();
                if let Some(pt) = open_pt {
                    hw.simulate_click(pt);
                    frame();
                }
                let del_hit = app
                    .update(|cx| {
                        win.update(cx, |_, window, cx| {
                            let overlay = editor
                                .read(cx)
                                .database_popover_overlay(
                                    &editor.read(cx).flow_layout().unwrap(),
                                    window,
                                )
                                .unwrap()
                                .1;
                            overlay
                                .hits
                                .iter()
                                .find(|h| case.is_delete_hit(&h.kind))
                                .expect("delete hit")
                                .rect
                        })
                    })
                    .unwrap();
                assert!(
                    del_hit.x >= DX && del_hit.y >= DY,
                    "window-space hit must include host offset ({case:?}): {del_hit:?}"
                );

                // Hovering at un-offset local coords (inside the left sidebar / top chrome) must NOT trigger red.
                move_pointer(
                    (del_hit.x - DX + del_hit.w * 0.5).max(1.0),
                    (del_hit.y - DY + del_hit.h * 0.5).max(1.0),
                );
                let (sidebar_overlay, sidebar_img) = app
                    .update(|cx| {
                        win.update(cx, |_, window, cx| {
                            let overlay = editor
                                .read(cx)
                                .database_popover_overlay(
                                    &editor.read(cx).flow_layout().unwrap(),
                                    window,
                                )
                                .unwrap()
                                .1;
                            (overlay, window.render_to_image().expect("sidebar image"))
                        })
                    })
                    .unwrap();
                assert_eq!(
                    delete_icon_color(&sidebar_overlay, del_hit),
                    palette.icon,
                    "sidebar hover must not highlight Delete ({theme:?}, {case:?})"
                );
                assert!(
                    !has_error_bg_quad(&sidebar_overlay, del_hit, error_bg),
                    "sidebar hover must not paint error bg ({theme:?}, {case:?})"
                );
                assert_eq!(
                    count_error_red_pixels(&sidebar_img, del_hit),
                    0,
                    "sidebar hover must render zero red pixels on Delete ({theme:?}, {case:?})"
                );

                // Hovering at the real window-space center of Delete highlights icon, label, and error bg.
                move_pointer(del_hit.x + del_hit.w * 0.5, del_hit.y + del_hit.h * 0.5);
                let (hover_overlay, hover_img) = app
                    .update(|cx| {
                        win.update(cx, |_, window, cx| {
                            let overlay = editor
                                .read(cx)
                                .database_popover_overlay(
                                    &editor.read(cx).flow_layout().unwrap(),
                                    window,
                                )
                                .unwrap()
                                .1;
                            (overlay, window.render_to_image().expect("hover image"))
                        })
                    })
                    .unwrap();
                assert_eq!(
                    delete_icon_color(&hover_overlay, del_hit),
                    error_color,
                    "window-space Delete hover must highlight icon ({theme:?}, {case:?})"
                );
                assert!(
                    has_error_bg_quad(&hover_overlay, del_hit, error_bg),
                    "window-space Delete hover must paint error bg ({theme:?}, {case:?})"
                );
                let label_rect =
                    FlowRect::new(del_hit.x + 25.0, del_hit.y, del_hit.w - 25.0, del_hit.h);
                assert!(
                    count_error_red_pixels(&hover_img, label_rect) > 10,
                    "window-space Delete hover must turn label red ({theme:?}, {case:?})"
                );
                let bg_x =
                    ((del_hit.right() - 10.0).floor().max(0.0) as u32).min(hover_img.width() - 1);
                let bg_y = ((del_hit.y + del_hit.h * 0.5).floor().max(0.0) as u32)
                    .min(hover_img.height() - 1);
                assert!(
                    pixel_matches_rgb(hover_img.get_pixel(bg_x, bg_y).0, error_bg_rgb, 3),
                    "window-space Delete hover bg must match error_bg ({theme:?}, {case:?})"
                );
            }
        }
    }
}
