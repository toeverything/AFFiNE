use ui::{
    ClickEvent, Context, CursorStyle, DispatchPhase, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};

use crate::{
    DesktopFlexExt, DesktopModal, DesktopPalette, DocInspectorTab, quick_search::QuickCommandId,
    split_view::DocViewMode, views_extra::capture_trash_confirm_key,
};

use super::DesktopShellView;

const SIDEBAR_HOVER_MIN_WIDTH: f32 = 768.0;

fn tab_direction(event: &KeyDownEvent) -> Option<bool> {
    let key = &event.keystroke;
    (key.key == "tab" && key.modifiers.number_of_modifiers() == u8::from(key.modifiers.shift))
        .then_some(key.modifiers.shift)
}

impl DesktopShellView {
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.state.sidebar.toggle_open();
        self.sidebar_prevent_hover = !self.state.sidebar.open;
        cx.notify();
    }

    fn sidebar_can_float(&self, width: f32) -> bool {
        width >= SIDEBAR_HOVER_MIN_WIDTH
            && !self.state.sidebar.open
            && !self.state.quick_search.open
            && !matches!(self.state.modal, Some(DesktopModal::Settings))
            && !self.state.peek_view.is_open()
    }

    pub(super) fn update_sidebar_hover_availability(&mut self, width: f32) {
        if self.state.sidebar.hover_floating && !self.sidebar_can_float(width) {
            self.state.sidebar.hover_floating = false;
            self.state.sidebar.dismiss_popups();
        }
        if width < SIDEBAR_HOVER_MIN_WIDTH || self.state.sidebar.open {
            self.sidebar_prevent_hover = false;
        }
    }

    pub(super) fn hover_sidebar(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button.is_none()
            && !window.last_input_was_touch()
            && !self.sidebar_prevent_hover
            && !self.state.sidebar.hover_floating
            && self.sidebar_can_float(window.viewport_size().width.into())
        {
            self.state.sidebar.hover_floating = true;
            cx.notify();
        }
    }

    fn move_sidebar_pointer(
        &mut self,
        event: &MouseMoveEvent,
        top: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = event.position;
        if position.x > px(56.0) || position.y > px(top) {
            self.sidebar_prevent_hover = false;
        }
        let sidebar = &mut self.state.sidebar;
        if sidebar.hover_floating
            && !sidebar.workspace_menu_open
            && sidebar.popup.is_none()
            && position.x > px(sidebar.width + 20.0)
        {
            sidebar.hover_floating = false;
            cx.notify();
        } else if position.x <= px(6.0) && position.y >= px(top) {
            self.hover_sidebar(event, window, cx);
        }
    }

    pub(super) fn render_floating_sidebar(
        &mut self,
        route: &crate::split_view::DesktopRoute,
        top: f32,
        viewport_height: f32,
        palette: DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let width = self.state.sidebar.width;
        let height = (viewport_height - top - 8.0).max(120.0);
        let panel = self.render_sidebar_panel(route, width, height, palette, cx);
        div()
            .id("desktop.sidebar.floating")
            .snapshot("desktop.sidebar.floating", Some("desktop.shell.root"))
            .absolute()
            .left(px(4.0))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .rounded(px(6.0))
            .bg(palette.bg_elevated)
            .border(px(0.5))
            .border_color(palette.border)
            .shadow(crate::theme_shadow(
                self.state.theme,
                "--affine-popover-shadow",
            ))
            .occlude()
            .child(panel)
    }

    fn focus_modal(&mut self, focus: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_return_focus.is_none() {
            self.modal_return_focus = window
                .focused(cx)
                .or_else(|| Some(self.focus_handle.clone()));
        }
        window.focus(focus, cx);
    }

    pub(super) fn update_shell_focus(
        &mut self,
        modal: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(focus) = modal {
            if !focus.contains_focused(window, cx) {
                self.focus_modal(&focus, window, cx);
            }
        } else if let Some(restore) = self.modal_return_focus.take() {
            window.focus(&restore, cx);
        } else if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
    }

    pub(crate) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.open_quick_search();
        self.sync_search_input();
        self.focus_modal(&self.quick_search_focus.clone(), window, cx);
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.open_settings();
        self.focus_modal(&self.settings_focus.clone(), window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.quick_search.close();
        self.state.close_modal();
        self.update_shell_focus(None, window, cx);
        cx.notify();
    }

    pub(crate) fn open_search_result(
        &mut self,
        doc_id: &str,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if split {
            self.state.open_doc_in_split(doc_id);
        } else {
            self.state.open_doc_in_active_pane(doc_id);
        }
        self.finish_search(true, window, cx);
    }

    pub(crate) fn run_search_command(
        &mut self,
        command: QuickCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use affine_store::directory::DocMode;

        let navigated = match command {
            QuickCommandId::NewPage => !self.state.create_new_doc(DocMode::Page).is_empty(),
            QuickCommandId::NewEdgeless => !self.state.create_new_doc(DocMode::Edgeless).is_empty(),
            QuickCommandId::OpenTodayJournal => !self.state.open_today_journal().is_empty(),
            QuickCommandId::ColorMode(mode) => {
                let before = (self.state.default_doc_mode, self.state.theme_preference);
                self.state.set_theme_preference(mode);
                self.save_preferences(before);
                false
            }
            QuickCommandId::FilterDocsByTag => {
                self.enter_tag_filter_mode(window, cx);
                return;
            }
            QuickCommandId::SetPageWidth(width) => {
                if let Some(doc_id) = self.state.split.active().active_route().doc_id() {
                    let doc_id = doc_id.to_owned();
                    self.apply_doc_page_width(&doc_id, width, cx);
                }
                false
            }
            QuickCommandId::ToggleSidebar => {
                self.state.sidebar.toggle_open();
                false
            }
        };
        self.finish_search(navigated, window, cx);
    }

    fn finish_search(&mut self, close_drawer: bool, window: &mut Window, cx: &mut Context<Self>) {
        if close_drawer && self.docked_sidebar_open.is_some() {
            self.state.sidebar.open = false;
        }
        self.modal_return_focus = Some(self.focus_handle.clone());
        self.dismiss_modal(window, cx);
    }

    fn move_organize_pointer(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.sidebar_rows.drag.as_mut() else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.sidebar_rows.drag = None;
            cx.notify();
            return false;
        }
        if drag.canceled {
            return true;
        }
        let was_active = drag.active;
        if !drag.cross_threshold(event.position) {
            return false;
        }
        let candidate = self.sidebar_rows.drag_rows.target_at(event.position);
        if candidate != drag.target || !was_active {
            drag.target = candidate.filter(|target| {
                drag.belongs_to(&self.state.store)
                    && target.accepts(&drag.source, &self.state.store)
            });
            cx.notify();
        }
        true
    }

    fn drop_organize_pointer(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.sidebar_rows.drag.take() else {
            return false;
        };
        if !drag.active && !drag.canceled {
            return false;
        }
        if !drag.canceled
            && drag.belongs_to(&self.state.store)
            && let Some(target) = self.sidebar_rows.drag_rows.target_at(event.position)
        {
            self.sync_editors(cx);
            if target.drop(&drag.source, &mut self.state.store) {
                if let Some(folder) = target.placement().and_then(|p| p.expanded_folder()) {
                    self.state
                        .sidebar
                        .expanded_folders
                        .insert(folder.to_owned());
                }
                self.flush_persistence();
            }
        }
        cx.notify();
        true
    }

    pub(super) fn capture_header_overlay_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the information dialog mounts Properties under this focus scope.
        if let Some(reverse) = tab_direction(event)
            && self.move_properties_focus(&self.header_focus, true, reverse, window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.header_focus.contains_focused(window, cx) && !self.header_focus.is_focused(window) {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close_header_overlay(window, cx),
            "tab" | "enter" | "space" => return,
            _ => {}
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn capture_modal_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape"
            && let Some(drag) = self.sidebar_rows.drag.as_mut()
        {
            drag.canceled = true;
            drag.target = None;
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if capture_trash_confirm_key(self, event, window, cx) {
            return;
        }
        if self.state.quick_search.open {
            if self.handle_search_key(event, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if matches!(self.state.modal, Some(DesktopModal::Settings)) {
            if self.settings_focus.contains_focused(window, cx) {
                return;
            }
            if event.keystroke.key == "escape" {
                self.dismiss_modal(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
        } else if let Some(reverse) = tab_direction(event)
            && !self.state.peek_view.is_open()
        {
            let pane = self.state.split.active();
            let editor_focused = self
                .editor_host
                .pane_entity(pane.id)
                .is_some_and(|editor| editor.read(cx).editor_input_is_focused(window));
            let from_preview = window.focused(cx).is_none()
                || self.focus_handle.is_focused(window)
                || self.peek_focus.active_pane_focus.is_focused(window)
                || editor_focused;
            if self.move_trash_footer_focus(reverse, from_preview, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.docked_sidebar_open.is_some()
            && self.state.sidebar.open
            && event.keystroke.key == "escape"
        {
            self.state.sidebar.open = false;
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn tab_through_properties(
        &self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pane = self.state.split.active();
        let Some(entry) = pane
            .active_route()
            .doc_id()
            .and_then(|id| self.state.store.get_doc(id))
        else {
            return false;
        };
        let editor_focused = self
            .editor_host
            .pane_entity(pane.id)
            .is_some_and(|editor| editor.read(cx).editor_input_is_focused(window));
        if editor_focused && !entry.meta.trashed && !self.state.store.is_readonly_sqlite() {
            return false;
        }
        if (window.focused(cx).is_none()
            || self.focus_handle.is_focused(window)
            || self.peek_focus.active_pane_focus.is_focused(window)
            || editor_focused)
            && self.move_properties_focus(&self.focus_handle, false, reverse, window, cx)
        {
            return true;
        }
        // Child controls handle Tab before the workbench traverses the window.
        if reverse {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        true
    }

    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if capture_trash_confirm_key(self, event, window, cx)
            || self.state.quick_search.open
            || matches!(self.state.modal, Some(DesktopModal::Settings))
            || self.state.collection_editor.is_some()
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.state.peek_view.is_open() {
            if key == "escape" {
                self.state.peek_view.close();
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }

        if let Some(reverse) = tab_direction(event)
            && self.state.modal.is_none()
            && self.state.inspector_tab == Some(DocInspectorTab::Info)
            && self.state.sidebar.popup.is_none()
            && self.tab_through_properties(reverse, window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        let modifiers = event.keystroke.modifiers;
        // Like Web, let Alt+S type a non-ASCII character such as `ß` or `ś`.
        let typed = event.keystroke.key_char.as_deref().unwrap_or("");
        let types_non_ascii = typed.chars().count() == 1 && typed.chars().all(|c| c > '\x7e');
        if key == "s" && modifiers.alt && modifiers.number_of_modifiers() == 1 && !types_non_ascii {
            let pane = self.state.split.active();
            if pane
                .active_route()
                .doc_id()
                .and_then(|id| self.state.store.get_doc(id))
                .is_none_or(|entry| entry.meta.trashed)
            {
                return;
            }
            if !event.is_held {
                let mode = match pane.active_mode() {
                    DocViewMode::Page => DocViewMode::Edgeless,
                    DocViewMode::Edgeless => DocViewMode::Page,
                };
                self.sync_editors(cx);
                self.state.split.active_mut().set_mode(mode);
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        if !(modifiers.platform || modifiers.control) || modifiers.alt {
            return;
        }
        match (key, modifiers.shift) {
            ("n", false) => {
                self.editor_host.sync_all(&mut self.state.store, cx);
                self.state
                    .create_new_doc(crate::settings_modal::new_doc_default_mode(&self.state));
            }
            ("/", false) => self.toggle_sidebar(cx),
            (",", false) => self.open_settings(window, cx),
            ("k", false) => {
                self.open_search(window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            ("[" | "]", false) => {
                let pane = self.state.split.active_mut();
                if key == "[" {
                    pane.go_back();
                } else {
                    pane.go_forward();
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

pub(crate) fn modal_size(viewport_w: f32, viewport_h: f32, height: f32) -> (f32, f32) {
    (
        (viewport_w - 32.0).clamp(0.0, 640.0),
        (viewport_h - 32.0).clamp(0.0, height),
    )
}

pub(crate) fn backdrop(
    id: &'static str,
    palette: DesktopPalette,
    dismiss: impl Fn(&ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h_full()
        .snapshot(id, Some("desktop.shell.root"))
        .occlude()
        .bg(palette.scrim)
        .on_click(dismiss)
}

#[derive(Clone, Copy)]
pub(super) enum ResizeTarget {
    Sidebar,
    FloatingSidebar,
    Split(f32),
}

impl ResizeTarget {
    fn is_same_sidebar(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Sidebar, Self::Sidebar) | (Self::FloatingSidebar, Self::FloatingSidebar)
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct ResizeDrag {
    pub(super) target: ResizeTarget,
    pointer_x: f32,
    start: f32,
}

impl ResizeDrag {
    fn save(self, shell: &DesktopShellView) {
        if matches!(
            self.target,
            ResizeTarget::Sidebar | ResizeTarget::FloatingSidebar
        ) {
            sidebar_width_preference::save(shell.state.sidebar.width);
        }
    }

    fn apply(self, position: f32, shell: &mut DesktopShellView) {
        let delta = position - self.pointer_x;
        match self.target {
            ResizeTarget::Sidebar | ResizeTarget::FloatingSidebar => {
                shell.state.sidebar.set_width(self.start + delta);
            }
            ResizeTarget::Split(width) => shell
                .state
                .split
                .set_split_ratio(self.start + delta / width),
        }
    }
}

impl DesktopShellView {
    pub(super) fn start_resize(
        &mut self,
        target: ResizeTarget,
        x: f32,
        event: &ui::MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let start = match target {
            ResizeTarget::Sidebar => x,
            ResizeTarget::FloatingSidebar => self.state.sidebar.width,
            ResizeTarget::Split(_) => self.state.split.split_ratio,
        };
        self.resize = Some(ResizeDrag {
            target,
            pointer_x: event.position.x.into(),
            start,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn resize_handle(
        &self,
        target: ResizeTarget,
        x: f32,
        top: f32,
        palette: DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let resizing = self
            .resize
            .is_some_and(|drag| drag.target.is_same_sidebar(target));
        resize_handle_with_state(target, x, top, resizing, palette, cx)
    }
}

fn resize_handle_with_state(
    target: ResizeTarget,
    x: f32,
    top: f32,
    resizing: bool,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    const GROUP: &str = "sidebar-resize";
    const HIT_WIDTH: f32 = 8.0;

    let accent = palette.accent;
    let line_width = if resizing { 4.0 } else { 2.0 };
    let line = div()
        .absolute()
        .top_0()
        .bottom(px(0.0))
        .left(px((HIT_WIDTH - line_width) / 2.0))
        .w(px(line_width))
        .rounded(px(line_width));
    let line = if resizing {
        line.bg(accent)
    } else {
        line.group_hover(GROUP, move |style| style.bg(accent))
    };
    div()
        .id(0x5349_4445_4241_5201u64)
        .snapshot(
            ui::snap_id!("desktop.sidebar.resize"),
            Some("desktop.shell.root"),
        )
        .group(GROUP)
        .absolute()
        .top(px(top))
        .bottom(px(if matches!(target, ResizeTarget::FloatingSidebar) {
            8.0
        } else {
            0.0
        }))
        .left(px((x - HIT_WIDTH / 2.0).max(0.0)))
        .w(px(HIT_WIDTH))
        .occlude()
        .cursor(CursorStyle::ResizeColumn)
        .child(line)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
                this.start_resize(target, x, event, cx);
            }),
        )
}

pub(super) fn pointer_capture(
    active: bool,
    sidebar_top: f32,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let on_move = cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
        if let Some(drag) = this.resize {
            if event.pressed_button == Some(MouseButton::Left) {
                drag.apply(event.position.x.into(), this);
            } else {
                this.resize = None;
                drag.save(this);
            }
            cx.stop_propagation();
            cx.notify();
        } else if this.move_organize_pointer(event, cx) {
            cx.stop_propagation();
        } else {
            this.move_sidebar_pointer(event, sidebar_top, window, cx);
        }
    });
    let on_up = cx.listener(|this, event: &MouseUpEvent, _, cx| {
        if let Some(drag) = this.resize.take() {
            drag.apply(event.position.x.into(), this);
            drag.save(this);
            cx.stop_propagation();
            cx.notify();
        } else if this.drop_organize_pointer(event, cx) {
            cx.stop_propagation();
        }
    });
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h_full()
        .children(active.then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h_full()
                .occlude()
                .cursor(CursorStyle::ResizeColumn)
        }))
        .child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            on_move(event, window, cx);
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            on_up(event, window, cx);
                        }
                    });
                },
            )
            .absolute(),
        )
}

#[cfg(target_arch = "wasm32")]
pub(super) mod sidebar_width_preference {
    use crate::wasm_entry::{web_local_storage_get, web_local_storage_set};

    const KEY: &str = "affine.desktop.sidebarWidth";

    pub(in crate::workbench) fn load() -> Option<f32> {
        let width: f32 = web_local_storage_get(KEY)?.parse().ok()?;
        width.is_finite().then_some(width)
    }

    pub(in crate::workbench) fn save(width: f32) {
        web_local_storage_set(KEY, &width.to_string());
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod sidebar_width_preference {
    pub(super) fn save(_: f32) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesktopAppState, palette_for};
    use anyhow::{Context as _, Result};
    use ui::{
        AppContext, Application, Bounds, Entity, HeadlessPlatform, Render, WindowBounds,
        WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    struct SidebarHandle {
        shell: Entity<DesktopShellView>,
        target: ResizeTarget,
        palette: DesktopPalette,
    }

    impl Render for SidebarHandle {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let handle = self.shell.update(cx, |_, cx| {
                resize_handle_with_state(self.target, 40.0, 8.0, true, self.palette, cx)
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
            for (target, kind) in [
                (ResizeTarget::Sidebar, "fixed"),
                (ResizeTarget::FloatingSidebar, "floating"),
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
                        (38..42).contains(&x),
                        "{name} {kind} at x={x}"
                    );
                }
                assert_ne!(image.get_pixel(38, 8).0, accent, "{name} {kind} corner");
                if let Some(dir) = std::env::var_os("RESIZE_EVIDENCE_DIR") {
                    let dir = std::path::PathBuf::from(dir);
                    image.save(dir.join(format!("{name}-{kind}-active.png")))?;
                }
            }
        }
        Ok(())
    }
}
