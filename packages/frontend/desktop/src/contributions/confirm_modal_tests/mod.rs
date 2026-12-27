//! Tests for `WindowContributions::confirm_modal` (single settlement, mutual exclusion,
//! anchored-panel preservation on dismiss, preemption/scope-change settlement, and custom
//! destructive styling).

mod preemption;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui::{
    AnyWindowHandle, Context, FocusHandle, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, Point, Render, Window, point, prelude::*, px,
};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{DesktopAppState, DesktopModal, editor_host::tests::open_test_shell};

thread_local! {
    static CAPTURED_HANDLE: RefCell<Option<ShellConfirmModal>> = const { RefCell::new(None) };
    static PANEL_FOCUS: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
    static OPEN_DURING_RENDER_RESULT: Cell<Option<bool>> = const { Cell::new(None) };
    static OPEN_DURING_SUBVIEW_RENDER_RESULT: Cell<Option<bool>> = const { Cell::new(None) };
    static RENDER_TAB_CALLS: Cell<usize> = const { Cell::new(0) };
    static RENDER_TAB_ENTITY: RefCell<Option<ui::Entity<RenderGuardTab>>> = const { RefCell::new(None) };
}

struct SamplePanel {
    focus: FocusHandle,
}

impl Render for SamplePanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        PANEL_FOCUS.with(|slot| *slot.borrow_mut() = Some(self.focus.clone()));
        ui::div()
            .id("contrib.sample_panel")
            .track_focus(&self.focus)
            .w(px(200.0))
            .h(px(80.0))
            .child("Sample Panel")
    }
}

struct RenderGuardTab;

impl Render for RenderGuardTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        RENDER_TAB_CALLS.with(|calls| calls.set(calls.get() + 1));
        CAPTURED_HANDLE.with(|slot| {
            if let Some(handle) = slot.borrow().as_ref() {
                let opened = handle.open(
                    ConfirmDialogSpec {
                        id: "contrib.confirm.during_subview_render",
                        title: "During Subview Render".into(),
                        body: "Rejected during subview render".into(),
                        confirm_label: "OK".into(),
                        cancel_label: None,
                        destructive: false,
                        on_result: Box::new(|_, _| {
                            panic!("rejected subview render-time open must not invoke on_result");
                        }),
                    },
                    cx,
                );
                OPEN_DURING_SUBVIEW_RENDER_RESULT.with(|cell| cell.set(Some(opened)));
            }
        });
        ui::div().id("contrib.render_guard_tab").child("Tab")
    }
}

fn configure_confirm_tests(slots: &mut WindowContributions<'_>) {
    let handle = slots.confirm_modal();
    CAPTURED_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));

    slots.add_sidebar_tab(SidebarTab {
        id: "contrib.confirm_test_tab",
        label: "Confirm Test",
        label_in: None,
        icon: icons::INFORMATION,
        placement: SidebarTabPlacement::AfterBuiltIn,
        visible: None,
        build: Rc::new(|_, cx| {
            CAPTURED_HANDLE.with(|slot| {
                if let Some(handle) = slot.borrow().as_ref() {
                    let opened = handle.open(
                        ConfirmDialogSpec {
                            id: "contrib.confirm.during_render",
                            title: "During Render".into(),
                            body: "Rejected during render".into(),
                            confirm_label: "OK".into(),
                            cancel_label: None,
                            destructive: false,
                            on_result: Box::new(|_, _| {
                                panic!("rejected render-time open must not invoke on_result");
                            }),
                        },
                        cx,
                    );
                    OPEN_DURING_RENDER_RESULT.with(|cell| cell.set(Some(opened)));
                }
            });
            let tab = cx.new(|_| RenderGuardTab);
            RENDER_TAB_ENTITY.with(|slot| *slot.borrow_mut() = Some(tab.clone()));
            tab.into()
        }),
    });

    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: "contrib.confirm_panel_action",
            label: "Panel Action",
            description: "Open a test panel.",
            group: "Test",
            icon: icons::INFORMATION.name,
            keywords: &["panel"],
            ..HostAction::default()
        },
        format_toolbar: false,
        slash_menu: false,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: None,
        run: Rc::new(|_, cx| {
            let focus = cx.focus_handle();
            Some(cx.new(|_| SamplePanel { focus }).into())
        }),
    });
}

struct ConfirmTestHarness {
    platform: Rc<ui::HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: ui::WindowHandle<DesktopShellView>,
    window: ui::HeadlessWindow,
    confirm: ShellConfirmModal,
}

impl ConfirmTestHarness {
    fn open() -> Self {
        CAPTURED_HANDLE.with(|slot| *slot.borrow_mut() = None);
        PANEL_FOCUS.with(|slot| *slot.borrow_mut() = None);
        OPEN_DURING_RENDER_RESULT.with(|cell| cell.set(None));

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-20");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.configure(configure_confirm_tests))
                .unwrap();
        });
        let confirm = CAPTURED_HANDLE
            .with(|slot| slot.borrow().clone())
            .expect("captured confirm modal handle");
        let harness = Self {
            platform,
            app,
            handle,
            window,
            confirm,
        };
        harness.frame();
        harness
    }

    fn frame(&self) {
        self.app
            .update(|cx| self.handle.update(cx, |_, _, cx| cx.notify()).unwrap());
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn mouse_down(&self, pos: Point<ui::Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
    }

    fn mouse_up(&self, pos: Point<ui::Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.frame();
    }

    fn click_point(&self, pos: Point<ui::Pixels>) {
        self.mouse_down(pos);
        self.mouse_up(pos);
    }

    fn press_shortcut_now(&self, spec: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, win, cx| {
                    win.dispatch_keystroke(Keystroke::parse(spec).unwrap(), cx);
                })
                .unwrap();
        });
    }

    fn press_key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, win, cx| {
                    win.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
        });
        self.frame();
    }

    fn snapshot_center(&self, id: &str) -> Point<ui::Pixels> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, win, _| {
                    let bounds = win.frame_snapshot().elements[id].bounds;
                    point(
                        px(bounds.x + bounds.width / 2.0),
                        px(bounds.y + bounds.height / 2.0),
                    )
                })
                .unwrap()
        })
    }
}

fn test_spec(
    id: &'static str,
    destructive: bool,
    cancel_label: Option<&'static str>,
    results: Rc<RefCell<Vec<bool>>>,
) -> ConfirmDialogSpec {
    ConfirmDialogSpec {
        id,
        title: "Confirm Title".into(),
        body: "Confirm Body".into(),
        confirm_label: "Proceed".into(),
        cancel_label: cancel_label.map(Into::into),
        destructive,
        on_result: Box::new(move |confirmed, _| results.borrow_mut().push(confirmed)),
    }
}

#[test]
fn confirm_modal_rejects_render_time_invalid_prefix_and_concurrent_or_builtin_modals() {
    let h = ConfirmTestHarness::open();

    // 1. Render-time calls (build + subview Render::render + independent subview redraw)
    //    are rejected without invoking callback.
    OPEN_DURING_RENDER_RESULT.with(|cell| cell.set(None));
    OPEN_DURING_SUBVIEW_RENDER_RESULT.with(|cell| cell.set(None));
    RENDER_TAB_CALLS.with(|calls| calls.set(0));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.inspector_tab = Some(crate::DocInspectorTab::Contributed(
                    "contrib.confirm_test_tab",
                ));
                cx.notify();
            })
            .unwrap();
    });
    h.frame();
    assert_eq!(
        OPEN_DURING_RENDER_RESULT.with(Cell::get),
        Some(false),
        "opening confirm_modal during build must return false"
    );
    assert_eq!(
        OPEN_DURING_SUBVIEW_RENDER_RESULT.with(Cell::get),
        Some(false),
        "opening confirm_modal during subview Render::render must return false"
    );
    let calls_before_redraw = RENDER_TAB_CALLS.with(Cell::get);
    assert!(calls_before_redraw >= 1);
    OPEN_DURING_SUBVIEW_RENDER_RESULT.with(|cell| cell.set(None));
    let tab_entity = RENDER_TAB_ENTITY
        .with(|slot| slot.borrow().clone())
        .expect("render guard tab entity");
    h.app.update(|cx| {
        tab_entity.update(cx, |_, cx| cx.notify());
    });
    h.frame();
    assert!(
        RENDER_TAB_CALLS.with(Cell::get) > calls_before_redraw,
        "independent subview redraw must invoke Render::render"
    );
    assert_eq!(
        OPEN_DURING_SUBVIEW_RENDER_RESULT.with(Cell::get),
        Some(false),
        "opening confirm_modal during independent subview redraw must return false"
    );

    // 2. Non-`contrib.` ID is rejected without invoking callback.
    let bad_id_results = Rc::new(RefCell::new(Vec::new()));
    let bad_opened = h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "desktop.not_contributed",
                false,
                None,
                bad_id_results.clone(),
            ),
            cx,
        )
    });
    assert!(!bad_opened);
    assert!(bad_id_results.borrow().is_empty());

    // 3. Built-in modal open blocks confirm_modal without invoking callback.
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.modal = Some(DesktopModal::Settings);
                cx.notify();
            })
            .unwrap();
    });
    let builtin_results = Rc::new(RefCell::new(Vec::new()));
    let builtin_opened = h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.blocked",
                false,
                None,
                builtin_results.clone(),
            ),
            cx,
        )
    });
    assert!(!builtin_opened);
    assert!(builtin_results.borrow().is_empty());
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.modal = None;
                cx.notify();
            })
            .unwrap();
    });

    // 4. Mutual exclusion: second open while one is active returns false without callback,
    //    and first-frame shortcut guards (`has_open_shell_overlay`, `blocks_app_tab_change`)
    //    are active immediately before the first frame.
    let first_results = Rc::new(RefCell::new(Vec::new()));
    let second_results = Rc::new(RefCell::new(Vec::new()));
    let tabs_before = h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| shell.state.split.panes[0].tabs.len())
            .unwrap()
    });
    let first_opened = h.app.update(|cx| {
        h.confirm.open(
            test_spec("contrib.confirm.first", true, None, first_results.clone()),
            cx,
        )
    });
    assert!(first_opened);
    let new_tab_shortcut = h.app.update(|cx| {
        if cx.platform_info().is_mac() {
            "cmd-t"
        } else {
            "ctrl-t"
        }
    });
    h.press_shortcut_now(new_tab_shortcut);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                assert!(shell.has_open_shell_overlay());
                assert!(shell.blocks_app_tab_change(cx));
                assert_eq!(
                    shell.state.split.panes[0].tabs.len(),
                    tabs_before,
                    "first-frame confirm modal must block new-tab shortcut dispatch"
                );
            })
            .unwrap();
    });

    let second_opened = h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.second",
                false,
                None,
                second_results.clone(),
            ),
            cx,
        )
    });
    assert!(!second_opened);
    assert!(second_results.borrow().is_empty());

    // Confirm first modal once via frame + Enter.
    h.frame();
    h.press_key("enter");
    assert_eq!(*first_results.borrow(), vec![true]);
}

#[test]
fn confirm_modal_dismiss_preserves_anchored_panel_and_focus_while_confirm_settles_once() {
    let h = ConfirmTestHarness::open();

    // Open an anchored panel and focus it.
    let (pane_id, doc_id) = h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                let pane_id = shell.state.split.active().id;
                let doc_id = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("active doc")
                    .to_owned();
                (pane_id, doc_id)
            })
            .unwrap()
    });
    let event = playground::HostActionEvent {
        id: "contrib.confirm_panel_action",
        surface: HostActionSurface::EmptyParagraph,
        page_id: doc_id,
        block_id: None,
        anchor: ui::Bounds {
            origin: point(px(120.0), px(120.0)),
            size: ui::size(px(20.0), px(20.0)),
        },
    };
    h.app.update(|cx| {
        let weak = h.handle.entity(cx).unwrap().downgrade();
        super::run_editor_action(&weak, pane_id, event, cx);
    });
    h.frame();
    let panel_focus = PANEL_FOCUS
        .with(|slot| slot.borrow().clone())
        .expect("panel focus handle");
    h.app.update(|cx| {
        h.handle
            .update(cx, |_, window, cx| {
                window.focus(&panel_focus, cx);
            })
            .unwrap();
    });
    h.frame();

    // Test every dismiss path: Cancel button, Close (X) button, Backdrop click, and Escape.
    for dismiss_kind in ["cancel", "close", "backdrop", "escape"] {
        let results = Rc::new(RefCell::new(Vec::new()));
        let opened = h.app.update(|cx| {
            h.confirm.open(
                test_spec(
                    "contrib.confirm.panel_guard",
                    true,
                    Some("Keep Editing"),
                    results.clone(),
                ),
                cx,
            )
        });
        assert!(opened, "{dismiss_kind}: open should succeed");
        h.frame();

        h.app.update(|cx| {
            h.handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.contributions.panel.is_some(),
                        "{dismiss_kind}: underlying anchored panel must stay alive while confirm modal is open"
                    );
                })
                .unwrap();
        });

        match dismiss_kind {
            "cancel" => {
                let pt = h.snapshot_center("contrib.confirm.panel_guard.cancel");
                h.click_point(pt);
            }
            "close" => {
                let pt = h.snapshot_center("contrib.confirm.panel_guard.close");
                h.click_point(pt);
            }
            "backdrop" => {
                h.click_point(point(px(6.0), px(400.0)));
            }
            "escape" => {
                h.press_key("escape");
            }
            _ => unreachable!(),
        }

        assert_eq!(
            *results.borrow(),
            vec![false],
            "{dismiss_kind}: must settle false once"
        );
        h.app.update(|cx| {
            h.handle
                .update(cx, |shell, window, _| {
                    assert!(
                        shell.contributions.panel.is_some(),
                        "{dismiss_kind}: underlying anchored panel must survive dismiss"
                    );
                    assert!(
                        panel_focus.is_focused(window),
                        "{dismiss_kind}: focus must return to underlying anchored panel"
                    );
                })
                .unwrap();
        });
    }

    // Confirm path: settles true once, destructive + custom cancel label rendered with error fill.
    let confirm_results = Rc::new(RefCell::new(Vec::new()));
    let opened = h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.panel_guard",
                true,
                Some("Keep Editing"),
                confirm_results.clone(),
            ),
            cx,
        )
    });
    assert!(opened);
    h.frame();

    let destructive_bg = h.app.update(|cx| {
        h.handle
            .update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                assert_eq!(
                    snap.elements["contrib.confirm.panel_guard.cancel"]
                        .text
                        .as_deref(),
                    Some("Keep Editing")
                );
                let confirm_el = &snap.elements["contrib.confirm.panel_guard.confirm"];
                assert_eq!(confirm_el.text.as_deref(), Some("Proceed"));
                confirm_el.paint.as_ref().and_then(|p| p.bg_rgba)
            })
            .unwrap()
    });
    assert_eq!(destructive_bg, Some([237, 63, 63, 255]));

    let confirm_pt = h.snapshot_center("contrib.confirm.panel_guard.confirm");
    h.click_point(confirm_pt);
    assert_eq!(*confirm_results.borrow(), vec![true]);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, window, _| {
                assert!(
                    shell.contributions.panel.is_some(),
                    "confirm path must preserve underlying anchored panel"
                );
                assert!(
                    panel_focus.is_focused(window),
                    "confirm path must synchronously restore focus to underlying anchored panel"
                );
            })
            .unwrap();
    });

    // First-frame Escape before render (needs_focus == true) dismisses confirm and never leaks to panel.
    let first_frame_escape_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.first_frame_escape",
                false,
                None,
                first_frame_escape_results.clone(),
            ),
            cx,
        )
    }));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                assert!(
                    shell
                        .contributions
                        .confirm
                        .active
                        .as_ref()
                        .is_some_and(|c| c.needs_focus),
                    "confirm modal must still have needs_focus before first render"
                );
            })
            .unwrap();
    });
    h.press_shortcut_now("escape");
    h.platform.run_until_parked();
    assert_eq!(*first_frame_escape_results.borrow(), vec![false]);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, window, _| {
                assert!(!shell.has_contributed_confirm());
                assert!(
                    shell.contributions.panel.is_some(),
                    "first-frame Escape must not leak to the underlying anchored panel"
                );
                assert!(panel_focus.is_focused(window));
            })
            .unwrap();
    });

    // Non-destructive path with the same custom cancel label renders primary fill.
    let primary_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.primary_guard",
                false,
                Some("Keep Editing"),
                primary_results.clone(),
            ),
            cx,
        )
    }));
    h.frame();
    let primary_bg = h.app.update(|cx| {
        h.handle
            .update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                assert_eq!(
                    snap.elements["contrib.confirm.primary_guard.cancel"]
                        .text
                        .as_deref(),
                    Some("Keep Editing")
                );
                snap.elements["contrib.confirm.primary_guard.confirm"]
                    .paint
                    .as_ref()
                    .and_then(|p| p.bg_rgba)
            })
            .unwrap()
    });
    assert_eq!(primary_bg, Some([28, 142, 223, 255]));
    assert_ne!(destructive_bg, primary_bg);
    let primary_pt = h.snapshot_center("contrib.confirm.primary_guard.confirm");
    h.click_point(primary_pt);
    assert_eq!(*primary_results.borrow(), vec![true]);
}

#[test]
fn confirm_modal_reopen_same_id_after_escape_ignores_stale_pointer_press() {
    let h = ConfirmTestHarness::open();
    let results_a = Rc::new(RefCell::new(Vec::new()));
    let results_b = Rc::new(RefCell::new(Vec::new()));
    let reopen_handle = h.confirm.clone();
    let results_a_cb = results_a.clone();
    let results_b_cb = results_b.clone();

    assert!(h.app.update(|cx| {
        h.confirm.open(
            ConfirmDialogSpec {
                id: "contrib.confirm.reopen_same_id",
                title: "Confirm A".into(),
                body: "First modal".into(),
                confirm_label: "Proceed".into(),
                cancel_label: None,
                destructive: true,
                on_result: Box::new(move |confirmed, cx| {
                    results_a_cb.borrow_mut().push(confirmed);
                    let reopened = reopen_handle.open(
                        test_spec(
                            "contrib.confirm.reopen_same_id",
                            true,
                            None,
                            results_b_cb.clone(),
                        ),
                        cx,
                    );
                    assert!(reopened, "same-id modal B must reopen in A's on_result");
                }),
            },
            cx,
        )
    }));
    h.frame();

    let confirm_pt = h.snapshot_center("contrib.confirm.reopen_same_id.confirm");
    h.mouse_down(confirm_pt);
    h.press_key("escape");
    assert_eq!(*results_a.borrow(), vec![false]);
    assert!(results_b.borrow().is_empty());

    // Releasing the mouse at the same coordinates must not confirm modal B.
    h.mouse_up(confirm_pt);
    assert!(
        results_b.borrow().is_empty(),
        "stale mouse-up from modal A must not confirm reopened same-id modal B"
    );
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                assert!(shell.has_contributed_confirm());
            })
            .unwrap();
    });

    // A fresh click confirms modal B once.
    h.click_point(confirm_pt);
    assert_eq!(*results_b.borrow(), vec![true]);
}
