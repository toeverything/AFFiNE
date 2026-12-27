//! Keyboard `Tab`/`Shift+Tab` focus-stop tests for contributed Settings sections.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui::{
    AppContext as _, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div, px,
};

use super::{Page, cloud_billing_session, cloud_billing_session_sized};
use crate::{DesktopFlexExt, SettingsFocusStop, SettingsSection, SettingsSectionAnchor};

struct TwoButtonSection {
    first: SettingsFocusStop,
    second: SettingsFocusStop,
    first_id: &'static str,
    second_id: &'static str,
}

impl Render for TwoButtonSection {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .gap(px(8.0))
            .child(
                div()
                    .id(self.first_id)
                    .relative()
                    .track_focus(self.first.handle())
                    .snapshot(
                        ui::snap_id!("{}", self.first_id),
                        Some(ui::snap_id!("desktop.settings.modal")),
                    )
                    .snapshot_focused(self.first.handle().is_focused(window))
                    .px(px(10.0))
                    .py(px(6.0))
                    .child("First action")
                    .child(self.first.probe()),
            )
            .child(
                div()
                    .id(self.second_id)
                    .relative()
                    .track_focus(self.second.handle())
                    .snapshot(
                        ui::snap_id!("{}", self.second_id),
                        Some(ui::snap_id!("desktop.settings.modal")),
                    )
                    .snapshot_focused(self.second.handle().is_focused(window))
                    .px(px(10.0))
                    .py(px(6.0))
                    .child("Second action")
                    .child(self.second.probe()),
            )
    }
}

#[test]
fn account_section_controls_participate_in_tab_and_shift_tab_and_clear_on_page_switch() {
    let (app, _) = cloud_billing_session(false, false);
    let handles: Rc<RefCell<Option<(FocusHandle, FocusHandle)>>> = Rc::new(RefCell::new(None));
    let handles_cb = handles.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.tab_section",
                    visible: None,
                    build: Rc::new(move |ctx, _, cx| {
                        let first = SettingsFocusStop::new(cx.focus_handle());
                        let second = SettingsFocusStop::new(cx.focus_handle());
                        (ctx.set_focus_stops)(&[first.clone(), second.clone()]);
                        *handles_cb.borrow_mut() =
                            Some((first.handle().clone(), second.handle().clone()));
                        cx.new(|_| TwoButtonSection {
                            first,
                            second,
                            first_id: "contrib.tab_btn_1",
                            second_id: "contrib.tab_btn_2",
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });

    app.click(Page::Account.id());
    app.run_until_parked();
    assert!(app.shows("contrib.tab_btn_1"));
    assert!(app.shows("contrib.tab_btn_2"));

    let (first, second) = handles
        .borrow()
        .clone()
        .expect("section build must record focus handles");
    let is_focused = |handle: &FocusHandle| app.shell(|_, window, _| handle.is_focused(window));

    let mut reached_first = false;
    for _ in 0..32 {
        assert!(app.press_key("tab"));
        if is_focused(&first) {
            reached_first = true;
            break;
        }
    }
    assert!(
        reached_first,
        "forward Tab must focus contributed control 1"
    );

    assert!(app.press_key("tab"));
    assert!(
        is_focused(&second),
        "next Tab must advance from contributed control 1 to control 2"
    );
    assert!(app.press_key("tab"));
    assert!(
        !is_focused(&first) && !is_focused(&second),
        "Tab after last contributed control must continue to subsequent page controls"
    );

    assert!(app.press_key("shift-tab"));
    assert!(
        is_focused(&second),
        "Shift+Tab must step back into contributed control 2"
    );
    assert!(app.press_key("shift-tab"));
    assert!(
        is_focused(&first),
        "Shift+Tab must step back from contributed control 2 to control 1"
    );
    assert!(app.press_key("shift-tab"));
    assert!(
        !is_focused(&first) && !is_focused(&second),
        "Shift+Tab before first contributed control must return to preceding page controls"
    );

    app.click(Page::Appearance.id());
    app.run_until_parked();
    for _ in 0..16 {
        assert!(app.press_key("tab"));
        assert!(
            !is_focused(&first) && !is_focused(&second),
            "contributed Account stops must not remain active on Page::Appearance"
        );
    }
}

#[test]
fn tall_contributed_section_reveals_focused_control_bounds_on_tab_and_shift_tab() {
    struct TallSection {
        top: SettingsFocusStop,
        bottom: SettingsFocusStop,
    }

    impl Render for TallSection {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w_full()
                .h(px(600.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .id("contrib.tall_top_btn")
                        .relative()
                        .h(px(32.0))
                        .track_focus(self.top.handle())
                        .snapshot(
                            ui::snap_id!("contrib.tall_top_btn"),
                            Some(ui::snap_id!("desktop.settings.modal")),
                        )
                        .snapshot_focused(self.top.handle().is_focused(window))
                        .child("Top action")
                        .child(self.top.probe()),
                )
                .child(
                    div()
                        .id("contrib.tall_bottom_btn")
                        .relative()
                        .h(px(32.0))
                        .track_focus(self.bottom.handle())
                        .snapshot(
                            ui::snap_id!("contrib.tall_bottom_btn"),
                            Some(ui::snap_id!("desktop.settings.modal")),
                        )
                        .snapshot_focused(self.bottom.handle().is_focused(window))
                        .child("Bottom action")
                        .child(self.bottom.probe()),
                )
        }
    }

    let (app, _) = cloud_billing_session_sized(1280, 360, false, false);
    let handles: Rc<RefCell<Option<(FocusHandle, FocusHandle)>>> = Rc::new(RefCell::new(None));
    let handles_cb = handles.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.tall_section",
                    visible: None,
                    build: Rc::new(move |ctx, _, cx| {
                        let top = SettingsFocusStop::new(cx.focus_handle());
                        let bottom = SettingsFocusStop::new(cx.focus_handle());
                        (ctx.set_focus_stops)(&[top.clone(), bottom.clone()]);
                        *handles_cb.borrow_mut() =
                            Some((top.handle().clone(), bottom.handle().clone()));
                        cx.new(|_| TallSection { top, bottom }).into()
                    }),
                },
            );
        });
        cx.notify();
    });

    app.click(Page::Account.id());
    app.run_until_parked();

    let (top, bottom) = handles
        .borrow()
        .clone()
        .expect("tall section build must record handles");
    let is_focused = |handle: &FocusHandle| app.shell(|_, window, _| handle.is_focused(window));
    let assert_visible_in_scroll = |id: &str, step_label: &str| {
        let viewport = app.bounds("desktop.settings.scroll");
        let item = app.bounds(id);
        let vp_top = f32::from(viewport.origin.y);
        let vp_bottom = vp_top + f32::from(viewport.size.height);
        let item_top = f32::from(item.origin.y);
        let item_bottom = item_top + f32::from(item.size.height);
        assert!(
            item_top >= vp_top - 1.0 && item_bottom <= vp_bottom + 1.0,
            "{step_label}: {id} ({item_top}..{item_bottom}) must be visible inside scroll viewport ({vp_top}..{vp_bottom})"
        );
    };

    // Forward Tab into top button -> must scroll top button into viewport.
    let mut reached_top = false;
    for _ in 0..32 {
        assert!(app.press_key("tab"));
        if is_focused(&top) {
            reached_top = true;
            break;
        }
    }
    assert!(
        reached_top,
        "forward Tab must reach tall section top button"
    );
    assert_visible_in_scroll("contrib.tall_top_btn", "forward Tab -> top");

    // Forward Tab into bottom button -> must scroll bottom button into viewport.
    assert!(app.press_key("tab"));
    assert!(is_focused(&bottom), "next Tab must focus bottom button");
    assert_visible_in_scroll("contrib.tall_bottom_btn", "forward Tab -> bottom");

    // Forward Tab out, then Shift+Tab back into bottom button -> bottom must be visible.
    assert!(app.press_key("tab"));
    assert!(!is_focused(&top) && !is_focused(&bottom));
    assert!(app.press_key("shift-tab"));
    assert!(
        is_focused(&bottom),
        "Shift+Tab must return to bottom button"
    );
    assert_visible_in_scroll("contrib.tall_bottom_btn", "Shift+Tab -> bottom");

    // Shift+Tab back into top button -> top must be scrolled back into viewport.
    assert!(app.press_key("shift-tab"));
    assert!(is_focused(&top), "Shift+Tab must return to top button");
    assert_visible_in_scroll("contrib.tall_top_btn", "Shift+Tab -> top");
}

#[test]
fn focused_contributed_control_recovers_cleanly_when_shrunk_cleared_or_hidden() {
    #[derive(Clone, Copy)]
    enum Mode {
        Both,
        SecondOnly,
        Empty,
    }

    struct DynamicStopsSection {
        first: SettingsFocusStop,
        second: SettingsFocusStop,
        mode: Rc<Cell<Mode>>,
        set_focus_stops: Rc<dyn Fn(&[SettingsFocusStop])>,
    }

    impl Render for DynamicStopsSection {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            match self.mode.get() {
                Mode::Both => (self.set_focus_stops)(&[self.first.clone(), self.second.clone()]),
                Mode::SecondOnly => (self.set_focus_stops)(std::slice::from_ref(&self.second)),
                Mode::Empty => (self.set_focus_stops)(&[]),
            }
            let show_first = matches!(self.mode.get(), Mode::Both);
            let show_second = matches!(self.mode.get(), Mode::Both | Mode::SecondOnly);
            div()
                .flex()
                .gap(px(8.0))
                .children(show_first.then(|| {
                    div()
                        .id("contrib.dyn_btn_1")
                        .relative()
                        .track_focus(self.first.handle())
                        .snapshot(
                            ui::snap_id!("contrib.dyn_btn_1"),
                            Some(ui::snap_id!("desktop.settings.modal")),
                        )
                        .snapshot_focused(self.first.handle().is_focused(window))
                        .child("Dyn 1")
                        .child(self.first.probe())
                }))
                .children(show_second.then(|| {
                    div()
                        .id("contrib.dyn_btn_2")
                        .relative()
                        .track_focus(self.second.handle())
                        .snapshot(
                            ui::snap_id!("contrib.dyn_btn_2"),
                            Some(ui::snap_id!("desktop.settings.modal")),
                        )
                        .snapshot_focused(self.second.handle().is_focused(window))
                        .child("Dyn 2")
                        .child(self.second.probe())
                }))
        }
    }

    let (app, _) = cloud_billing_session(false, false);
    let visible = Rc::new(Cell::new(true));
    let visible_cb = visible.clone();
    let mode = Rc::new(Cell::new(Mode::Both));
    let mode_cb = mode.clone();
    let handles: Rc<RefCell<Option<(FocusHandle, FocusHandle)>>> = Rc::new(RefCell::new(None));
    let handles_cb = handles.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.dyn_section",
                    visible: Some(Rc::new(move |_, _| visible_cb.get())),
                    build: Rc::new(move |ctx, _, cx| {
                        let first = SettingsFocusStop::new(cx.focus_handle());
                        let second = SettingsFocusStop::new(cx.focus_handle());
                        *handles_cb.borrow_mut() =
                            Some((first.handle().clone(), second.handle().clone()));
                        let mode = mode_cb.clone();
                        cx.new(|_| DynamicStopsSection {
                            first,
                            second,
                            mode,
                            set_focus_stops: ctx.set_focus_stops,
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });

    app.click(Page::Account.id());
    app.run_until_parked();
    let (first, second) = handles
        .borrow()
        .clone()
        .expect("dynamic section build must record handles");
    let is_focused = |handle: &FocusHandle| app.shell(|_, window, _| handle.is_focused(window));

    // Focus contributed control 1 directly, then shrink stops in render to SecondOnly.
    app.shell(|_, window, cx| window.focus(&first, cx));
    app.run_until_parked();
    assert!(is_focused(&first));
    mode.set(Mode::SecondOnly);
    app.shell(|_, window, cx| {
        cx.notify();
        window.refresh();
    });
    app.run_until_parked();
    assert!(app.press_key("tab"));
    assert!(
        !is_focused(&first),
        "Tab after shrinking removed focused control must move to a live stop"
    );

    // Focus contributed control 2 directly, then clear stops in render to Empty.
    app.shell(|_, window, cx| window.focus(&second, cx));
    app.run_until_parked();
    assert!(is_focused(&second));
    mode.set(Mode::Empty);
    app.shell(|_, window, cx| {
        cx.notify();
        window.refresh();
    });
    app.run_until_parked();
    assert!(app.press_key("tab"));
    assert!(
        !is_focused(&first) && !is_focused(&second),
        "Tab after clearing stops in render must immediately focus a visible built-in control"
    );
    assert!(
        app.shell(|_, window, cx| window.focused(cx).is_some()),
        "Tab must land on a live built-in stop"
    );

    // Restore both stops, focus control 1 directly, then hide the entire section via visible=false.
    mode.set(Mode::Both);
    app.shell(|_, window, cx| {
        cx.notify();
        window.refresh();
    });
    app.run_until_parked();
    app.shell(|_, window, cx| window.focus(&first, cx));
    app.run_until_parked();
    assert!(is_focused(&first));
    visible.set(false);
    app.shell(|_, window, cx| {
        cx.notify();
        window.refresh();
    });
    app.run_until_parked();
    assert!(!app.shows("contrib.dyn_btn_1"));
    assert!(app.press_key("tab"));
    assert!(
        !is_focused(&first) && !is_focused(&second),
        "Tab immediately after hiding focused contributed section must focus a visible built-in control"
    );
    assert!(
        app.shell(|_, window, cx| window.focused(cx).is_some()),
        "Tab after hiding must land on a live built-in stop"
    );
}

#[test]
fn billing_before_plans_controls_precede_builtin_billing_stops_in_tab_order() {
    let (app, _) = cloud_billing_session(true, false);
    let handles: Rc<RefCell<Option<(FocusHandle, FocusHandle)>>> = Rc::new(RefCell::new(None));
    let handles_cb = handles.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::BillingBeforePlans,
                SettingsSection {
                    id: "contrib.billing_tab_section",
                    visible: None,
                    build: Rc::new(move |ctx, _, cx| {
                        let first = SettingsFocusStop::new(cx.focus_handle());
                        let second = SettingsFocusStop::new(cx.focus_handle());
                        (ctx.set_focus_stops)(&[first.clone(), second.clone()]);
                        *handles_cb.borrow_mut() =
                            Some((first.handle().clone(), second.handle().clone()));
                        cx.new(|_| TwoButtonSection {
                            first,
                            second,
                            first_id: "contrib.billing_btn_1",
                            second_id: "contrib.billing_btn_2",
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });

    app.click(Page::Billing.id());
    app.run_until_parked();
    assert!(app.shows("desktop.settings.billing.title"));
    assert!(app.shows("contrib.billing_btn_1"));
    assert!(app.shows("contrib.billing_btn_2"));

    let (first, second) = handles
        .borrow()
        .clone()
        .expect("billing section build must record handles");
    let is_focused = |handle: &FocusHandle| app.shell(|_, window, _| handle.is_focused(window));

    // Step forward from the top of Page::Billing; BillingBeforePlans stops appear before plan stops.
    let mut reached_first = false;
    for _ in 0..32 {
        assert!(app.press_key("tab"));
        if is_focused(&first) {
            reached_first = true;
            break;
        }
    }
    assert!(
        reached_first,
        "forward Tab on Page::Billing must focus BillingBeforePlans control 1"
    );
    assert!(app.press_key("tab"));
    assert!(
        is_focused(&second),
        "next Tab on Page::Billing must focus BillingBeforePlans control 2"
    );
    assert!(app.press_key("tab"));
    assert!(
        !is_focused(&first) && !is_focused(&second),
        "Tab after BillingBeforePlans must proceed to built-in billing controls"
    );
    assert!(app.press_key("shift-tab"));
    assert!(
        is_focused(&second),
        "Shift+Tab from built-in billing controls must return to BillingBeforePlans control 2"
    );
    assert!(app.press_key("shift-tab"));
    assert!(
        is_focused(&first),
        "Shift+Tab must return to BillingBeforePlans control 1"
    );
}
