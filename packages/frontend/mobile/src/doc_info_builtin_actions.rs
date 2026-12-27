//! Shell actions for interactive built-in document properties in `Doc Info` (`docPrimaryMode`,
//! `pageWidth`, `edgelessTheme`, `template`, `journal`) and unified property activation.

use crate::state::{DocMode, next_edgeless_theme, next_page_width};
use crate::views::MobileShellView;

impl MobileShellView {
    /// Activate a property value row in `Doc Info` (handles both custom properties and the five
    /// writable built-in properties: `docPrimaryMode`, `pageWidth`, `edgelessTheme`, `template`,
    /// and `journal`).
    pub(crate) fn activate_doc_property_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        property_id: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let Some(wire) = self
            .state
            .active_workspace()
            .doc_properties
            .iter()
            .find(|property| property.id == property_id)
            .map(|property| property.wire_type().to_owned())
        else {
            return false;
        };
        match wire.as_str() {
            "checkbox" => {
                let Some(value) = self.state.toggled_doc_property(doc_id, property_id) else {
                    return false;
                };
                self.set_doc_property_action(ws_id, doc_id, property_id, &value, now_ms)
            }
            "text" | "number" | "date" | "journal" => {
                self.state.toggle_doc_property_edit(property_id)
            }
            "docPrimaryMode" => {
                let Some(doc) = self.state.doc_by_id(doc_id) else {
                    return false;
                };
                let next = match doc.primary_mode {
                    DocMode::Page => DocMode::Edgeless,
                    DocMode::Edgeless => DocMode::Page,
                };
                self.set_doc_primary_mode_action(ws_id, doc_id, next, now_ms)
            }
            "pageWidth" => {
                let next = next_page_width(
                    self.state
                        .active_workspace()
                        .doc_page_widths
                        .get(doc_id)
                        .map(String::as_str),
                );
                self.set_doc_page_width_action(ws_id, doc_id, next, now_ms)
            }
            "edgelessTheme" => {
                let next = next_edgeless_theme(
                    self.state
                        .active_workspace()
                        .doc_edgeless_themes
                        .get(doc_id)
                        .map(String::as_str),
                );
                self.set_doc_edgeless_theme_action(ws_id, doc_id, next, now_ms)
            }
            "template" => {
                let next = !self.state.active_workspace().template_docs.contains(doc_id);
                self.set_doc_template_action(ws_id, doc_id, next, now_ms)
            }
            _ => false,
        }
    }

    /// Persist `pageWidth` for `doc_id` through the workspace bridge when attached, or local state.
    pub(crate) fn set_doc_page_width_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        width: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_page_width(&mut self.state, ws_id, doc_id, width, time)
                .unwrap_or_default();
        }
        self.state.set_doc_page_width_scoped(ws_id, doc_id, width)
    }

    /// Persist `edgelessColorTheme` for `doc_id` through the workspace bridge when attached, or
    /// local state.
    pub(crate) fn set_doc_edgeless_theme_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        theme: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_edgeless_theme(&mut self.state, ws_id, doc_id, theme, time)
                .unwrap_or_default();
        }
        self.state
            .set_doc_edgeless_theme_scoped(ws_id, doc_id, theme)
    }

    /// Persist `isTemplate` for `doc_id` through the workspace bridge when attached, or local
    /// state.
    pub(crate) fn set_doc_template_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        is_template: bool,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_template(&mut self.state, ws_id, doc_id, is_template, time)
                .unwrap_or_default();
        }
        self.state
            .set_doc_template_scoped(ws_id, doc_id, is_template)
    }

    /// Pick `journal` date (`YYYY-MM-DD`) on `doc_id` from the `Doc Info` date picker, writing
    /// `db$docProperties.journal` instead of `custom:<id>`. Re-selecting the current journal date
    /// keeps the existing mark and only closes the calendar.
    pub(crate) fn pick_journal_property_date_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        date: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let current = self
            .state
            .doc_by_id(doc_id)
            .and_then(|doc| doc.journal_date.as_deref());
        if current == Some(date) {
            return true;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_journal_date_value(&mut self.state, ws_id, doc_id, Some(date), time)
                .unwrap_or_default();
        }
        self.state
            .set_doc_journal_date_scoped(ws_id, doc_id, Some(date))
    }

    /// Explicitly remove the `journal` mark (`db$docProperties.journal = null`) from the open
    /// `Doc Info` journal calendar and close the calendar on success.
    pub(crate) fn clear_journal_property_date_action(&mut self, now_ms: f64) -> bool {
        let ws_id = self.state.active_workspace_id().to_string();
        let Some(doc_id) = self.state.page_doc_id().map(str::to_owned) else {
            return false;
        };
        if !self.state.can_edit_doc_properties(&ws_id, &doc_id) {
            return false;
        }
        let Some(property_id) =
            self.state
                .page_session
                .doc_info
                .as_ref()
                .and_then(|info| match &info.editing {
                    Some(crate::state::PropertyEdit::Date { property_id, .. }) => {
                        Some(property_id.as_str())
                    }
                    _ => None,
                })
        else {
            return false;
        };
        let is_journal = self
            .state
            .active_workspace()
            .doc_properties
            .iter()
            .any(|property| property.id == property_id && property.wire_type() == "journal");
        if !is_journal {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        let ok = if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            bridge
                .set_doc_journal_date_value(&mut self.state, &ws_id, &doc_id, None, time)
                .unwrap_or_default()
        } else {
            self.state
                .set_doc_journal_date_scoped(&ws_id, &doc_id, None)
        };
        if ok {
            let _ = self.state.take_doc_property_date();
        }
        ok
    }
}
