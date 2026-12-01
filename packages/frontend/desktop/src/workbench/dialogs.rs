//! The shell dialogs beside the settings dialog that take its focus: the server
//! administration dialog and the dialog that names a new workspace.

use ui::{AnyElement, Context, IntoElement, Window};

use super::DesktopShellView;
use crate::{DesktopModal, settings_modal::SettingsStartPage};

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

    pub(crate) fn tab_input_needs_protection(&self, app: &ui::App) -> bool {
        if self.collection_prompt.is_some()
            || self.state.sidebar.has_link_picker_modal()
            || self.state.quick_search.open
        {
            return !self.state.quick_search.open || self.search_input.composing();
        }
        match self.state.modal {
            Some(DesktopModal::Admin | DesktopModal::CreateWorkspace) => true,
            Some(DesktopModal::Settings) => self
                .settings_tab_inputs
                .as_ref()
                .is_some_and(|inputs| inputs.protects_tab_change(app)),
            None => false,
        }
    }

    /// Show Settings and move the shell's focus into the dialog.
    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
    }

    /// Show the About page of Settings from the application menu.
    pub fn show_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_start_page = Some(SettingsStartPage::About);
        self.open_settings(window, cx);
    }

    pub(crate) fn open_account_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_start_page = Some(SettingsStartPage::Account);
        self.open_settings(window, cx);
    }
}
