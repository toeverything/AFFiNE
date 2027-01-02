//! Regression tests for primary-modifier (`Cmd` on macOS, `Ctrl` elsewhere) + left-button
//! blank-canvas region drag invocation in `PlaygroundView`.

use std::{cell::RefCell, rc::Rc};

use blocksuite_editor::edgeless::{
    EdgelessGesture, EdgelessRegionDispatch, EdgelessRegionToolSpec,
};
use ui::{
    KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, point, px,
};

use super::start_edgeless_toolbar_view;

const TEST_REGION_TOOL_ID: &str = "contrib.test.region_select";
const TEST_REGION_SVG: &str = r#"<svg viewBox="0 0 24 24" width="24" height="24"><rect x="4" y="4" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#;

fn spec_with_flags(
    allow_right_button_drag: bool,
    allow_primary_modifier_drag: bool,
) -> EdgelessRegionToolSpec {
    EdgelessRegionToolSpec {
        id: TEST_REGION_TOOL_ID,
        label: "Region Select",
        label_in: None,
        icon_key: "contrib.test.region_select.icon",
        icon_svg: TEST_REGION_SVG,
        shortcut_hint: None,
        allow_right_button_drag,
        allow_primary_modifier_drag,
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn region_tool_primary_modifier_drag_matrix_and_blank_click_semantics() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let events: Rc<RefCell<Vec<EdgelessRegionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
    let events_cb = Rc::clone(&events);

    let primary_mod = app.update(|cx| {
        if matches!(
            cx.platform_info().os,
            ui::OperatingSystem::Mac | ui::OperatingSystem::Ios
        ) {
            Modifiers::command()
        } else {
            Modifiers::control()
        }
    });

    let down_with = |button: MouseButton, x: f32, y: f32, modifiers: Modifiers| {
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: point(px(x), px(y)),
            modifiers,
            click_count: 1,
            first_mouse: false,
        })
    };
    let move_with = |button: Option<MouseButton>, x: f32, y: f32, modifiers: Modifiers| {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: button,
            modifiers,
        })
    };
    let up_with = |button: MouseButton, x: f32, y: f32, modifiers: Modifiers| {
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: point(px(x), px(y)),
            modifiers,
            click_count: 1,
        })
    };

    // 1. All four `(allow_right_button_drag, allow_primary_modifier_drag)` combinations behave
    // strictly independently.
    for (allow_right, allow_primary) in [(false, false), (false, true), (true, false), (true, true)]
    {
        events.borrow_mut().clear();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let cb = Rc::clone(&events_cb);
                v.set_edgeless_region_tools(
                    vec![spec_with_flags(allow_right, allow_primary)],
                    Some(Rc::new(move |dispatch, _, _| {
                        cb.borrow_mut().push(dispatch);
                    })),
                    cx,
                );
            })
        })
        .unwrap();
        hw.request_frame();

        // Primary-modifier left drag on empty canvas.
        hw.dispatch_input(down_with(MouseButton::Left, 480.0, 320.0, primary_mod));
        hw.dispatch_input(move_with(
            Some(MouseButton::Left),
            620.0,
            440.0,
            primary_mod,
        ));
        let in_region_left = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    matches!(
                        v.edgeless.authoring.gesture,
                        Some(EdgelessGesture::RegionSelect {
                            button: MouseButton::Left,
                            ..
                        })
                    )
                })
            })
            .unwrap();
        assert_eq!(
            in_region_left, allow_primary,
            "combo ({allow_right}, {allow_primary}): primary-modifier left drag mismatch"
        );
        hw.dispatch_input(up_with(MouseButton::Left, 620.0, 440.0, primary_mod));
        platform.run_until_parked();
        assert_eq!(
            events.borrow().len(),
            usize::from(allow_primary),
            "combo ({allow_right}, {allow_primary}): primary-modifier completion count"
        );

        // Right-button drag on empty canvas.
        events.borrow_mut().clear();
        hw.dispatch_input(down_with(
            MouseButton::Right,
            480.0,
            320.0,
            Modifiers::none(),
        ));
        hw.dispatch_input(move_with(
            Some(MouseButton::Right),
            620.0,
            440.0,
            Modifiers::none(),
        ));
        let in_region_right = app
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
        assert_eq!(
            in_region_right, allow_right,
            "combo ({allow_right}, {allow_primary}): right-button drag mismatch"
        );
        hw.dispatch_input(up_with(MouseButton::Right, 620.0, 440.0, Modifiers::none()));
        platform.run_until_parked();
        assert_eq!(
            events.borrow().len(),
            usize::from(allow_right),
            "combo ({allow_right}, {allow_primary}): right-button completion count"
        );
        // Dismiss any context menu opened when `allow_right == false`.
        hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        }));
        platform.run_until_parked();
    }

    // 2. With `allow_primary_modifier_drag: true`:
    //    - Short click (<= 3px) emits zero region events and clears existing selection.
    //    - `Shift+Drag` and `Primary+Shift+Drag` / `Primary+Alt+Drag` do NOT start region drag.
    //    - `Primary+Click` on a hit element does NOT start region drag.
    //    - `Escape` cancels pending primary-modifier drag cleanly.
    events.borrow_mut().clear();
    let hit_screen = app
        .update(|cx| {
            win.update(cx, |v, w, cx| {
                let cb = Rc::clone(&events_cb);
                v.set_edgeless_region_tools(
                    vec![spec_with_flags(false, true)],
                    Some(Rc::new(move |dispatch, _, _| {
                        cb.borrow_mut().push(dispatch);
                    })),
                    cx,
                );
                let first_id = v.edgeless.authoring.painted_items[0].id.clone();
                let first_rect = v.edgeless.authoring.painted_items[0].rect;
                v.edgeless.authoring.selection.insert(first_id);
                let (vp_origin, _) = v.canvas_rect(w);
                v.edgeless.camera.world_to_screen(
                    point(
                        px(first_rect.x + first_rect.w * 0.5),
                        px(first_rect.y + first_rect.h * 0.5),
                    ),
                    vp_origin,
                )
            })
        })
        .unwrap();
    hw.request_frame();

    // Short primary-modifier click on empty canvas clears selection and emits zero region events.
    hw.dispatch_input(down_with(MouseButton::Left, 480.0, 320.0, primary_mod));
    hw.dispatch_input(move_with(
        Some(MouseButton::Left),
        481.0,
        321.0,
        primary_mod,
    ));
    hw.dispatch_input(up_with(MouseButton::Left, 481.0, 321.0, primary_mod));
    platform.run_until_parked();
    assert!(events.borrow().is_empty());
    let sel_empty = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless.authoring.selection.is_empty()))
        .unwrap();
    assert!(
        sel_empty,
        "short primary-modifier blank click (<= 3px) must still clear selection"
    );

    // Shift+Drag and Primary+Shift / Primary+Alt must not start RegionSelect.
    for mods in [
        Modifiers::shift(),
        Modifiers {
            shift: true,
            ..primary_mod
        },
        Modifiers {
            alt: true,
            ..primary_mod
        },
    ] {
        hw.dispatch_input(down_with(MouseButton::Left, 480.0, 320.0, mods));
        hw.dispatch_input(move_with(Some(MouseButton::Left), 600.0, 420.0, mods));
        let is_region = app
            .update(|cx| win.update(cx, |v, _, _| v.is_region_drag_active()))
            .unwrap();
        assert!(
            !is_region,
            "modifiers {mods:?} must not trigger primary-modifier region drag"
        );
        hw.dispatch_input(up_with(MouseButton::Left, 600.0, 420.0, mods));
        platform.run_until_parked();
    }
    assert!(events.borrow().is_empty());

    // Primary-modifier press on a hit element must not enter pending region drag.
    hw.dispatch_input(down_with(
        MouseButton::Left,
        f32::from(hit_screen.x),
        f32::from(hit_screen.y),
        primary_mod,
    ));
    let has_pending = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                v.edgeless_runtime.region_tools.pending_drag.is_some()
            })
        })
        .unwrap();
    assert!(
        !has_pending,
        "primary-modifier click on an element must not arm blank-canvas region drag"
    );
    hw.dispatch_input(up_with(
        MouseButton::Left,
        f32::from(hit_screen.x),
        f32::from(hit_screen.y),
        primary_mod,
    ));
    platform.run_until_parked();

    // Escape during pending primary-modifier drag cancels cleanly.
    hw.dispatch_input(down_with(MouseButton::Left, 480.0, 320.0, primary_mod));
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: false,
        prefer_character_input: false,
    }));
    hw.dispatch_input(move_with(
        Some(MouseButton::Left),
        620.0,
        440.0,
        primary_mod,
    ));
    hw.dispatch_input(up_with(MouseButton::Left, 620.0, 440.0, primary_mod));
    platform.run_until_parked();
    assert!(events.borrow().is_empty());
}
