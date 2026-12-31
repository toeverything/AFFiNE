use ui::{
    Context, CursorStyle, DispatchPhase, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Styled, canvas, div, px,
};

use crate::{DesktopAppState, DesktopPalette, sidebar::SidebarState};

use super::{DesktopShellView, preferences::PanelWidthPref};

#[derive(Clone, Copy)]
pub(super) enum ResizeTarget {
    Sidebar { max_width: f32 },
    FloatingSidebar,
    RightSidebar { max_width: f32 },
    Split(f32),
}

#[derive(Clone, Copy)]
pub(super) struct ResizeDrag {
    pub(super) target: ResizeTarget,
    pointer_x: f32,
    start: f32,
    original: f32,
    direction: ui::Direction,
    dragged: bool,
}

impl ResizeDrag {
    fn finish(self, position: Option<f32>, shell: &mut DesktopShellView) {
        if let Some(pos) = position {
            match self.target {
                ResizeTarget::Sidebar { max_width } => {
                    let width = ui_kit::resolve_width(
                        self.start,
                        self.pointer_x,
                        pos,
                        ui_kit::ResizeEdge::InlineEnd,
                        self.direction,
                        SidebarState::MIN_WIDTH,
                        max_width,
                    );
                    shell.state.sidebar.set_width(width);
                }
                ResizeTarget::FloatingSidebar => {
                    let width = ui_kit::resolve_width(
                        self.start,
                        self.pointer_x,
                        pos,
                        ui_kit::ResizeEdge::InlineEnd,
                        self.direction,
                        SidebarState::MIN_WIDTH,
                        SidebarState::MAX_WIDTH,
                    );
                    shell.state.sidebar.set_width(width);
                }
                ResizeTarget::RightSidebar { max_width } => {
                    let width = ui_kit::resolve_width(
                        self.start,
                        self.pointer_x,
                        pos,
                        ui_kit::ResizeEdge::InlineStart,
                        self.direction,
                        DesktopAppState::MIN_INSPECTOR_WIDTH,
                        max_width,
                    );
                    shell.state.set_inspector_width(width);
                }
                ResizeTarget::Split(width) => {
                    let delta = if self.direction.is_rtl() {
                        self.pointer_x - pos
                    } else {
                        pos - self.pointer_x
                    };
                    shell
                        .state
                        .split
                        .set_split_ratio(self.start + delta / width);
                }
            }
        } else if self.dragged {
            match self.target {
                ResizeTarget::Sidebar { .. } | ResizeTarget::FloatingSidebar => {
                    if (shell.state.sidebar.width - self.start).abs() > 0.01 {
                        super::preferences::save_panel_width(
                            shell.state.prefs_path.as_deref(),
                            PanelWidthPref::Sidebar,
                            shell.state.sidebar.width,
                        );
                    } else {
                        shell.state.sidebar.set_width(self.original);
                    }
                }
                ResizeTarget::RightSidebar { .. } => {
                    if (shell.state.inspector_width - self.start).abs() > 0.01 {
                        super::preferences::save_panel_width(
                            shell.state.prefs_path.as_deref(),
                            PanelWidthPref::Inspector,
                            shell.state.inspector_width,
                        );
                    } else {
                        shell.state.set_inspector_width(self.original);
                    }
                }
                ResizeTarget::Split(_) => {}
            }
        }
    }

    fn collapse_panel(self, shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
        match self.target {
            ResizeTarget::Sidebar { .. } => {
                if shell.state.sidebar.open {
                    shell.cloud.notifications.close();
                    shell.toggle_sidebar(cx);
                }
            }
            ResizeTarget::FloatingSidebar => {
                shell.cloud.notifications.close();
                shell.state.sidebar.hover_floating = false;
                shell.state.sidebar.dismiss_popups();
            }
            ResizeTarget::RightSidebar { .. } => {
                if shell.state.inspector_tab.is_some() {
                    shell.state.toggle_inspector();
                }
            }
            ResizeTarget::Split(_) => {}
        }
    }
}

impl DesktopShellView {
    pub(super) fn start_resize(
        &mut self,
        target: ResizeTarget,
        x: f32,
        event: &ui::MouseDownEvent,
        window: &ui::Window,
        cx: &mut Context<Self>,
    ) {
        let (start, original) = match target {
            ResizeTarget::Sidebar { .. } => (x, self.state.sidebar.width),
            ResizeTarget::FloatingSidebar => (self.state.sidebar.width, self.state.sidebar.width),
            ResizeTarget::RightSidebar { max_width } => (
                self.state
                    .inspector_width
                    .clamp(DesktopAppState::MIN_INSPECTOR_WIDTH, max_width),
                self.state.inspector_width,
            ),
            ResizeTarget::Split(_) => (self.state.split.split_ratio, self.state.split.split_ratio),
        };
        self.resize = Some(ResizeDrag {
            target,
            pointer_x: event.position.x.into(),
            start,
            original,
            direction: window.layout_direction(),
            dragged: false,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn check_resize_active(&mut self, window_active: bool, cx: &mut Context<Self>) {
        if (!window_active || self.has_open_shell_overlay())
            && let Some(drag) = self.resize.take()
        {
            drag.finish(None, self);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resize_handle(
        &self,
        target: ResizeTarget,
        seam_inline: f32,
        top: f32,
        bottom: f32,
        palette: DesktopPalette,
        window: &ui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let resizing = self.resize.is_some_and(|drag| {
            matches!(
                (drag.target, target),
                (ResizeTarget::Sidebar { .. }, ResizeTarget::Sidebar { .. })
                    | (ResizeTarget::FloatingSidebar, ResizeTarget::FloatingSidebar)
                    | (
                        ResizeTarget::RightSidebar { .. },
                        ResizeTarget::RightSidebar { .. }
                    )
            )
        });
        let (id, snapshot, edge, dock) = match target {
            ResizeTarget::Sidebar { .. } | ResizeTarget::FloatingSidebar => (
                0x5349_4445_4241_5201u64,
                ui::snap_id!("desktop.sidebar.resize"),
                ui_kit::ResizeEdge::InlineStart,
                ui_kit::HitDock::Inside { outside_bleed: 0.0 },
            ),
            ResizeTarget::RightSidebar { .. } => (
                0x5249_4748_5453_4201u64,
                ui::snap_id!("desktop.inspector.resize"),
                ui_kit::ResizeEdge::InlineStart,
                ui_kit::HitDock::Inside { outside_bleed: 0.0 },
            ),
            ResizeTarget::Split(_) => unreachable!("split dividers use dividers.rs"),
        };
        let handle_entity = cx.entity();
        ui_kit::resize_handle(id, edge, px(seam_inline), resizing)
            .direction(window.layout_direction())
            .vertical_inset(px(top), px(bottom))
            .dock(dock)
            .accent(palette.accent)
            .snapshot(snapshot, Some(ui::snap_id!("desktop.shell.root")))
            .on_start(move |event, window, app| {
                handle_entity.update(app, |this, cx| {
                    this.start_resize(target, seam_inline, event, window, cx);
                });
            })
    }
}

pub(super) fn pointer_capture(
    active: bool,
    sidebar_top: f32,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let on_move = cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
        if let Some(mut drag) = this.resize {
            if event.pressed_button == Some(MouseButton::Left)
                && window.is_window_active()
                && !this.workbench_input_blocked(window, cx)
            {
                let pos: f32 = event.position.x.into();
                drag.dragged = true;
                this.resize = Some(drag);
                drag.finish(Some(pos), this);
            } else {
                this.resize = None;
                drag.finish(None, this);
            }
            cx.stop_propagation();
            cx.notify();
        } else if this.move_drag_pointer(event, window, cx) {
            cx.stop_propagation();
        } else {
            this.move_sidebar_pointer(event, sidebar_top, window, cx);
        }
    });
    let on_up = cx.listener(|this, event: &MouseUpEvent, window, cx| {
        if let Some(mut drag) = this.resize.take() {
            if !window.is_window_active() || this.workbench_input_blocked(window, cx) {
                drag.finish(None, this);
            } else {
                let pos: f32 = event.position.x.into();
                if (pos - drag.pointer_x).abs() > 0.01 {
                    drag.dragged = true;
                }
                if drag.dragged {
                    drag.finish(Some(pos), this);
                    drag.finish(None, this);
                } else {
                    drag.collapse_panel(this, cx);
                }
            }
            cx.stop_propagation();
            cx.notify();
        } else if this.drop_drag_pointer(event, window, cx) {
            cx.stop_propagation();
        }
    });
    let shell = cx.entity();
    div()
        .absolute()
        .inset_0()
        .children(active.then(|| {
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor(CursorStyle::ResizeColumn)
        }))
        .child(
            canvas(
                |_, _, _| (),
                move |_, (), window, app| {
                    let active = window.is_window_active();
                    shell.update(app, |shell, cx| {
                        shell.refresh_drag_target(active, cx);
                        shell.check_resize_active(active, cx);
                    });
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                        if phase == DispatchPhase::Capture {
                            on_move(e, w, cx);
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            on_up(e, w, cx);
                        }
                    });
                },
            )
            .absolute(),
        )
}

/// Paints a floating resize handle in its own layer spanning the viewport so its accent line
/// renders strictly above the adjacent floating card's drop shadow without stealing pointer
/// hitboxes or deferring above later modal layers.
pub(super) struct FloatingHandleLayer {
    child: ui::AnyElement,
}

impl FloatingHandleLayer {
    pub(super) fn new(child: impl IntoElement) -> Self {
        Self {
            child: child.into_any_element(),
        }
    }
}

impl ui::Element for FloatingHandleLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&ui::GlobalElementId>,
        _inspector_id: Option<&ui::InspectorElementId>,
        window: &mut ui::Window,
        cx: &mut ui::App,
    ) -> (ui::LayoutId, Self::RequestLayoutState) {
        let child_id = self.child.request_layout(window, cx);
        let style = ui::Style {
            position: ui::Position::Absolute,
            inset: ui::Edges::all(px(0.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, [child_id], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&ui::GlobalElementId>,
        _inspector_id: Option<&ui::InspectorElementId>,
        _bounds: ui::Bounds<ui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut ui::Window,
        cx: &mut ui::App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&ui::GlobalElementId>,
        _inspector_id: Option<&ui::InspectorElementId>,
        bounds: ui::Bounds<ui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut ui::Window,
        cx: &mut ui::App,
    ) {
        window.paint_layer(bounds, |window| {
            self.child.paint(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context as _, Result};
    use ui::{
        AppContext, Application, Bounds, Entity, HeadlessPlatform, Render, Window, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, palette_for};

    struct SidebarHandle {
        shell: Entity<DesktopShellView>,
        target: ResizeTarget,
        palette: DesktopPalette,
    }

    impl Render for SidebarHandle {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bottom = if matches!(self.target, ResizeTarget::FloatingSidebar) {
                8.0
            } else {
                0.0
            };
            let handle = self.shell.update(cx, |shell, cx| {
                shell.resize = Some(ResizeDrag {
                    target: self.target,
                    pointer_x: 40.0,
                    start: 248.0,
                    original: 248.0,
                    direction: window.layout_direction(),
                    dragged: false,
                });
                shell.resize_handle(self.target, 40.0, 8.0, bottom, self.palette, window, cx)
            });
            div().size_full().bg(self.palette.bg_canvas).child(handle)
        }
    }

    #[test]
    fn sidebar_resize_state_draws_a_centered_four_pixel_line_without_hover() -> Result<()> {
        for (theme, name, accent) in [
            (ThemeMode::Light, "light", [30, 150, 235, 255]),
            (ThemeMode::Dark, "dark", [28, 158, 228, 255]),
        ] {
            for (target, kind, range) in [
                (
                    ResizeTarget::Sidebar {
                        max_width: SidebarState::MAX_WIDTH,
                    },
                    "fixed",
                    40..44,
                ),
                (ResizeTarget::FloatingSidebar, "floating", 40..44),
                (
                    ResizeTarget::RightSidebar { max_width: 640.0 },
                    "right",
                    40..44,
                ),
            ] {
                let platform = HeadlessPlatform::new(80, 80, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let window = app.update(|cx| {
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(80.0), px(80.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            let shell = cx.new(|cx| {
                                DesktopShellView::new(
                                    DesktopAppState::seed_showcase(theme, "2026-12-02"),
                                    cx,
                                )
                            });
                            cx.new(|_| SidebarHandle {
                                shell,
                                target,
                                palette: palette_for(theme),
                            })
                        },
                    )
                })?;
                platform
                    .windows()
                    .first()
                    .context("sidebar fixture")?
                    .request_frame();
                let image =
                    app.update(|cx| window.update(cx, |_, window, _| window.render_to_image()))??;
                for x in 32..48 {
                    assert_eq!(
                        image.get_pixel(x, 40).0 == accent,
                        range.contains(&x),
                        "{name} {kind} at x={x}"
                    );
                }
                assert_ne!(
                    image.get_pixel(range.start, 8).0,
                    accent,
                    "{name} {kind} corner"
                );
                if let Some(dir) = std::env::var_os("RESIZE_EVIDENCE_DIR") {
                    let dir = std::path::PathBuf::from(dir);
                    image.save(dir.join(format!("{name}-{kind}-active.png")))?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn split_resize_drag_mirrors_direction_in_rtl() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let shell = app.update(|cx| {
            cx.new(|cx| {
                DesktopShellView::new(
                    DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
                    cx,
                )
            })
        });

        let apply_drag = |direction: ui::Direction, pos: f32| -> f32 {
            app.update(|cx| {
                shell.update(cx, |shell, _| {
                    shell.state.split.set_split_ratio(0.5);
                    let drag = ResizeDrag {
                        target: ResizeTarget::Split(400.0),
                        pointer_x: 200.0,
                        start: 0.5,
                        original: 0.5,
                        direction,
                        dragged: true,
                    };
                    drag.finish(Some(pos), shell);
                    shell.state.split.split_ratio
                })
            })
        };

        let ltr_right = apply_drag(ui::Direction::Ltr, 240.0);
        let rtl_left = apply_drag(ui::Direction::Rtl, 160.0);
        let rtl_right = apply_drag(ui::Direction::Rtl, 240.0);
        assert!(
            (ltr_right - 0.6).abs() < 1e-4,
            "LTR drag right grows pane 0: {ltr_right}"
        );
        assert!(
            (rtl_left - 0.6).abs() < 1e-4,
            "RTL drag left grows pane 0: {rtl_left}"
        );
        assert!(
            (rtl_right - 0.4).abs() < 1e-4,
            "RTL drag right shrinks pane 0: {rtl_right}"
        );
    }

    #[test]
    fn rtl_split_dividers_align_with_pane_seams_and_follow_pointer_in_two_and_three_panes() {
        use ui::{Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point};

        use crate::{DocInspectorTab, editor_host::tests::open_test_shell};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc_id = state.store.visible_docs()[0].id.clone();
        state.open_doc_in_split(&doc_id);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

        app.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.set_root_layout_direction(ui::Direction::Rtl);
                    cx.notify();
                })
                .unwrap();
        });

        let frame = || {
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let drag_divider = |start_x: f32, end_x: f32, y: f32| {
            window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(start_x), px(y)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            window.request_frame();
            platform.run_until_parked();
            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(end_x), px(y)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
            window.request_frame();
            platform.run_until_parked();
            window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(end_x), px(y)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            window.request_frame();
            platform.run_until_parked();
        };

        // 2-pane RTL with inspector closed and with inspector open.
        for inspector in [None, Some(DocInspectorTab::Outline)] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.inspector_tab = inspector;
                        shell.state.split.set_split_ratio(0.5);
                        cx.notify();
                    })
                    .unwrap();
            });
            let snap = frame();
            let p0 = snap.elements["desktop.pane.0"].bounds;
            let p1 = snap.elements["desktop.pane.1"].bounds;
            let div = snap.elements["desktop.split.resize"].bounds;
            assert!(
                p0.x >= p1.x + p1.width - 1.0,
                "RTL pane 0 must sit right of pane 1 (inspector={inspector:?}): p0={p0:?}, p1={p1:?}"
            );
            let div_cx = div.x + div.width / 2.0;
            let div_cy = div.y + div.height / 2.0;
            assert!(
                (div_cx - p0.x).abs() < 1.5,
                "RTL divider center {div_cx} must match pane seam {} (inspector={inspector:?})",
                p0.x
            );

            // Drag left by 60 px -> seam and divider both move left by ~60 px.
            drag_divider(div_cx, div_cx - 60.0, div_cy);
            let left_snap = frame();
            let left_p0 = left_snap.elements["desktop.pane.0"].bounds;
            let left_div = left_snap.elements["desktop.split.resize"].bounds;
            let left_cx = left_div.x + left_div.width / 2.0;
            assert!(
                left_p0.x < p0.x - 40.0 && (left_cx - left_p0.x).abs() < 1.5,
                "RTL drag left must move seam & divider left together: before={}, after={}, div={left_cx}",
                p0.x,
                left_p0.x
            );

            // Drag right by 80 px -> seam and divider both move right by ~80 px.
            drag_divider(left_cx, left_cx + 80.0, div_cy);
            let right_snap = frame();
            let right_p0 = right_snap.elements["desktop.pane.0"].bounds;
            let right_div = right_snap.elements["desktop.split.resize"].bounds;
            let right_cx = right_div.x + right_div.width / 2.0;
            assert!(
                right_p0.x > left_p0.x + 60.0 && (right_cx - right_p0.x).abs() < 1.5,
                "RTL drag right must move seam & divider right together: before={}, after={}, div={right_cx}",
                left_p0.x,
                right_p0.x
            );
        }

        // 3-pane RTL: divider centers match both seams, zero-move preserves ratio, drag follows pointer.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.inspector_tab = None;
                    shell.state.open_doc_in_split(&doc_id);
                    cx.notify();
                })
                .unwrap();
        });
        let snap3 = frame();
        let p0 = snap3.elements["desktop.pane.0"].bounds;
        let p1 = snap3.elements["desktop.pane.1"].bounds;
        let p2 = snap3.elements["desktop.pane.2"].bounds;
        let d0 = snap3.elements["desktop.split.resize.0"].bounds;
        let d1 = snap3.elements["desktop.split.resize.1"].bounds;
        assert!(p0.x >= p1.x + p1.width - 1.0 && p1.x >= p2.x + p2.width - 1.0);
        let d0_cx = d0.x + d0.width / 2.0;
        let d0_cy = d0.y + d0.height / 2.0;
        let d1_cx = d1.x + d1.width / 2.0;
        assert!((d0_cx - p0.x).abs() < 1.5, "3-pane seam 0 mismatch");
        assert!((d1_cx - p1.x).abs() < 1.5, "3-pane seam 1 mismatch");

        let ratio_before = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state.split.pane_fractions()[0])
                .unwrap()
        });
        drag_divider(d0_cx, d0_cx, d0_cy);
        let ratio_zero_move = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| shell.state.split.pane_fractions()[0])
                .unwrap()
        });
        assert!(
            (ratio_zero_move - ratio_before).abs() < 1e-3,
            "3-pane RTL press without move must preserve ratio: {ratio_before} vs {ratio_zero_move}"
        );

        drag_divider(d0_cx, d0_cx - 50.0, d0_cy);
        let snap3_left = frame();
        let p0_left = snap3_left.elements["desktop.pane.0"].bounds;
        let d0_left = snap3_left.elements["desktop.split.resize.0"].bounds;
        let d0_left_cx = d0_left.x + d0_left.width / 2.0;
        assert!(
            p0_left.x < p0.x - 35.0 && (d0_left_cx - p0_left.x).abs() < 1.5,
            "3-pane RTL drag left must move seam 0 left: before={}, after={}, div={d0_left_cx}",
            p0.x,
            p0_left.x
        );

        drag_divider(d0_left_cx, d0_left_cx + 70.0, d0_cy);
        let snap3_right = frame();
        let p0_right = snap3_right.elements["desktop.pane.0"].bounds;
        let d0_right = snap3_right.elements["desktop.split.resize.0"].bounds;
        let d0_right_cx = d0_right.x + d0_right.width / 2.0;
        assert!(
            p0_right.x > p0_left.x + 50.0 && (d0_right_cx - p0_right.x).abs() < 1.5,
            "3-pane RTL drag right must move seam 0 right: before={}, after={}, div={d0_right_cx}",
            p0_left.x,
            p0_right.x
        );
    }
}
