//! Regression tests for host-contributed Edgeless region-selection tools in `PlaygroundView`.

use std::{cell::RefCell, rc::Rc};

use blocksuite_editor::edgeless::{
    EdgelessGesture, EdgelessRegionDispatch, EdgelessRegionOutcome, EdgelessRegionToolSpec,
    EdgelessTool,
};
use ui::{
    KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point, px,
};

use super::edgeless_toolbar_tests::start_edgeless_toolbar_view;
use crate::PlaygroundMode;

const TEST_REGION_TOOL_ID: &str = "contrib.test.region_select";
const TEST_REGION_SVG: &str = r#"<svg viewBox="0 0 24 24" width="24" height="24"><rect x="4" y="4" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#;

fn test_region_spec(allow_right_button_drag: bool) -> EdgelessRegionToolSpec {
    EdgelessRegionToolSpec {
        id: TEST_REGION_TOOL_ID,
        label: "Region Select",
        label_in: None,
        icon_key: "contrib.test.region_select.icon",
        icon_svg: TEST_REGION_SVG,
        shortcut_hint: None,
        allow_right_button_drag,
        allow_primary_modifier_drag: false,
    }
}

fn mouse_down(button: MouseButton, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button,
        position: point(px(x), px(y)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    })
}

fn mouse_move(button: Option<MouseButton>, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: button,
        modifiers: Modifiers::none(),
    })
}

fn mouse_up(button: MouseButton, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button,
        position: point(px(x), px(y)),
        modifiers: Modifiers::none(),
        click_count: 1,
    })
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_left_drag_completes_pins_outline_and_allows_immediate_capture() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);
    let gesture_during_cb: Rc<RefCell<Vec<bool>>> = Rc::new(RefCell::new(Vec::new()));
    let gesture_cb = Rc::clone(&gesture_during_cb);
    let view_weak = app
        .update(|cx| win.update(cx, |_v, _, cx| cx.entity().downgrade()))
        .unwrap();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let vw = view_weak.clone();
            v.set_edgeless_region_tools(
                vec![test_region_spec(false)],
                Some(Rc::new(move |dispatch, _window, cx| {
                    if let Some(ent) = vw.upgrade() {
                        let has_gesture = ent.read(cx).edgeless.authoring.gesture.is_some();
                        gesture_cb.borrow_mut().push(has_gesture);
                    }
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let button_key = format!("chrome.edgeless_toolbar.region_tool.{TEST_REGION_TOOL_ID}");
    assert!(
        snap.elements.contains_key(&button_key),
        "expected registered region tool button `{button_key}` in toolbar snapshot"
    );
    super::edgeless_toolbar_tests::maybe_save_png(&app, win, "w24e2-toolbar-button.png");

    // Activate custom region tool and perform a left-button drag.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
            assert_eq!(
                v.edgeless.authoring.tool,
                EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID)
            );
        })
    })
    .unwrap();

    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 440.0, 340.0));

    // Camera must be locked during drag.
    let cam_before = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
        .unwrap();
    hw.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(300.0), px(250.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    let cam_after = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
        .unwrap();
    assert_eq!(
        cam_before, cam_after,
        "camera must stay locked during region drag"
    );

    hw.dispatch_input(mouse_up(MouseButton::Left, 440.0, 340.0));
    platform.run_until_parked();
    hw.request_frame();

    let recorded = events.borrow();
    assert_eq!(recorded.len(), 1, "expected exactly one Completed dispatch");
    assert_eq!(recorded[0].tool_id, TEST_REGION_TOOL_ID);
    assert_eq!(
        *gesture_during_cb.borrow(),
        vec![false],
        "authoring.gesture must be cleared synchronously before Completed callback runs"
    );
    match &recorded[0].outcome {
        EdgelessRegionOutcome::Completed {
            model_bounds,
            anchor,
            ..
        } => {
            assert!(model_bounds[2] > 0.0 && model_bounds[3] > 0.0);
            assert!(f32::from(anchor.size.width) > 0.0 && f32::from(anchor.size.height) > 0.0);
        }
        EdgelessRegionOutcome::Cancelled => panic!("expected Completed, got Cancelled"),
    }

    let snap_after = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        snap_after
            .elements
            .contains_key("edgeless.region_selection"),
        "expected pinned dashed region outline snapshot `edgeless.region_selection`"
    );
    super::edgeless_toolbar_tests::maybe_save_png(&app, win, "w24e2-region-outline.png");

    // Verify tool returned to Select and pinned_region is active.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
            assert!(v.pinned_edgeless_region().is_some());
            assert!(v.edgeless.authoring.gesture.is_none());
        })
    })
    .unwrap();
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_right_button_drag_promotes_above_3px_and_short_click_emits_zero_events() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_region_tools(
                vec![test_region_spec(true)],
                Some(Rc::new(move |dispatch, _, _| {
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Short right-click (<= 3px) must emit zero region events.
    hw.dispatch_input(mouse_down(MouseButton::Right, 260.0, 220.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Right), 261.0, 221.0));
    hw.dispatch_input(mouse_up(MouseButton::Right, 261.0, 221.0));
    platform.run_until_parked();
    assert!(
        events.borrow().is_empty(),
        "short right-click (<= 3px) must emit zero region events"
    );

    // Dismiss any context menu opened by the short right-click.
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();

    // 2. Right-button drag (> 3px) promotes to RegionSelect and completes cleanly.
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 200.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Right), 360.0, 310.0));
    let is_right_gesture = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                matches!(
                    v.edgeless.authoring.gesture,
                    Some(EdgelessGesture::RegionSelect {
                        button: MouseButton::Right,
                        ..
                    })
                )
            })
        })
        .unwrap();
    assert!(
        is_right_gesture,
        "right-button drag > 3px must enter RegionSelect {{ button: Right }}"
    );
    hw.dispatch_input(mouse_up(MouseButton::Right, 360.0, 310.0));
    platform.run_until_parked();

    let recorded = events.borrow();
    assert_eq!(recorded.len(), 1);
    assert!(matches!(
        recorded[0].outcome,
        EdgelessRegionOutcome::Completed { .. }
    ));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_cancel_paths_emit_single_cancelled_and_readonly_falls_back_to_hand() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_region_tools(
                vec![test_region_spec(false)],
                Some(Rc::new(move |dispatch, _, _| {
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Escape cancels armed session with exactly one Cancelled.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);

    // 2. Re-clicking the same armed tool toggles it off with one Cancelled.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
            assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
        })
    })
    .unwrap();
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);

    // 3. Flipping readonly while armed cancels and falls back to EdgelessTool::Hand.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
            v.set_edgeless_readonly(true, w, cx);
            assert_eq!(
                v.edgeless.authoring.tool,
                EdgelessTool::Hand,
                "readonly transition must fall back to Hand, never Select"
            );
        })
    })
    .unwrap();
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);

    // 4. Restore writable, arm, switch to Page mode -> single Cancelled.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_readonly(false, w, cx);
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
            v.set_mode(PlaygroundMode::Page, w, cx);
        })
    })
    .unwrap();
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_escape_mid_drag_and_pinned_abort_before_defer_and_right_drag_edges() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_region_tools(
                vec![test_region_spec(true)],
                Some(Rc::new(move |dispatch, _, _| {
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. Guard P1-1a: Escape mid-drag emits 1 Cancelled and returns tool to Select.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 340.0, 260.0));
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
            assert!(v.edgeless.authoring.gesture.is_none());
        })
    })
    .unwrap();

    // 2. Guard P1-1b: Escape while PinnedHighlight clears pinned_region with 0 duplicate events.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 360.0, 280.0));
    hw.dispatch_input(mouse_up(MouseButton::Left, 360.0, 280.0));
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert!(matches!(
        events.borrow()[0].outcome,
        EdgelessRegionOutcome::Completed { .. }
    ));
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    assert_eq!(
        events.borrow().len(),
        1,
        "Escape on PinnedHighlight must emit 0 duplicate events"
    );
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(v.pinned_edgeless_region().is_none());
        })
    })
    .unwrap();

    // 3. Astra P1-1: abort between MouseUp and window.defer delivers 1 Cancelled, 0 Completed.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 360.0, 280.0));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let up = MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(360.0), px(280.0)),
                modifiers: Modifiers::none(),
                click_count: 1,
            };
            assert!(v.finish_region_pointer_up(MouseButton::Left, &up, w, cx));
            assert!(v.abort_edgeless_region_tool(None, Some(w), cx));
        })
    })
    .unwrap();
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);

    // 4. Astra P1-3: right-press + immediate distant right-up (no intermediate move) completes.
    events.borrow_mut().clear();
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    hw.dispatch_input(mouse_up(MouseButton::Right, 380.0, 290.0));
    platform.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert!(matches!(
        events.borrow()[0].outcome,
        EdgelessRegionOutcome::Completed { .. }
    ));

    // 5. Astra P1-3: abort(None) clears PendingRightRegionDrag and returns true.
    events.borrow_mut().clear();
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let _ = v.abort_edgeless_region_tool(None, Some(w), cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            assert!(
                v.abort_edgeless_region_tool(None, Some(w), cx),
                "abort(None) must clear PendingRightRegionDrag and return true"
            );
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_move(Some(MouseButton::Right), 380.0, 290.0));
    hw.dispatch_input(mouse_up(MouseButton::Right, 380.0, 290.0));
    platform.run_until_parked();
    assert!(events.borrow().is_empty());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_multi_button_mutex_and_drag_hotkey_isolation() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_region_tools(
                vec![test_region_spec(true)],
                Some(Rc::new(move |dispatch, _, _| {
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. P1-1a: Left RegionSelect active -> middle-down + move must NOT pan camera.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 300.0, 240.0));
    let cam_before = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
        .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Middle, 300.0, 240.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 340.0, 260.0));
    let cam_after = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
        .unwrap();
    assert_eq!(
        cam_before, cam_after,
        "middle-down during region drag must not pan camera"
    );
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();

    // 2. P1-1b: Right-down (pending) + Left-down + distant Right-up must NOT emit Completed.
    events.borrow_mut().clear();
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    hw.dispatch_input(mouse_down(MouseButton::Left, 240.0, 180.0));
    hw.dispatch_input(mouse_up(MouseButton::Right, 390.0, 300.0));
    hw.dispatch_input(mouse_up(MouseButton::Left, 240.0, 180.0));
    platform.run_until_parked();
    assert!(
        events.borrow().is_empty(),
        "left-down after pending right-down must cancel pending right-drag so right-up never emits Completed"
    );

    // 3. P1-1c: Right RegionSelect active -> left-down must NOT overwrite in-flight right gesture.
    events.borrow_mut().clear();
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Right), 340.0, 260.0));
    hw.dispatch_input(mouse_down(MouseButton::Left, 260.0, 200.0));
    let still_right = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                matches!(
                    v.edgeless.authoring.gesture,
                    Some(EdgelessGesture::RegionSelect {
                        button: MouseButton::Right,
                        ..
                    })
                )
            })
        })
        .unwrap();
    assert!(
        still_right,
        "left-down during active right RegionSelect must not overwrite it"
    );
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();

    // 4. P1-2: Preserved canvas selection must NOT be mutated by F / Delete / Backspace / Cmd+A
    // during an active region drag (0 commits, selection unchanged).
    events.borrow_mut().clear();
    let (selected_id, commits_before) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let target = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| {
                        !item.locked
                            && item.kind == blocksuite_editor::edgeless::SpatialItemKind::Shape
                    })
                    .expect("unlocked shape in showcase")
                    .id
                    .clone();
                v.edgeless.authoring.selection.clear();
                v.edgeless.authoring.selection.insert(target.clone());
                let commits = v.local_commits();
                v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
                (target, commits)
            })
        })
        .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 340.0, 260.0));
    for key in ["f", "delete", "backspace", "cmd-a"] {
        hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }));
    }
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(
                v.local_commits(),
                commits_before,
                "hotkeys during region drag must produce 0 document commits"
            );
            assert_eq!(
                v.edgeless.authoring.selection.len(),
                1,
                "hotkeys during region drag must preserve pre-drag selection"
            );
            assert!(v.edgeless.authoring.selection.contains(&selected_id));
        })
    })
    .unwrap();
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_key_char_switch_skips_mindmap_typing_and_canvas_press_guards_caption() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_edgeless_region_tools(
                vec![test_region_spec(true)],
                Some(Rc::new(move |dispatch, _, _| {
                    events_cb.borrow_mut().push(dispatch);
                })),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. P1-1: Select an unlocked mindmap node, start left region drag, and send `v` with
    // `key_char: Some("v")` (as macOS keyboards emit) -> must cancel drag cleanly with 0 commits
    // and never start mindmap node text editing.
    let (mm_node_id, commits_before) = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let target = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| !item.locked && item.in_mindmap)
                    .expect("unlocked mindmap node in showcase")
                    .id
                    .clone();
                v.edgeless.authoring.selection.clear();
                v.edgeless.authoring.selection.insert(target.clone());
                let commits = v.local_commits();
                v.edgeless_select_tool(EdgelessTool::CustomRegion(TEST_REGION_TOOL_ID), w, cx);
                (target, commits)
            })
        })
        .unwrap();
    hw.dispatch_input(mouse_down(MouseButton::Left, 220.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Left), 340.0, 260.0));
    let mut v_ks = Keystroke::parse("v").unwrap();
    v_ks.key_char = Some("v".into());
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: v_ks,
        is_held: false,
        prefer_character_input: false,
    }));
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert_eq!(
                v.local_commits(),
                commits_before,
                "0 commits on mindmap node"
            );
            assert!(
                v.edgeless.authoring.inline_edit.is_none(),
                "tool switch during region drag must not start mindmap inline editing"
            );
            assert_eq!(v.edgeless.authoring.tool, EdgelessTool::Select);
            assert!(v.edgeless.authoring.selection.contains(&mm_node_id));
        })
    })
    .unwrap();
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].outcome, EdgelessRegionOutcome::Cancelled);

    // 2. P1-2: `on_edgeless_canvas_press` entry guards both pending right-drag and promoted
    // right-drag before caption/latex hit-testing can run.
    events.borrow_mut().clear();
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let press = MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(240.0), px(180.0)),
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            };
            v.on_edgeless_canvas_press(&press, w, cx);
        })
    })
    .unwrap();
    hw.dispatch_input(mouse_up(MouseButton::Right, 390.0, 300.0));
    hw.dispatch_input(mouse_up(MouseButton::Left, 240.0, 180.0));
    platform.run_until_parked();
    assert!(
        events.borrow().is_empty(),
        "on_edgeless_canvas_press must clear pending_right_drag so right-up never completes"
    );

    // Promoted right-drag: `on_edgeless_canvas_press` must ignore left click and keep gesture.
    hw.dispatch_input(mouse_down(MouseButton::Right, 240.0, 180.0));
    hw.dispatch_input(mouse_move(Some(MouseButton::Right), 340.0, 260.0));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let press = MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(260.0), px(200.0)),
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            };
            v.on_edgeless_canvas_press(&press, w, cx);
            assert!(v.caption_editor.is_none());
            assert!(matches!(
                v.edgeless.authoring.gesture,
                Some(EdgelessGesture::RegionSelect {
                    button: MouseButton::Right,
                    ..
                })
            ));
        })
    })
    .unwrap();
}
