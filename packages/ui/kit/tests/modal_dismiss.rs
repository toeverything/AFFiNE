//! Table-driven headless integration tests for `ui_kit::modal` and `DismissStack`.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use ui::{
    App, AppContext, Application, Bounds, Context, Entity, FocusHandle, HeadlessPlatform,
    HeadlessWindow, InputHandler, InteractiveElement, IntoElement, KeyDownEvent, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    PlatformInput, Point, Render, ScrollDelta, ScrollEvent, Styled, TouchPhase, UTF16Selection,
    Window, WindowBounds, WindowOptions, canvas, deferred, div, point, px, size,
};
use ui_kit::{DismissStack, dismiss_layer, modal};

fn window_opts() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(800.0), px(600.0)),
        ))),
        ..Default::default()
    }
}

fn dispatch_key(hw: &HeadlessWindow, spec: &'static str, is_held: bool) {
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse(spec).expect("valid keystroke"),
        is_held,
        prefer_character_input: false,
    }));
}

fn dispatch_mouse_down(hw: &HeadlessWindow, button: MouseButton, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
}

fn dispatch_mouse_move(hw: &HeadlessWindow, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }));
}

fn dispatch_mouse_up(hw: &HeadlessWindow, button: MouseButton, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
    }));
}

fn dispatch_scroll(hw: &HeadlessWindow, x: f32, y: f32) {
    hw.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(x), px(y)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-24.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ui::ScrollSource::default(),
    }));
}

fn pump(platform: &Rc<HeadlessPlatform>, hw: &HeadlessWindow) {
    hw.request_frame();
    platform.run_until_parked();
}

#[test]
fn backdrop_click_drag_occlusion_and_policy_matrix() {
    #[derive(Clone, Copy)]
    enum Gesture {
        LeftBackdrop,
        RightBackdrop,
        LeftCard,
        DragCardToBackdrop,
    }

    struct Host {
        open: bool,
        persistent: bool,
        accepts_input: bool,
        dismisses: Rc<Cell<usize>>,
        bg_clicks: Rc<Cell<usize>>,
        bg_scrolls: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_clicks = self.bg_clicks.clone();
            let bg_scrolls = self.bg_scrolls.clone();
            let mut root = div().size_full().relative().child(
                div()
                    .id("bg-layer")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        bg_clicks.set(bg_clicks.get() + 1);
                    })
                    .on_scroll(move |_, _, _| {
                        bg_scrolls.set(bg_scrolls.get() + 1);
                    }),
            );
            if self.open {
                let dismisses = self.dismisses.clone();
                let entity = cx.entity();
                let card = div().w(px(200.0)).h(px(160.0));
                root = root.child(
                    modal("m1", card, move |_, cx| {
                        dismisses.set(dismisses.get() + 1);
                        entity.update(cx, |h, cx| {
                            h.open = false;
                            cx.notify();
                        });
                    })
                    .persistent(self.persistent)
                    .accepts_input(self.accepts_input),
                );
            }
            DismissStack::attach_root(root)
        }
    }

    // Card is centered in 800x600 => [300..500, 220..380]. Backdrop outside: (40, 40).
    let cases = [
        (Gesture::LeftBackdrop, false, true, 1, 0, 0),
        (Gesture::RightBackdrop, false, true, 0, 0, 0),
        (Gesture::LeftCard, false, true, 0, 0, 0),
        (Gesture::DragCardToBackdrop, false, true, 0, 0, 0),
        (Gesture::LeftBackdrop, true, true, 0, 0, 0),
        (Gesture::LeftBackdrop, false, false, 0, 1, 1),
    ];

    for (idx, (gesture, persistent, accepts_input, exp_dismiss, exp_bg_click, exp_bg_scroll)) in
        cases.into_iter().enumerate()
    {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let dismisses = Rc::new(Cell::new(0));
        let bg_clicks = Rc::new(Cell::new(0));
        let bg_scrolls = Rc::new(Cell::new(0));
        let _win = app.update(|cx| {
            let (d, c, s) = (dismisses.clone(), bg_clicks.clone(), bg_scrolls.clone());
            cx.open_window(window_opts(), |_, cx| {
                cx.new(|_| Host {
                    open: true,
                    persistent,
                    accepts_input,
                    dismisses: d,
                    bg_clicks: c,
                    bg_scrolls: s,
                })
            })
            .expect("open window")
        });
        let hw = platform.windows().into_iter().next().expect("window");
        pump(&platform, &hw);

        dispatch_scroll(&hw, 40.0, 40.0);
        match gesture {
            Gesture::LeftBackdrop => {
                dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
                dispatch_mouse_up(&hw, MouseButton::Left, 40.0, 40.0);
            }
            Gesture::RightBackdrop => {
                dispatch_mouse_down(&hw, MouseButton::Right, 40.0, 40.0);
                dispatch_mouse_up(&hw, MouseButton::Right, 40.0, 40.0);
            }
            Gesture::LeftCard => {
                dispatch_mouse_down(&hw, MouseButton::Left, 400.0, 300.0);
                dispatch_mouse_up(&hw, MouseButton::Left, 400.0, 300.0);
            }
            Gesture::DragCardToBackdrop => {
                dispatch_mouse_down(&hw, MouseButton::Left, 400.0, 300.0);
                dispatch_mouse_move(&hw, 40.0, 40.0);
                dispatch_mouse_up(&hw, MouseButton::Left, 40.0, 40.0);
            }
        }
        pump(&platform, &hw);

        assert_eq!(
            (dismisses.get(), bg_clicks.get(), bg_scrolls.get()),
            (exp_dismiss, exp_bg_click, exp_bg_scroll),
            "case {idx} failed"
        );
    }
}

#[test]
fn escape_unfocused_background_persistent_and_modifiers_matrix() {
    #[derive(Clone, Copy)]
    enum FocusSetup {
        None,
        Stale,
        BackgroundEditor,
    }

    struct Host {
        open: bool,
        persistent: bool,
        bg_focus: FocusHandle,
        stale_focus: FocusHandle,
        mount_stale: bool,
        dismisses: Rc<Cell<usize>>,
        bg_escapes: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_escapes = self.bg_escapes.clone();
            let mut root =
                div()
                    .size_full()
                    .relative()
                    .child(div().track_focus(&self.bg_focus).on_key_down(
                        move |ev: &KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "escape" {
                                bg_escapes.set(bg_escapes.get() + 1);
                                cx.stop_propagation();
                            }
                        },
                    ));
            if self.mount_stale {
                root = root.child(div().track_focus(&self.stale_focus));
            }
            if self.open {
                let dismisses = self.dismisses.clone();
                let entity = cx.entity();
                root = root.child(
                    modal("m-esc", div().w(px(200.0)).h(px(120.0)), move |_, cx| {
                        dismisses.set(dismisses.get() + 1);
                        entity.update(cx, |h, cx| {
                            h.open = false;
                            cx.notify();
                        });
                    })
                    .persistent(self.persistent),
                );
            }
            DismissStack::attach_root(root)
        }
    }

    let cases = [
        (FocusSetup::None, false, "escape", false, 1, 0),
        (FocusSetup::Stale, false, "escape", false, 1, 0),
        (FocusSetup::BackgroundEditor, false, "escape", false, 1, 0),
        (FocusSetup::BackgroundEditor, true, "escape", false, 0, 0),
        (FocusSetup::None, false, "cmd-escape", false, 0, 0),
        (FocusSetup::None, false, "escape", true, 0, 0),
    ];

    for (idx, (focus_setup, persistent, key, is_held, exp_dismiss, exp_bg_esc)) in
        cases.into_iter().enumerate()
    {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let dismisses = Rc::new(Cell::new(0));
        let bg_escapes = Rc::new(Cell::new(0));
        let (_win, entity) = app.update(|cx| {
            let (d, b) = (dismisses.clone(), bg_escapes.clone());
            let win = cx
                .open_window(window_opts(), |window, cx| {
                    let bg_focus = cx.focus_handle();
                    let stale_focus = cx.focus_handle();
                    match focus_setup {
                        FocusSetup::None => {}
                        FocusSetup::Stale => window.focus(&stale_focus, cx),
                        FocusSetup::BackgroundEditor => window.focus(&bg_focus, cx),
                    }
                    cx.new(|_| Host {
                        open: true,
                        persistent,
                        bg_focus,
                        stale_focus,
                        mount_stale: matches!(focus_setup, FocusSetup::Stale),
                        dismisses: d,
                        bg_escapes: b,
                    })
                })
                .expect("open window");
            let entity = win.entity(cx).expect("entity");
            (win, entity)
        });
        let hw = platform.windows().into_iter().next().expect("window");
        pump(&platform, &hw);

        if matches!(focus_setup, FocusSetup::Stale) {
            app.update(|cx| {
                entity.update(cx, |h, cx| {
                    h.mount_stale = false;
                    cx.notify();
                });
            });
            pump(&platform, &hw);
        }

        dispatch_key(&hw, key, is_held);
        pump(&platform, &hw);
        assert_eq!(
            (dismisses.get(), bg_escapes.get()),
            (exp_dismiss, exp_bg_esc),
            "case {idx} failed"
        );
    }
}

#[test]
fn lifo_nested_z_order_deferred_and_accepts_input_matrix() {
    struct Host {
        modal_a: bool,
        modal_b: bool,
        popover_b: bool,
        deferred_top: bool,
        modal_b_accepts_input: bool,
        focus_a: FocusHandle,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div().size_full().relative();
            if self.deferred_top {
                let log = self.log.clone();
                let entity = cx.entity();
                root = root.child(
                    deferred(dismiss_layer(
                        "deferred-top",
                        div().w(px(100.0)).h(px(40.0)),
                        move |_, cx| {
                            log.borrow_mut().push("deferred");
                            entity.update(cx, |h, cx| {
                                h.deferred_top = false;
                                cx.notify();
                            });
                        },
                    ))
                    .priority(20),
                );
            }
            if self.modal_a {
                let log = self.log.clone();
                let entity = cx.entity();
                root = root.child(
                    modal("modal-a", div().w(px(300.0)).h(px(200.0)), move |_, cx| {
                        log.borrow_mut().push("a");
                        entity.update(cx, |h, cx| {
                            h.modal_a = false;
                            cx.notify();
                        });
                    })
                    .focus_scope(self.focus_a.clone()),
                );
            }
            if self.modal_b {
                let log = self.log.clone();
                let entity = cx.entity();
                root = root.child(
                    modal("modal-b", div().w(px(200.0)).h(px(120.0)), move |_, cx| {
                        log.borrow_mut().push("b");
                        entity.update(cx, |h, cx| {
                            h.modal_b = false;
                            cx.notify();
                        });
                    })
                    .accepts_input(self.modal_b_accepts_input),
                );
            }
            if self.popover_b {
                let log = self.log.clone();
                let entity = cx.entity();
                root = root.child(dismiss_layer(
                    "popover-b",
                    div().w(px(120.0)).h(px(80.0)),
                    move |_, cx| {
                        log.borrow_mut().push("popover");
                        entity.update(cx, |h, cx| {
                            h.popover_b = false;
                            cx.notify();
                        });
                    },
                ));
            }
            DismissStack::attach_root(root)
        }
    }

    // 1) Modal A + Modal B (focus trapped in A): Esc closes B first, then A.
    // 2) Modal A + non-fullscreen DismissLayer popover: clicking A's backdrop closes ONLY popover,
    //    second click closes A.
    // 3) Deferred high-priority layer declared BEFORE Modal A still wins Z-order over Modal A.
    // 4) Modal B with accepts_input = false is skipped; Esc closes Modal A instead.
    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let log = Rc::new(RefCell::new(Vec::new()));
    let (_win, entity) = app.update(|cx| {
        let log = log.clone();
        let win = cx
            .open_window(window_opts(), |window, cx| {
                let focus_a = cx.focus_handle();
                window.focus(&focus_a, cx);
                cx.new(|_| Host {
                    modal_a: true,
                    modal_b: true,
                    popover_b: false,
                    deferred_top: false,
                    modal_b_accepts_input: true,
                    focus_a,
                    log,
                })
            })
            .expect("open window");
        let entity = win.entity(cx).expect("entity");
        (win, entity)
    });
    let hw = platform.windows().into_iter().next().expect("window");
    pump(&platform, &hw);

    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["b", "a"]);
    log.borrow_mut().clear();

    // Case 2: Modal A + popover_b, click on Modal A's backdrop (40, 40) must dismiss ONLY popover.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.modal_a = true;
            h.popover_b = true;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["popover"]);
    dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["popover", "a"]);
    log.borrow_mut().clear();

    // Case 3: deferred(priority 20) declared earlier in tree still paints above modal_a.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.modal_a = true;
            h.deferred_top = true;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["deferred"]);
    log.borrow_mut().clear();

    // Case 4: modal_b closing (accepts_input = false) is skipped so Esc hits modal_a.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.modal_b = true;
            h.modal_b_accepts_input = false;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["a"]);
}

#[test]
fn ime_marked_text_and_child_bubble_stop_propagation_protect_modal() {
    struct ComposingInput(Rc<Cell<bool>>);
    impl InputHandler for ComposingInput {
        fn selected_text_range(
            &mut self,
            _: bool,
            _: &mut Window,
            _: &mut App,
        ) -> Option<UTF16Selection> {
            None
        }
        fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
            self.0.get().then_some(0..2)
        }
        fn text_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<String> {
            None
        }
        fn replace_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn replace_and_mark_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}
        fn bounds_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<Bounds<Pixels>> {
            None
        }
        fn character_index_for_point(
            &mut self,
            _: Point<Pixels>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<usize> {
            None
        }
    }

    struct Host {
        open: bool,
        input_focus: FocusHandle,
        composing: Rc<Cell<bool>>,
        child_consumes: Rc<Cell<bool>>,
        dismisses: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div().size_full().relative();
            if self.open {
                let focus = self.input_focus.clone();
                let composing = self.composing.clone();
                let child_consumes = self.child_consumes.clone();
                let dismisses = self.dismisses.clone();
                let entity = cx.entity();
                let input = div()
                    .w(px(200.0))
                    .h(px(40.0))
                    .track_focus(&self.input_focus)
                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" && child_consumes.get() {
                            child_consumes.set(false);
                            cx.stop_propagation();
                        }
                    })
                    .child(canvas(
                        |_, _, _| {},
                        move |_, (), window, cx| {
                            window.handle_input(&focus, ComposingInput(composing.clone()), cx);
                        },
                    ));
                root = root.child(modal("ime-modal", input, move |_, cx| {
                    dismisses.set(dismisses.get() + 1);
                    entity.update(cx, |h, cx| {
                        h.open = false;
                        cx.notify();
                    });
                }));
            }
            DismissStack::attach_root(root)
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let composing = Rc::new(Cell::new(true));
    let child_consumes = Rc::new(Cell::new(false));
    let dismisses = Rc::new(Cell::new(0));
    let _win = app.update(|cx| {
        let (comp, cons, dis) = (composing.clone(), child_consumes.clone(), dismisses.clone());
        cx.open_window(window_opts(), |window, cx| {
            let input_focus = cx.focus_handle();
            window.focus(&input_focus, cx);
            cx.new(|_| Host {
                open: true,
                input_focus,
                composing: comp,
                child_consumes: cons,
                dismisses: dis,
            })
        })
        .expect("open window")
    });
    let hw = platform.windows().into_iter().next().expect("window");
    pump(&platform, &hw);

    // 1) IME marked text active -> Esc must not dismiss modal.
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismisses.get(), 0);

    // 2) IME ended, child Bubble consumes Esc -> modal still open.
    composing.set(false);
    child_consumes.set(true);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismisses.get(), 0);

    // 3) Next Esc is unconsumed by child -> bubbles to root and dismisses modal.
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismisses.get(), 1);
}

#[test]
fn restore_focus_retained_reuse_and_multi_window_isolation() {
    struct TickChild(usize);
    impl Render for TickChild {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(10.0 + self.0 as f32)).h(px(10.0))
        }
    }

    struct Host {
        open: bool,
        restore_focus: bool,
        move_focus_on_dismiss: bool,
        trigger_focus: Option<FocusHandle>,
        alt_focus: FocusHandle,
        modal_btn_focus: FocusHandle,
        tick_child: Entity<TickChild>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div()
                .size_full()
                .relative()
                .child(div().track_focus(&self.alt_focus))
                .child(self.tick_child.clone());
            if let Some(trigger) = &self.trigger_focus {
                root = root.child(div().track_focus(trigger));
            }
            if self.open {
                let entity = cx.entity();
                let alt = self.alt_focus.clone();
                let move_alt = self.move_focus_on_dismiss;
                let btn = div()
                    .w(px(120.0))
                    .h(px(40.0))
                    .track_focus(&self.modal_btn_focus);
                root = root.child(
                    modal("rf-modal", btn, move |window, cx| {
                        if move_alt {
                            window.focus(&alt, cx);
                        }
                        entity.update(cx, |h, cx| {
                            h.open = false;
                            cx.notify();
                        });
                    })
                    .restore_focus(self.restore_focus),
                );
            }
            DismissStack::attach_root(root)
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});

    let (win1, host1, tick1) = app.update(|cx| {
        let tick = cx.new(|_| TickChild(0));
        let tick_for_host = tick.clone();
        let win = cx
            .open_window(window_opts(), |window, cx| {
                let trigger = cx.focus_handle();
                let alt = cx.focus_handle();
                let btn = cx.focus_handle();
                window.focus(&trigger, cx);
                cx.new(|_| Host {
                    open: false,
                    restore_focus: true,
                    move_focus_on_dismiss: false,
                    trigger_focus: Some(trigger),
                    alt_focus: alt,
                    modal_btn_focus: btn,
                    tick_child: tick_for_host,
                })
            })
            .expect("open win1");
        let entity = win.entity(cx).expect("host1");
        (win, entity, tick)
    });
    let (win2, _host2) = app.update(|cx| {
        let tick = cx.new(|_| TickChild(0));
        let win = cx
            .open_window(window_opts(), |_, cx| {
                let trigger = cx.focus_handle();
                let alt = cx.focus_handle();
                let btn = cx.focus_handle();
                cx.new(|_| Host {
                    open: false,
                    restore_focus: true,
                    move_focus_on_dismiss: false,
                    trigger_focus: Some(trigger),
                    alt_focus: alt,
                    modal_btn_focus: btn,
                    tick_child: tick,
                })
            })
            .expect("open win2");
        let entity = win.entity(cx).expect("host2");
        (win, entity)
    });

    let windows = platform.windows();
    let (hw1, hw2) = (&windows[0], &windows[1]);
    pump(&platform, hw1);
    pump(&platform, hw2);

    // Open modal in win1, focus modal button, splice tick_child (retained reuse on Host), then Esc.
    app.update(|cx| {
        host1.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |host, window, cx| {
            let btn = host.modal_btn_focus.clone();
            window.focus(&btn, cx);
            assert!(DismissStack::has_active_layer(window, cx));
        })
        .expect("focus modal btn");
        win2.update(cx, |_, window, cx| {
            assert!(!DismissStack::has_active_layer(window, cx));
        })
        .expect("win2 isolated");
    });
    pump(&platform, hw1);

    // Retained child tick while modal stays open.
    app.update(|cx| {
        tick1.update(cx, |t, cx| {
            t.0 += 1;
            cx.notify();
        });
    });
    pump(&platform, hw1);

    // Esc in win1 closes modal and restores focus to trigger.
    dispatch_key(hw1, "escape", false);
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |host, window, cx| {
            assert!(!DismissStack::has_active_layer(window, cx));
            let trigger = host.trigger_focus.as_ref().unwrap();
            assert!(trigger.is_focused(window), "focus must restore to trigger");
        })
        .expect("check restored focus");
    });

    // Programmatic unmount (like clicking a close button) restores focus via Drop + on_focus_out.
    app.update(|cx| {
        host1.update(cx, |h, cx| {
            h.open = true;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |host, window, cx| {
            let btn = host.modal_btn_focus.clone();
            window.focus(&btn, cx);
        })
        .expect("focus modal btn 2");
    });
    pump(&platform, hw1);
    app.update(|cx| {
        host1.update(cx, |h, cx| {
            h.open = false;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |host, window, cx| {
            assert_eq!(DismissStack::len(window, cx), 0);
            let trigger = host.trigger_focus.as_ref().unwrap();
            assert!(
                trigger.is_focused(window),
                "programmatic unmount must restore focus to trigger"
            );
        })
        .expect("check programmatic restore");
    });

    // Explicit focus move inside on_dismiss must not be overwritten.
    app.update(|cx| {
        host1.update(cx, |h, cx| {
            h.open = true;
            h.move_focus_on_dismiss = true;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    dispatch_key(hw1, "escape", false);
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |host, window, _| {
            assert!(
                host.alt_focus.is_focused(window),
                "on_dismiss focus move must be preserved"
            );
        })
        .expect("check explicit focus preserved");
    });

    // Dropping previous focus handle before dismiss safely blurs without panicking.
    app.update(|cx| {
        win1.update(cx, |host, window, cx| {
            let trigger = host.trigger_focus.as_ref().unwrap().clone();
            window.focus(&trigger, cx);
        })
        .expect("refocus trigger");
        host1.update(cx, |h, cx| {
            h.open = true;
            h.move_focus_on_dismiss = false;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    app.update(|cx| {
        host1.update(cx, |h, cx| {
            h.trigger_focus = None;
            cx.notify();
        });
    });
    pump(&platform, hw1);
    dispatch_key(hw1, "escape", false);
    pump(&platform, hw1);
    app.update(|cx| {
        win1.update(cx, |_, window, cx| {
            assert!(
                window.focused(cx).is_none(),
                "dropped target must blur cleanly"
            );
        })
        .expect("check blur");
    });
}

#[test]
fn inline_parent_child_nesting_and_persistent_top_backdrop_guard() {
    struct Host {
        modal_a: bool,
        inline_b: bool,
        persistent_b: bool,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = div().size_full().relative();
            if self.modal_a {
                let log_a = self.log.clone();
                let entity_a = cx.entity();
                let mut content_a = div().w(px(320.0)).h(px(220.0));
                if self.inline_b {
                    let log_b = self.log.clone();
                    let entity_b = cx.entity();
                    content_a = content_a.child(
                        dismiss_layer(
                            "inline-child-b",
                            div().w(px(140.0)).h(px(80.0)),
                            move |_, cx| {
                                log_b.borrow_mut().push("b");
                                entity_b.update(cx, |h, cx| {
                                    h.inline_b = false;
                                    cx.notify();
                                });
                            },
                        )
                        .persistent(self.persistent_b),
                    );
                }
                root = root.child(modal("parent-a", content_a, move |_, cx| {
                    log_a.borrow_mut().push("a");
                    entity_a.update(cx, |h, cx| {
                        h.modal_a = false;
                        cx.notify();
                    });
                }));
            }
            DismissStack::attach_root(root)
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let log = Rc::new(RefCell::new(Vec::new()));
    let (_win, entity) = app.update(|cx| {
        let log = log.clone();
        let win = cx
            .open_window(window_opts(), |_, cx| {
                cx.new(|_| Host {
                    modal_a: true,
                    inline_b: true,
                    persistent_b: false,
                    log,
                })
            })
            .expect("open window");
        let entity = win.entity(cx).expect("entity");
        (win, entity)
    });
    let hw = platform.windows().into_iter().next().expect("window");
    pump(&platform, &hw);

    // 1) Inline parent-child: Esc closes child B first, then parent A.
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["b", "a"]);
    log.borrow_mut().clear();

    // 2) Inline parent-child: backdrop click on A closes child B first, then parent A.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.modal_a = true;
            h.inline_b = true;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["b"]);
    dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
    pump(&platform, &hw);
    assert_eq!(*log.borrow(), vec!["b", "a"]);
    log.borrow_mut().clear();

    // 3) Persistent child B over Modal A: clicking A's backdrop closes neither B nor A.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.modal_a = true;
            h.inline_b = true;
            h.persistent_b = true;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_mouse_down(&hw, MouseButton::Left, 40.0, 40.0);
    pump(&platform, &hw);
    assert!(
        log.borrow().is_empty(),
        "persistent top must block A backdrop"
    );
}

#[test]
fn rejected_dismiss_and_same_frame_initial_focus_and_background_ime() {
    struct BgComposingInput;
    impl InputHandler for BgComposingInput {
        fn selected_text_range(
            &mut self,
            _: bool,
            _: &mut Window,
            _: &mut App,
        ) -> Option<UTF16Selection> {
            None
        }
        fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
            Some(0..2)
        }
        fn text_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<String> {
            None
        }
        fn replace_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn replace_and_mark_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}
        fn bounds_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<Bounds<Pixels>> {
            None
        }
        fn character_index_for_point(
            &mut self,
            _: Point<Pixels>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<usize> {
            None
        }
    }

    struct Host {
        open: bool,
        focus_modal_on_open: bool,
        reject_dismiss: Rc<Cell<bool>>,
        dismiss_calls: Rc<Cell<usize>>,
        bg_escapes: Rc<Cell<usize>>,
        trigger_focus: FocusHandle,
        modal_input_focus: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_focus = self.trigger_focus.clone();
            let bg_escapes = self.bg_escapes.clone();
            let mut root = div().size_full().relative().child(
                div()
                    .track_focus(&self.trigger_focus)
                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            bg_escapes.set(bg_escapes.get() + 1);
                            cx.stop_propagation();
                        }
                    })
                    .child(canvas(
                        |_, _, _| {},
                        move |_, (), window, cx| {
                            window.handle_input(&bg_focus, BgComposingInput, cx);
                        },
                    )),
            );
            if self.open {
                if self.focus_modal_on_open {
                    self.focus_modal_on_open = false;
                    window.focus(&self.modal_input_focus, cx);
                }
                let reject = self.reject_dismiss.clone();
                let calls = self.dismiss_calls.clone();
                let entity = cx.entity();
                root = root.child(modal(
                    "reject-and-same-frame",
                    div()
                        .w(px(200.0))
                        .h(px(120.0))
                        .track_focus(&self.modal_input_focus),
                    move |_, cx| {
                        calls.set(calls.get() + 1);
                        if !reject.get() {
                            entity.update(cx, |h, cx| {
                                h.open = false;
                                cx.notify();
                            });
                        }
                    },
                ));
            }
            DismissStack::attach_root(root)
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let reject_dismiss = Rc::new(Cell::new(true));
    let dismiss_calls = Rc::new(Cell::new(0));
    let bg_escapes = Rc::new(Cell::new(0));
    let (win, entity) = app.update(|cx| {
        let (r, c, b) = (
            reject_dismiss.clone(),
            dismiss_calls.clone(),
            bg_escapes.clone(),
        );
        let win = cx
            .open_window(window_opts(), |window, cx| {
                let trigger_focus = cx.focus_handle();
                let modal_input_focus = cx.focus_handle();
                window.focus(&trigger_focus, cx);
                cx.new(|_| Host {
                    open: false,
                    focus_modal_on_open: false,
                    reject_dismiss: r,
                    dismiss_calls: c,
                    bg_escapes: b,
                    trigger_focus,
                    modal_input_focus,
                })
            })
            .expect("open window");
        let entity = win.entity(cx).expect("entity");
        (win, entity)
    });
    let hw = platform.windows().into_iter().next().expect("window");
    pump(&platform, &hw);

    // 1) Open modal and focus its input in the SAME render(), while reject_dismiss = true.
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.open = true;
            h.focus_modal_on_open = true;
            cx.notify();
        });
    });
    pump(&platform, &hw);

    // First Esc: on_dismiss refuses -> modal stays mounted, focus stays in modal, layer stays active.
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismiss_calls.get(), 1);
    app.update(|cx| {
        win.update(cx, |host, window, cx| {
            assert!(DismissStack::has_active_layer(window, cx));
            assert!(
                host.modal_input_focus.is_focused(window),
                "rejected dismiss must keep focus inside modal"
            );
        })
        .expect("check rejected dismiss");
    });

    // Second Esc with reject_dismiss = false -> closes and restores focus to trigger_focus!
    reject_dismiss.set(false);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismiss_calls.get(), 2);
    app.update(|cx| {
        win.update(cx, |host, window, cx| {
            assert!(!DismissStack::has_active_layer(window, cx));
            assert!(
                host.trigger_focus.is_focused(window),
                "same-frame focused modal must restore to trigger_focus"
            );
        })
        .expect("check same-frame restore");
    });

    // 2) Background editor holds IME marked_text, unfocused foreground Modal opens:
    //    Esc must dismiss foreground modal and NOT leak to background editor!
    app.update(|cx| {
        entity.update(cx, |h, cx| {
            h.open = true;
            h.focus_modal_on_open = false;
            cx.notify();
        });
    });
    pump(&platform, &hw);
    dispatch_key(&hw, "escape", false);
    pump(&platform, &hw);
    assert_eq!(dismiss_calls.get(), 3);
    assert_eq!(
        bg_escapes.get(),
        0,
        "Esc must not leak to background editor"
    );
}

#[test]
fn attach_root_preserves_host_root_dispatch_and_same_frame_multi_unmount_restores_outer_focus() {
    struct Host {
        open_nested_a: bool,
        open_nested_b: bool,
        open_sibling_a: bool,
        open_sibling_b: bool,
        trigger_focus: FocusHandle,
        a_focus: FocusHandle,
        b_focus: FocusHandle,
        root_keys: Rc<RefCell<Vec<String>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let root_keys = self.root_keys.clone();
            let mut root = div()
                .size_full()
                .relative()
                .capture_key_down(move |ev: &KeyDownEvent, _, _| {
                    root_keys.borrow_mut().push(ev.keystroke.key.clone());
                })
                .child(div().track_focus(&self.trigger_focus));
            if self.open_nested_a {
                let mut a_content = div().w(px(300.0)).h(px(220.0)).track_focus(&self.a_focus);
                if self.open_nested_b {
                    a_content = a_content.child(modal(
                        "nested-b",
                        div().w(px(140.0)).h(px(80.0)).track_focus(&self.b_focus),
                        |_, _| {},
                    ));
                }
                root = root.child(modal("nested-a", a_content, |_, _| {}));
            }
            if self.open_sibling_a {
                root = root.child(modal(
                    "sibling-a",
                    div().w(px(220.0)).h(px(120.0)).track_focus(&self.a_focus),
                    |_, _| {},
                ));
            }
            if self.open_sibling_b {
                root = root.child(modal(
                    "sibling-b",
                    div().w(px(160.0)).h(px(90.0)).track_focus(&self.b_focus),
                    |_, _| {},
                ));
            }
            DismissStack::attach_root(root)
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let root_keys = Rc::new(RefCell::new(Vec::<String>::new()));
    let (win, entity) = app.update(|cx| {
        let keys = root_keys.clone();
        let win = cx
            .open_window(window_opts(), |_, cx| {
                cx.new(|cx| Host {
                    open_nested_a: false,
                    open_nested_b: false,
                    open_sibling_a: false,
                    open_sibling_b: false,
                    trigger_focus: cx.focus_handle(),
                    a_focus: cx.focus_handle(),
                    b_focus: cx.focus_handle(),
                    root_keys: keys,
                })
            })
            .expect("open window");
        let entity = win.entity(cx).expect("entity");
        (win, entity)
    });
    let hw = platform.windows().into_iter().next().expect("window");
    pump(&platform, &hw);

    // 1) With focus == None, host root's own capture_key_down still receives non-Escape keys.
    dispatch_key(&hw, "a", false);
    pump(&platform, &hw);
    assert_eq!(*root_keys.borrow(), vec!["a"]);

    // 2) Nested A + B (and sibling A + B) with focus in B unmount in the same frame ->
    //    focus deterministically restores to outer A's trigger_focus.
    for sibling_mode in [false, true] {
        app.update(|cx| {
            win.update(cx, |host, window, cx| {
                window.focus(&host.trigger_focus, cx);
                if sibling_mode {
                    host.open_sibling_a = true;
                } else {
                    host.open_nested_a = true;
                }
                cx.notify();
            })
            .expect("open A");
        });
        pump(&platform, &hw);

        app.update(|cx| {
            win.update(cx, |host, window, cx| {
                window.focus(&host.a_focus, cx);
                if sibling_mode {
                    host.open_sibling_b = true;
                } else {
                    host.open_nested_b = true;
                }
                cx.notify();
            })
            .expect("open B");
        });
        pump(&platform, &hw);

        app.update(|cx| {
            win.update(cx, |host, window, cx| {
                window.focus(&host.b_focus, cx);
            })
            .expect("focus B");
        });
        pump(&platform, &hw);

        // Unmount both A and B in the same frame.
        app.update(|cx| {
            entity.update(cx, |host, cx| {
                host.open_nested_a = false;
                host.open_nested_b = false;
                host.open_sibling_a = false;
                host.open_sibling_b = false;
                cx.notify();
            });
        });
        pump(&platform, &hw);

        app.update(|cx| {
            win.update(cx, |host, window, cx| {
                assert!(
                    !DismissStack::has_active_layer(window, cx),
                    "sibling_mode={sibling_mode}"
                );
                assert!(
                    host.trigger_focus.is_focused(window),
                    "sibling_mode={sibling_mode}: same-frame multi-unmount must restore outer A's trigger_focus"
                );
            })
            .expect("verify outer focus restored");
        });
    }
}
