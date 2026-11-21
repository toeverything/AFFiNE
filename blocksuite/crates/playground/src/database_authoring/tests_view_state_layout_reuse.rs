//! Layout passes after a change of the view state of one block. On a page of 10,000 paragraphs,
//! one database and one table, a pass lays out only the changed block: a view switch, a sideways
//! scroll, a toolbar panel, cell input with a composition, the pointer hover on a Calendar day
//! or a Kanban lane, a Kanban card drag with its commit, the table focus, and a touch swipe on
//! the view tabs of a right-to-left page. A tab scroll that only stops the reveal of the active
//! tab must also reach the layout.

use std::rc::Rc;

use blocksuite_editor::database::{ActiveToolbarPanel, DatabaseAuthoringHitKind};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    Direction, EntityInputHandler, PlatformInput, TouchEvent, TouchId, TouchPhase, point, px,
};

use crate::{
    FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    overlays::InlineTargetEnd, room_client::DocState,
};

use super::{
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_inline_and_overflow::build_roadmap_doc,
    tests_inline_and_popovers::open_authoring_window,
};

const PARAGRAPHS: usize = 10_000;
/// Laid-out bodies that are not the changed block: the title, each paragraph, and whichever of
/// the database and the table did not change.
const OTHER_BODIES: usize = PARAGRAPHS + 2;

type View<'a> = &'a mut PlaygroundView;
type Cx<'a, 'b> = &'a mut ui::Context<'b, PlaygroundView>;

/// The layout work that one step is allowed to cause.
#[derive(Clone, Copy, Debug)]
enum Pass {
    /// The page keeps its layout.
    None,
    /// One pass lays out one block and reuses each other block.
    OneBlock,
    /// No pass, or a pass that lays out at most one block.
    AtMostOneBlock,
}

impl Pass {
    /// Compare with `(laid_out, reused)` of the pass that a step caused, if it caused one.
    fn check(self, pass: Option<(usize, usize)>, step: &str) {
        let ok = match (self, pass) {
            (Pass::None | Pass::AtMostOneBlock, None) => true,
            (Pass::OneBlock, Some(pass)) => pass == (1, OTHER_BODIES),
            (Pass::AtMostOneBlock, Some((laid_out, reused))) => {
                laid_out <= 1 && laid_out + reused == OTHER_BODIES + 1
            }
            _ => false,
        };
        assert!(ok, "{step}: expected {self:?}, got {pass:?}");
    }
}

/// Add one table and 10,000 paragraphs to the note in one transaction.
fn add_table_and_paragraphs(state: &mut DocState, note_id: &str) {
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.inner_mut()
        .begin_tx(y_octo::SessionTxOrigin::Untracked)
        .unwrap();
    let rows = vec![vec!["A".to_string(), "B".to_string()]];
    page.add_block("tbl", BlockSpec::Table { rows }, Some(note_id), None, 6)
        .unwrap();
    for index in 0..PARAGRAPHS {
        page.add_block(
            format!("para-{index}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "A paragraph the pointer never changes.".into(),
            },
            Some(note_id),
            None,
            7,
        )
        .unwrap();
    }
    page.inner_mut().commit_tx().unwrap();
}

/// A page whose database `db` has ten views, so its tab strip is wider than a phone.
fn page_with_ten_view_database() -> DocState {
    let mut state = DocState::new("ten-view-tabs", 311).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Tabs", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    let title = "Tabs".into();
    page.add_block("root", BlockSpec::Page { title }, None, None, 1)
        .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    let mut spec = PlaygroundView::showcase_database_spec();
    let first = spec.views[0].clone();
    spec.views = (0..10)
        .map(|index| {
            let mut view = first.clone();
            view.id = format!("v-{index}");
            view.name = format!("View {index}");
            view
        })
        .collect();
    page.add_block("db", BlockSpec::Database(spec), Some("note"), None, 3)
        .unwrap();
    state
}

/// A 390 x 844 phone window on `state` with a right-to-left root, after its first frames.
fn open_rtl_phone_window(
    state: DocState,
) -> (
    Rc<ui::HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let options = PlaygroundOptions::for_form_factor(FormFactor::Phone);
    let (platform, app, win, headless) = open_authoring_window(390, 844, options, state);
    app.update(|cx| {
        win.update(cx, |_, w, _| w.set_root_layout_direction(Direction::Rtl))
            .unwrap()
    });
    for _ in 0..2 {
        platform.run_until_parked();
        headless.request_frame();
    }
    platform.run_until_parked();
    (platform, app, win, headless)
}

#[test]
fn view_state_change_of_one_block_lays_out_only_that_block_among_10k_paragraphs() {
    // A preview revision or an audio host that another test changes starts a layout pass of its own.
    let _global_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _audio_lock = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, db_id) = build_roadmap_doc();
    add_table_and_paragraphs(&mut state, "p-note");
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        1000,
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
    let layout = || app.update(|cx| win.read(cx).unwrap().flow_layout().expect("layout"));
    // `(laid_out, reused)` of the layout pass that `action` caused, or `None` when the page
    // kept its layout.
    let pass_of = |action: &dyn Fn()| {
        let before = layout();
        action();
        tick();
        let after = layout();
        (!Rc::ptr_eq(&before, &after)).then_some((after.stats.laid_out, after.stats.reused))
    };
    let update = |f: &dyn Fn(View<'_>, &mut ui::Window, Cx<'_, '_>)| {
        app.update(|cx| win.update(cx, |v, w, cx| f(v, w, cx)).unwrap())
    };
    let hit_centers = |pred: &dyn Fn(&DatabaseAuthoringHitKind) -> bool| -> Vec<(f32, f32)> {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let kinds: Vec<_> = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .filter(|hit| pred(&hit.kind))
                    .map(|hit| hit.kind.clone())
                    .collect();
                kinds
                    .iter()
                    .map(|kind| {
                        v.database_authoring_hit_screen_center(&db_id, w, |k| k == kind)
                            .expect("hit center")
                    })
                    .collect()
            })
            .unwrap()
        })
    };
    tick();
    assert_eq!(
        layout().blocks.len(),
        PARAGRAPHS + 3,
        "title, database, table and paragraphs"
    );

    // 1. Entry points that change the view state of the database, in the Table view.
    type Entry<'a> = (
        &'a str,
        &'a dyn Fn(View<'_>, &mut ui::Window, Cx<'_, '_>),
        Pass,
    );
    let panel = |open: Option<ActiveToolbarPanel>| {
        let db_id = db_id.clone();
        move |v: View<'_>, _: &mut ui::Window, cx: Cx<'_, '_>| {
            v.update_database_authoring(&db_id, |a| a.toolbar_panel = open, cx)
        }
    };
    let entries: [Entry<'_>; 8] = [
        (
            "scroll the wide table sideways",
            &|v, _, cx| v.scroll_database_x(&db_id, 24.0, cx),
            Pass::None,
        ),
        (
            "open the Filter panel",
            &panel(Some(ActiveToolbarPanel::Filter)),
            Pass::OneBlock,
        ),
        ("close the Filter panel", &panel(None), Pass::OneBlock),
        (
            "open the title cell editor",
            &|v, w, cx| v.focus_database_first_editable_cell(&db_id, "r2", Some(w), cx),
            Pass::OneBlock,
        ),
        (
            "compose in the cell",
            &|v, w, cx| v.replace_and_mark_text_in_range(None, "ni", None, w, cx),
            Pass::OneBlock,
        ),
        (
            "commit the composition",
            &|v, w, cx| v.replace_text_in_range(None, "你", w, cx),
            Pass::OneBlock,
        ),
        (
            "close the cell editor",
            &|v, w, cx| {
                v.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
            },
            Pass::OneBlock,
        ),
        (
            "focus a table cell",
            &|v, w, cx| {
                v.focus_table_cell("tbl".into(), "row-0".into(), "col-0".into(), None, w, cx)
            },
            Pass::OneBlock,
        ),
    ];
    for (step, entry, expected) in entries {
        expected.check(pass_of(&|| update(entry)), step);
    }
    Pass::OneBlock.check(
        pass_of(&|| {
            update(&|v, w, cx| {
                v.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
            })
        }),
        "leave the table",
    );

    // 2. A view switch, then paint-only pointer hover across Table, Calendar, and Kanban
    //    (must cause ZERO block relayouts).
    type IsTarget = fn(&DatabaseAuthoringHitKind) -> bool;
    let hover_views: [(&str, IsTarget); 3] = [
        ("v-table", |kind| {
            matches!(kind, DatabaseAuthoringHitKind::EditCell { .. })
        }),
        ("v-cal", |kind| {
            matches!(kind, DatabaseAuthoringHitKind::CalendarDayDropTarget { .. })
        }),
        ("v-unnamed-kanban", |kind| {
            matches!(kind, DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. })
        }),
    ];
    for (view_id, is_target) in hover_views {
        if view_id != "v-table" {
            Pass::OneBlock.check(
                pass_of(&|| update(&|v, _, cx| v.set_database_active_view(&db_id, view_id, cx))),
                &format!("{view_id}: show the view"),
            );
        }
        let targets = hit_centers(&is_target);
        assert!(targets.len() >= 2, "{view_id}: {} targets", targets.len());
        let (first, second) = (targets[0], targets[1]);
        let off_block = (2.0, first.1);
        let moves = [
            ("enter the first target", first, Pass::None),
            (
                "stay in the first target",
                (first.0 + 3.0, first.1 + 3.0),
                Pass::None,
            ),
            ("go to the second target", second, Pass::None),
            ("leave the database", off_block, Pass::None),
            (
                "stay off the database",
                (off_block.0, off_block.1 + 9.0),
                Pass::None,
            ),
        ];
        for (step, (x, y), expected) in moves {
            expected.check(
                pass_of(&|| mouse_move(&headless, x, y, false)),
                &format!("{view_id}: {step}"),
            );
        }
    }

    // 3. A Kanban card drag to another lane and its commit, still in the Kanban view.
    let card = hit_centers(
        &|kind| matches!(kind, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } if row_id == "r1"),
    )[0];
    let lanes =
        hit_centers(&|kind| matches!(kind, DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }));
    let lane = *lanes
        .iter()
        .max_by(|a, b| (a.0 - card.0).abs().total_cmp(&(b.0 - card.0).abs()))
        .unwrap();
    let database = || app.update(|cx| win.read(cx).unwrap().database_snapshot_data(&db_id));
    let before_drag = database();
    let mut passes = vec![pass_of(&|| mouse_down(&headless, card.0, card.1))];
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        let (x, y) = (
            card.0 + (lane.0 - card.0) * t,
            card.1 + (lane.1 - card.1) * t,
        );
        passes.push(pass_of(&|| mouse_move(&headless, x, y, true)));
    }
    passes.push(pass_of(&|| mouse_up(&headless, lane.0, lane.1)));
    assert_ne!(
        database(),
        before_drag,
        "the drag must move the card to the other lane"
    );
    assert!(
        passes.contains(&Some((1, OTHER_BODIES))),
        "the drag must lay the database out again: {passes:?}"
    );
    for pass in &passes {
        Pass::AtMostOneBlock.check(*pass, &format!("a pass of the card drag in {passes:?}"));
    }
}

#[test]
fn touch_swipe_on_rtl_view_tabs_lays_out_only_the_database_among_10k_paragraphs() {
    // A preview revision or an audio host that another test changes starts a layout pass of its own.
    let _global_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _audio_lock = crate::overlays::tests_audio_block::AUDIO_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut state = page_with_ten_view_database();
    add_table_and_paragraphs(&mut state, "note");
    let (platform, app, win, headless) = open_rtl_phone_window(state);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let layout = || app.update(|cx| win.read(cx).unwrap().flow_layout().expect("layout"));
    let tabs_scroll = || {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            view.flow.database_state.state_for("db").view_tabs_scroll_px
        })
    };
    let strip_y = crate::TOPBAR_HEIGHT + layout().block("db").expect("database").y + 54.0;
    let touch = |phase: TouchPhase, x: f32| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(7),
            phase,
            position: point(px(x), px(strip_y)),
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
        tick();
    };

    // The finger moves right three times. On a right-to-left page that shows later views.
    touch(TouchPhase::Started, 80.0);
    let mut offsets = vec![tabs_scroll()];
    for x in [120.0, 160.0, 200.0] {
        let before = layout();
        touch(TouchPhase::Moved, x);
        let after = layout();
        assert!(!Rc::ptr_eq(&before, &after), "move to {x}: no layout pass");
        Pass::OneBlock.check(
            Some((after.stats.laid_out, after.stats.reused)),
            &format!("move to {x}"),
        );
        offsets.push(tabs_scroll());
    }
    touch(TouchPhase::Ended, 200.0);
    assert_eq!(
        offsets,
        [0.0, 40.0, 80.0, 120.0],
        "tab strip offset after each move"
    );
}

#[test]
fn tabs_scroll_that_stays_at_zero_after_a_reveal_lays_out_the_database_again() {
    let mut state = page_with_ten_view_database();
    let other = PlaygroundView::showcase_database_spec();
    let other_view = other.views[1].id.clone();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block("other", BlockSpec::Database(other), Some("note"), None, 4)
        .unwrap();
    let (platform, app, win, headless) = open_rtl_phone_window(state);
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let shown_tabs = || {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            view.flow.database_view_tabs_metrics("db")
        })
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| v.set_database_active_view("db", "v-9", cx))
            .unwrap()
    });
    tick();
    let (revealed, max) = shown_tabs();
    assert!(revealed > 0.0, "the reveal must show the last tab");

    // The scroll stays at the stored offset 0 and only stops the reveal. The pass that the
    // other database starts must lay out `db` again, without the reveal.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            assert!(v.flow.database_state.scroll_view_tabs("db", 1.0, max));
            v.set_database_active_view("other", &other_view, cx);
        })
        .unwrap()
    });
    tick();
    assert_eq!(shown_tabs().0, 0.0, "the tab strip must leave the reveal");
}
