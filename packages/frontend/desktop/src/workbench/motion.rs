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
use ui_kit::{MotionPolicy, ScalarTransition, motion::PANEL_SLIDE};

use crate::{
    DesktopFlexExt, DesktopModal, DesktopPalette, DocInspectorTab, motion,
    split_view::DesktopRoute,
    theme_shadow,
    views_extra::{WORKBENCH_SIDEBAR_WIDTH, render_doc_inspector},
};

use super::{
    DesktopShellView,
    interaction::{ResizeTarget, backdrop},
};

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
    pub(super) inspector_floating: bool,
    pub(super) drawer_open: bool,
    sidebar: Option<f32>,
    sidebar_full_w: f32,
    inspector: Option<(DocInspectorTab, f32)>,
    floating_inspector: Option<(DocInspectorTab, f32)>,
    floating: Option<f32>,
    drawer: Option<f32>,
}

fn settled(progress: f32) -> bool {
    progress >= 1.0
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
        let sidebar_full_w = sidebar.width.min(vp_w - 390.0).max(0.0);
        let docked = sidebar.open && !compact;
        let target_sidebar_w = if docked { sidebar_full_w } else { 0.0 };
        let docked_tab = self
            .state
            .inspector_tab
            .filter(|_| vp_w - target_sidebar_w >= 640.0 && !compact);
        let inspector_floating = docked_tab.is_none() && self.state.inspector_tab.is_some();
        let drawer_open = compact && sidebar.open;
        let floating = sidebar.hover_floating;

        let m = &mut self.motion;
        if compact || self.resize.is_some() {
            m.sidebar.snap(docked.then_some(()));
        }
        let sidebar = m.sidebar.step(docked.then_some(()), now, policy);
        let inspector = m.inspector.step(docked_tab, now, policy);
        let floating_tab = self.state.inspector_tab.filter(|_| inspector_floating);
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
            inspector_w: inspector.map_or(0.0, |(_, progress)| WORKBENCH_SIDEBAR_WIDTH * progress),
            inspector_floating,
            drawer_open,
            sidebar,
            sidebar_full_w,
            inspector,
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
        (body_h, top): (f32, f32),
        palette: DesktopPalette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut body = div().w_full().flex_1().min_h_0().flex().items_stretch();
        let mut handle = None;
        if let Some(progress) = frame.sidebar.filter(|_| frame.sidebar_w > 0.0) {
            let full_w = frame.sidebar_full_w;
            let panel = self.render_sidebar_panel(route, full_w, body_h, palette, cx);
            let content = div().flex_1().min_h_0().w_full().child(panel);
            let sidebar = div()
                .w(px(frame.sidebar_w))
                .h_full()
                .flex_shrink(0.0)
                .bg(palette.bg_sidebar);
            body = body.child(if settled(progress) {
                handle = Some(self.resize_handle(ResizeTarget::Sidebar, full_w, top, palette, cx));
                sidebar.flex().flex_col().child(content)
            } else {
                // Keep the full width and slide the content out at the start edge.
                sidebar.relative().overflow_hidden().child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(frame.sidebar_w - full_w))
                        .w(px(full_w))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(content),
                )
            });
        }
        body = body.child(workbench);
        if let Some((tab, progress)) = frame.inspector.filter(|_| frame.inspector_w > 0.0) {
            let inspector = render_doc_inspector(tab, doc_id, self, palette, cx);
            let clip = div().w(px(frame.inspector_w)).h_full().overflow_hidden();
            body = body.child(if settled(progress) {
                clip.child(inspector)
            } else {
                clip.relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(WORKBENCH_SIDEBAR_WIDTH))
                        .h_full()
                        .child(inspector),
                )
            });
        }
        root.child(body).children(handle)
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
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if let Some((tab, progress)) = frame.floating_inspector {
            let width = WORKBENCH_SIDEBAR_WIDTH.min(vp_w);
            let panel = div()
                .absolute()
                .top_0()
                .right(px(-width * (1.0 - progress)))
                .w(px(width))
                .h_full()
                .occlude()
                .child(render_doc_inspector(tab, doc_id, self, palette, cx));
            let scrim = backdrop(
                "desktop.inspector.backdrop",
                palette,
                cx.listener(|this, _, _, cx| {
                    this.state.inspector_tab = None;
                    cx.notify();
                }),
            );
            root = root.child(overlay(scrim, progress).child(panel));
        }

        if let Some(progress) = frame.floating {
            let sidebar = self.render_floating_sidebar(route, top, vp_h, progress, palette, cx);
            root = root.child(sidebar);
            if settled(progress) && self.state.sidebar.hover_floating {
                let edge = FLOATING_INSET + self.state.sidebar.width;
                let target = ResizeTarget::FloatingSidebar;
                root = root.child(self.resize_handle(target, edge, top, palette, cx));
            }
        }

        if let Some(progress) = frame.drawer {
            let width = (vp_w - 32.0).clamp(0.0, 320.0);
            let panel = self.render_sidebar_panel(route, width, vp_h, palette, cx);
            let scrim = backdrop(
                "desktop.sidebar.backdrop",
                palette,
                cx.listener(|this, _, _, cx| {
                    this.state.sidebar.open = false;
                    cx.notify();
                }),
            );
            let panel = div()
                .absolute()
                .top_0()
                .left(px(-width * (1.0 - progress)))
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let width = self.state.sidebar.width;
        let height = (viewport_height - top - 8.0).max(120.0);
        // A closing floating sidebar keeps the floating chrome of its panel.
        let floating = std::mem::replace(&mut self.state.sidebar.hover_floating, true);
        let panel = self.render_sidebar_panel(route, width, height, palette, cx);
        self.state.sidebar.hover_floating = floating;
        let hidden = (width + 2.0 * FLOATING_INSET) * (1.0 - progress);
        div()
            .id("desktop.sidebar.floating")
            .snapshot("desktop.sidebar.floating", Some("desktop.shell.root"))
            .absolute()
            .left(px(FLOATING_INSET - hidden))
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
            && !matches!(s.modal, Some(DesktopModal::Settings))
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
        if pos.x > px(self.window_controls_inset + SWITCH_ZONE_WIDTH) || pos.y > px(top) {
            self.motion.prevent_hover = false;
        }
        if self.state.sidebar.hover_floating {
            if pos.x > px(self.state.sidebar.width + 20.0) && !self.floating_sidebar_pinned() {
                self.close_floating_sidebar_later(cx);
            } else {
                self.motion.leave.cancel();
            }
        } else if pos.x <= px(EDGE_ZONE_WIDTH) && pos.y >= px(top) {
            self.motion.viewport_width = window.viewport_size().width.into();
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
    use crate::{DesktopAppState, register_desktop_fonts, set_desktop_motion_policy};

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
}
