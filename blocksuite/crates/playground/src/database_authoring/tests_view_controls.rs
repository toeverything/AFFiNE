//! End-to-end tests of the `Date` picker, Table row selection with batch delete, Table cell
//! keyboard navigation, and the same-cell double click guard.

use std::{collections::BTreeMap, rc::Rc};

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        self, DatabaseAuthoringHitKind, DatabaseViewAction, days_from_civil, local_day_index,
    },
};
use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, DatabaseCellValue, DatabaseData},
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType, json_to_session_value,
    },
    session::PageDocSession,
};
use serde_json::json;
use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, Modifiers, WindowBounds, WindowOptions,
    point, px, size,
};
use y_octo::{Any, SessionReadValue, TypePath, TypeTarget};

use super::tests::{key_event, read_db, screen_pt_for_auth_hit, undo_modifiers};
use crate::{
    HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView, room_client::DocState,
};

const DAY_MS: i64 = 86_400_000;
/// `2026-03-09T12:00:00Z`, the fixed calendar clock of the fixture.
pub(super) const CLOCK_MS: i64 = 1_773_057_600_000;

/// A five-row database with select, date, number, progress, and checkbox columns.
/// It has Table, Kanban, and Calendar views.
fn build_controls_doc(kanban_group_properties: Option<serde_json::Value>) -> (DocState, String) {
    let mut doc = DocState::new("db-view-controls", 91).expect("doc");
    doc.workspace.initialize_meta().unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "View controls", 1_773_000_000_000)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "p-root",
        BlockSpec::Page {
            title: "View controls".into(),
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
    let db_id = "db-controls".to_string();
    let base_day = CLOCK_MS.div_euclid(DAY_MS);
    let rows = [
        ("r1", "Card One", "opt-todo", 0, Some(3.0), 20),
        ("r2", "Card Two", "opt-todo", 3 * DAY_MS, Some(5.0), 45),
        (
            "r3",
            "Card Three",
            "opt-todo",
            4 * DAY_MS + 34_200_000,
            None,
            60,
        ),
        ("r4", "Card Four", "opt-doing", 6 * DAY_MS, Some(8.0), 80),
        ("r5", "Card Five", "opt-doing", 8 * DAY_MS, Some(1.5), 100),
    ];
    let mut cells = BTreeMap::new();
    for (rid, _, status, start, est, progress) in rows {
        let mut row = BTreeMap::from([
            (
                "col-status".to_string(),
                DatabaseCellSpec::Text(status.into()),
            ),
            (
                "col-start".to_string(),
                DatabaseCellSpec::Integer(base_day * DAY_MS + start),
            ),
            ("col-prog".to_string(), DatabaseCellSpec::Integer(progress)),
            (
                "col-done".to_string(),
                DatabaseCellSpec::Bool(matches!(rid, "r1" | "r4")),
            ),
        ]);
        if let Some(est) = est {
            row.insert("col-est".into(), DatabaseCellSpec::Number(est));
        }
        cells.insert(rid.to_string(), row);
    }
    let column = |id: &str, ty: &str, name: &str, data| DatabaseColumnSpec {
        id: id.into(),
        column_type: ty.into(),
        name: name.into(),
        data,
    };
    let view = |id: &str, mode: &str, raw| DatabaseViewSpec {
        id: id.into(),
        name: mode.into(),
        mode: mode.into(),
        raw,
    };
    let mut kanban = json!({
        "groupBy": { "type": "groupBy", "columnId": "col-status", "name": "select" },
        "columns": [{ "id": "title" }, { "id": "col-est" }]
    });
    if let Some(properties) = kanban_group_properties {
        kanban["groupProperties"] = properties;
    }
    page.add_block(
        &db_id,
        BlockSpec::Database(DatabaseSpec {
            title: "Sprint".into(),
            columns: vec![
                column("title", "title", "Title", json!({})),
                column(
                    "col-status",
                    "select",
                    "Status",
                    json!({ "options": [
                        { "id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                        { "id": "opt-doing", "value": "Doing", "color": "var(--affine-tag-orange)" },
                        { "id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)" }
                    ] }),
                ),
                column("col-start", "date", "Start", json!({})),
                column("col-est", "number", "Estimate", json!({})),
                column("col-prog", "progress", "Progress", json!({})),
                column("col-done", "checkbox", "Done", json!({})),
            ],
            views: vec![
                view(
                    "v-table",
                    "table",
                    json!({ "columns": [
                        { "id": "title", "width": 180 },
                        { "id": "col-status", "width": 110 },
                        { "id": "col-start", "width": 130 },
                        { "id": "col-est", "width": 100 },
                        { "id": "col-prog", "width": 130 },
                        { "id": "col-done", "width": 80 }
                    ] }),
                ),
                view("v-kanban", "kanban", kanban),
                view("v-cal", "calendar", json!({ "date": { "startColumnId": "col-start" } })),
            ],
            cells,
        }),
        Some("p-note"),
        None,
        3,
    )
    .unwrap();
    for (idx, (rid, title, ..)) in rows.into_iter().enumerate() {
        page.add_block(
            rid,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: title.into(),
            },
            Some(&db_id),
            None,
            4 + idx as u64,
        )
        .unwrap();
    }
    page.stop_capturing().unwrap();
    (doc, db_id)
}

/// A headless desktop window on [`build_controls_doc`] with a fixed calendar clock.
pub(super) struct Fixture {
    pub platform: Rc<HeadlessPlatform>,
    pub app: ui::ApplicationHandle,
    pub win: ui::WindowHandle<PlaygroundView>,
    pub hw: ui::HeadlessWindow,
    pub db: String,
}

impl Fixture {
    pub(super) fn open(theme: PlaygroundTheme) -> Self {
        Self::open_with_kanban_groups(theme, None)
    }

    pub(super) fn open_with_kanban_groups(
        theme: PlaygroundTheme,
        kanban_group_properties: Option<serde_json::Value>,
    ) -> Self {
        let platform = HeadlessPlatform::new(1280, 900, 1.0);
        let (doc, db) = build_controls_doc(kanban_group_properties);
        let cell = Rc::new(std::cell::RefCell::new(None));
        let out = cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let _ = crate::register_bundled_fonts(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(900.0)),
                ))),
                ..WindowOptions::default()
            };
            let handle = cx
                .open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut v = PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme,
                                ..Default::default()
                            },
                            cx,
                        );
                        v.set_calendar_clock(Some(Rc::new(|| (CLOCK_MS, 0))));
                        v.set_document(doc, cx);
                        v
                    })
                })
                .unwrap();
            *out.borrow_mut() = Some(handle);
        });
        let win = cell.borrow_mut().take().expect("window");
        let hw = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let fixture = Self {
            platform,
            app,
            win,
            hw,
            db,
        };
        fixture.tick();
        fixture
    }

    pub(super) fn tick(&self) {
        self.platform.run_until_parked();
        self.hw.request_frame();
        self.platform.run_until_parked();
    }

    pub(super) fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        let out = self.app.update(|cx| self.win.update(cx, f)).unwrap();
        self.tick();
        out
    }

    pub(super) fn db(&self) -> DatabaseData {
        let db = self.db.clone();
        self.update(|v, _, _| read_db(v, &db))
    }

    /// Click the center of the first authoring hit (popover first) that matches `pred`.
    pub(super) fn click(&self, pred: impl Fn(&DatabaseAuthoringHitKind) -> bool) {
        let db = self.db.clone();
        let pt = self.update(|v, w, _| screen_pt_for_auth_hit(v, w, &db, pred));
        self.hw.simulate_click(pt);
        self.tick();
    }

    pub(super) fn view_action(&self, action: DatabaseViewAction) {
        self.click(|k| *k == DatabaseAuthoringHitKind::View(action.clone()));
    }

    pub(super) fn key(&self, key: &str, modifiers: Modifiers) {
        let event = key_event(key, None, modifiers);
        self.update(|v, w, cx| v.editor_key_down(&event, w, cx));
    }

    pub(super) fn undo(&self) {
        self.key("z", undo_modifiers());
    }

    pub(super) fn type_text(&self, text: &str) {
        self.update(|v, w, cx| {
            v.database_authoring_input_edit(w, cx, |a| a.input.replace(None, text))
        });
    }

    /// Switch the database to view `view_id`.
    pub(super) fn switch_view(&self, view_id: &str) {
        let db = self.db.clone();
        self.update(|v, _, cx| {
            v.flow.database_state.set_active_view(&db, view_id);
            cx.notify();
        });
    }

    /// The block-local rect of the first authoring hit that matches `pred`.
    pub(super) fn hit_rect(&self, pred: impl Fn(&DatabaseAuthoringHitKind) -> bool) -> FlowRect {
        let db = self.db.clone();
        self.update(|v, _, _| {
            v.flow
                .database_authoring_hits(&db)
                .iter()
                .find(|h| pred(&h.kind))
                .expect("authoring hit")
                .rect
        })
    }

    /// Write `props` as the `groupProperties` of view `view_id` in one undo step.
    pub(super) fn set_group_properties(&self, view_id: &str, props: serde_json::Value) {
        let db = self.db.clone();
        self.update(|v, _, cx| {
            let page = v.page_mut().unwrap();
            page.structural_edit(21, |page: &mut PageDocSession| -> DocResult<()> {
                let views = TypeTarget::Path(TypePath::root("blocks").key(&db).key("prop:views"));
                for item in page.inner().read_array(&views)? {
                    let SessionReadValue::Map(id) = item else {
                        continue;
                    };
                    let view = TypeTarget::Identity(id);
                    if matches!(
                        page.inner().get_map_value(&view, "id")?,
                        Some(SessionReadValue::Any(Any::String(ref id))) if id == view_id
                    ) {
                        let value = json_to_session_value(&props);
                        page.inner_mut()
                            .map_set(&view, "groupProperties".into(), value)?;
                    }
                }
                Ok(())
            })
            .unwrap();
            page.stop_capturing().unwrap();
            v.refresh_document();
            cx.notify();
        });
    }

    /// The database as a fresh replica reads it from the V1 update of the page.
    pub(super) fn reopened_db(&self) -> DatabaseData {
        let db = self.db.clone();
        let v1 = self.update(|v, _, _| v.page().unwrap().encode_update_v1().unwrap());
        let mut replica = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
        replica.apply_remote_update_v1(&v1).unwrap();
        let snap = replica.read_page_snapshot().unwrap();
        match &snap.block(&db).expect("database").content {
            BlockContent::Database(data) => data.clone(),
            _ => panic!("expected database"),
        }
    }
}

fn start_of(db: &DatabaseData, row: &str) -> Option<i64> {
    db.cells
        .get(&(row.to_string(), "col-start".to_string()))
        .and_then(DatabaseCellValue::as_i64)
}

fn edit_cell(row: &str, col: &str) -> impl Fn(&DatabaseAuthoringHitKind) -> bool {
    let (row, col) = (row.to_string(), col.to_string());
    move |k| matches!(k, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if *row_id == row && *column_id == col)
}

#[test]
fn date_picker_quick_selects_month_and_year_without_editing_the_cell() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let original = start_of(&f.db(), "r3");
    f.click(edit_cell("r3", "col-start"));
    f.view_action(DatabaseViewAction::DatePickerToggleMonths);
    f.view_action(DatabaseViewAction::DatePickerChoose {
        year: 2026,
        month: Some(8),
    });
    f.view_action(DatabaseViewAction::DatePickerToggleYears);
    f.view_action(DatabaseViewAction::DatePickerStepMonth { delta: 1 });
    f.view_action(DatabaseViewAction::DatePickerChoose {
        year: 2033,
        month: None,
    });

    f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let (_, overlay) = v.database_popover_overlay(&layout, w).expect("day grid");
        let expected_day = days_from_civil(2033, 8, 15);
        assert!(overlay.hits.iter().any(|hit| {
            hit.kind
                == DatabaseAuthoringHitKind::View(DatabaseViewAction::DatePickerPick {
                    day_index: expected_day,
                })
        }));
    });
    assert_eq!(start_of(&f.db(), "r3"), original);
}

#[test]
fn date_picker_pages_months_picks_and_clears_with_reopen_and_single_undo() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let original = start_of(&f.db(), "r3").expect("r3 start");
    let time_of_day = original.rem_euclid(DAY_MS);
    assert_eq!(time_of_day, 34_200_000, "r3 starts at 09:30");

    let db = f.db.clone();
    let date_ink = || {
        let cell = f.hit_rect(edit_cell("r3", "col-start"));
        f.update(|v, w, _| {
            let rect = v.database_local_rect_to_screen(&db, cell, true, w).unwrap();
            let frame = w.render_to_image().unwrap();
            image::imageops::crop_imm(
                &frame,
                rect.x as u32 + 8,
                rect.y as u32 + 4,
                rect.w as u32 - 16,
                rect.h as u32 - 8,
            )
            .to_image()
            .pixels()
            .map(|p| p[0] < 150 && p[1] < 150 && p[2] < 150)
            .collect::<Vec<_>>()
        })
    };
    let original_ink = date_ink();
    assert!(original_ink.iter().any(|ink| *ink));

    // A Date cell opens the month grid of its value.
    f.click(edit_cell("r3", "col-start"));
    let picks = f.update(|v, w, _| {
        assert!(v.database_input.is_none(), "the picker owns Date editing");
        let layout = v.flow_layout().unwrap();
        let (_, overlay) = v.database_popover_overlay(&layout, w).expect("date picker");
        overlay
            .hits
            .iter()
            .filter(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::View(DatabaseViewAction::DatePickerPick { .. })
                )
            })
            .count()
    });
    assert_eq!(picks, 42, "a 7 × 6 day grid");

    // 2. Today commits the current day from a different month and preserves 09:30.
    f.view_action(DatabaseViewAction::DatePickerStepMonth { delta: 1 });
    let month = |f: &Fixture| {
        f.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&db)
                .authoring
                .date_picker_month
        })
    };
    assert_eq!(month(&f), Some((2026, 4)));
    f.view_action(DatabaseViewAction::DatePickerToday);
    let today = days_from_civil(2026, 3, 9) * DAY_MS + time_of_day;
    assert_eq!(start_of(&f.db(), "r3"), Some(today));
    assert_eq!(start_of(&f.reopened_db(), "r3"), Some(today));
    assert_eq!(month(&f), Some((2026, 3)));
    f.key("escape", Modifiers::default());
    f.undo();
    assert_eq!(start_of(&f.db(), "r3"), Some(original));

    // 3. Reopening uses the stored day. Picking April 15 also keeps 09:30.
    f.click(edit_cell("r3", "col-start"));
    f.view_action(DatabaseViewAction::DatePickerStepMonth { delta: 1 });
    let april_15 = days_from_civil(2026, 4, 15);
    f.view_action(DatabaseViewAction::DatePickerPick {
        day_index: april_15,
    });
    let picked = start_of(&f.db(), "r3");
    assert_eq!(picked, Some(april_15 * DAY_MS + time_of_day));
    f.update(|v, _, _| {
        let st = v.flow.database_state.state_for(&db);
        assert!(
            st.authoring.active_cell.is_none(),
            "a pick closes the picker"
        );
        assert_eq!(st.focused_cell, Some(("r3".into(), "col-start".into())));
    });
    assert_eq!(
        start_of(&f.reopened_db(), "r3"),
        picked,
        "V1 reopen keeps the pick"
    );
    let picked_ink = date_ink();
    assert!(picked_ink.iter().any(|ink| *ink));
    assert_ne!(picked_ink, original_ink);
    let state_vector = || f.update(|v, _, _| v.page().unwrap().encode_state_vector_v1().unwrap());
    let after_pick = state_vector();
    f.click(edit_cell("r3", "col-start"));
    f.key("escape", Modifiers::default());
    assert_eq!(state_vector(), after_pick);
    assert_eq!(date_ink(), picked_ink);
    f.undo();
    assert_eq!(
        start_of(&f.db(), "r3"),
        Some(original),
        "one undo restores the day"
    );

    assert_eq!(date_ink(), original_ink);

    // 4. Clear empties the cell; one undo restores it.
    f.click(edit_cell("r3", "col-start"));
    f.view_action(DatabaseViewAction::DatePickerClear);
    assert_eq!(start_of(&f.db(), "r3"), None);
    assert_eq!(start_of(&f.reopened_db(), "r3"), None);
    f.undo();
    assert_eq!(start_of(&f.db(), "r3"), Some(original));

    // 5. An empty cell picks local midnight of the day; `Escape` closes without a write.
    f.click(edit_cell("r3", "col-start"));
    f.key("escape", Modifiers::default());
    assert_eq!(
        f.update(|v, _, _| v
            .flow
            .database_state
            .state_for(&db)
            .authoring
            .active_cell
            .is_none()),
        true
    );
    assert_eq!(start_of(&f.db(), "r3"), Some(original));
    assert_eq!(
        local_day_index(CLOCK_MS, &|_| 0),
        days_from_civil(2026, 3, 9)
    );
}

#[test]
fn table_row_selection_batch_delete_navigation_and_same_cell_double_click() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let ids = |f: &Fixture| {
        f.db()
            .rows
            .iter()
            .map(|r| r.row_id.clone())
            .collect::<Vec<_>>()
    };
    let selected = |f: &Fixture| {
        f.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&db)
                .selected_rows
                .into_iter()
                .collect::<Vec<_>>()
        })
    };
    let select = |row: &str| DatabaseViewAction::ToggleRowSelected { row_id: row.into() };

    // 1. Row checkboxes; `Backspace` deletes the checked rows in one undo step.
    f.view_action(select("r2"));
    f.view_action(select("r4"));
    assert_eq!(selected(&f), ["r2", "r4"]);
    let before = f.db();
    f.key("backspace", Modifiers::default());
    assert_eq!(ids(&f), ["r1", "r3", "r5"]);
    assert!(selected(&f).is_empty());
    f.undo();
    let restored = f.db();
    assert_eq!(ids(&f), ["r1", "r2", "r3", "r4", "r5"]);
    assert_eq!(
        restored.cells, before.cells,
        "one undo restores every deleted cell"
    );

    // 2. Select-all toggles all visible rows; the selection bar `Delete` deletes them as one step.
    let all = |k: &DatabaseAuthoringHitKind| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleAllRowsSelected { .. })
        )
    };
    f.click(all);
    assert_eq!(selected(&f).len(), 5);
    f.click(all);
    assert!(selected(&f).is_empty());
    f.view_action(select("r1"));
    f.view_action(select("r5"));
    f.click(|k| {
        matches!(
            k,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteSelectedRows { .. })
        )
    });
    assert_eq!(ids(&f), ["r2", "r3", "r4"]);
    f.undo();
    assert_eq!(ids(&f), ["r1", "r2", "r3", "r4", "r5"]);

    // 3. Arrow and `Tab` keys move the focused cell; `Enter` edits it.
    f.click(edit_cell("r1", "title"));
    f.key("escape", Modifiers::default());
    let focus = |f: &Fixture| f.update(|v, _, _| v.flow.database_state.state_for(&db).focused_cell);
    assert_eq!(focus(&f), Some(("r1".into(), "title".into())));
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    // (key, modifiers, focused row, focused column)
    for (key, modifiers, row, col) in [
        ("right", Modifiers::default(), "r1", "col-status"),
        ("down", Modifiers::default(), "r2", "col-status"),
        ("tab", Modifiers::default(), "r2", "col-start"),
        ("tab", Modifiers::default(), "r2", "col-est"),
        ("tab", Modifiers::default(), "r2", "col-prog"),
        ("tab", Modifiers::default(), "r2", "col-done"),
        ("tab", Modifiers::default(), "r3", "title"),
        ("tab", shift, "r2", "col-done"),
        ("left", Modifiers::default(), "r2", "col-prog"),
        ("left", Modifiers::default(), "r2", "col-est"),
        ("up", Modifiers::default(), "r1", "col-est"),
        ("up", Modifiers::default(), "r1", "col-est"),
    ] {
        f.key(key, modifiers);
        assert_eq!(
            focus(&f),
            Some((row.into(), col.into())),
            "{key} {modifiers:?}"
        );
    }
    f.key("enter", Modifiers::default());
    f.update(|v, _, _| {
        let ed = v
            .flow
            .database_state
            .state_for(&db)
            .authoring
            .active_cell
            .expect("editor");
        assert_eq!((ed.row_id.as_str(), ed.col_type.as_str()), ("r1", "number"));
    });
    f.key("escape", Modifiers::default());
    f.key("escape", Modifiers::default());
    assert_eq!(focus(&f), None, "`Escape` drops the focus");

    // 4. A second press counts as a double click only on the cell of the first press.
    f.switch_view("v-cal");
    let event = |row: &'static str| {
        f.hit_rect(move |k| matches!(k, DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. } if row_id == row))
    };
    let (r1, r2) = (event("r1"), event("r2"));
    let press = |rect: FlowRect, count: usize| {
        let db = db.clone();
        f.update(move |v, w, cx| {
            v.try_click_database_authoring(
                &db,
                rect.x + rect.w * 0.5,
                rect.y + rect.h * 0.5,
                count,
                Some(w),
                cx,
            );
            v.database_drag = None;
            v.close_database_record_sheet(cx);
        });
    };
    let inline_row = |f: &Fixture| {
        f.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&db)
                .authoring
                .active_cell
                .map(|ed| ed.row_id)
        })
    };
    press(r1, 1);
    press(r2, 2);
    assert_eq!(
        inline_row(&f),
        None,
        "a fast press on another event is no double click"
    );
    press(r2, 2);
    assert_eq!(
        inline_row(&f).as_deref(),
        Some("r2"),
        "a double click on one event edits it"
    );
}

#[test]
fn group_by_remove_grouping_allowed_for_table_and_hidden_guarded_for_kanban() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let dispatch_group = |f: &Fixture, column_id: Option<String>, now_ms: u64| {
        f.update(|v, _, cx| {
            let data = v.database_data(&db).unwrap().clone();
            let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let hit = database::DatabaseAuthoringHit {
                rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
                kind: DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id },
                scrolls_x: false,
            };
            let res = database::handle_authoring_hit(
                page,
                &mut v.flow.database_state,
                &db,
                &data,
                &hit,
                &|_| 0,
                &std::collections::BTreeMap::new(),
                now_ms,
            )
            .unwrap();
            v.refresh_document();
            cx.notify();
            res
        })
    };

    // 1. Table view: group by `col-done`, verify `Remove Grouping` is shown and removes in 1 undo.
    assert!(dispatch_group(&f, Some("col-done".into()), 100).doc_mutated);
    assert!(f.db().views[0].group_by.is_some());

    f.update(|v, w, cx| {
        v.flow.database_state.authoring_mut(&db).toolbar_panel =
            Some(database::ActiveToolbarPanel::GroupBy);
        cx.notify();
        let layout = v.flow_layout().unwrap();
        let (_, ov) = v
            .database_popover_overlay(&layout, w)
            .expect("table group_by");
        let hit = ov
            .hits
            .iter()
            .find(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id: None }
                )
            })
            .expect("grouped Table must show Remove Grouping");
        assert!(v.try_click_database_popover(
            hit.rect.x + hit.rect.w * 0.5,
            hit.rect.y + hit.rect.h * 0.5,
            w,
            cx,
        ));
    });
    assert!(f.db().views[0].group_by.is_none());
    f.undo();
    assert!(f.db().views[0].group_by.is_some());

    // 2. Kanban view: `Group by` panel hides `Remove Grouping` and direct removal is a no-op.
    f.update(|v, _, cx| v.set_database_active_view(&db, "v-kanban", cx));
    let before = f
        .db()
        .views
        .iter()
        .find(|view| view.id == "v-kanban")
        .and_then(|view| view.group_by.clone());
    assert!(before.is_some());

    f.update(|v, w, cx| {
        v.flow.database_state.authoring_mut(&db).toolbar_panel =
            Some(database::ActiveToolbarPanel::GroupBy);
        cx.notify();
        let layout = v.flow_layout().unwrap();
        let (_, ov) = v
            .database_popover_overlay(&layout, w)
            .expect("kanban group_by");
        assert!(
            !ov.hits.iter().any(|h| matches!(
                h.kind,
                DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id: None }
            )),
            "Kanban Group by must hide Remove Grouping"
        );
    });
    let sv_before = f.update(|v, _, _| v.page().unwrap().encode_state_vector_v1().unwrap());
    for (i, bad) in [None, Some("missing-col"), Some("title"), Some("col-note")]
        .into_iter()
        .enumerate()
    {
        let res = dispatch_group(&f, bad.map(str::to_owned), 120 + i as u64);
        assert!(res.handled && !res.doc_mutated, "bad Kanban group {bad:?}");
    }
    let sv_after = f.update(|v, _, _| v.page().unwrap().encode_state_vector_v1().unwrap());
    assert_eq!(sv_after, sv_before);
    let after = f
        .db()
        .views
        .iter()
        .find(|view| view.id == "v-kanban")
        .and_then(|view| view.group_by.clone());
    assert_eq!(after, before);
}
