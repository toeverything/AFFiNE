use ui::{
    ClickEvent, ClipboardItem, Context, CursorStyle, DispatchPhase, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, Modifiers, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, StatefulInteractiveElement, Styled, ViewElement, Window, canvas,
    div, px,
};

use crate::{
    DesktopFlexExt, DesktopPalette, DocInspectorTab,
    sidebar::{Popup, capture_collection_confirm_key, icon_picker::SidebarIconPicker},
    split_view::DocViewMode,
    views_extra::{capture_trash_confirm_key, has_active_explorer_modal, has_active_trash_confirm},
};

use super::{DesktopShellView, search_input::ShellToastOverlay};

enum AppTabCommand {
    New,
    Close,
    Reopen,
    Cycle(bool),
    Select(u8),
}

pub(in crate::workbench) fn is_primary_cmd(m: Modifiers, is_mac: bool) -> bool {
    if is_mac {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    }
}

fn tab_direction(event: &KeyDownEvent) -> Option<bool> {
    let key = &event.keystroke;
    (key.key == "tab" && key.modifiers.number_of_modifiers() == u8::from(key.modifiers.shift))
        .then_some(key.modifiers.shift)
}

impl DesktopShellView {
    pub(crate) fn update_shell_focus(
        &mut self,
        modal: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(focus) = modal {
            if !focus.contains_focused(window, cx) {
                if self.modal_return_focus.is_none() {
                    self.modal_return_focus = window
                        .focused(cx)
                        .or_else(|| Some(self.focus_handle.clone()));
                }
                window.focus(&focus, cx);
            }
        } else if let Some(restore) = self.modal_return_focus.take() {
            window.focus(&restore, cx);
        } else if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.open_settings();
        self.update_shell_focus(Some(self.settings_focus.clone()), window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.quick_search.close();
        self.collection_prompt = None;
        self.state.close_modal();
        self.settings_tab_inputs = None;
        self.admin.close();
        self.update_shell_focus(None, window, cx);
        cx.notify();
    }

    pub(super) fn capture_header_overlay_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && self.dismiss_header_overlay_sublayer(cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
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
        if event.keystroke.key == "escape" && self.cancel_drag_on_escape(cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if capture_collection_confirm_key(self, event, window, cx)
            || capture_trash_confirm_key(self, event, window, cx)
            || self.capture_collection_prompt_key(event, window, cx)
        {
            return;
        }
        if !self.has_collection_overlay() && self.handle_app_tab_shortcut(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.state.quick_search.open {
            if self.handle_search_key(event, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.state.modal.is_some() {
            if self.settings_focus.contains_focused(window, cx) {
                return;
            }
            if event.keystroke.key == "escape" {
                self.dismiss_modal(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
        } else if event.keystroke.key == "escape"
            && !self.has_blocking_modal()
            && matches!(self.state.sidebar.popup, Some(Popup::Icon(_)))
        {
            if !event.keystroke.modifiers.modified()
                && SidebarIconPicker::take_unfocused_escape(self, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if event.keystroke.key == "escape"
            && event.keystroke.modifiers.number_of_modifiers() == 0
            && !self.has_blocking_modal()
            && self.take_panel_escape(window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
        } else if event.keystroke.key == "escape"
            && !self.has_blocking_modal()
            && self.state.sidebar.popup_takes_escape(cx)
        {
            // A sidebar menu takes Escape before the editor and the sidebar drawer.
            self.state.sidebar.dismiss_popups();
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        } else if !self.has_collection_overlay() && self.handle_capture_shortcut(event, window, cx)
        {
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

    /// Whether a dialog or an overlay covers the workbench and takes the pointer.
    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.has_foreground_modal() || self.cloud.notifications.visible
    }

    pub(super) fn has_foreground_modal(&self) -> bool {
        self.state.quick_search.open || self.state.modal.is_some() || self.blocks_tab_commands()
    }

    fn blocks_tab_commands(&self) -> bool {
        let state = &self.state;
        self.has_collection_overlay()
            || state.sidebar.has_confirm_modal()
            || state.peek_view.is_open()
            || self.header_overlay.is_some()
            || self.cloud.dialog.is_some()
            || crate::cloud::has_collab_modal(self)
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

    pub(in crate::workbench) fn app_tab_shortcut_action(
        event: &KeyDownEvent,
        is_mac: bool,
        peek_open: bool,
    ) -> Option<u8> {
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let cmd = is_primary_cmd(m, is_mac);
        if peek_open {
            return (cmd && !m.alt && !m.shift && key.eq_ignore_ascii_case("w")).then_some(0);
        }
        let digit = (key.len() == 1 && matches!(key.as_bytes()[0], b'1'..=b'9'))
            .then(|| key.as_bytes()[0] - b'0');
        match (cmd, m.control, m.alt, m.shift, key) {
            (true, _, false, false, "t" | "T") => Some(1),
            (true, _, false, false, "w" | "W") => Some(2),
            (true, _, false, true, "t" | "T") => Some(3),
            (_, true, false, _, "tab") if !m.platform => Some(4),
            (_, false, true, false, "[" | "]") if is_mac && m.platform => Some(5),
            (true, _, false, false, _) => digit.map(|n| 10 + n),
            _ => None,
        }
    }

    pub(in crate::workbench) fn can_apply_app_tab_shortcut(&self, action: u8) -> bool {
        let store = &self.state.store;
        self.state.split.can_apply_app_tab_action(action, |id| {
            store.get_doc(id).is_some_and(|e| !e.meta.trashed)
        })
    }

    pub(in crate::workbench) fn handle_app_tab_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if cfg!(target_arch = "wasm32") || self.state.web_chrome {
            return false;
        }
        let is_mac = cx.platform_info().is_mac();
        let Some(action) =
            Self::app_tab_shortcut_action(event, is_mac, self.state.peek_view.is_open())
        else {
            return false;
        };
        if action == 0 {
            self.state.peek_view.close();
            cx.notify();
            return true;
        }
        if self.tab_input_needs_protection(cx) {
            return true;
        }
        if !self.can_apply_app_tab_shortcut(action) {
            return false;
        }
        let command = match action {
            1 => AppTabCommand::New,
            2 => AppTabCommand::Close,
            3 => AppTabCommand::Reopen,
            4 => AppTabCommand::Cycle(!event.keystroke.modifiers.shift),
            5 => AppTabCommand::Cycle(event.keystroke.key == "]"),
            n => AppTabCommand::Select(n - 10),
        };
        self.change_app_tabs(command, window, cx);
        true
    }

    /// Open a new tab from the application menu.
    pub fn open_app_tab_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.apply_app_tab_menu_command(AppTabCommand::New, window, cx)
    }

    /// Reopen the most recently closed tab from the application menu.
    pub fn reopen_app_tab_from_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.can_apply_app_tab_shortcut(3)
            && self.apply_app_tab_menu_command(AppTabCommand::Reopen, window, cx)
    }

    /// Select the next or previous tab from the application menu.
    pub fn cycle_app_tab_from_menu(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.can_apply_app_tab_shortcut(4)
            && self.apply_app_tab_menu_command(AppTabCommand::Cycle(forward), window, cx)
    }

    fn apply_app_tab_menu_command(
        &mut self,
        command: AppTabCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if cfg!(target_arch = "wasm32")
            || self.state.web_chrome
            || self.blocks_tab_commands()
            || has_active_trash_confirm(self, cx)
            || has_active_explorer_modal(self, cx)
            || self.tab_input_needs_protection(cx)
            || self.title_is_composing(cx)
            || self.editor_host.edgeless_capture_stage(cx).is_some()
            || self
                .editor_host
                .pane_entity(self.state.split.active().id)
                .is_some_and(|editor| editor.read(cx).is_presentation_fullscreen())
        {
            return false;
        }
        self.finish_title_edit(true, cx);
        self.change_app_tabs(command, window, cx);
        true
    }

    fn change_app_tabs(
        &mut self,
        command: AppTabCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.quick_search.open || self.state.modal.is_some() {
            self.dismiss_modal(window, cx);
        }
        self.sync_editors(cx);
        let scope = self.state.current_scope();
        let store = &self.state.store;
        let changed = match command {
            AppTabCommand::New => {
                self.state.open_app_tab(DocViewMode::Page);
                true
            }
            AppTabCommand::Close => self.state.split.close_active_view_or_tab(scope),
            AppTabCommand::Reopen => self.state.split.reopen_closed_tab(scope, |id| {
                store.get_doc(id).is_some_and(|e| !e.meta.trashed)
            }),
            AppTabCommand::Cycle(forward) => self.state.split.cycle_app_tab(forward),
            AppTabCommand::Select(n) => self.state.split.select_app_tab_shortcut(usize::from(n)),
        };
        if changed {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Close the front view for the Close View command of the app menu, in the order of the
    /// Electron app: the peek view, then the active split view, then the active app tab. A
    /// pinned active tab stays open, also when it is the last tab. A protected input keeps
    /// the view open and takes the command. Returns `false` when the window can close.
    pub fn close_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let split = &self.state.split;
        if self.state.peek_view.is_open() {
            self.state.peek_view.close();
        } else if self.tab_input_needs_protection(cx) {
            return true;
        } else if split.is_split()
            || split.panes[0].tabs.len() > 1
            || split.panes[0].active_tab().pinned
        {
            if self.state.quick_search.open || self.state.modal.is_some() {
                self.dismiss_modal(window, cx);
            }
            self.sync_editors(cx);
            let scope = self.state.current_scope();
            self.state.split.close_active_view_or_tab(scope);
            window.focus(&self.focus_handle, cx);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    fn handle_capture_shortcut(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.peek_view.is_open() {
            return false;
        }
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let cmd = is_primary_cmd(m, cx.platform_info().is_mac());
        if !(cmd && !m.alt && m.shift && key.eq_ignore_ascii_case("c")) {
            return false;
        }
        let ws_id = &self.state.store.active_workspace().id;
        let origin = (!self.state.web_chrome)
            .then(|| self.editor_host.workspace_origins.get(ws_id).cloned())
            .flatten()
            .unwrap_or_else(playground::default_block_link_origin);
        let Some(link) = self
            .state
            .split
            .active_doc_link(ws_id, &origin, self.state.web_chrome)
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        self.notify_copied_link(cx);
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
            || self.state.modal.is_some()
            || self.has_collection_overlay()
            || self.state.sidebar.has_confirm_modal()
        {
            return;
        }
        if self.handle_notification_key(event, cx) {
            window.prevent_default();
            cx.stop_propagation();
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
                let mode = pane.active_mode().toggle();
                self.sync_editors(cx);
                self.state.split.active_mut().set_mode(mode);
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let is_mac = cx.platform_info().is_mac();
        if !is_primary_cmd(modifiers, is_mac) || modifiers.alt || modifiers.shift {
            return;
        }
        match key {
            "n" if event.is_held => {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            "n" => self.create_new_doc(window, cx),
            "/" => self.toggle_sidebar(cx),
            "," => self.open_settings(window, cx),
            "k" => self.open_search(window, cx),
            "[" => drop(self.state.split.active_mut().go_back()),
            "]" => drop(self.state.split.active_mut().go_forward()),
            _ => return,
        }
        cx.notify();
        window.prevent_default();
        cx.stop_propagation();
    }
}

pub(crate) fn modal_size(vw: f32, vh: f32, height: f32) -> (f32, f32) {
    (
        (vw - 32.0).clamp(0.0, 640.0),
        (vh - 32.0).clamp(0.0, height),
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

#[derive(Clone, Copy)]
pub(super) struct ResizeDrag {
    pub(super) target: ResizeTarget,
    pointer_x: f32,
    start: f32,
}

impl ResizeDrag {
    fn finish(self, position: Option<f32>, shell: &mut DesktopShellView) {
        if let Some(pos) = position {
            let delta = pos - self.pointer_x;
            match self.target {
                ResizeTarget::Sidebar | ResizeTarget::FloatingSidebar => {
                    shell.state.sidebar.set_width(self.start + delta);
                }
                ResizeTarget::Split(width) => {
                    shell
                        .state
                        .split
                        .set_split_ratio(self.start + delta / width);
                }
            }
        } else if matches!(
            self.target,
            ResizeTarget::Sidebar | ResizeTarget::FloatingSidebar
        ) {
            sidebar_width_preference::save(shell.state.sidebar.width);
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
        let resizing = self.resize.is_some_and(|drag| {
            matches!(
                (drag.target, target),
                (ResizeTarget::Sidebar, ResizeTarget::Sidebar)
                    | (ResizeTarget::FloatingSidebar, ResizeTarget::FloatingSidebar)
            )
        });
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
        line.group_hover(GROUP, move |s| s.bg(accent))
    };
    let bottom = if matches!(target, ResizeTarget::FloatingSidebar) {
        8.0
    } else {
        0.0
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
        .bottom(px(bottom))
        .left(px((x - HIT_WIDTH / 2.0).max(0.0)))
        .w(px(HIT_WIDTH))
        .occlude()
        .cursor(CursorStyle::ResizeColumn)
        .child(line)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &ui::MouseDownEvent, _, cx| {
                this.start_resize(target, x, e, cx);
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
                drag.finish(Some(event.position.x.into()), this);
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
        if let Some(drag) = this.resize.take() {
            drag.finish(Some(event.position.x.into()), this);
            drag.finish(None, this);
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
                    shell.update(app, |shell, cx| shell.refresh_drag_target(active, cx));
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
        .child(ViewElement::new(ShellToastOverlay(cx.entity())))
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

    #[test]
    fn close_view_closes_the_peek_split_tab_and_search_and_keeps_a_pinned_tab() {
        let app = crate::workbench::interaction_tests::Workbench::new(1280, 800);
        let single_unpinned_tab = |view: &mut DesktopShellView| {
            let split = &mut view.state.split;
            while let Some(index) = split.panes[0].tabs.iter().position(|tab| tab.pinned) {
                split.panes[0].set_tab_pinned(index, false);
            }
            while split.panes[0].tabs.len() > 1 {
                let id = split.panes[0].tabs[1].id;
                split.close_app_tab(id);
            }
        };
        app.shell(|view, _, _| single_unpinned_tab(view));
        let peek = |view: &mut DesktopShellView| view.state.open_peek_view("doc-arch");
        let split = |view: &mut DesktopShellView| view.state.open_doc_in_split("doc-sync");
        let tab = |view: &mut DesktopShellView| view.state.open_app_tab(DocViewMode::Page);
        let pin_active = |view: &mut DesktopShellView| {
            let pane = &mut view.state.split.panes[0];
            let id = pane.active_tab().id;
            let index = pane.tabs.iter().position(|tab| tab.id == id).unwrap();
            pane.set_tab_pinned(index, true);
        };
        let search_over_a_pinned_tab = |view: &mut DesktopShellView| {
            view.state.open_app_tab(DocViewMode::Page);
            pin_active(view);
            view.state.open_quick_search();
        };
        // The setup, then whether `close_view` handled the command and (peek view, split view,
        // app tabs, pinned active tab, Quick Search) after it. `false` leaves the window to the
        // host.
        let steps: [(
            &dyn Fn(&mut DesktopShellView),
            bool,
            (bool, bool, usize, bool, bool),
        ); 6] = [
            (&peek, true, (false, false, 1, false, false)),
            (&split, true, (false, false, 1, false, false)),
            (&tab, true, (false, false, 1, false, false)),
            (&pin_active, true, (false, false, 1, true, false)),
            (
                &search_over_a_pinned_tab,
                true,
                (false, false, 2, true, false),
            ),
            (&single_unpinned_tab, false, (false, false, 1, false, false)),
        ];
        for (index, (setup, handled, after)) in steps.into_iter().enumerate() {
            app.shell(|view, _, cx| {
                setup(view);
                cx.notify();
            });
            app.window.request_frame();
            let closed = app.shell(|view, window, cx| view.close_view(window, cx));
            let shown = app.shell(|view, _, _| {
                let pane = &view.state.split.panes[0];
                (
                    view.state.peek_view.is_open(),
                    view.state.split.is_split(),
                    pane.tabs.len(),
                    pane.active_tab().pinned,
                    view.state.quick_search.open,
                )
            });
            assert_eq!((closed, shown), (handled, after), "step {index}");
        }
    }

    #[test]
    fn blocked_app_tab_menu_commands_keep_focused_code_and_peek() {
        use blocksuite_playground_doc::read::BlockContent;
        use playground::editor_session::{DocPoint, DocumentSelection};

        for peek in [false, true] {
            let app = crate::workbench::interaction_tests::Workbench::new(1280, 800);
            app.shell(|view, _, cx| {
                view.state.open_doc_in_active_pane("doc-sync");
                if peek {
                    view.state.open_app_tab(DocViewMode::Page);
                    assert!(view.state.split.cycle_app_tab(false));
                }
                cx.notify();
            });
            app.window.request_frame();
            let code = app.shell(|view, window, cx| {
                let pane = view.state.split.active().id;
                let editor = view.editor_host.pane_entity(pane).unwrap();
                editor.update(cx, |editor, cx| {
                    let caret = DocPoint::new("code-sync", 1);
                    editor.select_document_range(
                        DocumentSelection {
                            anchor: caret.clone(),
                            focus: caret,
                        },
                        window,
                        cx,
                    );
                });
                if peek {
                    view.state.open_peek_view("doc-arch");
                    cx.notify();
                }
                editor
            });
            app.window.request_frame();

            let code_text = |cx: &ui::App| {
                let snapshot = code.read(cx).page_snapshot().unwrap();
                let BlockContent::Code { text, .. } = &snapshot.block("code-sync").unwrap().content
                else {
                    panic!("missing code fixture");
                };
                text.clone()
            };
            app.shell(|view, window, cx| {
                let before = code_text(cx);
                let active = view.state.split.active().active_tab().id;
                let tabs = view.state.split.panes[0].tabs.len();
                assert_eq!(tabs, if peek { 2 } else { 1 });
                for forward in [false, true] {
                    assert!(!view.cycle_app_tab_from_menu(forward, window, cx));
                }
                assert!(!view.reopen_app_tab_from_menu(window, cx));
                if peek {
                    assert!(!view.open_app_tab_from_menu(window, cx));
                }
                assert_eq!(view.state.peek_view.is_open(), peek);
                assert_eq!(view.state.split.active().active_tab().id, active);
                assert_eq!(view.state.split.panes[0].tabs.len(), tabs);
                assert_eq!(code_text(cx), before);
            });
        }
    }

    #[test]
    fn new_tab_menu_waits_for_quick_search_composition_then_dismisses_search() {
        use ui::PlatformWindow;

        let mut app = crate::workbench::interaction_tests::Workbench::new(1280, 800);
        app.shell(|view, window, cx| view.open_search(window, cx));
        app.window.request_frame();
        let mut input = app.window.take_input_handler().expect("search input");
        input.replace_and_mark_text_in_range(None, "候補", Some(2..2));
        app.window.set_input_handler(input);
        app.shell(|view, window, cx| {
            assert!(view.tab_input_needs_protection(cx));
            assert!(!view.open_app_tab_from_menu(window, cx));
            assert!(view.close_view(window, cx));
            assert_eq!(view.state.split.panes[0].tabs.len(), 1);
            assert!(view.state.quick_search.open);
        });

        let mut input = app.window.take_input_handler().expect("search input");
        input.unmark_text();
        app.window.set_input_handler(input);
        app.shell(|view, window, cx| {
            assert!(!view.tab_input_needs_protection(cx));
            assert!(view.open_app_tab_from_menu(window, cx));
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
            assert!(!view.state.quick_search.open);
        });
    }
}
