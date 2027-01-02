use std::{cell::Cell, rc::Rc};

use ui::{
    AppContext, Application, Context, FocusHandle, HeadlessPlatform, InteractiveElement,
    IntoElement, ParentElement, Render, Window, WindowHandle, WindowOptions, div,
};

struct TrackFocusModifiersView {
    explicit_idx_second: FocusHandle,
    explicit_idx_first: FocusHandle,
    explicit_toggle: FocusHandle,
    toggle_stop: bool,
    bare_true: FocusHandle,
    bare_false: FocusHandle,
}

impl Render for TrackFocusModifiersView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(
                div()
                    .id("explicit-idx-second")
                    .track_focus(&self.explicit_idx_second)
                    .tab_index(2),
            )
            .child(
                div()
                    .id("explicit-idx-first")
                    .track_focus(&self.explicit_idx_first)
                    .tab_index(0),
            )
            .child(
                div()
                    .id("explicit-toggle")
                    .track_focus(&self.explicit_toggle)
                    .tab_stop(self.toggle_stop),
            )
            .child(div().id("bare-true").track_focus(&self.bare_true))
            .child(div().id("bare-false").track_focus(&self.bare_false))
            .child(div().id("orphan-tab-stop").tab_stop(true))
    }
}

#[test]
fn track_focus_applies_explicit_tab_modifiers_without_making_bare_tab_stop_focusable() {
    let platform = HeadlessPlatform::new(320, 240, 1.0);
    let handle_cell: Rc<Cell<Option<WindowHandle<TrackFocusModifiersView>>>> =
        Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let handle_cell = handle_cell.clone();
        move |cx| {
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| TrackFocusModifiersView {
                        explicit_idx_second: cx.focus_handle(),
                        explicit_idx_first: cx.focus_handle(),
                        explicit_toggle: cx.focus_handle().tab_index(1),
                        toggle_stop: true,
                        bare_true: cx.focus_handle().tab_index(3).tab_stop(true),
                        bare_false: cx.focus_handle().tab_index(4).tab_stop(false),
                    })
                })
                .expect("open headless window");
            handle_cell.set(Some(window));
        }
    });
    let window = handle_cell.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let collect_tab_cycle = |steps: usize| -> Vec<Option<&'static str>> {
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    window.blur(cx);
                    let mut visited = Vec::new();
                    for _ in 0..steps {
                        window.focus_next(cx);
                        let name = if view.explicit_idx_first.is_focused(window) {
                            Some("explicit_idx_first")
                        } else if view.explicit_toggle.is_focused(window) {
                            Some("explicit_toggle")
                        } else if view.explicit_idx_second.is_focused(window) {
                            Some("explicit_idx_second")
                        } else if view.bare_true.is_focused(window) {
                            Some("bare_true")
                        } else if view.bare_false.is_focused(window) {
                            Some("bare_false")
                        } else if window.focused(cx).is_some() {
                            Some("unexpected_other")
                        } else {
                            None
                        };
                        visited.push(name);
                    }
                    visited
                })
                .expect("walk tab cycle")
        })
    };

    // Frame 1: tab order visits explicit_idx_first (0), explicit_toggle (1), explicit_idx_second
    // (2), and bare_true (3). It skips bare_false (4) and orphan div().tab_stop(true).
    assert_eq!(
        collect_tab_cycle(5),
        vec![
            Some("explicit_idx_first"),
            Some("explicit_toggle"),
            Some("explicit_idx_second"),
            Some("bare_true"),
            Some("explicit_idx_first"),
        ]
    );

    // Frame 2: dynamically flipping explicit_toggle to .tab_stop(false) removes it from tab order.
    app.update(|cx| {
        window
            .update(cx, |view, window, _| {
                view.toggle_stop = false;
                window.refresh();
            })
            .expect("disable toggle_stop");
    });
    headless.request_frame();
    assert_eq!(
        collect_tab_cycle(4),
        vec![
            Some("explicit_idx_first"),
            Some("explicit_idx_second"),
            Some("bare_true"),
            Some("explicit_idx_first"),
        ]
    );

    // Frame 3: flipping explicit_toggle back to .tab_stop(true) restores it in tab order.
    app.update(|cx| {
        window
            .update(cx, |view, window, _| {
                view.toggle_stop = true;
                window.refresh();
            })
            .expect("enable toggle_stop");
    });
    headless.request_frame();
    assert_eq!(
        collect_tab_cycle(4),
        vec![
            Some("explicit_idx_first"),
            Some("explicit_toggle"),
            Some("explicit_idx_second"),
            Some("bare_true"),
        ]
    );
}

struct EphemeralOverrideView {
    persistent_on: FocusHandle,
    persistent_off: FocusHandle,
    group_owner: FocusHandle,
    group_child: FocusHandle,
    override_active: bool,
}

impl Render for EphemeralOverrideView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let on_el = if self.override_active {
            div()
                .id("persistent-on")
                .track_focus(&self.persistent_on)
                .tab_index(0)
                .tab_stop(false)
        } else {
            div().id("persistent-on").track_focus(&self.persistent_on)
        };
        let off_el = if self.override_active {
            div()
                .id("persistent-off")
                .track_focus(&self.persistent_off)
                .tab_stop(true)
        } else {
            div().id("persistent-off").track_focus(&self.persistent_off)
        };
        div().child(on_el).child(off_el).child(
            div()
                .id("group-owner")
                .track_focus(&self.group_owner)
                .tab_group()
                .child(div().id("group-child").track_focus(&self.group_child)),
        )
    }
}

#[test]
fn track_focus_overrides_are_per_frame_and_tab_group_preserves_explicit_index() {
    let platform = HeadlessPlatform::new(320, 240, 1.0);
    let handle_cell: Rc<Cell<Option<WindowHandle<EphemeralOverrideView>>>> =
        Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let handle_cell = handle_cell.clone();
        move |cx| {
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| EphemeralOverrideView {
                        persistent_on: cx.focus_handle().tab_index(3).tab_stop(true),
                        persistent_off: cx.focus_handle().tab_index(1),
                        group_owner: cx.focus_handle().tab_index(5).tab_stop(true),
                        group_child: cx.focus_handle().tab_index(2).tab_stop(true),
                        override_active: true,
                    })
                })
                .expect("open headless window");
            handle_cell.set(Some(window));
        }
    });
    let window = handle_cell.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let walk = |forward: bool, steps: usize| -> Vec<Option<&'static str>> {
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    window.blur(cx);
                    let mut out = Vec::new();
                    for _ in 0..steps {
                        if forward {
                            window.focus_next(cx);
                        } else {
                            window.focus_prev(cx);
                        }
                        let name = if view.persistent_on.is_focused(window) {
                            Some("persistent_on")
                        } else if view.persistent_off.is_focused(window) {
                            Some("persistent_off")
                        } else if view.group_owner.is_focused(window) {
                            Some("group_owner")
                        } else if view.group_child.is_focused(window) {
                            Some("group_child")
                        } else {
                            None
                        };
                        out.push(name);
                    }
                    out
                })
                .expect("walk tab order")
        })
    };

    // Frame A: overrides hide persistent_on and enable persistent_off.
    // Inside tab_group 0, group_child (index 2) precedes group_owner (index 5).
    assert_eq!(
        walk(true, 4),
        vec![
            Some("group_child"),
            Some("group_owner"),
            Some("persistent_off"),
            Some("group_child"),
        ]
    );
    assert_eq!(
        walk(false, 4),
        vec![
            Some("persistent_off"),
            Some("group_owner"),
            Some("group_child"),
            Some("persistent_off"),
        ]
    );

    // Frame B: omitting Div modifiers restores both persistent handles without mutating FocusMap.
    app.update(|cx| {
        window
            .update(cx, |view, window, _| {
                view.override_active = false;
                window.refresh();
            })
            .expect("clear per-frame overrides");
    });
    headless.request_frame();
    assert_eq!(
        walk(true, 4),
        vec![
            Some("group_child"),
            Some("group_owner"),
            Some("persistent_on"),
            Some("group_child"),
        ]
    );
    assert_eq!(
        walk(false, 4),
        vec![
            Some("persistent_on"),
            Some("group_owner"),
            Some("group_child"),
            Some("persistent_on"),
        ]
    );
}
