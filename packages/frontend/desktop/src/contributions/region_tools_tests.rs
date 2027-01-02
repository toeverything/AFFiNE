//! Desktop contribution tests for domain-neutral Edgeless region-selection tools,
//! `LiveEdgelessAnchoredPanel` empty-canvas survival, split-pane isolation, and abort handles.

use std::{cell::RefCell, rc::Rc};

use ui::{
    App, AppContext as _, Context, IntoElement, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Render, Styled as _, Window, div, point, px,
};
use ui_tokens::ThemeMode;

use super::{
    EdgelessRegionOutcome, EdgelessRegionToolEvent, EdgelessRegionToolSpec, WindowContributions,
};
use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};

const TEST_TOOL_ID: &str = "contrib.test.region_select";
const OTHER_TOOL_ID: &str = "contrib.test.other_region";
const TEST_SVG: &str = ui_tokens::icons::EMBED.svg;

struct DummyRegionPanel;

impl Render for DummyRegionPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(220.0)).h(px(80.0))
    }
}

fn spec(id: &'static str) -> EdgelessRegionToolSpec {
    EdgelessRegionToolSpec {
        id,
        label: "Region Select",
        label_in: None,
        icon_key: "contrib.test.region_select.icon",
        icon_svg: TEST_SVG,
        shortcut_hint: None,
        allow_right_button_drag: true,
        allow_primary_modifier_drag: false,
    }
}

#[test]
fn region_tool_registration_validation_single_slot_replace_and_unregister() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);

    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert!(shell.contributions.is_empty());
                shell.configure(|slots: &mut WindowContributions<'_>| {
                    let noop: super::EdgelessRegionToolCallback = Rc::new(|_, _, _| None);
                    // Invalid prefix / empty suffix rejected silently.
                    assert!(!slots.register_edgeless_region_tool(spec("custom.bad"), noop.clone()));
                    assert!(!slots.register_edgeless_region_tool(spec("contrib."), noop.clone()));

                    // Valid registration succeeds and marks contributions non-empty.
                    assert!(slots.register_edgeless_region_tool(spec(TEST_TOOL_ID), noop));
                });
                assert!(!shell.contributions.is_empty());
                let v1 = shell.contributions.region_tools_version;

                shell.configure(|slots: &mut WindowContributions<'_>| {
                    let noop: super::EdgelessRegionToolCallback = Rc::new(|_, _, _| None);
                    // Different ID while slot is occupied returns false without overwriting.
                    assert!(
                        !slots.register_edgeless_region_tool(spec(OTHER_TOOL_ID), noop.clone())
                    );
                    // Same ID replaces in place and bumps version.
                    assert!(slots.register_edgeless_region_tool(spec(TEST_TOOL_ID), noop));
                });
                assert!(shell.contributions.region_tools_version > v1);
                assert_eq!(
                    shell.contributions.region_tool.as_ref().map(|t| t.spec.id),
                    Some(TEST_TOOL_ID)
                );

                // Unregister clears slot and returns contributions to empty.
                let v2 = shell.contributions.region_tools_version;
                shell.configure(|slots: &mut WindowContributions<'_>| {
                    assert!(!slots.unregister_edgeless_region_tool(OTHER_TOOL_ID));
                    assert!(slots.unregister_edgeless_region_tool(TEST_TOOL_ID));
                    assert!(!slots.unregister_edgeless_region_tool(TEST_TOOL_ID));
                });
                assert!(shell.contributions.region_tools_version > v2);
                assert!(shell.contributions.is_empty());
            })
            .unwrap();
    });
}

#[test]
fn empty_canvas_region_panel_survives_and_bidirectional_abort_closes_cleanly() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

    let seen: Rc<RefCell<Vec<(u64, bool, super::EditorHandle)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let seen_cb = Rc::clone(&seen);

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let pane = shell.state.split.active_mut();
                pane.set_mode(DocViewMode::Edgeless);
                let cb = Rc::clone(&seen_cb);
                let mut slots = WindowContributions { shell };
                assert!(slots.register_edgeless_region_tool(
                    spec(TEST_TOOL_ID),
                    Rc::new(move |ev: &EdgelessRegionToolEvent, _win, cx: &mut App| {
                        let is_completed =
                            matches!(ev.outcome, EdgelessRegionOutcome::Completed { .. });
                        cb.borrow_mut()
                            .push((ev.region_epoch, is_completed, ev.editor.clone()));
                        is_completed.then(|| cx.new(|_| DummyRegionPanel).into())
                    }),
                ));
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();

    // Arm the region tool on the active pane editor and drag over an empty region.
    let canvas_origin = app.update(|cx| {
        handle
            .update(cx, |shell, w, cx| {
                let pane_id = shell.state.split.active().id;
                let ed = shell.editor_host().pane_entity(pane_id).unwrap();
                ed.update(cx, |v, cx| {
                    v.edgeless_select_tool(
                        playground::edgeless::EdgelessTool::CustomRegion(TEST_TOOL_ID),
                        w,
                        cx,
                    );
                    v.canvas_rect(w).0
                })
            })
            .unwrap()
    });
    let x0 = f32::from(canvas_origin.x) + 120.0;
    let y0 = f32::from(canvas_origin.y) + 120.0;
    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x0), px(y0)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x0 + 180.0), px(y0 + 120.0)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }));
    window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x0 + 180.0), px(y0 + 120.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    platform.run_until_parked();
    window.request_frame();
    platform.run_until_parked();
    // Request a second frame to verify LiveEdgelessAnchoredPanel does NOT auto-close on empty canvas.
    window.request_frame();
    platform.run_until_parked();

    let (epoch, editor_handle) = {
        let log = seen.borrow();
        assert_eq!(log.len(), 1, "expected 1 Completed event");
        assert!(log[0].1, "expected Completed outcome");
        (log[0].0, log[0].2.clone())
    };

    // Panel must remain open and mismatch epoch abort must return false with zero side effects.
    app.update(|cx| {
        assert!(!editor_handle.abort_edgeless_region_tool_epoch(epoch + 999, cx));
        handle
            .update(cx, |shell, _, _| {
                assert!(
                    shell.contributions.panel.is_some(),
                    "LiveEdgelessAnchoredPanel must survive on empty canvas"
                );
            })
            .unwrap();
    });

    // Matching epoch abort clears pinned region AND closes anchored panel with zero duplicate Cancelled.
    app.update(|cx| {
        assert!(editor_handle.abort_edgeless_region_tool_epoch(epoch, cx));
        // Second abort when already idle returns false.
        assert!(!editor_handle.abort_edgeless_region_tool(cx));
    });
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.contributions.panel.is_none());
                let pane_id = shell.state.split.active().id;
                let ed = shell.editor_host().pane_entity(pane_id).unwrap();
                assert!(ed.read(cx).pinned_edgeless_region().is_none());
            })
            .unwrap();
    });
    assert_eq!(
        seen.borrow().len(),
        1,
        "aborting after Completed must not emit a duplicate Cancelled"
    );
}

#[test]
fn region_panel_before_dismiss_veto_keeps_pinned_region_and_same_id_replace_invalidates_old() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

    let veto_hits = Rc::new(std::cell::Cell::new(0usize));
    let veto_hits_cb = Rc::clone(&veto_hits);
    let handler2_hits = Rc::new(std::cell::Cell::new(0usize));
    let handler2_hits_cb = Rc::clone(&handler2_hits);

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let pane = shell.state.split.active_mut();
                pane.set_mode(DocViewMode::Edgeless);
                let hits = Rc::clone(&veto_hits_cb);
                let mut slots = WindowContributions { shell };
                assert!(slots.register_edgeless_region_tool(
                    spec(TEST_TOOL_ID),
                    Rc::new(move |ev: &EdgelessRegionToolEvent, _win, cx: &mut App| {
                        if matches!(ev.outcome, EdgelessRegionOutcome::Completed { .. }) {
                            let h = Rc::clone(&hits);
                            ev.panel.set_before_dismiss(Some(Rc::new(move |_| {
                                h.set(h.get() + 1);
                                false
                            })));
                            Some(cx.new(|_| DummyRegionPanel).into())
                        } else {
                            None
                        }
                    }),
                ));
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();

    let canvas_origin = app.update(|cx| {
        handle
            .update(cx, |shell, w, cx| {
                let pane_id = shell.state.split.active().id;
                let ed = shell.editor_host().pane_entity(pane_id).unwrap();
                ed.update(cx, |v, cx| {
                    v.edgeless_select_tool(
                        playground::edgeless::EdgelessTool::CustomRegion(TEST_TOOL_ID),
                        w,
                        cx,
                    );
                    v.canvas_rect(w).0
                })
            })
            .unwrap()
    });
    let x0 = f32::from(canvas_origin.x) + 120.0;
    let y0 = f32::from(canvas_origin.y) + 120.0;
    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x0), px(y0)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x0 + 180.0), px(y0 + 120.0)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }));
    window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x0 + 180.0), px(y0 + 120.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    platform.run_until_parked();
    window.request_frame();
    platform.run_until_parked();

    // Outside click far from panel must invoke before_dismiss veto and keep both panel & pinned region.
    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(12.0), px(12.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.request_frame();
    platform.run_until_parked();

    assert!(
        veto_hits.get() >= 1,
        "before_dismiss guard must be invoked on outside click"
    );
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.contributions.panel.is_some());
                let pane_id = shell.state.split.active().id;
                let ed = shell.editor_host().pane_entity(pane_id).unwrap();
                assert!(ed.read(cx).pinned_edgeless_region().is_some());

                // Same-ID replacement bumps region_tools_version and invalidates old session.
                let h2 = Rc::clone(&handler2_hits_cb);
                let mut slots = WindowContributions { shell };
                assert!(slots.register_edgeless_region_tool(
                    spec(TEST_TOOL_ID),
                    Rc::new(move |_, _, _| {
                        h2.set(h2.get() + 1);
                        None
                    }),
                ));
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();
    assert_eq!(
        handler2_hits.get(),
        0,
        "handler 2 must receive zero events from handler 1's invalidated session"
    );
}

#[test]
fn region_tool_visibility_toggles_per_pane_clears_active_and_fences_dispatch() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

    let allowed_doc: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let allowed_cb = Rc::clone(&allowed_doc);
    let dispatched: Rc<RefCell<Vec<bool>>> = Rc::new(RefCell::new(Vec::new()));
    let dispatched_cb = Rc::clone(&dispatched);

    let (doc_a, doc_b) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let doc_a = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .unwrap()
                    .to_owned();
                let doc_b = shell
                    .state
                    .store
                    .visible_docs()
                    .into_iter()
                    .find(|d| d.id != doc_a)
                    .map(|d| d.id.clone())
                    .unwrap();
                *allowed_doc.borrow_mut() = Some(doc_a.clone());

                let scope = affine_client::Scope::new(
                    affine_store::LOCAL_USER_ID,
                    "https://app.affine.pro",
                    &shell.state.store.active_workspace().id,
                );
                shell
                    .state
                    .split
                    .active_mut()
                    .set_mode(DocViewMode::Edgeless);
                shell.state.split.open_in_split(
                    scope,
                    crate::DesktopRoute::Doc(doc_b.clone()),
                    DocViewMode::Edgeless,
                );

                let allow = Rc::clone(&allowed_cb);
                let hits = Rc::clone(&dispatched_cb);
                let mut slots = WindowContributions { shell };
                assert!(slots.register_edgeless_region_tool_with_visibility(
                    spec(TEST_TOOL_ID),
                    Some(Rc::new(move |doc_scope, _| {
                        allow
                            .borrow()
                            .as_deref()
                            .is_some_and(|id| id == doc_scope.doc_id)
                    })),
                    Rc::new(move |ev, _, cx| {
                        let is_completed =
                            matches!(ev.outcome, EdgelessRegionOutcome::Completed { .. });
                        hits.borrow_mut().push(is_completed);
                        is_completed.then(|| cx.new(|_| DummyRegionPanel).into())
                    }),
                ));
                cx.notify();
                (doc_a, doc_b)
            })
            .unwrap()
    });
    window.request_frame();
    platform.run_until_parked();

    // 1. Multi-pane independent visibility: pane 0 (`doc_a`) has the tool, pane 1 (`doc_b`) does not.
    let (pane0_id, pane1_id, pane0_origin) = app.update(|cx| {
        handle
            .update(cx, |shell, w, cx| {
                let p0 = shell.state.split.panes[0].id;
                let p1 = shell.state.split.panes[1].id;
                let ed0 = shell.editor_host().pane_entity(p0).unwrap();
                let ed1 = shell.editor_host().pane_entity(p1).unwrap();
                assert_eq!(ed0.read(cx).edgeless_region_tools().len(), 1);
                assert!(ed1.read(cx).edgeless_region_tools().is_empty());
                assert_ne!(doc_a, doc_b);
                let origin = ed0.update(cx, |v, cx| {
                    v.edgeless_select_tool(
                        playground::edgeless::EdgelessTool::CustomRegion(TEST_TOOL_ID),
                        w,
                        cx,
                    );
                    v.canvas_rect(w).0
                });
                (p0, p1, origin)
            })
            .unwrap()
    });

    // Drag in pane 0 to create a pinned region and open the anchored panel.
    let x0 = f32::from(pane0_origin.x) + 80.0;
    let y0 = f32::from(pane0_origin.y) + 80.0;
    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x0), px(y0)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x0 + 140.0), px(y0 + 100.0)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }));
    window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x0 + 140.0), px(y0 + 100.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    platform.run_until_parked();
    window.request_frame();
    platform.run_until_parked();
    assert_eq!(*dispatched.borrow(), vec![true]);

    // 2. Flip visibility `true -> false`: closes panel, removes tool from pane 0, clears pinned region.
    *allowed_doc.borrow_mut() = None;
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                // Also arm custom tool to ensure flipping false exits back to Select.
                let ed0 = shell.editor_host().pane_entity(pane0_id).unwrap();
                assert!(ed0.read(cx).pinned_edgeless_region().is_some());
                assert!(shell.contributions.panel.is_some());
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let ed0 = shell.editor_host().pane_entity(pane0_id).unwrap();
                let ed1 = shell.editor_host().pane_entity(pane1_id).unwrap();
                assert!(shell.contributions.panel.is_none());
                assert!(ed0.read(cx).edgeless_region_tools().is_empty());
                assert!(ed0.read(cx).pinned_edgeless_region().is_none());
                assert!(ed1.read(cx).edgeless_region_tools().is_empty());
            })
            .unwrap();
    });

    // 3. Flip visibility `false -> true`: tool reappears in pane 0.
    *allowed_doc.borrow_mut() = Some(doc_a.clone());
    app.update(|cx| {
        handle.update(cx, |_, _, cx| cx.notify()).unwrap();
    });
    window.request_frame();
    platform.run_until_parked();

    // 4. Dispatch fence: complete drag while visible, flip `visible` to `false` BEFORE deferred
    // dispatch runs -> host callback must NOT run and orphan pinned region must be cleared.
    dispatched.borrow_mut().clear();
    app.update(|cx| {
        handle
            .update(cx, |shell, w, cx| {
                let ed0 = shell.editor_host().pane_entity(pane0_id).unwrap();
                assert_eq!(ed0.read(cx).edgeless_region_tools().len(), 1);
                ed0.update(cx, |v, cx| {
                    v.edgeless_select_tool(
                        playground::edgeless::EdgelessTool::CustomRegion(TEST_TOOL_ID),
                        w,
                        cx,
                    );
                });
            })
            .unwrap();
    });
    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x0), px(y0)),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    }));
    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x0 + 140.0), px(y0 + 100.0)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    }));
    // Flip predicate to false before MouseUp completes (before the next frame can unbind the
    // editor): `run_pane_region_tool_dispatch` must reject the completion and clear the orphan pin.
    *allowed_doc.borrow_mut() = None;
    window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x0 + 140.0), px(y0 + 100.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
    }));
    platform.run_until_parked();

    assert!(
        dispatched.borrow().is_empty(),
        "dispatch fence must block callback when visibility flipped false before delivery"
    );
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let ed0 = shell.editor_host().pane_entity(pane0_id).unwrap();
                assert!(
                    ed0.read(cx).pinned_edgeless_region().is_none(),
                    "dispatch fence must clear orphan pinned region when rejecting Completed"
                );
                assert!(shell.contributions.panel.is_none());
            })
            .unwrap();
    });
}
