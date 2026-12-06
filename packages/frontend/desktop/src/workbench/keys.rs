//! Header and workbench key-down routing for `DesktopShellView`.

use ui::{Context, Window};

use super::DesktopShellView;

impl DesktopShellView {
    pub(super) fn capture_header_key(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if self.cloud.dialog.is_some()
            || (key == "escape" && crate::cloud::handle_collab_escape(self, window, cx))
        {
            return;
        }
        if self.header_overlay.is_some() {
            self.capture_header_overlay_key(event, window, cx);
        } else if self.title_edit.is_some() {
            if matches!(key, "escape" | "enter") && !self.title_is_composing(cx) {
                self.finish_title_edit(key == "enter", cx);
                window.focus(&self.focus_handle, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.state.peek_view.is_open() && self.state.peek_view.info_open {
            self.capture_peek_info_key(event, window, cx);
        } else {
            self.capture_modal_key(event, window, cx);
            if key == "escape" && !window.default_prevented() && self.state.peek_view.is_open() {
                let editor = self.editor_host.peek_entity().filter(|editor| {
                    editor.read(cx).active_doc_id() == self.state.peek_view.doc_id.as_deref()
                });
                if self.peek_focus.editor_scope.contains_focused(window, cx)
                    && editor
                        .as_ref()
                        .is_some_and(|editor| !editor.read(cx).editor_input_is_focused(window))
                {
                    return;
                }
                if !editor.is_some_and(|editor| {
                    editor.update(cx, |view, cx| {
                        view.dismiss_transient_on_escape(event, window, cx)
                    })
                }) {
                    self.state.peek_view.close();
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(super) fn workbench_key(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.dialog.is_some() {
            return;
        }
        if self.header_overlay.is_some() {
            if event.keystroke.key == "escape" {
                self.close_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.state.peek_view.is_open() && self.state.peek_view.info_open {
            if event.keystroke.key == "escape" {
                self.close_peek_info(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.title_edit.is_none() {
            self.handle_key_down(event, window, cx);
        }
    }
}
