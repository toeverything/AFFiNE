//! Motion of the workbench side panels and the hover intent of the floating sidebar.
//!
//! The docked sidebar and the docked inspector change the width of a clip box, and their
//! content keeps its full width, so the text in them does not wrap again in each frame. The
//! floating sidebar, the narrow drawer, and the floating inspector slide in from their edge.
//! The hover delays of the floating sidebar run on the scheduler clock.

use std::time::Duration;

use ui::{
    Context, Div, InteractiveElement, IntoElement, MouseMoveEvent, ParentElement, Stateful, Styled,
    Task, Window, div, px,
};
use ui_kit::{LogicalStyled as _, MotionPolicy, ScalarTransition, motion::PANEL_SLIDE};

use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette, DocInspectorTab, SidebarState, motion,
    split_view::DesktopRoute,
    theme_shadow,
    views_extra::{mount_retained_doc_inspector, render_doc_inspector},
};

use super::{DesktopShellView, resize::ResizeTarget};

const SIDEBAR_HOVER_MIN_WIDTH: f32 = 768.0;
/// The floating sidebar stays closed for this time after the sidebar collapses.
const COLLAPSE_COOLDOWN: Duration = Duration::from_millis(500);
/// The pointer must stay in the left edge zone for this time to open the floating sidebar.
const EDGE_DWELL: Duration = Duration::from_millis(80);
/// The pointer must stay out of the floating sidebar for this time to close it.
const LEAVE_DEBOUNCE: Duration = Duration::from_millis(100);
const EDGE_ZONE_WIDTH: f32 = 12.0;
/// The width right of the window buttons where the collapse button is. A pointer in it keeps
/// the collapsed sidebar from floating until the pointer leaves it.
const SWITCH_ZONE_WIDTH: f32 = 56.0;
const FLOATING_INSET: f32 = 4.0;

/// The open progress of one panel and the item that it shows while it closes.
struct Slide<T: Copy> {
    progress: ScalarTransition,
    item: Option<T>,
}

impl<T: Copy> Default for Slide<T> {
    fn default() -> Self {
        Self {
            progress: ScalarTransition::default(),
            item: None,
        }
    }
}

impl<T: Copy> Slide<T> {
    /// Move to `item` and return the shown item and its progress. The first step settles at
    /// once, so a panel that is open at startup does not slide in.
    fn step(&mut self, item: Option<T>, now: f64, policy: MotionPolicy) -> Option<(T, f32)> {
        if item.is_some() {
            self.item = item;
        }
        let target = if item.is_some() { 1.0 } else { 0.0 };
        self.progress.set_target(target, now, PANEL_SLIDE, policy);
        if item.is_none() && !self.progress.is_active(now) {
            self.item = None;
        }
        let progress = self.progress.sample(now).clamp(0.0, 1.0);
        self.item.map(|item| (item, progress))
    }

    fn snap(&mut self, item: Option<T>) {
        self.item = item;
        self.progress
            .snap_to(if item.is_some() { 1.0 } else { 0.0 });
    }
}

/// A delayed action of the floating sidebar. The action runs only while it is pending, so a
/// cancel needs no access to the task.
#[derive(Default)]
struct Delay {
    pending: bool,
    task: Option<Task<()>>,
}

impl Delay {
    fn cancel(&mut self) {
        self.pending = false;
        self.task = None;
    }
}

#[derive(Default)]
pub(super) struct WorkbenchMotion {
    sidebar: Slide<()>,
    inspector: Slide<DocInspectorTab>,
    floating_inspector: Slide<DocInspectorTab>,
    floating: Slide<()>,
    drawer: Slide<()>,
    /// The pointer has not left the collapse button since the sidebar collapsed.
    prevent_hover: bool,
    cooldown: Delay,
    dwell: Delay,
    leave: Delay,
    viewport_width: f32,
}

/// The panel geometry of one frame.
pub(super) struct PanelFrame {
    pub(super) sidebar_w: f32,
    pub(super) inspector_w: f32,
    pub(super) drawer_open: bool,
    sidebar: Option<f32>,
    sidebar_full_w: f32,
    inspector: Option<(DocInspectorTab, f32)>,
    inspector_full_w: f32,
    max_inspector_w: f32,
    pub(super) floating_inspector: Option<(DocInspectorTab, f32)>,
    floating: Option<f32>,
    drawer: Option<f32>,
}

fn settled(progress: f32) -> bool {
    progress >= 1.0
}

pub(in crate::workbench) fn effective_sidebar_width(vp_w: f32, width: f32) -> f32 {
    width.min(vp_w - 390.0).max(0.0)
}

pub(in crate::workbench) fn max_docked_inspector_width(vp_w: f32, sidebar_w: f32) -> f32 {
    (vp_w * 0.5).min(vp_w - sidebar_w - 320.0).clamp(
        DesktopAppState::MIN_INSPECTOR_WIDTH,
        DesktopAppState::MAX_INSPECTOR_WIDTH,
    )
}

pub(in crate::workbench) fn effective_docked_inspector_width(
    vp_w: f32,
    sidebar_w: f32,
    width: f32,
) -> f32 {
    width.clamp(
        DesktopAppState::MIN_INSPECTOR_WIDTH,
        max_docked_inspector_width(vp_w, sidebar_w),
    )
}

impl DesktopShellView {
    /// Step the panel transitions to the targets of this frame.
    pub(super) fn step_workbench_motion(
        &mut self,
        vp_w: f32,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanelFrame {
        let (policy, now) = (motion::policy(cx), motion::now_ms(cx));
        let sidebar = &self.state.sidebar;
        let sidebar_full_w = effective_sidebar_width(vp_w, sidebar.width);
        let docked = sidebar.open && !compact;
        let target_sidebar_w = if docked { sidebar_full_w } else { 0.0 };
        let docked_tab = self
            .state
            .inspector_tab
            .filter(|_| vp_w - target_sidebar_w >= 640.0 && !compact);
        let max_inspector_w = max_docked_inspector_width(vp_w, target_sidebar_w);
        let inspector_full_w = self
            .state
            .inspector_width
            .clamp(DesktopAppState::MIN_INSPECTOR_WIDTH, max_inspector_w);
        let inspector_floating = docked_tab.is_none() && self.state.inspector_tab.is_some();
        let drawer_open = compact && sidebar.open;
        let floating = sidebar.hover_floating;
        let floating_tab = self.state.inspector_tab.filter(|_| inspector_floating);

        let m = &mut self.motion;
        if compact || self.resize.is_some() {
            m.sidebar.snap(docked.then_some(()));
        }
        let inspector_handoff = (docked_tab.is_some() && m.floating_inspector.item.is_some())
            || (floating_tab.is_some() && m.inspector.item.is_some());
        if self.resize.is_some() || inspector_handoff {
            m.inspector.snap(docked_tab);
            m.floating_inspector.snap(floating_tab);
        }
        let sidebar = m.sidebar.step(docked.then_some(()), now, policy);
        let inspector = m.inspector.step(docked_tab, now, policy);
        let floating_inspector = m.floating_inspector.step(floating_tab, now, policy);
        let floating = m.floating.step(floating.then_some(()), now, policy);
        let drawer = m.drawer.step(drawer_open.then_some(()), now, policy);
        let active = [
            &m.sidebar.progress,
            &m.inspector.progress,
            &m.floating_inspector.progress,
            &m.floating.progress,
            &m.drawer.progress,
        ]
        .iter()
        .any(|progress| progress.is_active(now));
        motion::drive_frame_if_active(active, window);

        let sidebar = sidebar.map(|((), progress)| progress);
        PanelFrame {
            sidebar_w: sidebar.map_or(0.0, |progress| sidebar_full_w * progress),
            inspector_w: inspector.map_or(0.0, |(_, progress)| inspector_full_w * progress),
            drawer_open,
            sidebar,
            sidebar_full_w,
            inspector,
            inspector_full_w,
            max_inspector_w,
            floating_inspector,
            floating: floating.map(|((), progress)| progress),
            drawer: drawer.map(|((), progress)| progress),
        }
    }

    /// Mount the docked sidebar, the workbench, and the docked inspector in one row.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_docked_panels(
        &mut self,
        root: Stateful<Div>,
        frame: &PanelFrame,
        workbench: impl IntoElement,
        route: &DesktopRoute,
        doc_id: Option<&str>,
        (vp_w, body_h, top): (f32, f32, f32),
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut body = div().w_full().flex_1().min_h_0().flex().items_stretch();
        let mut handle = None;
        let mut right_handle = None;
        if let Some(progress) = frame.sidebar.filter(|_| frame.sidebar_w > 0.0) {
            let full_w = frame.sidebar_full_w;
            let panel = self.mount_retained_sidebar_panel(
                route,
                full_w,
                body_h,
                settled(progress),
                palette,
                window,
                cx,
            );
            let content = div().flex_1().min_h_0().w_full().child(panel);
            let sidebar = div()
                .w(px(frame.sidebar_w))
                .h_full()
                .flex_shrink(0.0)
                .bg(palette.bg_sidebar);
            body = body.child(if settled(progress) {
                let max_width = effective_sidebar_width(vp_w, SidebarState::MAX_WIDTH)
                    .max(SidebarState::MIN_WIDTH);
                handle = Some(self.resize_handle(
                    ResizeTarget::Sidebar { max_width },
                    full_w,
                    top + super::HEADER_HEIGHT,
                    0.0,
                    palette,
                    window,
                    cx,
                ));
                sidebar.flex().flex_col().child(content)
            } else {
                // Keep the full width and slide the content out at the start edge.
                sidebar.relative().overflow_hidden().child(
                    div()
                        .absolute()
                        .top_0()
                        .inset_s(px(frame.sidebar_w - full_w), window.layout_direction())
                        .w(px(full_w))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(content),
                )
            });
        } else {
            self.retained_sidebars.clear_left();
        }
        body = body.child(workbench);
        if let Some((tab, progress)) = frame.inspector.filter(|_| frame.inspector_w > 0.0) {
            let full_w = frame.inspector_full_w;
            let inspector = mount_retained_doc_inspector(
                tab,
                doc_id,
                full_w,
                settled(progress),
                window.layout_direction(),
                self,
                palette,
                cx,
            );
            let clip = div().w(px(frame.inspector_w)).h_full().overflow_hidden();
            body = body.child(if settled(progress) {
                let seam = (vp_w - frame.inspector_w).max(0.0);
                right_handle = Some(self.resize_handle(
                    ResizeTarget::RightSidebar {
                        max_width: frame.max_inspector_w,
                    },
                    seam,
                    top,
                    0.0,
                    palette,
                    window,
                    cx,
                ));
                clip.child(inspector)
            } else {
                clip.relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .inset_s(px(0.0), window.layout_direction())
                        .w(px(full_w))
                        .h_full()
                        .child(inspector),
                )
            });
        } else {
            self.retained_sidebars.clear_right();
        }
        root.child(body).children(handle).children(right_handle)
    }

    /// Mount the floating inspector, the floating sidebar, and the narrow drawer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_panel_overlays(
        &mut self,
        mut root: Stateful<Div>,
        frame: &PanelFrame,
        route: &DesktopRoute,
        doc_id: Option<&str>,
        (vp_w, vp_h): (f32, f32),
        top: f32,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if let Some((tab, progress)) = frame.floating_inspector {
            let width = effective_docked_inspector_width(vp_w, 0.0, self.state.inspector_width)
                .min(vp_w)
                .max(0.0);
            let panel = div()
                .absolute()
                .top_0()
                .inset_e(px(-width * (1.0 - progress)), window.layout_direction())
                .w(px(width))
                .h_full()
                .occlude()
                .child(render_doc_inspector(
                    tab,
                    doc_id,
                    width,
                    window.layout_direction(),
                    self,
                    palette,
                    cx,
                ));
            let scrim = drawer_scrim(
                (
                    "desktop.inspector.backdrop",
                    ui::snap_id!("desktop.inspector.backdrop"),
                ),
                palette,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.state.inspector_tab = None;
                    cx.notify();
                }),
            );
            root = root.child(overlay(scrim, progress).child(panel));
        }

        if let Some(progress) = frame.floating {
            let sidebar =
                self.render_floating_sidebar(route, top, vp_h, progress, palette, window, cx);
            root = root.child(sidebar);
            if settled(progress) && self.state.sidebar.hover_floating {
                let edge = FLOATING_INSET + self.state.sidebar.width;
                let target = ResizeTarget::FloatingSidebar;
                root = root.child(super::resize::FloatingHandleLayer::new(
                    self.resize_handle(target, edge, top, 8.0, palette, window, cx),
                ));
            }
        }

        if let Some(progress) = frame.drawer {
            let width = (vp_w - 32.0).clamp(0.0, 320.0);
            let panel = self.render_sidebar_panel(
                route,
                width,
                vp_h,
                window.layout_direction(),
                palette,
                cx,
            );
            let scrim = drawer_scrim(
                (
                    "desktop.sidebar.backdrop",
                    ui::snap_id!("desktop.sidebar.backdrop"),
                ),
                palette,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.state.sidebar.open = false;
                    cx.notify();
                }),
            );
            let panel = div()
                .absolute()
                .top_0()
                .inset_s(px(-width * (1.0 - progress)), window.layout_direction())
                .h_full()
                .occlude()
                .child(panel);
            root = root.child(overlay(scrim, progress).child(panel));
        }
        root
    }

    fn render_floating_sidebar(
        &mut self,
        route: &DesktopRoute,
        top: f32,
        viewport_height: f32,
        progress: f32,
        palette: DesktopPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let width = self.state.sidebar.width;
        let height = (viewport_height - top - 8.0).max(120.0);
        // A closing floating sidebar keeps the floating chrome of its panel.
        // Subtract the 0.5 px border on each side so the inner panel never bleeds past the seam.
        let floating = std::mem::replace(&mut self.state.sidebar.hover_floating, true);
        let panel = self.render_sidebar_panel(
            route,
            (width - 1.0).max(0.0),
            height,
            window.layout_direction(),
            palette,
            cx,
        );
        self.state.sidebar.hover_floating = floating;
        let hidden = (width + 2.0 * FLOATING_INSET) * (1.0 - progress);
        div()
            .id("desktop.sidebar.floating")
            .snapshot(
                ui::snap_id!("desktop.sidebar.floating"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .inset_s(px(FLOATING_INSET - hidden), window.layout_direction())
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .rounded(px(6.0))
            .bg(palette.bg_elevated)
            .border(px(0.5))
            .border_color(palette.border)
            .shadow(theme_shadow(self.state.theme, "--affine-popover-shadow"))
            .occlude()
            .child(panel)
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.state.sidebar.toggle_open();
        let collapsed = !self.state.sidebar.open;
        self.motion.prevent_hover = collapsed;
        self.motion.dwell.cancel();
        self.motion.leave.cancel();
        self.motion.cooldown.cancel();
        if collapsed {
            let task = self.after(COLLAPSE_COOLDOWN, cx, |this, _| {
                this.motion.cooldown.pending = false;
            });
            self.motion.cooldown = Delay {
                pending: task.is_some(),
                task,
            };
        }
        cx.notify();
    }

    fn sidebar_can_float(&self, width: f32) -> bool {
        let s = &self.state;
        width >= SIDEBAR_HOVER_MIN_WIDTH
            && !s.sidebar.open
            && !s.quick_search.open
            && s.modal.is_none()
            && !s.peek_view.is_open()
    }

    fn sidebar_may_float(&self) -> bool {
        !self.motion.prevent_hover
            && !self.motion.cooldown.pending
            && !self.state.sidebar.hover_floating
            && self.sidebar_can_float(self.motion.viewport_width)
    }

    pub(super) fn update_sidebar_hover_availability(&mut self, width: f32) {
        self.motion.viewport_width = width;
        if self.state.sidebar.hover_floating && !self.sidebar_can_float(width) {
            self.state.sidebar.hover_floating = false;
            self.state.sidebar.dismiss_popups();
        }
        if width < SIDEBAR_HOVER_MIN_WIDTH || self.state.sidebar.open {
            self.motion.prevent_hover = false;
        }
    }

    pub(super) fn hover_sidebar(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.motion.viewport_width = window.viewport_size().width.into();
        if event.pressed_button.is_none()
            && !window.last_input_was_touch()
            && self.sidebar_may_float()
        {
            self.open_floating_sidebar(cx);
        }
    }

    fn open_floating_sidebar(&mut self, cx: &mut Context<Self>) {
        self.motion.dwell.cancel();
        self.motion.leave.cancel();
        self.state.sidebar.hover_floating = true;
        cx.notify();
    }

    /// A popup of the floating sidebar keeps it open while the pointer is in the popup.
    fn floating_sidebar_pinned(&self) -> bool {
        let sidebar = &self.state.sidebar;
        sidebar.workspace_menu_open || sidebar.popup.is_some() || self.cloud.notifications.visible
    }

    pub(super) fn move_sidebar_pointer(
        &mut self,
        event: &MouseMoveEvent,
        top: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = event.position;
        let vp_w: f32 = window.viewport_size().width.into();
        let inline_x = match window.layout_direction() {
            ui::Direction::Ltr => f32::from(pos.x),
            ui::Direction::Rtl => vp_w - f32::from(pos.x),
        };
        if inline_x > self.window_controls_inset + SWITCH_ZONE_WIDTH || pos.y > px(top) {
            self.motion.prevent_hover = false;
        }
        if self.state.sidebar.hover_floating {
            if inline_x > self.state.sidebar.width + 20.0 && !self.floating_sidebar_pinned() {
                self.close_floating_sidebar_later(cx);
            } else {
                self.motion.leave.cancel();
            }
        } else if inline_x <= EDGE_ZONE_WIDTH && pos.y >= px(top) {
            self.motion.viewport_width = vp_w;
            if event.pressed_button.is_none()
                && !window.last_input_was_touch()
                && self.sidebar_may_float()
            {
                self.open_floating_sidebar_later(cx);
            }
        } else {
            self.motion.dwell.cancel();
        }
    }

    fn open_floating_sidebar_later(&mut self, cx: &mut Context<Self>) {
        if self.motion.dwell.pending {
            return;
        }
        let task = self.after(EDGE_DWELL, cx, |this, cx| {
            if std::mem::take(&mut this.motion.dwell.pending) && this.sidebar_may_float() {
                this.open_floating_sidebar(cx);
            }
        });
        match task {
            Some(task) => {
                self.motion.dwell = Delay {
                    pending: true,
                    task: Some(task),
                }
            }
            None => self.open_floating_sidebar(cx),
        }
    }

    fn close_floating_sidebar_later(&mut self, cx: &mut Context<Self>) {
        if self.motion.leave.pending {
            return;
        }
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.state.sidebar.hover_floating = false;
            cx.notify();
        };
        let task = self.after(LEAVE_DEBOUNCE, cx, move |this, cx| {
            if std::mem::take(&mut this.motion.leave.pending)
                && this.state.sidebar.hover_floating
                && !this.floating_sidebar_pinned()
            {
                close(this, cx);
            }
        });
        match task {
            Some(task) => {
                self.motion.leave = Delay {
                    pending: true,
                    task: Some(task),
                }
            }
            None => close(self, cx),
        }
    }

    /// Run `action` after `delay` on the scheduler clock. Returns `None` and runs nothing when
    /// the motion policy settles at once: the caller then acts at once.
    fn after(
        &self,
        delay: Duration,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) -> Option<Task<()>> {
        if motion::policy(cx).instant_settle {
            return None;
        }
        let clock = cx.background_executor().clone();
        Some(cx.spawn(async move |this, cx| {
            clock.timer(delay).await;
            let _ = this.update(cx, action);
        }))
    }
}

/// A full-window layer with a scrim that fades in with `progress`.
/// The scrim beside a drawer. A drawer is not a layer of the dismiss stack: the sidebar menus
/// in it take `Escape` first, so a left press on the scrim closes the drawer itself.
fn drawer_scrim(
    (id, snapshot): (&'static str, ui::SnapshotId),
    palette: DesktopPalette,
    close: impl Fn(&ui::MouseDownEvent, &mut ui::Window, &mut ui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .snapshot(snapshot, Some(ui::snap_id!("desktop.shell.root")))
        .occlude()
        .bg(palette.scrim)
        .on_mouse_down(ui::MouseButton::Left, close)
}

fn overlay(scrim: Stateful<Div>, progress: f32) -> Div {
    let scrim = if settled(progress) {
        scrim
    } else {
        scrim.opacity(progress)
    };
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h_full()
        .child(scrim)
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, time::Duration};

    use ui::{
        AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
        Modifiers, MouseMoveEvent, PlatformInput, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };
    use ui_kit::MotionPolicy;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, register_desktop_fonts, set_desktop_motion_policy,
        views_extra::WORKBENCH_SIDEBAR_WIDTH,
    };

    struct Shell {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn new(policy: MotionPolicy) -> Self {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                set_desktop_motion_policy(cx, policy);
                let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window")
            });
            let window = platform.windows().pop().expect("headless window");
            window.request_frame();
            Self {
                platform,
                app,
                handle,
                window,
            }
        }

        fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("desktop view"))
        }

        fn advance(&self, ms: u64) {
            self.platform.advance_clock(Duration::from_millis(ms));
            self.platform.run_until_parked();
            self.window.request_frame();
        }

        fn move_to(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(x), px(y)),
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
            self.window.request_frame();
        }

        fn toggle(&self) {
            self.shell(|view, _, cx| view.toggle_sidebar(cx));
            self.window.request_frame();
        }

        /// The docked sidebar width, the docked inspector width, and the floating state.
        fn panels(&self) -> (f32, f32, bool) {
            self.shell(|view, window, _| {
                let bounds = window.frame_snapshot().elements["desktop.workbench"].bounds;
                (
                    bounds.x,
                    1280.0 - bounds.x - bounds.width,
                    view.state.sidebar.hover_floating,
                )
            })
        }
    }

    fn top() -> f32 {
        crate::workbench::topbar::APP_TABS_HEIGHT + crate::workbench::topbar::HEADER_HEIGHT
    }

    #[test]
    fn docked_panels_change_width_on_the_scheduler_clock_and_settle() {
        let shell = Shell::new(MotionPolicy::LIVE);
        let full = shell.shell(|view, _, _| view.state.sidebar.width);
        assert_eq!(shell.panels(), (full, 0.0, false));
        shell.toggle();
        shell.advance(150);
        let (sidebar_w, _, _) = shell.panels();
        assert!(0.0 < sidebar_w && sidebar_w < full, "{sidebar_w}");
        shell.advance(150);
        assert_eq!(shell.panels(), (0.0, 0.0, false));

        shell.shell(|view, _, cx| {
            view.state.inspector_tab = Some(DocInspectorTab::Outline);
            cx.notify();
        });
        shell.window.request_frame();
        shell.advance(150);
        let (_, inspector_w, _) = shell.panels();
        assert!(0.0 < inspector_w && inspector_w < WORKBENCH_SIDEBAR_WIDTH);
        shell.advance(150);
        assert_eq!(shell.panels(), (0.0, WORKBENCH_SIDEBAR_WIDTH, false));
    }

    #[test]
    fn floating_sidebar_waits_for_the_cooldown_the_dwell_and_the_leave_debounce() {
        let shell = Shell::new(MotionPolicy::LIVE);
        let edge = (2.0, top() + 40.0);
        shell.toggle();
        for (step, wait, (x, y), floating) in [
            ("cooldown blocks the edge", 100, edge, false),
            ("cooldown still blocks", 300, edge, false),
            ("cooldown ends, dwell starts", 120, edge, false),
            ("dwell holds before 80 ms", 70, edge, false),
            ("dwell ends", 10, edge, true),
            ("pointer leaves, debounce starts", 0, (600.0, 300.0), true),
            ("pointer comes back in time", 90, (100.0, 300.0), true),
            ("pointer leaves again", 90, (600.0, 300.0), true),
            ("debounce ends", 100, (600.0, 300.0), false),
        ] {
            shell.move_to(x, y);
            shell.advance(wait);
            shell.move_to(x, y);
            let actual = shell.shell(|view, _, _| view.state.sidebar.hover_floating);
            assert_eq!(actual, floating, "{step}");
        }

        shell.move_to(edge.0, edge.1);
        shell.advance(80);
        shell.shell(|view, _, _| view.cloud.notifications.visible = true);
        shell.move_to(600.0, 300.0);
        shell.advance(200);
        let floating = shell.shell(|view, _, _| view.state.sidebar.hover_floating);
        assert!(floating, "the open notifications keep the floating sidebar");
    }

    #[test]
    fn collapse_button_zone_starts_after_the_window_buttons() {
        let shell = Shell::new(MotionPolicy::INSTANT);
        shell.shell(|view, _, _| view.set_window_controls_inset(82.0));
        shell.toggle();
        for (x, prevented) in [(96.0, true), (137.0, true), (139.0, false)] {
            shell.move_to(x, 10.0);
            let actual = shell.shell(|view, _, _| view.motion.prevent_hover);
            assert_eq!(actual, prevented, "x = {x}");
        }
    }

    #[test]
    fn narrow_drawer_anchors_to_inline_start_edge_in_rtl() {
        use crate::{editor_host::tests::open_test_shell, set_desktop_motion_policy};

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 600, 800);
        app.update(|cx| set_desktop_motion_policy(cx, MotionPolicy::INSTANT));
        window.request_frame();
        platform.run_until_parked();
        let measure = |dir: ui::Direction| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.state.sidebar.open = true;
                        window.set_root_layout_direction(dir);
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements["desktop.sidebar.quick_search"].bounds
                    })
                    .unwrap()
            })
        };

        let ltr = measure(ui::Direction::Ltr);
        let rtl = measure(ui::Direction::Rtl);
        assert!(
            ltr.x < 32.0 && ltr.x + ltr.width <= 320.5,
            "LTR narrow drawer must anchor at left edge [0, 320]: {ltr:?}"
        );
        assert!(
            rtl.x >= 279.5 && rtl.x + rtl.width > 568.0 && rtl.x + rtl.width <= 600.5,
            "RTL narrow drawer must anchor at right edge [280, 600]: {rtl:?}"
        );
    }
}
