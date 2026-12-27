//! Table cell area drags: a drag across cells selects an area that `Backspace`, copy, and cut
//! act on, and the fill handle fills rows of the focused column in one undo step.

use blocksuite_editor::database::DatabaseAuthoringHitKind as Hit;
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue, DatabaseData},
    schema::{DatabaseCellSpec, DatabaseColumnSpec},
};
use serde_json::json;
use ui::{Modifiers, point, px};
use y_octo::{Any, TextAttributes};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState, showcase::seed_showcase_doc,
};

use super::{
    tests::{key_event, read_db, screen_pt_for_auth_hit, undo_modifiers},
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_inline_and_popovers::open_authoring_window,
    tests_title_menus_and_keys::fixture,
};

/// The Table of `fixture` with a third row and a `created-time` column at the end. `r1` has a
/// bold `Ship` in its title.
fn drag_fixture() -> (DocState, String) {
    let (mut doc, db) = fixture();
    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
    page.add_database_row_with_cells(
        &db,
        "r3",
        "Write docs",
        vec![("amount".into(), DatabaseCellSpec::Number(3.0))],
        20,
    )
    .unwrap();
    page.add_database_column(
        &db,
        Some("v-table"),
        DatabaseColumnSpec {
            id: "c-created".into(),
            column_type: "created-time".into(),
            name: "Created".into(),
            data: json!({}),
        },
        None,
        21,
    )
    .unwrap();
    let mut bold = TextAttributes::new();
    bold.insert("bold".into(), Any::True);
    page.format_text("r1", "prop:text", 0, 4, bold, 22).unwrap();
    page.stop_capturing().unwrap();
    (doc, db)
}

struct Grid {
    platform: std::rc::Rc<ui::HeadlessPlatform>,
    app: ui::ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    input: ui::HeadlessWindow,
    db: String,
}

impl Grid {
    fn open() -> Self {
        let (doc, db) = drag_fixture();
        Self::open_with(doc, db, PlaygroundOptions::default())
    }

    fn open_with(doc: DocState, db: String, options: PlaygroundOptions) -> Self {
        let (platform, app, win, input) = open_authoring_window(1280, 800, options, doc);
        let grid = Self {
            platform,
            app,
            win,
            input,
            db,
        };
        grid.frame();
        grid
    }

    fn frame(&self) {
        self.platform.run_until_parked();
        self.input.request_frame();
        self.platform.run_until_parked();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        let result = self.app.update(|cx| self.win.update(cx, f).unwrap());
        self.frame();
        result
    }

    fn read(&self) -> DatabaseData {
        self.app
            .update(|cx| read_db(self.win.read(cx).unwrap(), &self.db))
    }

    fn pt(&self, kind: impl Fn(&Hit) -> bool) -> (f32, f32) {
        let p = self.update(|view, window, _| screen_pt_for_auth_hit(view, window, &self.db, kind));
        (f32::from(p.x), f32::from(p.y))
    }

    fn cell(&self, row: &str, column: &str) -> (f32, f32) {
        self.pt(|hit| {
            matches!(hit, Hit::EditCell { row_id, column_id, .. }
                if row_id == row && column_id == column)
        })
    }

    fn has_fill_handle(&self) -> bool {
        self.update(|view, _, _| {
            view.flow
                .database_authoring_hits(&self.db)
                .iter()
                .any(|hit| hit.kind == Hit::TableFillHandle)
        })
    }

    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        mouse_down(&self.input, from.0, from.1);
        mouse_move(&self.input, to.0, to.1, true);
        self.frame();
        mouse_up(&self.input, to.0, to.1);
        self.frame();
    }

    fn key(&self, key: &str, modifiers: Modifiers) {
        self.update(|view, window, cx| {
            view.editor_key_down(&key_event(key, None, modifiers), window, cx)
        });
    }

    fn select_cell(&self, row: &str, column: &str) {
        self.input.simulate_click(point(
            px(self.cell(row, column).0),
            px(self.cell(row, column).1),
        ));
        self.frame();
        self.key("escape", Modifiers::default());
    }

    /// `(focused cell, rows of the area, columns of the area, whether a cell edits)`.
    fn selection(&self) -> (Option<(String, String)>, Vec<String>, Vec<String>, bool) {
        self.update(|view, _, _| {
            let st = view.flow.database_state.state_for(&self.db);
            let (rows, columns) = st.cell_range.as_ref().map_or_else(Default::default, |r| {
                (
                    r.row_ids().map(str::to_string).collect(),
                    r.column_ids().map(str::to_string).collect(),
                )
            });
            (
                st.focused_cell,
                rows,
                columns,
                st.authoring.active_cell.is_some(),
            )
        })
    }

    fn encode(&self) -> Vec<u8> {
        self.update(|view, _, _| {
            view.state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_update_v1()
                .unwrap()
        })
    }

    fn clipboard_text(&self) -> Option<String> {
        self.app
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }
}

fn title(data: &DatabaseData, row: &str) -> String {
    data.rows
        .iter()
        .find(|r| r.row_id == row)
        .map(|r| r.title.plain.clone())
        .unwrap_or_default()
}

fn cell(data: &DatabaseData, row: &str, column: &str) -> Option<DatabaseCellValue> {
    data.cells
        .get(&(row.to_string(), column.to_string()))
        .filter(|v| !matches!(v, DatabaseCellValue::Null))
        .cloned()
}

#[test]
fn table_cell_area_drag_selects_area_for_backspace_copy_and_cut_in_one_undo() {
    let grid = Grid::open();
    let before = grid.read();
    let area = |grid: &Grid| {
        grid.drag(grid.cell("r1", "title"), grid.cell("r2", "amount"));
        let (focus, rows, columns, editing) = grid.selection();
        assert_eq!(focus, Some(("r1".into(), "title".into())));
        assert_eq!(rows, ["r1", "r2"]);
        assert_eq!(columns, ["amount", "c-status", "title"]);
        assert!(!editing, "an area drag ends the cell editor of its press");
        assert!(
            !grid.has_fill_handle(),
            "an area of two columns has no fill handle"
        );
    };
    for key in ["backspace", "delete", "x"] {
        area(&grid);
        let modifiers = if key == "x" {
            undo_modifiers()
        } else {
            Modifiers::default()
        };
        grid.key(key, modifiers);
        let after = grid.read();
        for row in ["r1", "r2"] {
            assert_eq!(title(&after, row), "", "{key}: {row} title");
            assert_eq!(cell(&after, row, "c-status"), None, "{key}: {row} status");
            assert_eq!(cell(&after, row, "amount"), None, "{key}: {row} amount");
        }
        assert_eq!(
            title(&after, "r3"),
            "Write docs",
            "{key}: r3 is outside the area"
        );
        if key == "x" {
            let text = grid.clipboard_text().unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), 2, "{text}");
            assert!(lines[0].starts_with("Ship Wiring\tTodo\t"), "{text}");
            assert!(lines[1].starts_with("Review design\t"), "{text}");
        }
        grid.key("z", undo_modifiers());
        assert_eq!(grid.read().rows, before.rows, "{key}: one undo");
        assert_eq!(grid.read().cells, before.cells, "{key}: one undo");
    }
    area(&grid);
    grid.key("c", undo_modifiers());
    assert_eq!(
        grid.clipboard_text().map(|t| t.lines().count()),
        Some(2),
        "copy takes the whole area"
    );
    assert_eq!(grid.read().cells, before.cells, "copy writes nothing");

    // Dragging from a Select cell closes its occluding popover and selects the area.
    // Releasing without dragging keeps the popover open and clears the armed drag.
    let status = grid.cell("r1", "c-status");
    let amount = grid.cell("r2", "amount");
    mouse_down(&grid.input, status.0, status.1);
    grid.frame();
    mouse_move(&grid.input, amount.0, amount.1, true);
    grid.frame();
    mouse_up(&grid.input, amount.0, amount.1);
    grid.frame();
    let (focus, rows, columns, editing) = grid.selection();
    assert_eq!(focus, Some(("r1".into(), "c-status".into())));
    assert_eq!(rows, ["r1", "r2"]);
    assert_eq!(columns, ["amount", "c-status"]);
    assert!(!editing, "drag over select popover must dismiss it");

    mouse_down(&grid.input, status.0, status.1);
    grid.frame();
    mouse_up(&grid.input, status.0, status.1);
    grid.frame();
    assert!(
        grid.update(|v, _, _| v.database_drag.is_none()),
        "release over select popover must clear armed drag"
    );
    assert!(
        grid.selection().3,
        "click without drag must keep the select popover open"
    );
}

#[test]
fn table_presses_that_move_two_px_or_less_header_drags_and_read_only_start_no_area() {
    let grid = Grid::open();
    // A press that moves 2 px or less edits its cell as a click does.
    let (x, y) = grid.cell("r1", "title");
    grid.drag((x, y), (x + 1.0, y + 1.0));
    let (focus, rows, _, editing) = grid.selection();
    assert!(editing && rows.is_empty(), "{focus:?} {rows:?}");
    grid.key("escape", Modifiers::default());
    grid.key("escape", Modifiers::default());

    // A click on a header opens its menu, and a header drag moves the column in one undo step.
    let header = |id: &'static str| {
        grid.pt(move |hit| matches!(hit, Hit::OpenColumnMenu { column_id } if column_id == id))
    };
    let order = |grid: &Grid| -> Vec<String> {
        grid.read().views[0]
            .columns
            .iter()
            .take(2)
            .map(|c| c.id.clone())
            .collect()
    };
    let (hx, hy) = header("title");
    grid.input.simulate_click(point(px(hx), px(hy)));
    grid.frame();
    assert!(grid.update(|view, _, _| {
        view.flow
            .database_state
            .state_for(&grid.db)
            .authoring
            .column_menu
            .is_some()
    }));
    grid.key("escape", Modifiers::default());
    for (from, to) in [("title", "c-status"), ("c-status", "title")] {
        let (fx, fy) = header(from);
        let (tx, _) = header(to);
        let target = if tx > fx { tx + 40.0 } else { tx - 40.0 };
        grid.drag((fx, fy), (target, fy));
        assert_eq!(order(&grid), ["c-status", "title"], "{from} -> {to}");
        grid.key("z", undo_modifiers());
        assert_eq!(
            order(&grid),
            ["title", "c-status"],
            "{from} -> {to}: one undo"
        );
    }

    // A read-only database takes no area drag and shows no fill handle.
    grid.select_cell("r1", "c-status");
    assert!(grid.has_fill_handle());
    let (from, to) = (grid.cell("r1", "title"), grid.cell("r3", "amount"));
    grid.update(|view, _, cx| view.set_page_readonly(true, cx));
    assert!(!grid.has_fill_handle());
    let start = grid.encode();
    grid.drag(from, to);
    let (_, rows, _, _) = grid.selection();
    assert!(rows.is_empty(), "{rows:?}");
    assert_eq!(grid.encode(), start);
}

#[test]
fn table_fill_handle_fills_rows_up_and_down_in_one_undo_and_skips_read_only_columns() {
    let grid = Grid::open();
    let before = grid.read();
    for (column, source, target_rows) in [
        ("title", "r1", ["r2", "r3"]),
        ("c-status", "r1", ["r2", "r3"]),
        ("amount", "r1", ["r2", "r3"]),
        ("c-note", "r1", ["r2", "r3"]),
        ("amount", "r3", ["r1", "r2"]),
    ] {
        grid.select_cell(source, column);
        assert!(
            grid.has_fill_handle(),
            "{column}: handle on one focused cell"
        );
        let handle = grid.pt(|hit| *hit == Hit::TableFillHandle);
        let last = target_rows[if source == "r1" { 1 } else { 0 }];
        let to = grid.cell(last, "title");
        mouse_down(&grid.input, handle.0, handle.1);
        mouse_move(&grid.input, handle.0, to.1, true);
        grid.frame();
        assert!(
            grid.has_fill_handle(),
            "{column}: handle shows while filling"
        );
        let (_, rows, columns, _) = grid.selection();
        assert_eq!(rows.len(), 3, "{column}: area follows the pointer");
        assert_eq!(columns, [column], "{column}: fill keeps its column");
        mouse_up(&grid.input, handle.0, to.1);
        grid.frame();
        let after = grid.read();
        for row in target_rows {
            if column == "title" {
                let filled = after.rows.iter().find(|r| r.row_id == row).unwrap();
                let source = after.rows.iter().find(|r| r.row_id == "r1").unwrap();
                assert_eq!(
                    filled.title.delta, source.title.delta,
                    "{column}: {row} marks"
                );
            } else {
                assert_eq!(
                    cell(&after, row, column),
                    cell(&before, source, column),
                    "{column}: {row}"
                );
            }
        }
        grid.key("z", undo_modifiers());
        assert_eq!(grid.read().rows, before.rows, "{column}: one undo");
        assert_eq!(grid.read().cells, before.cells, "{column}: one undo");
    }

    // A `created-time` column takes no write, and an editing cell shows no handle.
    grid.select_cell("r1", "amount");
    for _ in 0..4 {
        grid.key("right", Modifiers::default());
    }
    assert_eq!(grid.selection().0, Some(("r1".into(), "c-created".into())));
    assert!(grid.has_fill_handle());
    let start = grid.encode();
    let handle = grid.pt(|hit| *hit == Hit::TableFillHandle);
    let to = grid.cell("r3", "title");
    grid.drag(handle, (handle.0, to.1));
    assert_eq!(grid.encode(), start, "created-time fill writes nothing");
    let (x, y) = grid.cell("r2", "title");
    grid.input.simulate_click(point(px(x), px(y)));
    grid.frame();
    assert!(
        !grid.has_fill_handle(),
        "an editing cell has no fill handle"
    );
}

#[test]
fn table_area_drag_inside_edgeless_active_note() {
    let state = seed_showcase_doc().unwrap();
    let (note_id, db_id) = ("showcase-note", "showcase-database");
    let (platform, app, win, input) = open_authoring_window(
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
        input.request_frame();
        platform.run_until_parked();
    };
    let rows = app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_camera(-80.0, -60.0, 1.0, cx);
            assert!(v.edgeless_begin_inline_edit(note_id, w, cx));
            let snap = v.snapshot.as_ref().unwrap();
            let BlockContent::Database(db) = &snap.block(db_id).unwrap().content else {
                panic!("expected database");
            };
            db.rows
                .iter()
                .take(2)
                .map(|r| r.row_id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap()
    });
    tick();
    let title_pt = |row: &str| {
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let (_, layout, transform) = v.active_overlay_target().unwrap();
                let b = layout.block(db_id).unwrap().rect();
                let hit = v
                    .flow
                    .database_authoring_hits(db_id)
                    .iter()
                    .find(|h| {
                        matches!(&h.kind, Hit::EditCell { row_id, col_type, .. }
                            if row_id == row && col_type == "title")
                    })
                    .unwrap()
                    .rect;
                let sr = transform.unwrap().rect_to_screen(&hit.translated(b.x, b.y));
                (sr.x + 12.0, sr.y + sr.h * 0.5)
            })
            .unwrap()
        })
    };
    // The rows lie below the window at the first camera: pan them into view.
    let shift = title_pt(&rows[0]).1 - 300.0;
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_camera(-80.0, -60.0 + shift, 1.0, cx)
        })
        .unwrap()
    });
    tick();
    let (from, to) = (title_pt(&rows[0]), title_pt(&rows[1]));
    // The window path routes the press through the Active Note gestures.
    mouse_down(&input, from.0, from.1);
    mouse_move(&input, to.0, to.1, true);
    tick();
    mouse_up(&input, to.0, to.1);
    tick();
    app.update(|cx| {
        let v = win.read(cx).unwrap();
        let st = v.flow.database_state.state_for(db_id);
        assert_eq!(
            st.focused_cell.as_ref().map(|(row, _)| row.as_str()),
            Some(rows[0].as_str())
        );
        assert_eq!(
            st.cell_range
                .map(|r| r.row_ids().map(str::to_string).collect::<Vec<_>>()),
            Some(rows.clone())
        );
        assert_eq!(
            v.edgeless
                .authoring
                .editing_spatial_block()
                .map(|(id, _)| id),
            Some(note_id)
        );
    });
}

#[test]
fn table_drag_guards_escape_hit_box_frozen_scroll_group_change_and_any_cell() {
    // Escape during a fill drag clears the fill preview, writes nothing, and keeps focus.
    // The 24 x 24 px fill handle target stays draggable on its edge.
    let grid = Grid::open();
    grid.select_cell("r1", "amount");
    let before = grid.read();
    let handle_rect = grid.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&grid.db)
            .iter()
            .find(|h| h.kind == Hit::TableFillHandle)
            .expect("fill handle")
            .rect
    });
    assert!(
        handle_rect.w >= 24.0 && handle_rect.h >= 24.0,
        "desktop fill handle target must be at least 24x24: {handle_rect:?}"
    );
    let center = grid.pt(|h| *h == Hit::TableFillHandle);
    // Hit 9 px past center (outside the 10 px visual ring, inside the 24 px target).
    let edge = (center.0 + 9.0, center.1);
    let r2_amt = grid.cell("r2", "amount");
    mouse_down(&grid.input, edge.0, edge.1);
    mouse_move(&grid.input, edge.0, r2_amt.1, true);
    grid.frame();
    assert!(
        grid.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&grid.db)
                .cell_range
                .as_ref()
                .is_some_and(|r| r.is_filling())
        }),
        "edge drag on 24 px target must enter filling preview"
    );
    grid.key("escape", Modifiers::default());
    mouse_up(&grid.input, edge.0, r2_amt.1);
    grid.frame();
    assert_eq!(
        grid.read().cells,
        before.cells,
        "Escape cancels with zero write"
    );
    assert!(
        grid.update(|v, _, _| {
            let st = v.flow.database_state.state_for(&grid.db);
            st.focused_cell == Some(("r1".into(), "amount".into())) && st.cell_range.is_none()
        }),
        "Escape clears fill preview and keeps starting cell focused"
    );
    // Subsequent drag from the handle edge succeeds in one undo step.
    grid.drag(edge, (edge.0, r2_amt.1));
    assert_eq!(
        cell(&grid.read(), "r2", "amount"),
        cell(&before, "r1", "amount"),
        "next fill drag after Escape must commit"
    );
    grid.key("z", undo_modifiers());

    // Dragging from a `created-time` cell starts an area selection.
    grid.update(|v, _, cx| {
        v.overlays.set_code_scroll_x(&grid.db, 160.0);
        cx.notify();
    });
    let created_col =
        grid.pt(|h| matches!(h, Hit::OpenColumnMenu { column_id } if column_id == "c-created"));
    let r1_amt = grid.cell("r1", "amount");
    let r2_amt = grid.cell("r2", "amount");
    grid.drag((created_col.0, r1_amt.1), r2_amt);
    let (focus, rows, columns, _) = grid.selection();
    assert_eq!(focus, Some(("r1".into(), "c-created".into())));
    assert_eq!(rows, ["r1", "r2"]);
    assert_eq!(
        columns,
        ["amount", "c-created", "c-due", "c-note", "c-prog"]
    );

    // A concurrent group move mid-drag cancels the fill without writing into the old group.
    let (mut doc, db) = drag_fixture();
    {
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let group_by = blocksuite_playground_doc::read::DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "c-status".into(),
            name: "select".into(),
            sort: None,
            hide_empty: None,
        };
        page.set_database_view_group_by(&db, "v-table", Some(group_by), 30)
            .unwrap();
        page.set_database_cell_value(
            &db,
            "r2",
            "c-status",
            DatabaseCellSpec::Text("opt-todo".into()),
            31,
        )
        .unwrap();
        page.stop_capturing().unwrap();
    }
    let grouped = Grid::open_with(doc, db, PlaygroundOptions::default());
    grouped.select_cell("r1", "amount");
    let before_g = grouped.read();
    let g_handle = grouped.pt(|h| *h == Hit::TableFillHandle);
    let g_r2 = grouped.cell("r2", "amount");
    mouse_down(&grouped.input, g_handle.0, g_handle.1);
    mouse_move(&grouped.input, g_handle.0, g_r2.1, true);
    grouped.frame();
    // Simulate a collaborator moving `r1` out of its group before release.
    grouped.update(|v, _, cx| {
        let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.set_database_cell_value(&grouped.db, "r1", "c-status", DatabaseCellSpec::Null, 40)
            .unwrap();
        v.refresh_document();
        cx.notify();
    });
    mouse_up(&grouped.input, g_handle.0, g_r2.1);
    grouped.frame();
    assert_eq!(
        cell(&grouped.read(), "r2", "amount"),
        cell(&before_g, "r2", "amount"),
        "concurrent group move must cancel fill without writing to old group"
    );

    // Showcase Table: checkbox drag vs click, plus horizontal scroll with a frozen Title column.
    let state = seed_showcase_doc().unwrap();
    let sc = Grid::open_with(
        state,
        "showcase-database".into(),
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
    );
    // Scroll page down so the showcase database is in view, then scroll the table sideways.
    let scroll_y = sc.update(|v, _, _| {
        v.flow_layout()
            .and_then(|l| l.block(&sc.db).map(|b| b.rect().y))
            .unwrap_or(0.0)
    });
    sc.update(|v, _, cx| {
        v.scroll_y = (scroll_y - 120.0).max(0.0);
        cx.notify();
    });
    sc.frame();
    // Dragging >2 px from a checkbox cell selects an area without toggling it.
    // Clicking (<=2 px) toggles the checkbox on release.
    let (cb_pt, cb_row, cb_col) = sc.update(|v, w, _| {
        let hit = v
            .flow
            .database_hits(&sc.db)
            .iter()
            .find_map(|h| match &h.kind {
                blocksuite_editor::database::DatabaseHitKind::ToggleCheckbox {
                    row_id,
                    column_id,
                    ..
                } => Some((h.rect, h.scrolls_x, row_id.clone(), column_id.clone())),
                _ => None,
            })
            .expect("showcase checkbox");
        let sr = v
            .database_local_rect_to_screen(&sc.db, hit.0, hit.1, w)
            .unwrap();
        ((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5), hit.2, hit.3)
    });
    let cb_before = cell(&sc.read(), &cb_row, &cb_col);
    sc.drag(cb_pt, (cb_pt.0, cb_pt.1 + 48.0));
    assert_eq!(
        cell(&sc.read(), &cb_row, &cb_col),
        cb_before,
        "dragging from checkbox must not toggle it"
    );
    assert!(
        sc.selection().1.len() >= 2,
        "dragging from checkbox must select multiple rows"
    );
    mouse_down(&sc.input, cb_pt.0, cb_pt.1);
    mouse_up(&sc.input, cb_pt.0, cb_pt.1);
    sc.frame();
    assert_ne!(
        cell(&sc.read(), &cb_row, &cb_col),
        cb_before,
        "clicking checkbox without drag must toggle on release"
    );

    // Narrow viewport activates the frozen Title column; scroll sideways by 80 px.
    let state2 = seed_showcase_doc().unwrap();
    let (platform, app, win, input) = open_authoring_window(
        640,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state2,
    );
    let frozen = Grid {
        platform,
        app,
        win,
        input,
        db: "showcase-database".into(),
    };
    let fy = frozen.update(|v, _, _| {
        v.flow_layout()
            .and_then(|l| l.block(&frozen.db).map(|b| b.rect().y))
            .unwrap_or(0.0)
    });
    frozen.update(|v, _, cx| {
        v.scroll_y = (fy - 120.0).max(0.0);
        v.overlays.set_code_scroll_x(&frozen.db, 80.0);
        cx.notify();
    });
    frozen.frame();
    let first_rows: Vec<String> = frozen
        .read()
        .rows
        .iter()
        .take(2)
        .map(|r| r.row_id.clone())
        .collect();
    frozen.select_cell(&first_rows[0], "title");
    let handle_scrolls_x = frozen.update(|v, _, _| {
        v.flow
            .database_authoring_hits(&frozen.db)
            .iter()
            .find(|h| h.kind == Hit::TableFillHandle)
            .expect("frozen title fill handle")
            .scrolls_x
    });
    assert!(
        !handle_scrolls_x,
        "frozen title column fill handle must stay unscrolled"
    );
    let fh = frozen.pt(|h| *h == Hit::TableFillHandle);
    let r2_title = frozen.cell(&first_rows[1], "title");
    frozen.drag(fh, (fh.0, r2_title.1));
    assert_eq!(
        title(&frozen.read(), &first_rows[1]),
        title(&frozen.read(), &first_rows[0]),
        "dragging frozen title fill handle under horizontal scroll must fill row 2"
    );
    // Dragging leftward from a scrolled column back into the frozen title column selects `title`.
    let scrolled_col = frozen
        .read()
        .columns
        .iter()
        .find(|c| c.column_type == "date")
        .expect("date column")
        .id
        .clone();
    let due_r1 = frozen.cell(&first_rows[0], &scrolled_col);
    let title_r1 = frozen.cell(&first_rows[0], "title");
    frozen.drag(due_r1, title_r1);
    assert!(
        frozen.selection().2.iter().any(|c| c == "title"),
        "dragging leftward into frozen title column must include title"
    );
}
