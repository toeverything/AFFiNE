//! Modal, inspector, collection-editor, and route-title helpers on [`DesktopAppState`].

use affine_i18n::Key;

use super::{CollectionEditor, DesktopAppState, DesktopModal, DocInspectorTab};
use crate::split_view::DesktopRoute;

impl DesktopAppState {
    pub fn open_quick_search(&mut self) {
        self.modal = None;
        self.peek_view.close();
        self.quick_search.locale = self.locale();
        self.quick_search.open();
        self.quick_search.color_mode = self.theme_preference;
        self.quick_search.font_style = self.editor_font.style;
        self.quick_search.today_journal_exists = self.journal_doc_id(&self.today_date).is_some();
    }

    pub fn open_settings(&mut self) {
        self.quick_search.close();
        self.peek_view.close();
        self.modal = Some(DesktopModal::Settings);
        self.settings_opens_members = false;
        self.settings_open_gen = self.settings_open_gen.wrapping_add(1);
    }

    /// Open the settings dialog on the members of the active workspace.
    pub(crate) fn open_workspace_members(&mut self) {
        self.open_settings();
        self.settings_opens_members = true;
    }

    pub fn close_modal(&mut self) {
        self.modal = None;
    }

    /// Open `EditCollection` in `Rules` mode, in `Pages` mode, or in the mode that the
    /// collection's filters choose when `rules` is `None`.
    pub fn open_collection_editor(&mut self, id: &str, rules: Option<bool>) -> bool {
        if self.store.is_readonly_sqlite() {
            return false;
        }
        let Some(init) = self.store.collection_record(id) else {
            return false;
        };
        self.quick_search.close();
        self.peek_view.close();
        let session = self.next_timestamp_ms();
        self.collection_editor = Some(CollectionEditor {
            session,
            rules: rules.unwrap_or(!init.filters.is_empty()),
            include_open: !init.allow_list.is_empty(),
            value: init.clone(),
            init,
            preview: true,
            search: String::new(),
            resets: 0,
        });
        true
    }

    /// Write the edited collection and close the dialog. A blank name keeps it open.
    pub fn save_collection_editor(&mut self) -> bool {
        if self.store.is_readonly_sqlite() {
            self.collection_editor = None;
            return false;
        }
        match self.collection_editor.take() {
            Some(editor) if editor.value.name.trim().is_empty() => {
                self.collection_editor = Some(editor);
                false
            }
            Some(editor) => self.store.update_collection(editor.value),
            None => false,
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.inspector_tab = match self.inspector_tab {
            Some(_) => None,
            None => Some(DocInspectorTab::Outline),
        };
    }

    pub(crate) fn route_title(&self, route: &DesktopRoute) -> String {
        let locale = self.locale();
        match route {
            DesktopRoute::Doc(id) => self
                .store
                .get_doc(id)
                .filter(|e| !e.meta.title.is_empty())
                .map_or_else(
                    || Key::ShellWorkbenchUntitled.t(locale).to_string(),
                    |e| e.meta.title.clone(),
                ),
            DesktopRoute::AllDocs => Key::ShellWorkbenchAllDocsHeader.t(locale).to_string(),
            DesktopRoute::Journals => Key::ShellWorkbenchJournals.t(locale).to_string(),
            DesktopRoute::Collection(id) => self
                .store
                .collections
                .iter()
                .find(|c| c.id == *id)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| Key::ShellWorkbenchCollection.t(locale).to_string()),
            DesktopRoute::Tag(tag) => self.store.tag_label(tag),
            DesktopRoute::Trash => Key::ShellWorkbenchTrash.t(locale).to_string(),
            DesktopRoute::Contributed(id) => id.clone(),
        }
    }
}
