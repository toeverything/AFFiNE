//! Text input ownership for the iOS shell.

use affine_mobile::{MobileRoute, MobileSheet};

use crate::editor_runtime::IosEditorRuntime;

impl IosEditorRuntime {
    /// Whether a shell text field holds keyboard focus.
    pub(crate) fn shell_search_focused(&self) -> bool {
        self.shell_text_focus() == Some(true)
    }

    /// Whether a sheet covers the shell and blocks text and composition edits.
    pub(crate) fn shell_blocks_text_input(&self) -> bool {
        self.shell_text_focus() == Some(false)
    }

    /// `Some(true)` when a shell field or a contributed field with an input handler has focus,
    /// `Some(false)` when a sheet captures input without a field, and `None` when the shell
    /// takes no part in text input.
    fn shell_text_focus(&self) -> Option<bool> {
        let shell = self.root.shell()?;
        self.app
            .update(|cx| {
                shell.update(cx, |s, window, cx| match s.state.active_sheet {
                    MobileSheet::None => (s.state.route == MobileRoute::Search
                        && s.search_focus.is_focused(window))
                    .then_some(true),
                    // The sheet claims focus before a field registers its input handler.
                    MobileSheet::Contributed if !s.state.active_sheet_captures_input() => None,
                    MobileSheet::Contributed => Some(
                        self.window
                            .state
                            .borrow()
                            .input_handler
                            .as_ref()
                            .and_then(ui::PlatformInputHandler::focus_id)
                            .is_some_and(|focus| focus.is_focused(window))
                            && s.sheet_text_field_focused(window, cx),
                    ),
                    _ => Some(s.sheet_text_field_focused(window, cx)),
                })
            })
            .ok()
            .flatten()
    }

    /// Restore a dismissed keyboard after a system tap on editable text. An open sheet or dock
    /// keeps the keyboard down.
    pub(crate) fn restore_software_keyboard_after_text_tap(&mut self) -> bool {
        let sheet_open = self.root.shell().is_some_and(|shell| {
            self.app
                .update(|cx| shell.read_with(cx, |s, _| s.state.active_sheet != MobileSheet::None))
                .unwrap_or(true)
        });
        if sheet_open || self.is_surface_readonly() || self.wants_software_keyboard() {
            return false;
        }
        self.restore_software_keyboard();
        self.wants_software_keyboard()
    }

    /// Ask the platform for the software keyboard when a touch leaves a shell field focused.
    pub(crate) fn request_keyboard_for_search_focus(&mut self) {
        if self.shell_search_focused() {
            self.window.state.borrow_mut().soft_keyboard_requested = true;
        }
    }
}
