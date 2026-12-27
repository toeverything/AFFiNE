use std::{rc::Rc, time::Duration};

use ui::{
    AppContext as _, Bounds, Context, Direction, HeadlessPlatform, HeadlessWindow, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Render,
    Styled as _, Window, WindowHandle, point, px,
};
use ui_kit::MotionPolicy;
use ui_tokens::ThemeMode;

use super::interaction_tests::Workbench;
use super::motion::max_docked_inspector_width;
use crate::{
    DesktopAppState, DocInspectorTab, SidebarTab, SidebarTabPlacement, set_desktop_motion_policy,
    sidebar::SidebarState,
};

fn move_pointer(app: &Workbench, x: f32, y: f32, pressed_button: Option<MouseButton>) {
    app.window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button,
            modifiers: Modifiers::default(),
        }));
    app.window.request_frame();
}

#[test]
fn left_and_right_sidebar_resize_clamp_and_release_stops_tracking() {
    let app = Workbench::new(1280, 900);
    app.shell(|view, _, cx| {
        view.state.inspector_tab = Some(DocInspectorTab::Info);
        cx.notify();
    });
    app.window.request_frame();

    // Left sidebar: 248.0..=480.0
    for (target_x, expected_w) in [
        (360.0, 360.0),
        (900.0, SidebarState::MAX_WIDTH),
        (40.0, SidebarState::MIN_WIDTH),
        (312.0, 312.0),
    ] {
        let handle_offset = f32::from(app.bounds("desktop.sidebar.resize").center().x)
            - f32::from(app.bounds("desktop.sidebar").right());
        app.drag("desktop.sidebar.resize", target_x + handle_offset);
        app.shell(|view, _, _| {
            assert_eq!(view.state.sidebar.width, expected_w);
        });
        assert_eq!(app.bounds("desktop.sidebar").size.width, px(expected_w));
    }

    // Releasing stops tracking subsequent pointer moves.
    let handle_y: f32 = app.bounds("desktop.sidebar.resize").center().y.into();
    move_pointer(&app, 450.0, handle_y, None);
    app.shell(|view, _, _| assert_eq!(view.state.sidebar.width, 312.0));

    // Right sidebar: 320.0..=min(1400.0, vp_w * 0.5) = 640.0 at 1280px wide.
    let max_w = max_docked_inspector_width(1280.0, 312.0);
    assert_eq!(max_w, 640.0);
    for (delta_w, expected_w) in [
        (140.0, 460.0),
        (500.0, max_w),
        (-500.0, DesktopAppState::MIN_INSPECTOR_WIDTH),
        (200.0, 520.0),
    ] {
        let start_x: f32 = app.bounds("desktop.inspector.resize").center().x.into();
        app.drag("desktop.inspector.resize", start_x - delta_w);
        app.shell(|view, _, _| {
            assert_eq!(view.state.inspector_width, expected_w);
        });
        assert_eq!(app.bounds("desktop.inspector").size.width, px(expected_w));
    }

    let right_y: f32 = app.bounds("desktop.inspector.resize").center().y.into();
    move_pointer(&app, 600.0, right_y, None);
    app.shell(|view, _, _| assert_eq!(view.state.inspector_width, 520.0));
}

struct ContributedPanelStub;

impl Render for ContributedPanelStub {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl ui::IntoElement {
        ui::div().size_full()
    }
}

#[test]
fn right_sidebar_resize_supports_contributed_panel_and_narrow_split_protection() {
    let app = Workbench::new(960, 800);
    app.shell(|view, _, cx| {
        view.configure(|slots| {
            slots.add_sidebar_tab(SidebarTab {
                id: "contrib.sample-panel",
                label: "Panel",
                label_in: None,
                icon: ui_tokens::icons::INFORMATION,
                placement: SidebarTabPlacement::BeforeBuiltIn,
                visible: None,
                build: Rc::new(|_, cx| cx.new(|_| ContributedPanelStub).into()),
            });
        });
        view.state.inspector_tab = Some(DocInspectorTab::Contributed("contrib.sample-panel"));
        view.state.open_doc_in_split("doc-sync");
        cx.notify();
    });
    app.window.request_frame();

    app.drag("desktop.inspector.resize", 100.0);
    let expected_max = max_docked_inspector_width(960.0, SidebarState::default().width);
    app.shell(|view, _, _| {
        assert_eq!(view.state.inspector_width, expected_max);
    });
    assert!(app.bounds("desktop.workbench").size.width >= px(320.0));
}

#[test]
fn right_sidebar_resize_and_page_scrollbar_have_zero_hitbox_overlap() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    if let Some(doc_id) = state
        .split
        .active()
        .active_route()
        .doc_id()
        .map(str::to_owned)
    {
        for idx in 0..45_i64 {
            state
                .store
                .append_paragraph(
                    &doc_id,
                    &format!("Long paragraph line {idx} for scrollbar visibility"),
                    1_764_302_000 + idx,
                )
                .expect("append paragraph");
        }
    }
    state.inspector_tab = Some(DocInspectorTab::Info);
    let app = Workbench::with_state(state, 1280, 720);

    let scrollbar = app.bounds("pane.0/overlay.page_scrollbar");
    let handle = app.bounds("desktop.inspector.resize");
    let inspector = app.bounds("desktop.inspector");

    assert!(
        f32::from(scrollbar.right()) <= f32::from(handle.left()) + 0.01,
        "scrollbar {:?} must not overlap resize handle {:?}",
        scrollbar,
        handle
    );
    assert!(
        f32::from(handle.left()) >= f32::from(inspector.left()) - 0.01,
        "resize handle {:?} must dock inside inspector {:?}",
        handle,
        inspector
    );

    // Dragging the adjacent scrollbar does not trigger right-sidebar resize.
    let thumb_x = f32::from(scrollbar.right()) - 6.0;
    let thumb_y = f32::from(scrollbar.center().y);
    app.down(point(px(thumb_x), px(thumb_y)));
    move_pointer(
        &app,
        thumb_x + 40.0,
        thumb_y + 80.0,
        Some(MouseButton::Left),
    );
    app.up(point(px(thumb_x + 40.0), px(thumb_y + 80.0)));
    app.shell(|view, _, _| {
        assert_eq!(
            view.state.inspector_width,
            DesktopAppState::MIN_INSPECTOR_WIDTH
        );
    });

    // Dragging the resize handle itself resizes the right sidebar.
    app.drag("desktop.inspector.resize", 800.0);
    app.shell(|view, _, _| {
        assert!(view.state.inspector_width > DesktopAppState::MIN_INSPECTOR_WIDTH);
    });
}

#[test]
fn sidebar_and_inspector_resize_follow_rtl_direction() {
    let app = Workbench::new(1280, 800);
    app.shell(|view, window, cx| {
        window.set_root_layout_direction(Direction::Rtl);
        view.state.inspector_tab = Some(DocInspectorTab::Info);
        cx.notify();
    });
    app.window.request_frame();

    // In RTL, left (inline-start) sidebar sits on the right. Dragging left (-x) widens it.
    let left_sidebar = app.bounds("desktop.sidebar");
    let left_handle_box = app.bounds("desktop.sidebar.resize");
    assert!((f32::from(left_handle_box.right()) - f32::from(left_sidebar.left())).abs() < 0.5);
    let left_handle = left_handle_box.center();
    app.drag("desktop.sidebar.resize", f32::from(left_handle.x) - 100.0);
    app.shell(|view, _, _| {
        assert!((view.state.sidebar.width - (248.0 + 100.0)).abs() < 1.0);
    });
    let left_after = app.bounds("desktop.sidebar");
    let left_handle_after = app.bounds("desktop.sidebar.resize");
    assert!((f32::from(left_handle_after.right()) - f32::from(left_after.left())).abs() < 0.5);

    // In RTL, right (inline-end) sidebar sits on the left. Dragging right (+x) widens it.
    let right_sidebar = app.bounds("desktop.inspector");
    let right_handle_box = app.bounds("desktop.inspector.resize");
    assert!((f32::from(right_handle_box.right()) - f32::from(right_sidebar.right())).abs() < 0.5);
    let right_handle = right_handle_box.center();
    app.drag(
        "desktop.inspector.resize",
        f32::from(right_handle.x) + 120.0,
    );
    app.shell(|view, _, _| {
        assert!((view.state.inspector_width - (320.0 + 120.0)).abs() < 1.0);
    });
    let right_after = app.bounds("desktop.inspector");
    let right_handle_after = app.bounds("desktop.inspector.resize");
    assert!((f32::from(right_handle_after.right()) - f32::from(right_after.right())).abs() < 0.5);
}

#[test]
fn narrow_window_click_preserves_stored_sidebar_and_inspector_widths() {
    let prefs_path = std::env::temp_dir().join(format!(
        "affine-desktop-narrow-click-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&prefs_path);

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.prefs_path = Some(prefs_path.clone());
    state.set_inspector_width(520.0);
    state.inspector_tab = Some(DocInspectorTab::Info);

    // In a 960 px window with default 248 px left sidebar, right sidebar clamps to 392 px.
    // Clicking the handle in place must keep the stored 520 px preference untouched.
    let app = Workbench::with_state(state, 960, 800);
    app.click("desktop.inspector.resize");
    app.shell(|view, _, _| {
        assert_eq!(view.state.inspector_width, 520.0);
        assert!(view.state.inspector_tab.is_none());
    });

    let mut narrow_left_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    narrow_left_state.prefs_path = Some(prefs_path.clone());
    narrow_left_state.sidebar.set_width(480.0);
    let narrow_left = Workbench::with_state(narrow_left_state, 800, 800);
    narrow_left.click("desktop.sidebar.resize");
    narrow_left.shell(|view, _, _| {
        assert_eq!(view.state.sidebar.width, 480.0);
        assert!(!view.state.sidebar.open);
    });
    let prefs_text = std::fs::read_to_string(&prefs_path).unwrap_or_default();
    assert!(!prefs_text.contains("sidebar_width"));
    assert!(!prefs_text.contains("inspector_width"));

    narrow_left.shell(|view, _, cx| view.toggle_sidebar(cx));
    narrow_left.window.request_frame();

    // Dragging outward past the 410 px narrow cap keeps 480 px without writing prefs.
    let left_center_x: f32 = narrow_left
        .bounds("desktop.sidebar.resize")
        .center()
        .x
        .into();
    narrow_left.drag("desktop.sidebar.resize", left_center_x + 20.0);
    narrow_left.shell(|view, _, _| {
        assert_eq!(view.state.sidebar.width, 480.0);
    });
    let prefs_text = std::fs::read_to_string(&prefs_path).unwrap_or_default();
    assert!(!prefs_text.contains("sidebar_width"));

    // Dragging inward saves the new 390 px width.
    narrow_left.drag("desktop.sidebar.resize", left_center_x - 20.0);
    narrow_left.shell(|view, _, _| {
        assert_eq!(view.state.sidebar.width, 390.0);
    });
    let prefs_text = std::fs::read_to_string(&prefs_path).unwrap_or_default();
    assert!(prefs_text.contains("sidebar_width"));

    let _ = std::fs::remove_file(&prefs_path);
}

struct LiveWorkbench {
    app: ui::ApplicationHandle,
    handle: WindowHandle<super::DesktopShellView>,
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
}

impl LiveWorkbench {
    fn new(width: u32, height: u32) -> Self {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) =
            crate::editor_host::tests::open_test_shell(state, width, height);
        window.request_frame();
        Self {
            app,
            handle,
            platform,
            window,
        }
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(
            &mut super::DesktopShellView,
            &mut Window,
            &mut Context<super::DesktopShellView>,
        ) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("live workbench window"))
    }

    fn bounds(&self, id: &str) -> Bounds<Pixels> {
        self.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            let b = frame
                .elements
                .get(id)
                .unwrap_or_else(|| panic!("missing snapshot {id}"))
                .bounds;
            Bounds::new(point(px(b.x), px(b.y)), ui::size(px(b.width), px(b.height)))
        })
    }

    fn down(&self, pos: ui::Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
    }

    fn move_pointer(&self, x: f32, y: f32, pressed_button: Option<MouseButton>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button,
                modifiers: Modifiers::default(),
            }));
        self.window.request_frame();
    }

    fn up(&self, pos: ui::Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
    }
}

#[test]
fn narrow_floating_inspector_keeps_slide_animation_under_live_motion() {
    let app = LiveWorkbench::new(600, 800);
    app.shell(|view, _, cx| {
        set_desktop_motion_policy(cx, MotionPolicy::LIVE);
        view.state.inspector_tab = Some(DocInspectorTab::Info);
        cx.notify();
    });
    app.window.request_frame();

    app.platform.advance_clock(Duration::from_millis(100));
    app.window.request_frame();
    let mid_left = f32::from(app.bounds("desktop.inspector").left());
    assert!(
        mid_left > 600.0 - 320.0 && mid_left < 600.0,
        "expected floating inspector mid-slide in (280, 600), got {mid_left}"
    );

    app.platform.advance_clock(Duration::from_millis(200));
    app.window.request_frame();
    let settled_left = f32::from(app.bounds("desktop.inspector").left());
    assert!((settled_left - (600.0 - 320.0)).abs() < 0.5);
    app.shell(|_, _, cx| set_desktop_motion_policy(cx, MotionPolicy::INSTANT));
}

#[test]
fn live_cross_640_mouseup_handoff_never_mounts_two_inspectors() {
    for (move_x, up_x, expect_floating) in [(259.0, 262.0, true), (261.0, 259.0, false)] {
        let start_w = if move_x < 260.0 { 248.0 } else { 258.0 };
        let app = LiveWorkbench::new(900, 800);
        app.shell(|view, _, cx| {
            set_desktop_motion_policy(cx, MotionPolicy::LIVE);
            view.state.sidebar.set_width(start_w);
            view.state.inspector_tab = Some(DocInspectorTab::Info);
            cx.notify();
        });
        app.window.request_frame();

        let left_handle = app.bounds("desktop.sidebar.resize").center();
        let handle_offset = f32::from(left_handle.x) - start_w;
        app.down(left_handle);
        app.move_pointer(
            move_x + handle_offset,
            f32::from(left_handle.y),
            Some(MouseButton::Left),
        );
        app.up(point(px(up_x + handle_offset), left_handle.y));
        app.platform.advance_clock(Duration::from_millis(100));
        app.window.request_frame();
        app.shell(|view, window, cx| {
            set_desktop_motion_policy(cx, MotionPolicy::INSTANT);
            assert!(!view.is_resizing_panels());
            let snap = window.frame_snapshot();
            assert!(snap.repeated_ids().is_empty());
            assert!(snap.elements.contains_key("desktop.inspector"));
            assert_eq!(
                snap.elements.contains_key("desktop.inspector.backdrop"),
                expect_floating
            );
        });
    }
}

#[test]
fn floating_inspector_leaves_backdrop_in_narrow_window_and_cross_640_drag_mounts_one_inspector() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.set_inspector_width(520.0);
    state.inspector_tab = Some(DocInspectorTab::Info);
    let narrow = Workbench::with_state(state, 600, 800);
    let backdrop = narrow.bounds("desktop.inspector.backdrop");
    let inspector = narrow.bounds("desktop.inspector");
    assert!(f32::from(inspector.left()) >= 160.0);
    assert!(f32::from(backdrop.size.width) >= 600.0);

    let live = Workbench::new(900, 800);
    live.shell(|view, _, cx| {
        set_desktop_motion_policy(cx, MotionPolicy::LIVE);
        view.state.sidebar.set_width(248.0);
        view.state.inspector_tab = Some(DocInspectorTab::Info);
        cx.notify();
    });
    live.window.request_frame();

    let left_handle = live.bounds("desktop.sidebar.resize").center();
    live.down(left_handle);
    // Crossing 900 - 640 = 260 px switches docked inspector to floating with only one mounted.
    move_pointer(
        &live,
        320.0,
        f32::from(left_handle.y),
        Some(MouseButton::Left),
    );
    live.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        assert!(snap.repeated_ids().is_empty());
        assert!(snap.elements.contains_key("desktop.inspector"));
        assert!(snap.elements.contains_key("desktop.inspector.backdrop"));
    });
    // Dragging back below 260 px returns to docked with no backdrop.
    move_pointer(
        &live,
        250.0,
        f32::from(left_handle.y),
        Some(MouseButton::Left),
    );
    live.up(point(px(250.0), left_handle.y));
    live.shell(|view, window, cx| {
        set_desktop_motion_policy(cx, MotionPolicy::INSTANT);
        assert!(!view.is_resizing_panels());
        let snap = window.frame_snapshot();
        assert!(snap.repeated_ids().is_empty());
        assert!(snap.elements.contains_key("desktop.inspector"));
        assert!(!snap.elements.contains_key("desktop.inspector.backdrop"));
    });
}

#[test]
fn sidebar_and_inspector_widths_persist_across_restart() {
    let prefs_path = std::env::temp_dir().join(format!(
        "affine-desktop-resize-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&prefs_path);

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.prefs_path = Some(prefs_path.clone());
    state.inspector_tab = Some(DocInspectorTab::Info);
    let app = Workbench::with_state(state, 1280, 900);

    let left_start_x: f32 = app.bounds("desktop.sidebar.resize").center().x.into();
    app.drag("desktop.sidebar.resize", left_start_x + (360.0 - 248.0));
    let right_start_x: f32 = app.bounds("desktop.inspector.resize").center().x.into();
    app.drag("desktop.inspector.resize", right_start_x - 140.0);
    app.shell(|view, _, _| {
        assert_eq!(view.state.sidebar.width, 360.0);
        assert_eq!(view.state.inspector_width, 460.0);
    });

    let mut restored_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    restored_state.prefs_path = Some(prefs_path.clone());
    restored_state.inspector_tab = Some(DocInspectorTab::Info);
    let restored = Workbench::with_state(restored_state, 1280, 900);
    restored.shell(|view, _, _| {
        assert_eq!(view.state.sidebar.width, 360.0);
        assert_eq!(view.state.inspector_width, 460.0);
    });
    assert_eq!(restored.bounds("desktop.sidebar").size.width, px(360.0));
    assert_eq!(restored.bounds("desktop.inspector").size.width, px(460.0));

    let _ = std::fs::remove_file(&prefs_path);
}

#[test]
fn right_sidebar_resize_keeps_retained_pixel_parity() {
    let render_resized = |retain: bool| {
        let app = Workbench::new(1280, 900);
        app.shell(|view, _, cx| {
            view.retained_sidebars.retain_sidebars = retain;
            view.state.inspector_tab = Some(DocInspectorTab::Outline);
            cx.notify();
        });
        app.window.request_frame();
        app.drag("desktop.inspector.resize", 800.0);
        app.shell(|_, window, _| window.render_to_image().expect("rendered image"))
    };

    let retained = render_resized(true);
    let direct = render_resized(false);
    assert_eq!(retained.dimensions(), direct.dimensions());
    assert_eq!(retained.as_raw(), direct.as_raw());
}

fn dispatch_pointer(app: &Workbench, input: PlatformInput) {
    app.window.dispatch_input(input);
    app.window.request_frame();
}

#[test]
fn resize_handle_click_collapses_sidebars_and_preserves_split_and_rtl() {
    #[derive(Clone, Copy)]
    enum Case {
        DockedSidebar,
        FloatingSidebar,
        RightSidebar,
        SplitDivider,
    }

    for direction in [Direction::Ltr, Direction::Rtl] {
        for case in [
            Case::DockedSidebar,
            Case::FloatingSidebar,
            Case::RightSidebar,
            Case::SplitDivider,
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.sidebar.set_width(300.0);
            state.set_inspector_width(360.0);
            match case {
                Case::DockedSidebar => {}
                Case::FloatingSidebar => {
                    state.sidebar.open = false;
                    state.sidebar.hover_floating = true;
                }
                Case::RightSidebar => {
                    state.inspector_tab = Some(DocInspectorTab::Info);
                }
                Case::SplitDivider => {
                    state.open_doc_in_split("doc-sync");
                }
            }
            let app = Workbench::with_state(state, 1280, 900);
            app.shell(|_, window, _| {
                window.set_root_layout_direction(direction);
            });
            app.window.request_frame();

            let handle_id = match case {
                Case::DockedSidebar | Case::FloatingSidebar => "desktop.sidebar.resize",
                Case::RightSidebar => "desktop.inspector.resize",
                Case::SplitDivider => "desktop.split.resize",
            };
            app.click(handle_id);
            app.shell(|view, _, _| match case {
                Case::DockedSidebar => {
                    assert!(!view.state.sidebar.open, "docked sidebar should collapse");
                    assert_eq!(view.state.sidebar.width, 300.0);
                }
                Case::FloatingSidebar => {
                    assert!(
                        !view.state.sidebar.hover_floating,
                        "floating sidebar should collapse"
                    );
                    assert!(!view.state.sidebar.open);
                    assert_eq!(view.state.sidebar.width, 300.0);
                }
                Case::RightSidebar => {
                    assert!(
                        view.state.inspector_tab.is_none(),
                        "right sidebar should collapse"
                    );
                    assert_eq!(view.state.inspector_width, 360.0);
                }
                Case::SplitDivider => {
                    assert!(view.state.split.is_split(), "split divider must stay split");
                }
            });
        }
    }
}

#[test]
fn resize_drag_and_drag_back_to_origin_do_not_collapse_panels() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        for (handle_id, is_right, drag_back_to_origin) in [
            ("desktop.sidebar.resize", false, false),
            ("desktop.sidebar.resize", false, true),
            ("desktop.inspector.resize", true, false),
            ("desktop.inspector.resize", true, true),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.inspector_tab = Some(DocInspectorTab::Info);
            let app = Workbench::with_state(state, 1280, 900);
            app.shell(|_, window, _| {
                window.set_root_layout_direction(direction);
            });
            app.window.request_frame();

            let center = app.bounds(handle_id).center();
            let start_x: f32 = center.x.into();
            let y: f32 = center.y.into();
            let delta = match (direction, is_right) {
                (Direction::Ltr, false) | (Direction::Rtl, true) => 40.0,
                (Direction::Ltr, true) | (Direction::Rtl, false) => -40.0,
            };

            dispatch_pointer(
                &app,
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(start_x), px(y)),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
            );
            move_pointer(&app, start_x + delta, y, Some(MouseButton::Left));
            let release_x = if drag_back_to_origin {
                move_pointer(&app, start_x, y, Some(MouseButton::Left));
                start_x
            } else {
                start_x + delta
            };
            dispatch_pointer(
                &app,
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: point(px(release_x), px(y)),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
            );

            app.shell(|view, _, _| {
                assert!(view.state.sidebar.open);
                assert!(view.state.inspector_tab.is_some());
            });
        }
    }
}

#[test]
fn resize_cancelled_by_modal_or_window_focus_loss_does_not_collapse() {
    for (open_modal, paint_before_release) in [(true, false), (true, true), (false, true)] {
        let app = LiveWorkbench::new(1280, 900);
        app.shell(|view, _, cx| {
            view.state.inspector_tab = Some(DocInspectorTab::Info);
            cx.notify();
        });
        app.window.request_frame();
        let center = app.bounds("desktop.sidebar.resize").center();

        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window.request_frame();

        if open_modal {
            app.shell(|view, window, cx| view.open_search(window, cx));
        } else {
            app.shell(|view, _, cx| view.check_resize_active(false, cx));
        }
        if paint_before_release {
            app.window.request_frame();
        }
        app.shell(|_, window, cx| {
            assert_eq!(
                ui_kit::DismissStack::has_blocking_modal(window, cx),
                open_modal && paint_before_release
            );
        });

        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: center,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        app.window.request_frame();

        app.shell(|view, _, _| {
            assert!(
                view.state.sidebar.open,
                "interrupted resize must not collapse sidebar"
            );
            assert!(view.resize.is_none());
        });
    }
}

#[test]
fn narrow_window_vertical_drag_preserves_width_and_stays_open() {
    for (is_right, focus_loss) in [(false, false), (false, true), (true, false), (true, true)] {
        let prefs_path = std::env::temp_dir().join(format!(
            "affine-desktop-vertical-resize-prefs-{}-{is_right}-{focus_loss}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&prefs_path);

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.prefs_path = Some(prefs_path.clone());
        let win_w = if is_right {
            state.set_inspector_width(520.0);
            state.inspector_tab = Some(DocInspectorTab::Info);
            960
        } else {
            state.sidebar.set_width(480.0);
            800
        };

        let (platform, app, handle, window) =
            crate::editor_host::tests::open_test_shell(state, win_w, 800);
        window.request_frame();
        let live = LiveWorkbench {
            app,
            handle,
            platform,
            window,
        };
        let handle_id = if is_right {
            "desktop.inspector.resize"
        } else {
            "desktop.sidebar.resize"
        };
        let center = live.bounds(handle_id).center();
        let x: f32 = center.x.into();
        let y: f32 = center.y.into();

        live.down(center);
        live.window.request_frame();
        live.move_pointer(x, y + 40.0, Some(MouseButton::Left));
        live.window.request_frame();
        if focus_loss {
            live.shell(|view, _, cx| view.check_resize_active(false, cx));
            live.window.request_frame();
        }
        live.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y + 40.0)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        live.window.request_frame();

        live.shell(|view, _, _| {
            assert!(view.state.sidebar.open);
            if is_right {
                assert!(view.state.inspector_tab.is_some());
                assert_eq!(view.state.inspector_width, 520.0);
            } else {
                assert_eq!(view.state.sidebar.width, 480.0);
            }
        });
        let prefs_text = std::fs::read_to_string(&prefs_path).unwrap_or_default();
        assert!(!prefs_text.contains("sidebar_width"));
        assert!(!prefs_text.contains("inspector_width"));
        let _ = std::fs::remove_file(&prefs_path);
    }
}
