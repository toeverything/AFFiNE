//! Tests for root element fallback dispatch, `element_paint_rank`, and `has_marked_text`.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use ui::{
    App, AppContext, Application, Bounds, Context, Element, ElementId, Entity, FocusHandle,
    GlobalElementId, HeadlessPlatform, InputHandler, InspectorElementId, InteractiveElement,
    IntoElement, KeyBinding, KeyDownEvent, Keystroke, LayoutId, ParentElement, Pixels,
    PlatformInput, Point, Render, Style, Styled, UTF16Selection, Window, WindowOptions, canvas,
    deferred, div, px,
};

ui::actions!(test_root_fallback, [TestDismissAction]);

#[test]
fn root_element_fallback_dispatches_capture_bubble_and_actions() {
    struct ChildView {
        tick: usize,
    }
    impl Render for ChildView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(10.0 + self.tick as f32)).h(px(10.0))
        }
    }

    struct RootView {
        child: Entity<ChildView>,
        stale_focus: FocusHandle,
        mount_stale: bool,
        capture_hits: Rc<Cell<usize>>,
        bubble_hits: Rc<Cell<usize>>,
        action_hits: Rc<Cell<usize>>,
        consume_action: bool,
    }
    impl Render for RootView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cap = self.capture_hits.clone();
            let bub = self.bubble_hits.clone();
            let act = self.action_hits.clone();
            let consume_action = self.consume_action;
            let mut root = div()
                .capture_key_down(move |_: &KeyDownEvent, _, _| {
                    cap.set(cap.get() + 1);
                })
                .on_key_down(move |_: &KeyDownEvent, _, _| {
                    bub.set(bub.get() + 1);
                })
                .on_action(move |_: &TestDismissAction, _, cx| {
                    act.set(act.get() + 1);
                    if !consume_action {
                        cx.propagate();
                    }
                })
                .child(self.child.clone());
            if self.mount_stale {
                root = root.child(div().track_focus(&self.stale_focus));
            }
            root
        }
    }

    for (use_stale_focus, splice_child, consume_action) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, true, true),
    ] {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let capture_hits = Rc::new(Cell::new(0usize));
        let bubble_hits = Rc::new(Cell::new(0usize));
        let action_hits = Rc::new(Cell::new(0usize));
        let (_win, root_entity, child_entity) = app.update(|cx| {
            cx.bind_keys([KeyBinding::new("escape", TestDismissAction, None)]);
            let child = cx.new(|_| ChildView { tick: 0 });
            let child_for_root = child.clone();
            let cap = capture_hits.clone();
            let bub = bubble_hits.clone();
            let act = action_hits.clone();
            let win = cx
                .open_window(WindowOptions::default(), |window, cx| {
                    let stale_focus = cx.focus_handle();
                    if use_stale_focus {
                        window.focus(&stale_focus, cx);
                    }
                    cx.new(|_| RootView {
                        child: child_for_root,
                        stale_focus,
                        mount_stale: use_stale_focus,
                        capture_hits: cap,
                        bubble_hits: bub,
                        action_hits: act,
                        consume_action,
                    })
                })
                .expect("open window");
            let root_entity = win.entity(cx).expect("root entity");
            (win, root_entity, child)
        });
        let hw = platform.windows().into_iter().next().expect("window");
        hw.request_frame();
        platform.run_until_parked();

        if use_stale_focus {
            app.update(|cx| {
                root_entity.update(cx, |root, cx| {
                    root.mount_stale = false;
                    cx.notify();
                });
            });
            hw.request_frame();
            platform.run_until_parked();
        }
        if splice_child {
            app.update(|cx| {
                child_entity.update(cx, |child, cx| {
                    child.tick += 1;
                    cx.notify();
                });
            });
            hw.request_frame();
            platform.run_until_parked();
        }

        let key = PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape").expect("escape"),
            is_held: false,
            prefer_character_input: false,
        });
        hw.dispatch_input(key);
        platform.run_until_parked();

        assert_eq!(
            action_hits.get(),
            1,
            "action must fire for stale={use_stale_focus} splice={splice_child} consume={consume_action}"
        );
        let expected_key_hits = usize::from(!consume_action);
        assert_eq!(
            (capture_hits.get(), bubble_hits.get()),
            (expected_key_hits, expected_key_hits),
            "capture/bubble mismatch for stale={use_stale_focus} splice={splice_child} consume={consume_action}"
        );
    }
}

#[test]
fn element_paint_rank_tracks_reuse_and_deferred_z_order() {
    struct RankTag;
    struct Probe {
        id: ElementId,
        slot: Rc<RefCell<Option<GlobalElementId>>>,
    }
    impl Element for Probe {
        type RequestLayoutState = ();
        type PrepaintState = ();
        fn id(&self) -> Option<ElementId> {
            Some(self.id.clone())
        }
        fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
            None
        }
        fn request_layout(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (LayoutId, ()) {
            (window.request_layout(Style::default(), [], cx), ())
        }
        fn prepaint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn paint(
            &mut self,
            id: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            _: &mut (),
            window: &mut Window,
            _: &mut App,
        ) {
            if let Some(gid) = id {
                window.with_element_state::<RankTag, _>(gid, |existing, _| {
                    ((), existing.unwrap_or(RankTag))
                });
                *self.slot.borrow_mut() = Some(gid.clone());
            }
        }
    }

    struct ChildTick(usize);
    impl Render for ChildTick {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(10.0 + self.0 as f32)).h(px(10.0))
        }
    }

    struct Host {
        low: Rc<RefCell<Option<GlobalElementId>>>,
        high: Rc<RefCell<Option<GlobalElementId>>>,
        base: Rc<RefCell<Option<GlobalElementId>>>,
        child: Entity<ChildTick>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(
                    deferred(Probe {
                        id: ElementId::Name("high".into()),
                        slot: self.high.clone(),
                    })
                    .priority(10),
                )
                .child(
                    deferred(Probe {
                        id: ElementId::Name("low".into()),
                        slot: self.low.clone(),
                    })
                    .priority(2),
                )
                .child(Probe {
                    id: ElementId::Name("base".into()),
                    slot: self.base.clone(),
                })
                .child(self.child.clone())
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let low = Rc::new(RefCell::new(None));
    let high = Rc::new(RefCell::new(None));
    let base = Rc::new(RefCell::new(None));
    let (win, child) = app.update(|cx| {
        let child = cx.new(|_| ChildTick(0));
        let child_for_host = child.clone();
        let (l, h, b) = (low.clone(), high.clone(), base.clone());
        let win = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|_| Host {
                    low: l,
                    high: h,
                    base: b,
                    child: child_for_host,
                })
            })
            .expect("open window");
        (win, child)
    });
    let hw = platform.windows().into_iter().next().expect("window");
    hw.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        child.update(cx, |c, cx| {
            c.0 += 1;
            cx.notify();
        });
    });
    hw.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        win.update(cx, |_, window, _| {
            let b = window.element_paint_rank::<RankTag>(base.borrow().as_ref().unwrap());
            let l = window.element_paint_rank::<RankTag>(low.borrow().as_ref().unwrap());
            let h = window.element_paint_rank::<RankTag>(high.borrow().as_ref().unwrap());
            assert!(
                b < l && l < h,
                "expected base < low < high, got {b:?} {l:?} {h:?}"
            );
        })
        .expect("check ranks");
    });
}

#[test]
fn has_marked_text_reflects_active_input_handler() {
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
        focus: FocusHandle,
        composing: Rc<Cell<bool>>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let focus = self.focus.clone();
            let composing = self.composing.clone();
            div().track_focus(&self.focus).child(canvas(
                |_, _, _| {},
                move |_, (), window, cx| {
                    window.handle_input(&focus, ComposingInput(composing.clone()), cx);
                },
            ))
        }
    }

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let composing = Rc::new(Cell::new(false));
    let win = app.update(|cx| {
        let composing = composing.clone();
        cx.open_window(WindowOptions::default(), |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            cx.new(|_| Host { focus, composing })
        })
        .expect("open window")
    });
    let hw = platform.windows().into_iter().next().expect("window");
    hw.request_frame();
    platform.run_until_parked();

    for expected in [false, true, false] {
        composing.set(expected);
        let actual = app.update(|cx| {
            win.update(cx, |_, window, cx| window.has_marked_text(cx))
                .expect("query marked text")
        });
        assert_eq!(actual, expected);
    }
}
