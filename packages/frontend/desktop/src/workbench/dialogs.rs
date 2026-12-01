//! The shell dialogs beside the settings dialog that take its focus: the server
//! administration dialog and the dialog that names a new workspace.

use ui::{AnyElement, Context, IntoElement, Window};

use super::DesktopShellView;
use crate::DesktopModal;

impl DesktopShellView {
    /// The open administration or create workspace dialog over the whole window.
    pub(super) fn render_dialog_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match self.state.modal? {
            DesktopModal::Admin => Some(
                crate::admin_modal::render_admin_modal(&self.settings_focus, cx).into_any_element(),
            ),
            DesktopModal::CreateWorkspace => {
                Some(crate::create_workspace_modal::render(self, window, cx))
            }
            DesktopModal::Settings => None,
        }
    }
}
