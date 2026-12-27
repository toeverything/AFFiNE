//! Phone Calendar agenda creation, write gates, undo, and offscreen evidence.

use std::time::Duration;

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
    session::PageDocSession,
};
use serde_json::json;
use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point, px};

use crate::{
    DocState, FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    database::{DatabaseAuthoringHitKind, DatabaseHitKind},
};

use super::{tests::MobileSession, tests_touch_ux::encode_page_bytes};

pub(super) const CALENDAR_DB: &str = "calendar-db";
const NOV_1_2026: i64 = 20_758;
pub(super) const DEC_12_2026: i64 = 20_799;
pub(super) const DEC_15_2026: i64 = 20_802;
const JAN_1_2027: i64 = 20_819;
const JAN_5_2027: i64 = 20_823;
pub(super) const TOKYO_OFFSET: i32 = 540;
pub(super) const DAY_MS: i64 = 86_400_000;

pub(super) fn open_calendar_agenda(
    form_factor: FormFactor,
    mapping: Option<&str>,
    existing_row: bool,
) -> MobileSession {
    open_calendar_agenda_with_title(form_factor, mapping, existing_row, Some(("title", "title")))
}

fn open_calendar_agenda_with_title(
    form_factor: FormFactor,
    mapping: Option<&str>,
    existing_row: bool,
    title_column: Option<(&str, &str)>,
) -> MobileSession {
    let s = MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            edgeless_readonly: false,
            ..PlaygroundOptions::for_form_factor(form_factor)
        },
    );
    let mut doc = DocState::new("calendar-agenda", 42).unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Planning", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Planning".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note {
            xywh: Some("[0,0,320,550]".into()),
        },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    let spec = DatabaseSpec {
        title: "Calendar".into(),
        columns: title_column
            .into_iter()
            .map(|(id, kind)| (id, kind, "Title"))
            .chain([
                ("start", "date", "Start"),
                ("done", "checkbox", "Done"),
                ("duplicate", "checkbox", "Duplicate"),
                ("nested", "checkbox", "Nested"),
            ])
            .map(|(id, column_type, name)| DatabaseColumnSpec {
                id: id.into(),
                column_type: column_type.into(),
                name: name.into(),
                data: json!({}),
            })
            .collect(),
        views: vec![DatabaseViewSpec {
            id: "calendar".into(),
            name: "Calendar View".into(),
            mode: "calendar".into(),
            raw: json!({
                "date": { "startColumnId": mapping },
                "filter": {
                    "type": "group", "op": "and", "conditions": [
                        { "type": "filter", "left": { "name": "done" }, "function": "isChecked", "args": [] },
                        { "type": "filter", "left": { "name": "start" }, "function": "after",
                          "args": [{ "value": (DEC_15_2026 - 1) * DAY_MS - i64::from(TOKYO_OFFSET) * 60_000 }] },
                        { "type": "group", "op": "or", "conditions": [
                            { "type": "filter", "left": { "name": "nested" }, "function": "isUnchecked", "args": [] }
                        ]},
                        { "type": "filter", "left": { "name": "duplicate" }, "function": "isUnchecked", "args": [] },
                        { "type": "filter", "left": { "name": "duplicate" }, "function": "isUnchecked", "args": [] }
                    ]
                }
            }),
        }],
        ..DatabaseSpec::default()
    };
    page.add_block(
        CALENDAR_DB,
        BlockSpec::Database(spec),
        Some("note"),
        None,
        3,
    )
    .unwrap();
    if existing_row {
        page.add_database_row_with_cells(
            CALENDAR_DB,
            "original",
            "Existing event",
            vec![
                (
                    "start".into(),
                    DatabaseCellSpec::Integer(DEC_15_2026 * DAY_MS),
                ),
                ("done".into(), DatabaseCellSpec::Bool(true)),
            ],
            4,
        )
        .unwrap();
    }
    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, cx| {
                let dec_12_local = DEC_12_2026 * DAY_MS - 7 * 3_600_000;
                view.set_calendar_clock(Some(std::rc::Rc::new(move || {
                    (dec_12_local, TOKYO_OFFSET)
                })));
                view.set_calendar_offset_at(|_| TOKYO_OFFSET, cx);
                view.set_document(doc, cx);
                view.set_database_mobile_readonly(false, cx);
            })
            .unwrap();
    });
    s.frame();
    s
}

fn tap_calendar_agenda(s: &MobileSession, predicate: impl Fn(&DatabaseHitKind) -> bool) {
    let position = s.app.update(|cx| {
        s.window
            .update(cx, |view, window, _| {
                let hit = view
                    .database_hits(CALENDAR_DB)
                    .iter()
                    .find(|hit| predicate(&hit.kind))
                    .unwrap();
                let bounds = view
                    .database_local_rect_to_screen(CALENDAR_DB, hit.rect, hit.scrolls_x, window)
                    .unwrap();
                point(px(bounds.x + bounds.w / 2.0), px(bounds.y + bounds.h / 2.0))
            })
            .unwrap()
    });
    s.platform.advance_clock(Duration::from_millis(400));
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        s.headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(1),
            phase,
            position,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
    }
    s.platform.run_until_parked();
    s.frame();
}

pub(super) fn save_calendar_agenda_evidence(s: &MobileSession, name: &str) {
    if let Ok(out_dir) = std::env::var("CALENDAR_AGENDA_EVIDENCE_DIR") {
        let out = std::path::Path::new(&out_dir);
        std::fs::create_dir_all(out).unwrap();
        let image = s.app.update(|cx| {
            s.window
                .update(cx, |_, window, _| window.render_to_image().unwrap())
                .unwrap()
        });
        image.save(out.join(name)).unwrap();
    }
}

#[test]
fn phone_calendar_agenda_navigation_uses_first_day_and_today_without_writes() {
    use DatabaseHitKind::{CalendarNextMonth, CalendarPrevMonth, CalendarSelectDay, CalendarToday};

    let s = open_calendar_agenda(FormFactor::Phone, Some("start"), true);
    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, cx| {
                view.edit_page(cx, |page| {
                    page.set_database_cell_value(
                        CALENDAR_DB,
                        "original",
                        "start",
                        DatabaseCellSpec::Integer(JAN_5_2027 * DAY_MS),
                        10,
                    )
                })
                .unwrap();
            })
            .unwrap();
    });
    s.frame();
    let before = encode_page_bytes(&s);
    let local_commits = s.view(|view| view.local_commits());
    let observe = || {
        s.view(|view| {
            let mut day = None;
            let mut records = 0;
            for hit in view.database_hits(CALENDAR_DB) {
                match hit.kind {
                    DatabaseHitKind::CalendarNewRow { day_index, .. } => day = Some(day_index),
                    DatabaseHitKind::OpenRecord { .. } => records += 1,
                    _ => {}
                }
            }
            (day, records)
        })
    };
    let select = |date| {
        tap_calendar_agenda(
            &s,
            |kind| matches!(kind, CalendarSelectDay { day_index } if *day_index == date),
        );
    };
    let initial = observe();
    select(DEC_15_2026);
    let december = observe();
    tap_calendar_agenda(&s, |kind| matches!(kind, CalendarNextMonth));
    let january = observe();
    save_calendar_agenda_evidence(&s, "calendar-next.png");
    select(JAN_5_2027);
    let january_manual = observe();
    tap_calendar_agenda(&s, |kind| matches!(kind, CalendarToday));
    let today = observe();
    save_calendar_agenda_evidence(&s, "calendar-today.png");
    select(DEC_15_2026);
    tap_calendar_agenda(&s, |kind| matches!(kind, CalendarPrevMonth));
    let november = observe();
    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, _| {
                let dec_15_local = DEC_15_2026 * DAY_MS - 7 * 3_600_000;
                view.set_calendar_clock(Some(std::rc::Rc::new(move || {
                    (dec_15_local, TOKYO_OFFSET)
                })));
            })
            .unwrap();
    });
    tap_calendar_agenda(&s, |kind| matches!(kind, CalendarToday));
    let later_today = observe();

    assert_eq!(initial, (Some(DEC_12_2026), 0));
    assert_eq!(december, (Some(DEC_15_2026), 0));
    assert_eq!(january, (Some(JAN_1_2027), 0));
    assert_eq!(january_manual, (Some(JAN_5_2027), 1));
    assert_eq!(today, (Some(DEC_12_2026), 0));
    assert_eq!(november, (Some(NOV_1_2026), 0));
    assert_eq!(later_today, (Some(DEC_15_2026), 0));
    assert_eq!(encode_page_bytes(&s), before);
    assert_eq!(s.view(|view| view.local_commits()), local_commits);
}

#[test]
fn phone_calendar_agenda_uses_implicit_title_only_without_an_explicit_default() {
    use blocksuite_playground_doc::read::DatabaseCellValue;

    let title_rule = |name, value| json!({"type":"filter","left":{"name":name},"function":"contains","args":[{"value":value}]});
    for (title_column, rules, expected_title, expected_cell) in [
        (None, vec![title_rule("title", "Release")], "Release", None),
        (
            None,
            vec![title_rule("title", "Release"), title_rule("title", "Plan")],
            "",
            None,
        ),
        (
            Some(("title", "rich-text")),
            vec![title_rule("title", "Release")],
            "",
            Some("Release"),
        ),
        (
            Some(("headline", "title")),
            vec![
                title_rule("headline", "Plan"),
                title_rule("title", "Release"),
            ],
            "Plan",
            None,
        ),
        (
            Some(("headline", "title")),
            vec![title_rule("headline", ""), title_rule("title", "Release")],
            "",
            None,
        ),
    ] {
        let s =
            open_calendar_agenda_with_title(FormFactor::Phone, Some("start"), false, title_column);
        s.app.update(|cx| {
            s.window
                .update(cx, |view, _, cx| {
                    view.edit_page(cx, |page| {
                        page.set_database_view_filter(
                            CALENDAR_DB,
                            "calendar",
                            Some(json!({"type": "group", "op": "and", "conditions": rules})),
                            10,
                        )
                    })
                    .unwrap();
                })
                .unwrap();
        });
        s.frame();
        let commits = s.view(|view| view.local_commits());
        tap_calendar_agenda(&s, |hit| {
            matches!(hit, DatabaseHitKind::CalendarNewRow { .. })
        });
        if title_column.is_none() && rules.len() == 1 {
            save_calendar_agenda_evidence(&s, "calendar-title.png");
        }
        let row_id = s.view(|view| view.database_record_sheet().unwrap().row_id.clone());
        assert_eq!(s.view(|view| view.local_commits()), commits + 1);
        let mut reopened = PageDocSession::new(HOME_PAGE_ID, 721).unwrap();
        reopened
            .apply_remote_update_v1(&encode_page_bytes(&s))
            .unwrap();
        let snapshot = reopened.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(CALENDAR_DB).unwrap().content else {
            panic!("calendar database");
        };
        assert_eq!(data.rows.len(), 1);
        let row = &data.rows[0];
        assert_eq!(row.row_id, row_id);
        assert_eq!(row.title.plain, expected_title);
        assert_eq!(
            data.cell(&row_id, "start").and_then(|cell| cell.as_i64()),
            Some(DEC_12_2026 * DAY_MS - i64::from(TOKYO_OFFSET) * 60_000)
        );
        let title_cell = match data.cell(&row_id, "title") {
            Some(DatabaseCellValue::RichText(text)) => Some(text.plain.as_str()),
            None => None,
            value => panic!("unexpected title cell: {value:?}"),
        };
        assert_eq!(title_cell, expected_cell);
        if title_column.is_none() && rules.len() == 1 {
            assert!(crate::database::eval_database_filter_with_titles(
                data.views[0].filter.as_ref().unwrap(),
                data,
                row,
                &Default::default(),
            ));
        }
    }
}

#[test]
fn phone_calendar_agenda_creates_one_dated_filtered_row_opens_details_and_undoes() {
    for (existing_row, day) in [
        (false, DEC_15_2026),
        (true, DEC_15_2026),
        (true, JAN_5_2027),
    ] {
        let s = open_calendar_agenda(FormFactor::Phone, Some("start"), existing_row);
        let before = encode_page_bytes(&s);
        let before_commits = s.view(|view| view.local_commits());
        if day == JAN_5_2027 {
            tap_calendar_agenda(&s, |k| matches!(k, DatabaseHitKind::CalendarNextMonth));
        }
        tap_calendar_agenda(
            &s,
            |k| matches!(k, DatabaseHitKind::CalendarSelectDay { day_index } if *day_index == day),
        );
        assert_eq!(encode_page_bytes(&s), before);
        assert!(s.view(|v| v.database_record_sheet().is_none()));
        assert_eq!(
            s.view(|v| v
                .database_hits(CALENDAR_DB)
                .iter()
                .filter(|h| matches!(h.kind, DatabaseHitKind::OpenRecord { .. }))
                .count()),
            usize::from(existing_row && day == DEC_15_2026)
        );
        let is_add = |k: &DatabaseHitKind| matches!(k, DatabaseHitKind::CalendarNewRow { day_index, .. } if *day_index == day);
        assert!(s.view(|v| {
            v.database_hits(CALENDAR_DB)
                .iter()
                .any(|h| is_add(&h.kind) && h.rect.w >= 44.0 && h.rect.h >= 44.0)
        }));
        if existing_row && day == DEC_15_2026 {
            save_calendar_agenda_evidence(&s, "calendar-after.png");
        }
        tap_calendar_agenda(&s, is_add);
        let row = s.view(|v| {
            v.database_record_sheet()
                .expect("new record sheet")
                .row_id
                .clone()
        });
        if existing_row && day == DEC_15_2026 {
            save_calendar_agenda_evidence(&s, "calendar-new-record.png");
        }
        assert_eq!(s.view(|view| view.local_commits()), before_commits + 1);

        let saved = encode_page_bytes(&s);
        let mut reopened = PageDocSession::new(HOME_PAGE_ID, 721).unwrap();
        reopened.apply_remote_update_v1(&saved).unwrap();
        let snapshot = reopened.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(CALENDAR_DB).unwrap().content else {
            panic!("calendar database");
        };
        assert_eq!(data.rows.len(), usize::from(existing_row) + 1);
        assert_eq!(data.rows.last().unwrap().row_id, row);
        assert_eq!(
            data.cell(&row, "start").and_then(|cell| cell.as_i64()),
            Some(day * DAY_MS - i64::from(TOKYO_OFFSET) * 60_000)
        );
        assert_eq!(
            data.cell(&row, "done"),
            Some(&blocksuite_playground_doc::read::DatabaseCellValue::Bool(
                true
            ))
        );
        assert!(data.cell(&row, "duplicate").is_none());
        assert!(data.cell(&row, "nested").is_none());
        if existing_row {
            assert_eq!(
                data.cell("original", "start")
                    .and_then(|cell| cell.as_i64()),
                Some(DEC_15_2026 * DAY_MS)
            );
        }

        s.app.update(|cx| {
            s.window
                .update(cx, |view, window, cx| {
                    assert!(view.close_database_record_sheet(cx));
                    view.history(false, window, cx).unwrap();
                })
                .unwrap();
        });
        s.frame();
        assert!(s.view(|v| v.shared_page_snapshot().unwrap().block(&row).is_none()));
        if existing_row {
            assert!(s.view(|v| {
                v.shared_page_snapshot()
                    .unwrap()
                    .block("original")
                    .is_some()
            }));
        }
    }
}

#[test]
fn phone_calendar_agenda_add_stays_in_page_and_active_note_filter_still_opens() {
    let s = open_calendar_agenda(FormFactor::Phone, Some("start"), true);
    let has_add = |view: &crate::PlaygroundView| {
        view.database_hits(CALENDAR_DB)
            .iter()
            .any(|hit| matches!(hit.kind, DatabaseHitKind::CalendarNewRow { .. }))
    };
    assert!(s.view(has_add));
    s.app.update(|cx| {
        s.window
            .update(cx, |view, window, cx| {
                view.set_mode(PlaygroundMode::Edgeless, window, cx);
            })
            .unwrap();
    });
    s.frame();
    s.app.update(|cx| {
        s.window
            .update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit("note", window, cx));
            })
            .unwrap();
    });
    s.frame();
    s.app.update(|cx| {
        s.window
            .update(cx, |view, window, cx| {
                assert!(!view.is_database_write_readonly());
                assert!(!has_add(view));
                let filter = view
                    .database_authoring_hits(CALENDAR_DB)
                    .iter()
                    .find(|hit| matches!(hit.kind, DatabaseAuthoringHitKind::ToolbarToggleFilter))
                    .expect("Active Note Filter button")
                    .rect;
                assert!(view.click_database_point(
                    CALENDAR_DB,
                    filter.x + filter.w / 2.0,
                    filter.y + filter.h / 2.0,
                    Some(window),
                    cx
                ));
            })
            .unwrap();
    });
    assert!(s.frame().elements.contains_key("overlay.database_popover"));
    s.app.update(|cx| {
        s.window
            .update(cx, |view, window, cx| {
                view.set_mode(PlaygroundMode::Page, window, cx);
            })
            .unwrap();
    });
    s.frame();
    assert!(s.view(has_add));
}

#[test]
fn phone_calendar_agenda_hides_add_for_stale_dates_readonly_and_other_surfaces() {
    let is_add = |kind: &DatabaseHitKind| matches!(kind, DatabaseHitKind::CalendarNewRow { .. });
    for (form_factor, mapping) in [
        (FormFactor::Phone, None),
        (FormFactor::Phone, Some("missing")),
        (FormFactor::Phone, Some("done")),
        (FormFactor::Desktop, Some("start")),
    ] {
        let s = open_calendar_agenda(form_factor, mapping, false);
        assert!(!s.view(|v| v.database_hits(CALENDAR_DB).iter().any(|h| is_add(&h.kind))));
    }

    let s = open_calendar_agenda(FormFactor::Phone, Some("start"), true);
    let before = encode_page_bytes(&s);
    let hit = s.view(|v| {
        v.database_hits(CALENDAR_DB)
            .iter()
            .find(|h| is_add(&h.kind))
            .unwrap()
            .rect
    });
    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, cx| {
                view.set_page_readonly(true, cx);
                view.click_database_point(
                    CALENDAR_DB,
                    hit.x + hit.w / 2.0,
                    hit.y + hit.h / 2.0,
                    None,
                    cx,
                );
            })
            .unwrap();
    });
    s.frame();
    assert!(!s.view(|v| v.database_hits(CALENDAR_DB).iter().any(|h| is_add(&h.kind))));
    assert_eq!(encode_page_bytes(&s), before);
    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, cx| view.set_page_readonly(false, cx))
            .unwrap();
    });
    s.frame();
    assert!(s.view(|v| v.database_hits(CALENDAR_DB).iter().any(|h| is_add(&h.kind))));

    s.app.update(|cx| {
        s.window
            .update(cx, |view, _, cx| {
                let page = view.page_mut().unwrap();
                page.delete_database_column(CALENDAR_DB, "start", 1000)
                    .unwrap();
                let after_delete = page.encode_update_v1().unwrap();
                view.click_database_point(
                    CALENDAR_DB,
                    hit.x + hit.w / 2.0,
                    hit.y + hit.h / 2.0,
                    None,
                    cx,
                );
                assert_eq!(
                    view.page().unwrap().encode_update_v1().unwrap(),
                    after_delete
                );
                assert!(view.database_record_sheet().is_none());
                view.refresh_document();
                cx.notify();
            })
            .unwrap();
    });
    s.frame();
    assert!(!s.view(|v| v.database_hits(CALENDAR_DB).iter().any(|h| is_add(&h.kind))));
}
