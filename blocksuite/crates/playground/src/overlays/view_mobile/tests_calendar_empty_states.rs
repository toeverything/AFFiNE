//! Calendar views without a date property and months without events: the setup button and its
//! date property menu, the empty month hint, and their write gates.

use blocksuite_playground_doc::read::BlockContent;

use serde_json::json;
use ui::{CursorStyle, Modifiers, MouseMoveEvent, point, px};

use crate::{
    FormFactor, PlaygroundMode,
    block_flow::FlowRect,
    database::{
        ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind,
        DatabaseHitTarget, DatabaseViewAction,
    },
};

use super::{
    tests::MobileSession,
    tests_calendar_agenda::{
        CALENDAR_DB, DAY_MS, DEC_12_2026, TOKYO_OFFSET, open_calendar_agenda,
        save_calendar_agenda_evidence,
    },
    tests_touch_ux::encode_page_bytes,
};

const SETUP: DatabaseAuthoringHitKind =
    DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalendarSetup);

fn start_column(s: &MobileSession) -> Option<String> {
    s.view(|v| {
        let snapshot = v.shared_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(CALENDAR_DB).unwrap().content else {
            panic!("calendar database");
        };
        data.views[0]
            .date
            .as_ref()
            .and_then(|date| date.start_column_id.clone())
            .filter(|id| {
                data.columns
                    .iter()
                    .any(|col| col.id == *id && col.column_type == "date")
            })
    })
}

fn setup_hit(s: &MobileSession) -> Option<DatabaseAuthoringHit> {
    s.view(|v| {
        v.database_authoring_hits(CALENDAR_DB)
            .iter()
            .find(|hit| hit.kind == SETUP)
            .cloned()
    })
}

fn click(s: &MobileSession, x: f32, y: f32) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| {
                v.click_database_point(CALENDAR_DB, x, y, None, cx);
            })
            .unwrap();
    });
    s.frame();
}

fn dispatch(s: &MobileSession, kind: DatabaseAuthoringHitKind) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| {
                let hit = DatabaseAuthoringHit {
                    rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
                    kind,
                    scrolls_x: false,
                };
                assert!(v.dispatch_database_authoring_hit(CALENDAR_DB, &hit, 0.0, None, cx));
            })
            .unwrap();
    });
    s.frame();
}

/// Whether the month grid or the agenda takes input: a day, a month step, or an event.
fn has_calendar_targets(s: &MobileSession) -> bool {
    s.view(|v| {
        v.database_hits(CALENDAR_DB).iter().any(|hit| {
            matches!(
                hit.kind,
                DatabaseHitKind::CalendarPrevMonth
                    | DatabaseHitKind::CalendarNextMonth
                    | DatabaseHitKind::CalendarSelectDay { .. }
            )
        }) || v.database_authoring_hits(CALENDAR_DB).iter().any(|hit| {
            matches!(
                hit.kind,
                DatabaseAuthoringHitKind::CalendarDayDropTarget { .. }
            )
        })
    })
}

fn undo(s: &MobileSession) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
            .unwrap();
    });
    s.frame();
}

fn hit(s: &MobileSession, pred: &dyn Fn(&DatabaseHitKind) -> bool) -> Option<DatabaseHitTarget> {
    s.view(|v| {
        v.database_hits(CALENDAR_DB)
            .iter()
            .rev()
            .find(|h| pred(&h.kind))
            .cloned()
    })
}

fn row_count(s: &MobileSession) -> usize {
    s.view(|v| {
        let snapshot = v.shared_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(CALENDAR_DB).unwrap().content else {
            panic!("calendar database");
        };
        data.rows.len()
    })
}

fn is_dismiss(kind: &DatabaseHitKind) -> bool {
    matches!(kind, DatabaseHitKind::CalendarEmptyHintDismiss { .. })
}

fn set_readonly(s: &MobileSession, page: bool, readonly: bool) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| {
                if page {
                    v.set_page_readonly(readonly, cx);
                } else {
                    v.set_database_mobile_readonly(readonly, cx);
                }
            })
            .unwrap();
    });
    s.frame();
}

/// Moves the pointer to the center of the block-local `rect` and answers whether a database
/// hover target is set, with the cursor.
fn hover(s: &MobileSession, rect: FlowRect) -> (bool, Option<CursorStyle>) {
    s.app.update(|cx| {
        s.window
            .update(cx, |v, w, cx| {
                let r = v
                    .database_local_rect_to_screen(CALENDAR_DB, rect, false, w)
                    .unwrap();
                let position = point(px(r.x + r.w / 2.0), px(r.y + r.h / 2.0));
                v.root_mouse_move(
                    &MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    },
                    w,
                    cx,
                );
            })
            .unwrap();
    });
    s.frame();
    s.view(|v| (v.database_hover.target.is_some(), v.database_hover_cursor()))
}

#[test]
fn calendar_without_date_property_shows_setup_button_that_binds_or_creates_a_date_column() {
    for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
        let s = open_calendar_agenda(form_factor, None, false);
        assert_eq!(start_column(&s), None);
        // The skeleton takes no input; the button is the only calendar target.
        assert!(!has_calendar_targets(&s), "{form_factor:?}");
        let button = setup_hit(&s).expect("setup button").rect;
        // `Select or create date property` fits on one 32 px line inside a 390 px window.
        assert_eq!(button.h, 32.0, "{form_factor:?}");
        assert!(
            button.x >= 8.0 && button.right() <= 390.0 - 8.0,
            "{button:?}"
        );
        if form_factor == FormFactor::Phone {
            save_calendar_agenda_evidence(&s, "calendar-setup-phone.png");
        }

        // The button opens the date property menu at itself.
        click(&s, button.x + button.w / 2.0, button.y + button.h / 2.0);
        assert_eq!(
            s.view(|v| v
                .flow
                .database_state
                .state_for(CALENDAR_DB)
                .authoring
                .toolbar_panel),
            Some(ActiveToolbarPanel::CalendarStart)
        );

        // `Create date property` binds a new date column in one undo step and closes the menu.
        dispatch(
            &s,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::CreateCalendarDateColumn {
                end: false,
            }),
        );
        assert!(start_column(&s).is_some_and(|id| id != "start"));
        assert_eq!(
            s.view(|v| v
                .flow
                .database_state
                .state_for(CALENDAR_DB)
                .authoring
                .toolbar_panel),
            None
        );
        assert!(setup_hit(&s).is_none());
        assert!(has_calendar_targets(&s));
        undo(&s);
        assert_eq!(start_column(&s), None);
        assert_eq!(
            s.view(|v| v
                .shared_page_snapshot()
                .unwrap()
                .block(CALENDAR_DB)
                .map(|b| {
                    let BlockContent::Database(data) = &b.content else {
                        return 0;
                    };
                    data.columns.len()
                })),
            Some(5)
        );

        // Picking the existing `Start` property binds it.
        let button = setup_hit(&s).expect("setup button after undo").rect;
        click(&s, button.x + button.w / 2.0, button.y + button.h / 2.0);
        dispatch(
            &s,
            DatabaseAuthoringHitKind::View(DatabaseViewAction::SetCalendarDateColumn {
                end: false,
                column_id: Some("start".into()),
            }),
        );
        assert_eq!(start_column(&s).as_deref(), Some("start"));
    }

    // A read-only database or page shows the button without a target and writes nothing.
    for page_readonly in [false, true] {
        let s = open_calendar_agenda(FormFactor::Desktop, None, false);
        set_readonly(&s, page_readonly, true);
        let before = encode_page_bytes(&s);
        assert!(setup_hit(&s).is_none(), "page_readonly {page_readonly}");
        assert!(!has_calendar_targets(&s));
        assert_eq!(encode_page_bytes(&s), before);
    }
}

#[test]
fn calendar_empty_month_hint_adds_a_row_in_the_peek_closes_and_hides_for_events_and_readonly() {
    let new_row =
        |k: &DatabaseHitKind| matches!(k, DatabaseHitKind::CalendarEmptyHintNewRow { .. });
    let dismiss = is_dismiss;

    // A month with an event shows no hint; the phone agenda has none either.
    for (form_factor, existing_row) in [(FormFactor::Desktop, true), (FormFactor::Phone, false)] {
        let s = open_calendar_agenda(form_factor, Some("start"), existing_row);
        assert!(hit(&s, &new_row).is_none() && hit(&s, &dismiss).is_none());
    }

    // The hint sits over the top of the grid, 8 px in from both edges.
    let s = open_calendar_agenda(FormFactor::Desktop, Some("start"), false);
    let add = hit(&s, &new_row).expect("hint + New row");
    let close = hit(&s, &dismiss).expect("hint close");
    // `getDefaultCreateDate` in the current month is today.
    assert_eq!(
        add.kind,
        DatabaseHitKind::CalendarEmptyHintNewRow {
            day_index: DEC_12_2026
        }
    );
    assert_eq!((close.rect.w, close.rect.h), (24.0, 24.0));
    assert!(add.rect.right() <= close.rect.x);
    save_calendar_agenda_evidence(&s, "calendar-empty-hint.png");

    // A read-only database or page keeps only the close button.
    for page_readonly in [false, true] {
        set_readonly(&s, page_readonly, true);
        assert!(
            hit(&s, &new_row).is_none() && hit(&s, &dismiss).is_some(),
            "page_readonly {page_readonly}"
        );
        set_readonly(&s, page_readonly, false);
        assert!(hit(&s, &new_row).is_some());
    }

    // `+ New row` adds one dated, filtered row in one undo step and opens it in the peek.
    let before_commits = s.view(|v| v.local_commits());
    let add = hit(&s, &new_row).unwrap();
    click(
        &s,
        add.rect.x + add.rect.w / 2.0,
        add.rect.y + add.rect.h / 2.0,
    );
    let row = s.view(|v| {
        v.database_record_sheet()
            .expect("record peek")
            .row_id
            .clone()
    });
    assert_eq!(s.view(|v| v.local_commits()), before_commits + 1);
    s.view(|v| {
        let snapshot = v.shared_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block(CALENDAR_DB).unwrap().content else {
            panic!("calendar database");
        };
        assert_eq!(
            data.cell(&row, "start").and_then(|cell| cell.as_i64()),
            Some(DEC_12_2026 * DAY_MS - i64::from(TOKYO_OFFSET) * 60_000)
        );
    });
    s.app.update(|cx| {
        s.window
            .update(cx, |v, w, cx| {
                assert!(v.close_database_record_sheet(cx));
                v.history(false, w, cx).unwrap();
            })
            .unwrap();
    });
    s.frame();
    assert!(s.view(|v| v.shared_page_snapshot().unwrap().block(&row).is_none()));

    // The close button hides the hint in the view state and writes nothing.
    let s = open_calendar_agenda(FormFactor::Desktop, Some("start"), false);
    let before = encode_page_bytes(&s);
    let close = hit(&s, &dismiss).unwrap();
    click(
        &s,
        close.rect.x + close.rect.w / 2.0,
        close.rect.y + close.rect.h / 2.0,
    );
    assert!(hit(&s, &new_row).is_none() && hit(&s, &dismiss).is_none());
    assert_eq!(encode_page_bytes(&s), before);
}

#[test]
fn calendar_empty_month_hint_takes_hover_and_presses_and_closes_per_view() {
    let s = open_calendar_agenda(FormFactor::Desktop, Some("start"), false);
    let new_row =
        |k: &DatabaseHitKind| matches!(k, DatabaseHitKind::CalendarEmptyHintNewRow { .. });
    let base = hit(&s, &|k| matches!(k, DatabaseHitKind::CalendarEmptyHint))
        .expect("hint")
        .rect;
    let add = hit(&s, &new_row).unwrap().rect;
    let close = hit(&s, &is_dismiss).unwrap().rect;
    // A day away from the hint still lights up.
    let day = s.view(|v| {
        v.database_authoring_hits(CALENDAR_DB)
            .iter()
            .filter(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::CalendarDayDropTarget { .. }
                )
            })
            .nth(15)
            .unwrap()
            .rect
    });
    assert_eq!(hover(&s, day), (true, Some(CursorStyle::Arrow)));
    // Over the hint no day lights up, and the buttons keep the pointing hand.
    for (rect, cursor) in [
        (
            FlowRect::new(base.x, base.y, 8.0, base.h),
            CursorStyle::Arrow,
        ),
        (add, CursorStyle::PointingHand),
        (close, CursorStyle::PointingHand),
    ] {
        assert_eq!(hover(&s, rect), (false, Some(cursor)), "{rect:?}");
    }
    // A press on the hint reaches no day under it and writes nothing.
    let before = encode_page_bytes(&s);
    let selected = s.view(|v| {
        v.flow
            .database_state
            .state_for(CALENDAR_DB)
            .calendar_selected_day
    });
    click(&s, base.x + 4.0, base.y + base.h / 2.0);
    assert_eq!(
        s.view(|v| v
            .flow
            .database_state
            .state_for(CALENDAR_DB)
            .calendar_selected_day),
        selected
    );
    assert_eq!(encode_page_bytes(&s), before);

    // Closing the hint of one Calendar view leaves the hint of another view of the block.
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| {
                v.page_mut()
                    .unwrap()
                    .add_database_view(
                        CALENDAR_DB,
                        json!({
                            "id": "calendar-2",
                            "name": "Second",
                            "mode": "calendar",
                            "date": { "startColumnId": "start" },
                        }),
                        900,
                    )
                    .unwrap();
                v.refresh_document();
                cx.notify();
            })
            .unwrap();
    });
    s.frame();
    click(&s, close.x + close.w / 2.0, close.y + close.h / 2.0);
    assert!(hit(&s, &is_dismiss).is_none());
    s.app.update(|cx| {
        s.window
            .update(cx, |v, _, cx| {
                v.set_database_active_view(CALENDAR_DB, "calendar-2", cx)
            })
            .unwrap();
    });
    s.frame();
    assert_eq!(
        hit(&s, &is_dismiss).map(|h| h.kind),
        Some(DatabaseHitKind::CalendarEmptyHintDismiss {
            view_id: "calendar-2".into()
        })
    );
}

#[test]
fn calendar_new_row_in_an_edgeless_active_note_opens_the_peek() {
    let s = open_calendar_agenda(FormFactor::Desktop, Some("start"), false);
    s.app.update(|cx| {
        s.window
            .update(cx, |v, w, cx| v.set_mode(PlaygroundMode::Edgeless, w, cx))
            .unwrap();
    });
    s.frame();
    s.app.update(|cx| {
        s.window
            .update(cx, |v, w, cx| {
                assert!(v.edgeless_begin_inline_edit("note", w, cx));
            })
            .unwrap();
    });
    s.frame();
    // The hint `+ New row` and a day `+ New row` both add a row and open it in the peek.
    for from_hint in [true, false] {
        let rows_before = row_count(&s);
        if from_hint {
            let add = hit(&s, &|k| {
                matches!(k, DatabaseHitKind::CalendarEmptyHintNewRow { .. })
            })
            .expect("Active Note hint + New row")
            .rect;
            s.app.update(|cx| {
                s.window
                    .update(cx, |v, w, cx| {
                        assert!(v.click_database_point(
                            CALENDAR_DB,
                            add.x + add.w / 2.0,
                            add.y + add.h / 2.0,
                            Some(w),
                            cx
                        ));
                    })
                    .unwrap();
            });
            s.frame();
        } else {
            dispatch(
                &s,
                DatabaseAuthoringHitKind::CalendarAddRowOnDay {
                    day_index: DEC_12_2026 + 3,
                },
            );
        }
        let row = s.view(|v| {
            v.database_record_sheet()
                .expect("record peek in the Active Note")
                .row_id
                .clone()
        });
        assert_eq!(row_count(&s), rows_before + 1);
        assert!(s.view(|v| v.shared_page_snapshot().unwrap().block(&row).is_some()));
        s.app.update(|cx| {
            s.window
                .update(cx, |v, _, cx| assert!(v.close_database_record_sheet(cx)))
                .unwrap();
        });
        s.frame();
    }
}
