use blocksuite_editor::database::{
    ColumnAction, DatabaseAuthoringHitKind as Hit, NumberFormat, ViewMenuAction,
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

    fn click(&self, kind: impl Fn(&Hit) -> bool) {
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

    fn update<R>(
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

    fn open_number_menu(&self) {
        self.click(|hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == "amount"));
    }

    fn open_view_menu(&self) {
        self.click(|hit| matches!(hit, Hit::OpenViewMenu { .. }));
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
