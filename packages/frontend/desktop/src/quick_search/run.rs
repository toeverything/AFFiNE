//! The actions of the Quick Search commands.

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{Context, Window};

use crate::{
    DesktopRoute, WorkspaceKind, doc_store::PageWidth, import_export::ExportFormat,
    split_view::DocViewMode, views_extra::Destination, workbench::DesktopShellView,
};

use super::{DocCommand, DocExport, QuickCommandId, ShellCommand};

impl DesktopShellView {
    pub(crate) fn run_search_command(
        &mut self,
        command: QuickCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let readonly = self.is_workspace_readonly();
        let navigated = match command {
            QuickCommandId::NewPage => {
                !readonly && !self.state.create_new_doc(DocMode::Page).is_empty()
            }
            QuickCommandId::NewEdgeless => {
                !readonly && !self.state.create_new_doc(DocMode::Edgeless).is_empty()
            }
            // A read-only workspace opens the journal of today only when it exists.
            QuickCommandId::OpenTodayJournal => {
                (!readonly || self.state.journal_doc_id(&self.state.today_date).is_some())
                    && !self.state.open_today_journal().is_empty()
            }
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
                    if self.can_edit_doc(&doc_id) {
                        self.apply_doc_page_width(&doc_id, width, cx);
                    }
                }
                false
            }
            QuickCommandId::ToggleSidebar => {
                self.state.sidebar.toggle_open();
                false
            }
            QuickCommandId::NewWorkspace => {
                self.finish_search(true, window, cx);
                self.open_create_workspace(cx);
                return;
            }
            QuickCommandId::FontStyle(style) => {
                let before = self.state.editor_font.clone();
                self.state.editor_font.style = style;
                self.save_editor_font_preference(&before);
                false
            }
            QuickCommandId::DefaultPageWidth(width) => {
                let before = self.state.full_width_layout();
                self.state.set_full_width_layout(width == PageWidth::Full);
                self.save_full_width_preference(before);
                false
            }
            QuickCommandId::DisplayLanguage(locale) => {
                self.set_display_language(locale.code(), cx);
                false
            }
            QuickCommandId::WhatsNew => {
                crate::settings_modal::open_changelog(cx);
                false
            }
            QuickCommandId::ContactUs => {
                self.finish_search(true, window, cx);
                self.show_about(window, cx);
                return;
            }
            QuickCommandId::Doc(command, _) => {
                self.run_doc_command(command, window, cx);
                return;
            }
        };
        self.finish_search(navigated, window, cx);
    }

    /// Run `command` on the document of the active pane, as the `0.27.5` editor commands do.
    fn run_doc_command(
        &mut self,
        command: DocCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_id) = self
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .map(str::to_owned)
        else {
            self.finish_search(false, window, cx);
            return;
        };
        self.finish_search(false, window, cx);
        let live = self
            .state
            .store
            .get_doc(&doc_id)
            .is_some_and(|entry| !entry.meta.trashed);
        match command {
            DocCommand::SwitchMode if live => {
                self.sync_editors(cx);
                let mode = self.state.split.active().active_mode().toggle();
                self.state.split.active_mut().set_mode(mode);
            }
            DocCommand::Convert if self.can_edit_doc(&doc_id) => {
                self.sync_editors(cx);
                let next_view_mode = self.state.split.active().active_mode().toggle();
                let next_doc_mode = match next_view_mode {
                    DocViewMode::Page => DocMode::Page,
                    DocViewMode::Edgeless => DocMode::Edgeless,
                };
                if self
                    .state
                    .store
                    .set_doc_default_mode(&doc_id, next_doc_mode)
                {
                    self.flush_persistence();
                }
                self.state.split.active_mut().set_mode(next_view_mode);
                self.show_line_toast(
                    match next_view_mode {
                        DocViewMode::Edgeless => Key::DesktopQsToastEdgelessMode,
                        DocViewMode::Page => Key::DesktopQsToastPageMode,
                    }
                    .t(self.state.locale()),
                    cx,
                );
            }
            DocCommand::ViewInfo => self.show_sidebar_doc_dialog(&doc_id, false, window, cx),
            DocCommand::MoveToTrash if live && !self.is_workspace_readonly() => {
                self.confirm_move_to_trash(&doc_id, window, cx);
            }
            DocCommand::Favorite(_) if self.can_favorite_doc(&doc_id) => {
                let favorite = self.state.store.toggle_favorite(&doc_id);
                self.flush_persistence();
                self.show_line_toast(
                    if favorite {
                        Key::ShellWorkbenchAddToFavourites
                    } else {
                        Key::ShellWorkbenchRemoveFromFavourites
                    }
                    .t(self.state.locale()),
                    cx,
                );
            }
            DocCommand::Duplicate if self.can_create_doc_in_workspace() && live => {
                self.sync_editors(cx);
                if let Some(copy) = self.state.duplicate_header_doc(&doc_id) {
                    self.state.open_doc_in_active_pane(&copy);
                }
            }
            DocCommand::Export(export) => {
                let format = match export {
                    DocExport::Html => ExportFormat::Html,
                    DocExport::Png => ExportFormat::Png,
                    DocExport::Markdown => ExportFormat::Markdown,
                    DocExport::Snapshot => ExportFormat::Snapshot,
                };
                self.export_active_doc(format, window, cx);
            }
            DocCommand::RestoreFromTrash if crate::views_extra::can_manage_trash(self) => {
                self.state.restore_doc(&doc_id);
            }
            DocCommand::History => {
                if self.state.store.active_workspace().kind == WorkspaceKind::Cloud {
                    self.open_doc_history(&doc_id, cx);
                }
            }
            DocCommand::SwitchMode
            | DocCommand::Convert
            | DocCommand::MoveToTrash
            | DocCommand::Favorite(_)
            | DocCommand::Duplicate
            | DocCommand::RestoreFromTrash => {}
        }
        cx.notify();
    }

    pub(crate) fn run_shell_search_command(
        &mut self,
        command: ShellCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            ShellCommand::AllDocs | ShellCommand::Collections | ShellCommand::Tags => {
                let destination = match command {
                    ShellCommand::Collections => Destination::Collections,
                    ShellCommand::Tags => Destination::Tags,
                    _ => Destination::Docs,
                };
                self.state.navigate_active_pane(DesktopRoute::AllDocs);
                self.show_explorer_overview(destination);
                self.finish_search(true, window, cx);
            }
            ShellCommand::Trash => {
                self.state.navigate_active_pane(DesktopRoute::Trash);
                self.finish_search(true, window, cx);
            }
            ShellCommand::Workspaces => {
                self.finish_search(false, window, cx);
                self.cloud.notifications.close();
                let sidebar = &mut self.state.sidebar;
                sidebar.dismiss_popups();
                sidebar.open = true;
                sidebar.workspace_menu_open = true;
                cx.notify();
            }
            ShellCommand::Settings | ShellCommand::AccountSettings => {
                self.finish_search(true, window, cx);
                if command == ShellCommand::AccountSettings {
                    self.open_account_settings(window, cx);
                } else {
                    self.open_settings(window, cx);
                }
            }
        }
    }
}
