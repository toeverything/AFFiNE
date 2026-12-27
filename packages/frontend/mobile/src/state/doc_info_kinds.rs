//! All 14 `0.27.5` `WorkspacePropertyTypes` metadata helpers and property insertion for `Doc Info`.

use affine_client::domain::PropertyKind;

use super::{
    DocMode, MobileAppState, MobileDocProperty, PropertyEdit,
    workspace::{next_revision, stored_doc_time},
};

/// All 14 workspace property types that `+ Add property` creates, in exact `0.27.5`
/// `WorkspacePropertyTypes` order.
pub(crate) const ADDABLE_PROPERTY_KINDS: [&str; 14] = [
    "tags",
    "text",
    "number",
    "checkbox",
    "date",
    "createdBy",
    "updatedBy",
    "updatedAt",
    "createdAt",
    "docPrimaryMode",
    "journal",
    "edgelessTheme",
    "pageWidth",
    "template",
];

/// Whether `wire` is one of the 14 supported `0.27.5` workspace property types.
pub(crate) fn is_addable_property_kind(wire: &str) -> bool {
    ADDABLE_PROPERTY_KINDS.contains(&wire)
}

/// Whether a property value row of wire type `wire` is interactive for a document writer.
pub(crate) fn property_wire_interactive(wire: &str) -> bool {
    matches!(
        wire,
        "text"
            | "number"
            | "checkbox"
            | "date"
            | "docPrimaryMode"
            | "journal"
            | "edgelessTheme"
            | "pageWidth"
            | "template"
    )
}

/// Next `edgelessColorTheme` in the cycle `system -> light -> dark -> system`.
pub(crate) fn next_edgeless_theme(current: Option<&str>) -> &'static str {
    match current {
        Some("light") => "dark",
        Some("dark") => "system",
        _ => "light",
    }
}

/// Next `pageWidth` toggle between `"standard"` and `"fullWidth"`.
pub(crate) fn next_page_width(current: Option<&str>) -> &'static str {
    match current {
        Some("fullWidth") => "standard",
        _ => "fullWidth",
    }
}

/// The singleton ID of `wire`, if `0.27.5` only allows one property of that type (`tags`).
pub(crate) fn property_kind_unique_id(wire: &str) -> Option<&'static str> {
    affine_client::WorkspaceSession::workspace_property_unique_id(wire)
}

/// Whether `0.27.5` allows renaming a workspace property of type `wire`.
pub(crate) fn property_kind_renameable(wire: &str) -> bool {
    !matches!(wire, "tags" | "createdAt" | "updatedAt")
}

/// The `type` that the workspace property table stores for `kind`.
pub(crate) fn property_kind_wire(kind: PropertyKind) -> Option<&'static str> {
    match kind {
        PropertyKind::Text => Some("text"),
        PropertyKind::Number => Some("number"),
        PropertyKind::Checkbox => Some("checkbox"),
        PropertyKind::Date => Some("date"),
        PropertyKind::Other => None,
    }
}

/// `name`, or the next free name in its sequence (`Text 2`, or `Text 3` after `Text 2`), as
/// `0.27.5` `generateUniqueNameInSequence` picks it.
pub(crate) fn unique_property_name(name: &str, taken: &[&str]) -> String {
    let mut candidate = name.to_owned();
    while taken.contains(&candidate.as_str()) {
        let stem = candidate.trim_end_matches(|c: char| c.is_ascii_digit());
        candidate = match candidate[stem.len()..].parse::<u64>() {
            Ok(number) => format!("{stem}{}", number.saturating_add(1)),
            Err(_) => format!("{candidate} 2"),
        };
    }
    candidate
}

impl MobileAppState {
    /// Whether `property` currently has a populated value on `doc_id` (used by `hide-when-empty`).
    pub(crate) fn is_doc_property_populated(
        &self,
        doc_id: &str,
        property: &MobileDocProperty,
        raw_value: &str,
    ) -> bool {
        let ws = self.active_workspace();
        match property.wire_type() {
            "docPrimaryMode" | "edgelessTheme" | "pageWidth" | "template" => true,
            "journal" => self
                .doc_by_id(doc_id)
                .and_then(|doc| doc.journal_date.as_deref())
                .is_some_and(|date| !date.is_empty()),
            "createdAt" => ws
                .doc_created_ms
                .get(doc_id)
                .copied()
                .and_then(stored_doc_time)
                .is_some(),
            "updatedAt" => self
                .doc_by_id(doc_id)
                .and_then(|doc| stored_doc_time(doc.updated_at_ms))
                .is_some(),
            "createdBy" => {
                !ws.summary.is_cloud
                    || ws
                        .doc_creators
                        .get(doc_id)
                        .is_some_and(|id| !id.trim().is_empty())
            }
            "updatedBy" => {
                !ws.summary.is_cloud
                    || ws
                        .doc_updaters
                        .get(doc_id)
                        .is_some_and(|id| !id.trim().is_empty())
            }
            "tags" => self.doc_by_id(doc_id).is_some_and(|doc| {
                doc.tags
                    .iter()
                    .any(|id| ws.tags.iter().any(|(tid, _)| tid == id))
            }),
            _ => !raw_value.is_empty(),
        }
    }

    /// The singleton `tags` property definition of the active workspace (either explicit in
    /// `doc_properties` or implicit default), or `None` when deleted.
    pub(crate) fn tags_property_definition(&self) -> Option<MobileDocProperty> {
        let ws = self.active_workspace();
        if ws.tags_property_deleted {
            return None;
        }
        if let Some(existing) = ws.doc_properties.iter().find(|p| p.id == "tags") {
            return Some(existing.clone());
        }
        Some(MobileDocProperty {
            id: "tags".to_owned(),
            name: String::new(),
            kind: PropertyKind::Other,
            property_type: "tags".to_owned(),
            show: "always-show".to_owned(),
            values: Default::default(),
        })
    }

    /// `(definition, visible_now, hidden_when_collapsed)` for the unified singleton `tags`
    /// property row in `Doc Info`.
    pub(crate) fn tags_property_visibility(
        &self,
        doc_id: &str,
    ) -> (Option<MobileDocProperty>, bool, bool) {
        let Some(def) = self.tags_property_definition() else {
            return (None, false, false);
        };
        let shown = self
            .page_session
            .doc_info
            .as_ref()
            .is_some_and(|info| info.properties_expanded);
        let hides = match def.show.as_str() {
            "always-hide" => true,
            "hide-when-empty" => !self.is_doc_property_populated(doc_id, &def, ""),
            _ => false,
        };
        let open = self
            .doc_property_definition_open()
            .is_some_and(|(id, _)| id == "tags");
        (Some(def), shown || !hides || open, hides)
    }

    /// Whether singleton property type `wire` is already present in the active workspace and
    /// cannot be added a second time (`0.27.5` `isUniqueExist`).
    pub(crate) fn is_property_kind_added(&self, wire: &str) -> bool {
        let Some(unique_id) = property_kind_unique_id(wire) else {
            return false;
        };
        let ws = self.active_workspace();
        ws.doc_properties.iter().any(|p| p.id == unique_id)
            || (unique_id == "tags" && !ws.tags_property_deleted)
    }

    /// Set `pageWidth` (`"standard"` or `"fullWidth"`) in local state for an untrashed writable
    /// document.
    pub(crate) fn set_doc_page_width_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        width: &str,
    ) -> bool {
        if !self.can_edit_doc_properties(ws_id, doc_id)
            || !matches!(width, "standard" | "fullWidth")
        {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.doc_page_widths.get(doc_id).map(String::as_str) == Some(width) {
            return false;
        }
        ws.doc_page_widths
            .insert(doc_id.to_owned(), width.to_owned());
        ws.navigation_revision = next_revision();
        true
    }

    /// Set `edgelessColorTheme` (`"system"`, `"light"`, or `"dark"`) in local state for an
    /// untrashed writable document.
    pub(crate) fn set_doc_edgeless_theme_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        theme: &str,
    ) -> bool {
        if !self.can_edit_doc_properties(ws_id, doc_id)
            || !matches!(theme, "system" | "light" | "dark")
        {
            return false;
        }
        let ws = self.active_workspace_mut();
        let changed = if theme == "system" {
            ws.doc_edgeless_themes.remove(doc_id).is_some()
        } else {
            ws.doc_edgeless_themes.get(doc_id).map(String::as_str) != Some(theme) && {
                ws.doc_edgeless_themes
                    .insert(doc_id.to_owned(), theme.to_owned());
                true
            }
        };
        if changed {
            ws.navigation_revision = next_revision();
        }
        changed
    }

    /// Set `isTemplate` in local state for an untrashed writable document.
    pub(crate) fn set_doc_template_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        is_template: bool,
    ) -> bool {
        if !self.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace_mut();
        let changed = if is_template {
            ws.template_docs.insert(doc_id.to_owned())
        } else {
            ws.template_docs.remove(doc_id)
        };
        if changed {
            ws.navigation_revision = next_revision();
        }
        changed
    }

    /// Set or clear `journal` date (`YYYY-MM-DD`) in local state for an untrashed writable
    /// document.
    pub(crate) fn set_doc_journal_date_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        date: Option<&str>,
    ) -> bool {
        if !self.can_edit_doc_properties(ws_id, doc_id) {
            return false;
        }
        let next = date.filter(|d| !d.is_empty()).map(str::to_owned);
        let ws = self.active_workspace_mut();
        let Some(doc) = ws.doc_mut(doc_id) else {
            return false;
        };
        if doc.journal_date == next {
            return false;
        }
        doc.journal_date = next;
        ws.navigation_revision = next_revision();
        true
    }

    /// Handle state-only activation of toggle/cycle built-in properties (`docPrimaryMode`,
    /// `pageWidth`, `edgelessTheme`, `template`). Returns `None` when `property_id` is not one of
    /// those four.
    pub(crate) fn activate_builtin_doc_property_state(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        property_id: &str,
    ) -> Option<bool> {
        let wire = self
            .active_workspace()
            .doc_properties
            .iter()
            .find(|p| p.id == property_id)?
            .wire_type()
            .to_owned();
        match wire.as_str() {
            "docPrimaryMode" => {
                let next = match self.doc_by_id(doc_id)?.primary_mode {
                    DocMode::Page => DocMode::Edgeless,
                    DocMode::Edgeless => DocMode::Page,
                };
                Some(self.set_doc_primary_mode_scoped(ws_id, doc_id, next))
            }
            "pageWidth" => {
                let next = next_page_width(
                    self.active_workspace()
                        .doc_page_widths
                        .get(doc_id)
                        .map(String::as_str),
                );
                Some(self.set_doc_page_width_scoped(ws_id, doc_id, next))
            }
            "edgelessTheme" => {
                let next = next_edgeless_theme(
                    self.active_workspace()
                        .doc_edgeless_themes
                        .get(doc_id)
                        .map(String::as_str),
                );
                Some(self.set_doc_edgeless_theme_scoped(ws_id, doc_id, next))
            }
            "template" => {
                let next = !self.active_workspace().template_docs.contains(doc_id);
                Some(self.set_doc_template_scoped(ws_id, doc_id, next))
            }
            _ => None,
        }
    }

    /// Add workspace property `id` of `kind` named `name` before the other properties, as the
    /// store wrote it, and close the type list.
    #[cfg(test)]
    pub(crate) fn insert_doc_property_scoped(
        &mut self,
        ws_id: &str,
        id: &str,
        kind: PropertyKind,
        name: &str,
    ) -> bool {
        let Some(wire) = property_kind_wire(kind) else {
            return false;
        };
        self.insert_doc_property_scoped_wire(ws_id, id, wire, name)
    }

    /// Add workspace property `id` of `0.27.5` wire type `wire` named `name` before the other
    /// properties, as the store wrote it, and close the type list.
    pub(crate) fn insert_doc_property_scoped_wire(
        &mut self,
        ws_id: &str,
        id: &str,
        wire: &str,
        name: &str,
    ) -> bool {
        if self.active_workspace_id() != ws_id
            || !self.can_create_workspace_property()
            || !is_addable_property_kind(wire)
        {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.doc_properties.iter().any(|property| property.id == id) {
            return false;
        }
        let property = MobileDocProperty {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: PropertyKind::parse(wire),
            property_type: wire.to_owned(),
            show: "always-show".to_owned(),
            values: Default::default(),
        };
        if id == "tags" {
            ws.tags_property_deleted = false;
        }
        ws.doc_properties.insert(0, property);
        ws.navigation_revision = next_revision();
        if let Some(info) = self.page_session.doc_info.as_mut() {
            info.add_property_open = false;
            info.editing = Some(PropertyEdit::Definition {
                property_id: id.to_owned(),
                confirm_delete: false,
            });
            info.reveal_definition = true;
        }
        true
    }
}
