//! Desktop Calendar record peek editing through real pointer and keyboard input: the peek title
//! splices each keystroke into the live row title, ending the edit writes nothing and keeps peer
//! edits, one undo removes only the local typing, a peek checkbox flips its cell in one undo step,
//! and a double click on a Calendar event edits its title in place only when its first click
//! opened the peek.

use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::{
    read::DatabaseCellValue, schema::DatabaseColumnSpec, session::PageDocSession,
};
use serde_json::json;
use ui::{
    ApplicationHandle, EntityInputHandler, HeadlessPlatform, HeadlessWindow, KeyDownEvent,
    Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Point,
    ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px,
};

use crate::{HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView};

use super::{
    RecordSlot, inline::DatabaseInlineTarget, tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::open_authoring_window,
};

struct Fixture {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    win: ui::WindowHandle<PlaygroundView>,
    headless: HeadlessWindow,
    db_id: String,
    /// Screen point inside the first Calendar capsule of row `r1`.
    capsule: Point<ui::Pixels>,
}

impl Fixture {
    /// The roadmap database with a `Done` checkbox column, shown as a Calendar at 1024 × 820.
    fn open() -> Self {
        let (mut state, db_id) = build_roadmap_doc();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_database_column(
                &db_id,
                None,
                DatabaseColumnSpec {
                    id: "c-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                None,
                6,
            )
            .unwrap();
            page.stop_capturing().unwrap();
        }
        let (platform, app, win, headless) = open_authoring_window(
            1024,
            820,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            state,
        );
        let mut f = Self {
            platform,
            app,
            win,
            headless,
            db_id,
            capsule: point(px(0.0), px(0.0)),
        };
        let db_id = f.db_id.clone();
        f.update(|v, _, cx| v.set_database_active_view(&db_id, "v-cal", cx));
        f.headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(512.0), px(400.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        f.tick();
        f.capsule = f.update(|v, w, _| {
            let geom = v.current_page_geometry(f32::from(w.viewport_size().width));
            let (bx, by) = {
                let layout = v.flow_layout().unwrap();
                let block = layout.block(&db_id).unwrap();
                (block.x, block.y)
            };
            let rect = v
                .flow
                .database_authoring_hits(&db_id)
                .iter()
                .find_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. }
                        if row_id == "r1" =>
                    {
                        Some(h.rect)
                    }
                    _ => None,
                })
                .expect("r1 capsule");
            point(
                px(geom.column_x + bx + rect.x + 18.0),
                px(v.topbar_height() + by + rect.y + rect.h * 0.5 - v.scroll_y),
            )
        });
        f
    }

    fn tick(&self) {
        self.platform.run_until_parked();
        self.headless.request_frame();
        self.platform.run_until_parked();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        let out = self.app.update(|cx| self.win.update(cx, f).unwrap());
        self.tick();
        out
    }

    fn snapshot_bounds(&self, id_prefix: &str) -> Option<ui::Bounds<ui::Pixels>> {
        let snap = self
            .app
            .update(|cx| self.win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        snap.elements
            .iter()
            .find(|(id, _)| id.starts_with(id_prefix))
            .map(|(_, e)| ui::Bounds {
                origin: point(px(e.bounds.x), px(e.bounds.y)),
                size: ui::size(px(e.bounds.width), px(e.bounds.height)),
            })
    }

    fn click(&self, pt: Point<ui::Pixels>, click_count: usize) {
        self.headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pt,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            }));
        self.headless
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pt,
                modifiers: Modifiers::default(),
                click_count,
            }));
        self.tick();
    }

    fn key(&self, key: &'static str) {
        self.headless
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        self.tick();
    }

    fn type_text(&self, text: &str) {
        self.update(|v, w, cx| v.replace_text_in_range(None, text, w, cx));
    }

    fn r1_title(&self) -> String {
        self.update(|v, _, _| {
            let db = v.database_snapshot_data(&self.db_id).unwrap();
            db.rows
                .iter()
                .find(|r| r.row_id == "r1")
                .unwrap()
                .title
                .plain
                .clone()
        })
    }

    fn r1_done(&self) -> bool {
        self.update(|v, _, _| {
            v.database_snapshot_data(&self.db_id)
                .unwrap()
                .cells
                .get(&("r1".to_string(), "c-done".to_string()))
                .and_then(DatabaseCellValue::as_bool)
                .unwrap_or(false)
        })
    }

    fn undo_once(&self) {
        self.update(|v, _, cx| {
            let page_id = v.page_id.clone().unwrap();
            let page = v.state.workspace.page_mut(&page_id).unwrap();
            assert!(page.undo().unwrap().is_some(), "expected 1 undo step");
            v.refresh_document();
            cx.notify();
        });
    }

    fn state_vector(&self) -> Vec<u8> {
        self.update(|v, _, _| {
            v.state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_state_vector_v1()
                .unwrap()
        })
    }

    /// A peer replica of the page, in sync with the local page now.
    fn peer(&self) -> PageDocSession {
        let update = self.update(|v, _, _| {
            v.state
                .workspace
                .page(HOME_PAGE_ID)
                .unwrap()
                .encode_update_v1()
                .unwrap()
        });
        let mut peer = PageDocSession::new(HOME_PAGE_ID, 77).unwrap();
        peer.apply_remote_update_v1(&update).unwrap();
        peer
    }

    /// Prefix the r1 title with `REMOTE ` on `peer` and apply that update to the local page.
    fn receive_peer_title_prefix(&self, peer: &mut PageDocSession) {
        let sv = peer.encode_state_vector_v1().unwrap();
        peer.splice_database_row_title(&self.db_id, "r1", 0, 0, "REMOTE ", 900)
            .unwrap();
        let diff = peer.encode_diff_v1(&sv).unwrap();
        self.update(|v, _, cx| {
            v.state
                .workspace
                .page_mut(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&diff)
                .unwrap();
            v.refresh_document();
            cx.notify();
        });
    }

    /// Click the record peek title right of its text, which puts the caret at its end.
    fn click_title_end(&self) {
        let card = self
            .snapshot_bounds("overlay.database_record_sheet.title")
            .expect("record peek title card");
        self.click(
            point(
                card.origin.x + card.size.width - px(24.0),
                card.origin.y + card.size.height * 0.5,
            ),
            1,
        );
        assert!(self.title_editing(), "clicking the peek title edits it");
    }

    fn sheet_open(&self) -> bool {
        self.update(|v, _, _| v.database_record_sheet().is_some())
    }

    fn title_editing(&self) -> bool {
        self.update(|v, _, _| v.record_title_editing())
    }
}

#[test]
fn calendar_record_peek_title_keyboard_edit_and_checkbox_click_each_undo_in_one_step() {
    let f = Fixture::open();
    f.click(f.capsule, 1);
    assert!(
        f.sheet_open(),
        "clicking a Calendar event opens its record peek"
    );

    // Enter writes the typed title once; Escape ends a second edit the same way.
    for (end_key, typed, want) in [
        ("enter", [" v2", "3"], "Ship Wiring v3"),
        ("escape", [" Q5", "4"], "Ship Wiring Q4"),
    ] {
        let card = f
            .snapshot_bounds("overlay.database_record_sheet.title")
            .expect("record peek title card");
        // A click right of the short title text puts the caret at its end.
        f.click(
            point(
                card.origin.x + card.size.width - px(24.0),
                card.origin.y + card.size.height * 0.5,
            ),
            1,
        );
        assert!(
            f.title_editing(),
            "clicking the peek title starts editing it"
        );
        let caret = f
            .snapshot_bounds("overlay.database_record_sheet.title_caret")
            .expect("title caret");
        assert!(
            card.contains(&caret.origin),
            "caret {caret:?} must sit in the title card {card:?}"
        );
        f.type_text(typed[0]);
        f.key("backspace");
        f.type_text(typed[1]);
        assert_eq!(
            f.r1_title(),
            want,
            "{end_key}: each keystroke writes the live title"
        );
        let before = f.state_vector();
        f.key(end_key);
        assert!(!f.title_editing(), "{end_key} ends the title edit");
        assert!(f.sheet_open(), "{end_key} keeps the record peek open");
        assert_eq!(f.r1_title(), want, "{end_key} keeps the edited title");
        assert_eq!(f.state_vector(), before, "{end_key} writes nothing");
        f.undo_once();
        assert_eq!(f.r1_title(), "Ship Wiring", "{end_key}: one undo restores");
    }

    // A second Escape with no edit in progress closes the peek.
    f.key("escape");
    assert!(!f.sheet_open());

    f.click(f.capsule, 1);
    let checkbox = f
        .snapshot_bounds("overlay.database_record_sheet.checkbox.")
        .expect("record peek checkbox");
    assert!(!f.r1_done());
    f.click(checkbox.center(), 1);
    assert!(f.r1_done(), "clicking the peek checkbox checks the cell");
    f.undo_once();
    assert!(!f.r1_done(), "one undo unchecks the cell");
}

#[test]
fn calendar_event_double_click_edits_its_title_in_place() {
    let f = Fixture::open();
    // The first press of a double click opens the peek, and the second one lands on it.
    f.click(f.capsule, 1);
    assert!(f.sheet_open());
    f.click(f.capsule, 2);
    assert!(!f.sheet_open(), "a double click closes the peek");
    let db_id = f.db_id.clone();
    let editing = f.update(|v, _, _| {
        let cell = v
            .flow
            .database_state
            .state_for(&db_id)
            .authoring
            .active_cell
            .clone();
        let input = v.database_input.as_ref().map(|d| d.target.clone());
        (cell, input)
    });
    assert!(
        editing.0.as_ref().is_some_and(|c| c.row_id == "r1"
            && c.col_type == "title"
            && c.calendar_day_index.is_some()),
        "double click edits the event title in place: {editing:?}"
    );
    assert!(matches!(
        editing.1,
        Some(DatabaseInlineTarget::LiveRichCell { ref row_id, is_title: true, .. }) if row_id == "r1"
    ));
    f.update(|v, w, cx| {
        let len = v
            .database_input
            .as_ref()
            .unwrap()
            .anchored
            .input
            .display_text()
            .encode_utf16()
            .count();
        v.replace_text_in_range(Some(0..len), "Kickoff Renamed", w, cx);
    });
    f.key("enter");
    assert_eq!(f.r1_title(), "Kickoff Renamed");
}

#[test]
fn record_peek_press_after_opening_keeps_an_overlapped_event_double_click_in_the_peek() {
    // Each case presses once in the open peek, then the second press of a double click lands
    // where the peek covers the event that opened it.
    for first_press in ["title", "checkbox", "event"] {
        let f = Fixture::open();
        f.click(f.capsule, 1);
        assert!(
            f.sheet_open(),
            "{first_press}: the event click opens the peek"
        );
        let at = match first_press {
            "title" => f.snapshot_bounds("overlay.database_record_sheet.title"),
            "checkbox" => f.snapshot_bounds("overlay.database_record_sheet.checkbox."),
            _ => Some(ui::Bounds {
                origin: f.capsule,
                size: ui::size(px(1.0), px(1.0)),
            }),
        }
        .expect("press target")
        .center();
        f.click(at, 1);
        f.click(f.capsule, 2);
        assert!(
            f.sheet_open(),
            "{first_press}: a double click after a press in the peek keeps the peek open"
        );
        let editing_event = f.update(|v, _, _| {
            v.flow
                .database_state
                .state_for(&f.db_id)
                .authoring
                .active_cell
                .is_some()
        });
        assert!(
            !editing_event,
            "{first_press}: the event title under the peek is not edited"
        );
    }
}

#[test]
fn record_peek_title_edit_without_keystrokes_writes_nothing_and_keeps_a_peer_title_edit() {
    // (how the edit ends, whether the peek stays open)
    for (end, stays_open) in [
        ("panel", true),
        ("outside", false),
        ("enter", true),
        ("escape", true),
    ] {
        let f = Fixture::open();
        f.click(f.capsule, 1);
        f.click_title_end();
        let mut peer = f.peer();
        f.receive_peer_title_prefix(&mut peer);
        assert_eq!(
            f.r1_title(),
            "REMOTE Ship Wiring",
            "{end}: the peer edit arrives"
        );
        let before = f.state_vector();
        match end {
            "panel" => f.click(
                f.snapshot_bounds("overlay.database_record_sheet.header")
                    .expect("record peek header")
                    .center(),
                1,
            ),
            "outside" => f.click(point(px(8.0), px(810.0)), 1),
            key => f.key(key),
        }
        assert!(!f.title_editing(), "{end} ends the title edit");
        assert_eq!(f.sheet_open(), stays_open, "{end}: record peek open state");
        assert_eq!(
            f.state_vector(),
            before,
            "{end}: ending the edit writes nothing"
        );
        assert_eq!(
            f.r1_title(),
            "REMOTE Ship Wiring",
            "{end}: the peer edit stays"
        );
    }
}

#[test]
fn record_peek_title_typing_merges_with_a_peer_edit_and_undoes_only_the_local_typing() {
    let f = Fixture::open();
    f.click(f.capsule, 1);
    f.click_title_end();
    let mut peer = f.peer();
    f.type_text("o");
    f.type_text("k");
    f.receive_peer_title_prefix(&mut peer);
    f.key("enter");
    assert!(!f.title_editing());
    assert_eq!(f.r1_title(), "REMOTE Ship Wiringok");
    f.undo_once();
    assert_eq!(
        f.r1_title(),
        "REMOTE Ship Wiring",
        "one undo removes only the local typing"
    );
}

impl Fixture {
    fn edit_note(&self) {
        self.click(
            self.snapshot_bounds("overlay.database_record_sheet.note.0")
                .unwrap()
                .center(),
            1,
        );
    }

    fn receive_update(&self, update: &[u8]) {
        self.update(|v, _, cx| {
            v.page_mut()
                .unwrap()
                .apply_remote_update_v1(update)
                .unwrap();
            v.refresh_document();
            cx.notify();
        });
    }

    fn create_note(&self) -> String {
        self.click(self.capsule, 1);
        self.edit_note();
        self.type_text("abcdef");
        self.update(|v, _, _| {
            v.snapshot.as_ref().unwrap().block("r1").unwrap().children[0]
                .id
                .clone()
        })
    }
}

#[test]
fn record_note_selection_and_composition_follow_a_remote_prefix() {
    for compose in [false, true] {
        let f = Fixture::open();
        let child = f.create_note();
        f.key("enter");
        f.edit_note();
        f.update(|v, w, cx| {
            assert!(v.database_authoring_input_edit(w, cx, |input| {
                input.input.select(1..2);
                None
            }));
            if compose {
                v.replace_and_mark_text_in_range(None, "X", None, w, cx);
            }
        });
        let mut peer = f.peer();
        let sv = peer.encode_state_vector_v1().unwrap();
        peer.apply_text_delta(
            &child,
            "prop:text",
            &[y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("PEER ".into()),
                format: None,
            }],
            900,
        )
        .unwrap();
        f.receive_update(&peer.encode_diff_v1(&sv).unwrap());
        if compose {
            f.update(|v, w, cx| v.unmark_text(w, cx));
        } else {
            f.type_text("X");
        }
        let reopened_text = || f.peer().read_editable_text(&child).unwrap().0.plain;
        assert_eq!(reopened_text(), "PEER aXcdef");
        f.undo_once();
        assert_eq!(reopened_text(), "PEER abcdef");
    }
}

#[test]
fn remote_note_deletion_discards_typing_and_composition_on_both_replicas() {
    for reopen in [false, true] {
        for compose in [false, true] {
            let f = Fixture::open();
            let child = f.create_note();
            if reopen {
                f.key("enter");
                f.edit_note();
            }
            if compose {
                f.update(|v, w, cx| v.replace_and_mark_text_in_range(None, "L", None, w, cx));
            }
            let mut peer = f.peer();
            let sv = peer.encode_state_vector_v1().unwrap();
            peer.delete_block_subtree("r1", &child, 900).unwrap();
            f.receive_update(&peer.encode_diff_v1(&sv).unwrap());
            let before = f.peer().encode_update_v1().unwrap();
            if compose {
                f.update(|v, w, cx| v.unmark_text(w, cx));
            } else {
                f.type_text("L");
            }
            assert_eq!(f.peer().encode_update_v1().unwrap(), before);
            f.update(|v, _, _| {
                assert!(v.database_record_sheet().unwrap().note_editing.is_none());
                assert!(v.database_input.is_none());
            });
            let local = f.peer();
            peer.apply_remote_update_v1(&local.encode_update_v1().unwrap())
                .unwrap();
            for replica in [local, peer] {
                let mut cold = PageDocSession::new(HOME_PAGE_ID, 91).unwrap();
                cold.apply_remote_update_v1(&replica.encode_update_v1().unwrap())
                    .unwrap();
                assert!(
                    cold.inner()
                        .get_map_value(cold.blocks_target(), &child)
                        .unwrap()
                        .is_none()
                );
                assert!(
                    cold.read_page_snapshot()
                        .unwrap()
                        .block("r1")
                        .unwrap()
                        .children
                        .is_empty()
                );
            }
        }
    }
}

#[test]
fn record_note_typing_and_navigation_use_the_selected_row() {
    let f = Fixture::open();
    f.click(f.capsule, 1);
    let target = |id: &str| {
        f.snapshot_bounds(&format!("overlay.database_record_sheet.{id}"))
            .unwrap()
            .center()
    };
    f.click(target("note.0"), 1);
    f.type_text("Release ");
    f.type_text("notes");
    f.key("enter");
    let notes = || {
        f.update(|v, _, _| {
            let row = v.snapshot.as_ref().unwrap().block("r1").unwrap();
            row.children
                .iter()
                .filter_map(|n| match &n.content {
                    blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                        Some(text.plain.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(notes(), ["Release notes"]);
    f.undo_once();
    assert!(notes().is_empty());
    for (button, row) in [("next", "r2"), ("previous", "r1")] {
        f.click(target(button), 1);
        assert_eq!(
            f.update(|v, _, _| v.database_record_sheet().unwrap().row_id.clone()),
            row
        );
    }
}

#[test]
fn calendar_drag_and_resize_preview_matches_committed_week_segments_and_undo() {
    for (segment, at, target_day, expected, timed) in [
        (1, 0.50, 20525, (20523, 20526), false),
        (0, 0.01, 20517, (20517, 20522), false),
        (1, 0.99, 20528, (20519, 20528), false),
        (0, 0.50, 20523, (20523, 20523), true),
    ] {
        let f = Fixture::open();
        let times = (1_772_875_800_000, 1_772_881_200_000);
        f.update(|v, _, cx| {
            v.set_calendar_clock(Some(std::rc::Rc::new(|| (1_772_841_600_000, 0))));
            if timed {
                let page = v.page_mut().unwrap();
                for (column, ms) in [("c-due", times.0), ("c-end", times.1)] {
                    page.set_database_cell_value(
                        &f.db_id,
                        "r1",
                        column,
                        blocksuite_playground_doc::schema::DatabaseCellSpec::Integer(ms),
                        100,
                    )
                    .unwrap();
                }
                page.stop_capturing().unwrap();
            }
            v.refresh_document();
            cx.notify();
        });
        let reopened_times = || {
            let snap = f.peer().read_page_snapshot().unwrap();
            let blocksuite_playground_doc::read::BlockContent::Database(db) =
                &snap.block(&f.db_id).unwrap().content
            else {
                panic!("expected database")
            };
            let ms = |col: &str| db.cells[&("r1".into(), col.into())].as_i64().unwrap();
            (ms("c-due"), ms("c-end"))
        };
        let chips = || {
            f.update(|v, _, _| {
                v.database_authoring_hits(&f.db_id)
                    .iter()
                    .filter_map(|h| match &h.kind {
                        DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, .. }
                            if row_id == "r1" =>
                        {
                            Some(h.rect)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        };
        let original = chips();
        let (start,end)=f.update(|v,w,_|{
            let r=v.database_local_rect_to_screen(&f.db_id,original[segment],false,w).unwrap();
            let pt=point(px(r.x+r.w*at),px(r.y+r.h*0.5));
            let dest=v.database_authoring_hit_screen_center(&f.db_id,w,|k|matches!(k,DatabaseAuthoringHitKind::CalendarDayDropTarget {day_index} if *day_index==target_day)).unwrap();
            (pt,point(px(dest.0),px(dest.1)))
        });
        let move_to = |position, pressed_button| {
            f.headless
                .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position,
                    pressed_button,
                    modifiers: Modifiers::default(),
                }));
            f.tick();
        };
        move_to(start, None);
        f.headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        f.tick();
        move_to(end, Some(MouseButton::Left));
        let preview = chips();
        assert_ne!(preview, original);
        let range = || f.update(|v, _, _| v.calendar_event_range(&f.db_id, "r1").unwrap());
        assert_eq!(range(), (20519, if timed { 20519 } else { 20522 }));
        f.headless
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: end,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        f.tick();
        assert_eq!(range(), expected);
        assert_eq!(chips(), preview);
        if timed {
            let (a, b) = reopened_times();
            assert_eq!(b - a, 5_400_000);
            assert_eq!((a, b), (times.0 + 4 * 86_400_000, times.1 + 4 * 86_400_000));
        }
        f.undo_once();
        if timed {
            assert_eq!(reopened_times(), times);
        }
        assert_eq!(chips(), original);
    }
}

mod properties;
