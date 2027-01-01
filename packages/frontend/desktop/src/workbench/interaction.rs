use ui::{
    App, ClipboardItem, Context, FocusHandle, InteractiveElement, KeyDownEvent, Modifiers, Styled,
    Window, div,
};

use ui_kit::DismissStack;

use crate::{
    DesktopFlexExt, DesktopPalette, DocInspectorTab,
    sidebar::{Popup, capture_sidebar_modal_key, icon_picker::SidebarIconPicker},
    split_view::DocViewMode,
    views_extra::{capture_trash_confirm_key, has_active_explorer_modal, has_active_trash_confirm},
};

use super::DesktopShellView;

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
        if !self.contributions.editor_general_toggles.is_empty()
            || !self.contributions.settings_sections.is_empty()
        {
            self.server_features_used().set(true);
            self.request_server_features(cx);
        }
        self.update_shell_focus(Some(self.settings_focus.clone()), window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.quick_search.close();
        self.collection_prompt = None;
        self.state.sidebar.dismiss_link_picker();
        self.state.close_modal();
        self.contributions.clear_settings_section_views();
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
        if capture_sidebar_modal_key(self, event, window, cx)
            || capture_trash_confirm_key(self, event, window, cx)
            || self.capture_collection_prompt_key(event, window, cx)
            || self.capture_contributed_confirm_key(event, window, cx)
        {
            return;
        }
        if !self.has_collection_overlay() && self.handle_app_tab_shortcut(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let workbench_escape = event.keystroke.key == "escape"
            && !DismissStack::has_blocking_modal(window, cx)
            && self.header_overlay.is_none()
            && !self.cloud.notifications.visible;
        if self.state.quick_search.open {
            if self.handle_search_key(event, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.state.modal.is_some() {
            if self.settings_focus.contains_focused(window, cx) {
                return;
            }
            window.prevent_default();
            cx.stop_propagation();
        } else if workbench_escape && matches!(self.state.sidebar.popup, Some(Popup::Icon(_))) {
            if !event.keystroke.modifiers.modified()
                && SidebarIconPicker::take_unfocused_escape(self, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if workbench_escape
            && event.keystroke.modifiers.number_of_modifiers() == 0
            && self.take_panel_escape(window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
        } else if workbench_escape && self.state.sidebar.popup_takes_escape(cx) {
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
            && !DismissStack::has_blocking_modal(window, cx)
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
        } else if workbench_escape
            && event.keystroke.modifiers.number_of_modifiers() == 0
            && !DismissStack::has_active_layer(window, cx)
            && !self.has_open_shell_overlay()
            && self.state.sidebar.popup.is_none()
            && !self.has_focused_anchored_panel(window, cx)
            && self.docked_sidebar_open.is_some()
            && self.state.sidebar.open
        {
            let editor_composing = self
                .editor_host
                .pane_entity(self.state.split.active().id)
                .is_some_and(|editor| {
                    use ui::EntityInputHandler as _;
                    editor.update(cx, |editor, cx| {
                        editor.marked_text_range(window, cx).is_some()
                    })
                });
            if !editor_composing {
                self.state.sidebar.open = false;
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    /// Pointer listeners can run before a modal that just opened paints.
    pub(crate) fn workbench_input_blocked(&self, window: &Window, cx: &App) -> bool {
        DismissStack::has_blocking_modal(window, cx) || self.has_open_shell_overlay()
    }

    /// Reads shell state for rendering and commands that can run before the next paint.
    pub(crate) fn has_open_shell_overlay(&self) -> bool {
        self.has_panel_blocking_overlay() || self.has_contributed_confirm()
    }

    /// Shell overlays that also invalidate an open anchored editor-action panel.
    pub(crate) fn has_panel_blocking_overlay(&self) -> bool {
        self.state.quick_search.open
            || self.state.modal.is_some()
            || self.blocks_tab_commands()
            || self.cloud.notifications.visible
    }

    fn blocks_tab_commands(&self) -> bool {
        let state = &self.state;
        self.has_collection_overlay()
            || state.sidebar.has_blocking_modal()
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
        let tab_id = pane.active_tab().id;
        if editor_focused && !self.is_pane_readonly(pane.id, tab_id, &entry.meta.id) {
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

    pub(crate) fn blocks_app_tab_change(&self, cx: &mut Context<Self>) -> bool {
        self.blocks_tab_commands()
            || self.has_contributed_confirm()
            || has_active_trash_confirm(self, cx)
            || has_active_explorer_modal(self, cx)
            || self.tab_input_needs_protection(cx)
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
        if self.blocks_app_tab_change(cx) {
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
            || self.blocks_app_tab_change(cx)
            || self.title_is_composing(cx)
            || self.editor_host.edgeless_capture_stage().is_some()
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
            if !self.state.peek_view.info_open {
                self.state.peek_view.close();
                cx.notify();
            }
            return true;
        } else if self.blocks_app_tab_change(cx) || self.title_is_composing(cx) {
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
            || self.state.sidebar.has_blocking_modal()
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

/// The window-filling scrim of a modal. A left press on it closes the top layer of the dismiss
/// stack, so the modal that it belongs to must be a layer of that stack.
pub(crate) fn backdrop(
    (id, snapshot): (&'static str, ui::SnapshotId),
    palette: DesktopPalette,
) -> ui::Stateful<ui::Div> {
    crate::confirm_modal::backdrop_press(
        div()
            .id(id)
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h_full()
            .snapshot(snapshot, Some(ui::snap_id!("desktop.shell.root")))
            .occlude()
            .bg(palette.scrim),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn app_tab_shortcut_blocks_invite_modal_and_keeps_search_settings_and_peek_rules() {
        use affine_client::remote::InviteToken;
        use affine_store::CanonicalOrigin;

        let app = crate::workbench::interaction_tests::Workbench::new(1280, 800);
        let (new_tab_key, close_key) = app.shell(|_, _, cx| {
            if cx.platform_info().is_mac() {
                ("cmd-t", "cmd-w")
            } else {
                ("ctrl-t", "ctrl-w")
            }
        });

        let origin: CanonicalOrigin = "https://example.com".parse().expect("origin");
        app.shell(|view, _, cx| {
            view.open_invite(origin.clone(), InviteToken::new("invite"), cx);
        });
        app.window.request_frame();
        let tabs_before = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
        app.key(new_tab_key);
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), tabs_before);
            assert!(view.collab.invite.is_some());
            view.collab.invite = None;
        });
        app.window.request_frame();

        for open_search in [true, false] {
            app.shell(|view, window, cx| {
                if open_search {
                    view.open_search(window, cx);
                } else {
                    view.open_settings(window, cx);
                }
            });
            app.window.request_frame();
            let before = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
            app.key(new_tab_key);
            app.shell(|view, _, _| {
                assert_eq!(view.state.split.panes[0].tabs.len(), before + 1);
                assert!(!view.state.quick_search.open);
                assert!(view.state.modal.is_none());
            });
        }

        app.shell(|view, _, cx| {
            let doc = view.state.store.visible_docs()[0].id.clone();
            view.state.open_peek_view(&doc);
            cx.notify();
        });
        app.window.request_frame();
        let before = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
        app.key(new_tab_key);
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), before);
            assert!(view.state.peek_view.is_open());
        });
        app.key(close_key);
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), before);
            assert!(!view.state.peek_view.is_open());
        });
    }

    #[test]
    fn close_view_guards_invite_and_peek_doc_info_modal() {
        use affine_client::remote::InviteToken;
        use affine_store::CanonicalOrigin;

        let app = crate::workbench::interaction_tests::Workbench::new(1280, 800);
        let origin: CanonicalOrigin = "https://example.com".parse().expect("origin");
        app.shell(|view, window, cx| {
            assert!(view.open_app_tab_from_menu(window, cx));
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
            view.open_invite(origin, InviteToken::new("invite"), cx);
        });
        app.window.request_frame();
        app.shell(|view, window, cx| {
            assert!(view.close_view(window, cx));
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
            assert!(view.collab.invite.is_some());
            view.collab.invite = None;

            let doc = view.state.store.visible_docs()[0].id.clone();
            view.state.open_peek_view(&doc);
            view.state.peek_view.info_open = true;
            assert!(view.close_view(window, cx));
            assert!(view.state.peek_view.is_open());
            assert!(view.state.peek_view.info_open);

            view.state.peek_view.info_open = false;
            assert!(view.close_view(window, cx));
            assert!(!view.state.peek_view.is_open());
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
        });
    }

    #[test]
    fn compact_sidebar_escape_respects_higher_overlays_modifiers_and_ime() {
        use affine_client::remote::InviteToken;
        use affine_store::CanonicalOrigin;

        // Compact viewport (< 768px) puts the sidebar into drawer mode (`docked_sidebar_open = Some`).
        let app = crate::workbench::interaction_tests::Workbench::new(600, 800);
        app.shell(|view, _, cx| {
            view.state.sidebar.open = true;
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|view, _, _| {
            assert!(view.docked_sidebar_open.is_some());
            assert!(view.state.sidebar.open);
        });

        // 1. Higher DismissStack modal (invite modal) must absorb Escape without closing the
        //    underlying compact sidebar drawer.
        let origin: CanonicalOrigin = "https://example.com".parse().expect("origin");
        app.shell(|view, _, cx| {
            view.open_invite(origin, InviteToken::new("compact-esc"), cx);
        });
        app.window.request_frame();
        app.key("escape");
        app.shell(|view, _, _| {
            assert!(
                view.collab.invite.is_none(),
                "Escape closes top invite modal"
            );
            assert!(
                view.state.sidebar.open,
                "Escape closing a higher modal must not penetrate to compact sidebar"
            );
        });

        // 2. Modified Escape (Shift+Escape) must not close the compact sidebar drawer.
        app.key("shift-escape");
        app.shell(|view, _, _| {
            assert!(
                view.state.sidebar.open,
                "Shift+Escape must not close compact sidebar drawer"
            );
        });

        // 3. Active IME composition in the editor must not close the compact sidebar drawer.
        app.shell(|view, window, cx| {
            use blocksuite_playground_doc::read::BlockContent;
            use playground::editor_session::{DocPoint, DocumentSelection};
            use ui::EntityInputHandler as _;

            let pane_id = view.state.split.active().id;
            let editor = view
                .editor_host
                .pane_entity(pane_id)
                .expect("active editor");
            editor.update(cx, |editor, cx| {
                let block = editor
                    .page_snapshot()
                    .expect("page snapshot")
                    .root
                    .as_ref()
                    .expect("page root")
                    .walk()
                    .find(|block| matches!(&block.content, BlockContent::Paragraph { .. }))
                    .expect("paragraph block")
                    .id
                    .clone();
                editor.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new(&block, 0),
                        focus: DocPoint::new(&block, 0),
                    },
                    window,
                    cx,
                );
                editor.replace_and_mark_text_in_range(None, "中", None, window, cx);
                assert!(
                    editor.marked_text_range(window, cx).is_some(),
                    "editor IME composition must be active before Escape"
                );
            });
            cx.notify();
        });
        app.window.request_frame();
        app.key("escape");
        app.shell(|view, window, cx| {
            use ui::EntityInputHandler as _;
            assert!(
                view.state.sidebar.open,
                "Escape during editor IME composition must not close compact sidebar drawer"
            );
            let pane_id = view.state.split.active().id;
            let editor = view
                .editor_host
                .pane_entity(pane_id)
                .expect("active editor");
            editor.update(cx, |editor, cx| editor.unmark_text(window, cx));
            cx.notify();
        });
        app.window.request_frame();

        // 4. Sidebar rename popup with active IME composition in compact drawer:
        //    1st Escape cancels IME only (popup & drawer stay open),
        //    2nd Escape closes popup (drawer stays open),
        //    3rd Escape closes compact sidebar drawer.
        app.shell(|view, _, cx| {
            assert!(view.state.store.create_tag("CompactTag"));
            let tag_id = view
                .state
                .store
                .views()
                .tags
                .last()
                .expect("tag")
                .definition
                .id
                .clone();
            view.state.sidebar.popup =
                Some(crate::sidebar::Popup::Tree(crate::sidebar::TreeMenu::new(
                    crate::sidebar::TreeTarget::Group {
                        route: crate::DesktopRoute::Tag(tag_id),
                        in_favorites: false,
                    },
                    ui::point(ui::px(120.0), ui::px(120.0)),
                    &view.state,
                )));
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.sidebar.tree_menu.rename");
        app.window.request_frame();
        {
            use ui::PlatformWindow as _;
            let mut w = app.window.clone();
            let mut input = w
                .take_input_handler()
                .expect("sidebar rename input handler");
            input.replace_and_mark_text_in_range(None, "中", None);
            assert!(input.marked_text_range().is_some());
            w.set_input_handler(input);
        }
        app.window.request_frame();
        app.shell(|view, _, cx| {
            assert!(
                !view.state.sidebar.popup_takes_escape(cx),
                "composing rename input must suppress popup_takes_escape"
            );
        });
        app.key("escape");
        app.shell(|view, _, cx| {
            assert!(
                view.state.sidebar.popup.is_some(),
                "1st Escape during sidebar rename IME must keep popup open"
            );
            assert!(
                view.state.sidebar.open,
                "1st Escape during sidebar rename IME must not close compact sidebar drawer"
            );
            assert!(
                view.state.sidebar.popup_takes_escape(cx),
                "1st Escape must cancel sidebar rename IME composition"
            );
        });
        app.key("escape");
        app.shell(|view, _, _| {
            assert!(
                view.state.sidebar.popup.is_none(),
                "2nd Escape must close sidebar rename popup"
            );
            assert!(
                view.state.sidebar.open,
                "2nd Escape closing sidebar popup must keep compact sidebar drawer open"
            );
        });

        // 5. Bare Escape with no higher overlay, no popup, and no IME closes compact drawer.
        app.key("escape");
        app.shell(|view, _, _| {
            assert!(
                !view.state.sidebar.open,
                "bare Escape with no higher overlay must close compact sidebar drawer"
            );
        });
    }
}
