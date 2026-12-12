//! What `Doc Info` reads when it opens, its property editors, and the rows of `affine:database`
//! blocks that link to the document (`0.27.5` `DocDatabaseBacklinkInfo`).

use std::collections::BTreeSet;

use affine_client::{
    BacklinksResult, BreadcrumbDerivation, Origin, Scope,
    doc_backlinks::{DatabaseBacklinkRow, DatabaseBacklinkScan, DocCandidates},
    domain::PropertyKind,
};

use crate::views::{
    doc_info_editors::{
        DOC_INFO_DEFINITION_CONTROL_PREFIX, DOC_INFO_DEFINITION_PREFIX, DOC_INFO_PROPERTY_DONE,
        DOC_INFO_PROPERTY_FIELD,
    },
    doc_info_properties::{DOC_INFO_PROPERTY_PREFIX, property_name},
};

use super::{
    CLOUD_FIELD_TEXT_SIZE, MobileAppState, MobileDocProperty, MobileSheet, TextFieldMut,
    doc_info_cells::{CellEditor, CellRef},
    workspace::next_revision,
};

/// The property types that `+ Add property` creates and the sheet shows, in the order of the
/// `0.27.5` type list.
pub(crate) const ADDABLE_PROPERTY_KINDS: [PropertyKind; 4] = [
    PropertyKind::Text,
    PropertyKind::Number,
    PropertyKind::Checkbox,
    PropertyKind::Date,
];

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

/// What the field of `Doc Info` edits: a property value, a property name, or a database cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FieldOwner {
    Property(String),
    PropertyName { scope: Scope, id: String },
    Cell(CellRef),
}

#[derive(Clone, Copy)]
pub(crate) enum PropertyDefinitionChange<'a> {
    Name(&'a str),
    Visibility(&'static str),
    Delete,
}

/// The value in the field of `Doc Info`: where it belongs and the text that the field started
/// with. `doc_id` is the document that the value belongs to, the document of the database row
/// for a cell.
#[derive(Clone, Debug)]
pub(crate) struct PropertyFieldTarget {
    pub(crate) ws_id: String,
    pub(crate) doc_id: String,
    pub(crate) owner: FieldOwner,
    pub(crate) initial: String,
    /// The database row of a cell, as the field opened on it.
    pub(crate) cell_row: Option<DatabaseBacklinkRow>,
}

#[derive(Clone, Debug)]
pub(crate) struct DocInfoContext {
    pub(crate) doc_id: String,
    pub(crate) breadcrumb: BreadcrumbDerivation,
    pub(crate) backlinks: BacklinksResult,
    /// `Backlinks` and `Outgoing links` start expanded, as `PropertyCollapsibleSection` does.
    pub(crate) backlinks_collapsed: bool,
    pub(crate) outgoing_collapsed: bool,
    pub(crate) properties_expanded: bool,
    /// Database rows of other documents that link to the document.
    pub(crate) database_rows: Vec<DatabaseBacklinkRow>,
    /// Keys of the expanded database rows. Rows start collapsed, as in `0.27.5`.
    pub(crate) database_open: BTreeSet<String>,
    /// Whether the rows still wait for the documents that only the store of the connected
    /// workspace holds.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) database_store_scan: bool,
    /// The opening of the sheet, which the rows read from the store must still belong to.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) opened: u64,
    /// Whether the type list of `+ Add property` shows.
    pub(crate) add_property_open: bool,
    pub(crate) editing: Option<PropertyEdit>,
    pub(crate) reveal_definition: bool,
    pub(crate) definition_span: std::cell::Cell<Option<(f32, f32)>>,
    pub(crate) definition_label_height: std::cell::Cell<f32>,
}

/// The property or cell that `Doc Info` edits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PropertyEdit {
    /// A `text` or `number` value in the field of its row.
    Field(String),
    Definition {
        property_id: String,
        confirm_delete: bool,
    },
    /// A `date` value in the calendar below its row, which shows the month of `month`.
    Date { property_id: String, month: String },
    /// A cell of a database row, in the editor of its column type.
    Cell { cell: CellRef, editor: CellEditor },
}

impl PropertyEdit {
    /// The workspace property of the edit, or `None` for a cell.
    pub(crate) fn property_id(&self) -> Option<&str> {
        match self {
            Self::Field(id)
            | Self::Date {
                property_id: id, ..
            }
            | Self::Definition {
                property_id: id, ..
            } => Some(id),
            Self::Cell { .. } => None,
        }
    }
}

impl FieldOwner {
    /// The edit of `Doc Info` while the field edits this owner.
    pub(crate) fn edit(&self) -> PropertyEdit {
        match self {
            Self::Property(id) => PropertyEdit::Field(id.clone()),
            Self::PropertyName { id, .. } => PropertyEdit::Definition {
                property_id: id.clone(),
                confirm_delete: false,
            },
            Self::Cell(cell) => PropertyEdit::Cell {
                cell: cell.clone(),
                editor: CellEditor::Field,
            },
        }
    }
}

impl MobileAppState {
    /// What `Doc Info` of `doc_id` reads when it opens.
    pub(crate) fn doc_info_context(&mut self, doc_id: String) -> DocInfoContext {
        let breadcrumb = self.derive_breadcrumb();
        let backlinks = self.backlinks_for(&doc_id);
        let database_rows = self.database_backlinks(&doc_id);
        DocInfoContext {
            doc_id,
            breadcrumb,
            backlinks,
            backlinks_collapsed: false,
            outgoing_collapsed: false,
            properties_expanded: false,
            database_rows,
            database_open: BTreeSet::new(),
            database_store_scan: self.has_store_only_docs(),
            opened: next_revision(),
            add_property_open: false,
            editing: None,
            reveal_definition: false,
            definition_span: std::cell::Cell::new(None),
            definition_label_height: std::cell::Cell::new(Self::BACKLINK_ROW_HEIGHT),
        }
    }

    /// Rows of `affine:database` blocks in the other untrashed documents whose state the shell
    /// holds that link to `target`, outside templates and sorted by database name, as `0.27.5`
    /// `DocDatabaseBacklinksService` finds them. `stored` adds the candidates read before from
    /// documents that only the store holds, by document ID; the state of the shell wins over
    /// them, and the limit applies to all documents in the order of their IDs.
    pub(crate) fn database_backlinks_with(
        &self,
        target: &str,
        stored: &[(String, DocCandidates)],
    ) -> Vec<DatabaseBacklinkRow> {
        enum Source<'a> {
            Cached(&'a [u8]),
            Stored(&'a DocCandidates),
        }
        let ws = self.active_workspace();
        let cache = ws.doc_crdt_updates();
        let mut sources: Vec<(&str, Source<'_>)> = cache
            .iter()
            .map(|(id, update)| (id.as_str(), Source::Cached(update)))
            .chain(
                stored
                    .iter()
                    .filter(|(id, _)| !cache.contains_key(id))
                    .map(|(id, candidates)| (id.as_str(), Source::Stored(candidates))),
            )
            .filter(|(id, _)| ws.doc(id).is_some_and(|doc| !doc.trashed))
            .collect();
        sources.sort_by(|a, b| a.0.cmp(b.0));
        let mut scan = DatabaseBacklinkScan::new(target);
        for (doc_id, source) in sources {
            if scan.is_full() {
                break;
            }
            match source {
                Source::Cached(update) => scan.scan_update(doc_id, update),
                Source::Stored(candidates) => scan.push(candidates.clone()),
            }
        }
        scan.into_rows(|doc_id| ws.template_docs.contains(doc_id))
    }

    pub(crate) fn database_backlinks(&self, target: &str) -> Vec<DatabaseBacklinkRow> {
        self.database_backlinks_with(target, &[])
    }

    /// Show the rows of `Doc Info` with the candidates that the store read for the opening
    /// `opened` of the sheet in the workspace of `scope`. A read for another workspace, another
    /// account, or an earlier opening changes nothing.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) fn apply_store_database_rows(
        &mut self,
        scope: &affine_client::Scope,
        opened: u64,
        stored: &[(String, DocCandidates)],
    ) -> bool {
        if self.active_workspace().scope != *scope {
            return false;
        }
        let Some(target) = self
            .page_session
            .doc_info
            .as_ref()
            .filter(|info| info.opened == opened)
            .map(|info| info.doc_id.clone())
        else {
            return false;
        };
        let rows = self.database_backlinks_with(&target, stored);
        if let Some(info) = self.page_session.doc_info.as_mut() {
            info.database_rows = rows;
        }
        true
    }

    /// Expand or collapse database row `index` of `Doc Info`.
    pub fn toggle_doc_info_database_row(&mut self, index: usize) -> bool {
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        let Some(key) = info.database_rows.get(index).map(DatabaseBacklinkRow::key) else {
            return false;
        };
        if !info.database_open.remove(&key) {
            info.database_open.insert(key);
        }
        true
    }

    /// Open the document of database row `index` at its database, as the `0.27.5` page
    /// reference with `blockIds` does.
    pub(crate) fn activate_doc_info_database_doc(&mut self, index: usize, now_ms: f64) -> bool {
        let Some(info) = self.page_session.doc_info.as_ref() else {
            return false;
        };
        let Some(row) = info.database_rows.get(index) else {
            return false;
        };
        let (doc_id, database_id) = (row.doc_id.clone(), row.database_id.clone());
        let origin = Origin::Backlink {
            source_doc_id: info.doc_id.clone(),
            block_id: Some(database_id.clone()),
        };
        self.close_sheet(now_ms);
        self.open_doc_block(&doc_id, &database_id, origin);
        true
    }

    /// Whether the active workspace takes a new workspace property: a workspace that is not
    /// read-only and holds no write fence, as the desktop shell decides. The role check of
    /// `0.27.5` `Workspace_Properties_Update` needs the workspace capabilities of the server.
    pub(crate) fn can_create_workspace_property(&self) -> bool {
        !self.active_workspace_read_only()
    }

    /// Whether the values of the properties of `doc_id` take an edit: a writable document that
    /// is not in the trash.
    pub(crate) fn can_edit_doc_properties(&self, ws_id: &str, doc_id: &str) -> bool {
        self.can_write_doc(ws_id, doc_id) && self.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed)
    }

    /// Show or hide the type list of `+ Add property`.
    pub fn toggle_doc_info_add_property(&mut self) -> bool {
        if !self.can_create_workspace_property() {
            return false;
        }
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        info.add_property_open = !info.add_property_open;
        info.editing = None;
        true
    }

    /// Add workspace property `id` of `kind` named `name` before the other properties, as the
    /// store wrote it, and close the type list.
    pub(crate) fn insert_doc_property_scoped(
        &mut self,
        ws_id: &str,
        id: &str,
        kind: PropertyKind,
        name: &str,
    ) -> bool {
        if self.active_workspace_id() != ws_id || !self.can_create_workspace_property() {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.doc_properties.iter().any(|property| property.id == id) {
            return false;
        }
        let property = MobileDocProperty {
            id: id.to_owned(),
            name: name.to_owned(),
            kind,
            show: "always-show".to_owned(),
            values: Default::default(),
        };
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

    pub(crate) fn doc_property_definition_open(&self) -> Option<(&str, bool)> {
        match self.page_session.doc_info.as_ref()?.editing.as_ref()? {
            PropertyEdit::Definition {
                property_id,
                confirm_delete,
            } => Some((property_id, *confirm_delete)),
            _ => None,
        }
    }

    /// Keep the open definition and its draft aligned with the projected workspace properties.
    pub(crate) fn reconcile_projected_property_definition(&mut self) {
        let open_id = self.doc_property_definition_open().map(|(id, _)| id);
        let name_target = self
            .page_session
            .property_field_target
            .as_ref()
            .and_then(|target| {
                let FieldOwner::PropertyName { scope, id } = &target.owner else {
                    return None;
                };
                (self.active_workspace().scope == *scope).then_some((id.as_str(), &target.initial))
            });
        let Some(id) = open_id.or(name_target.map(|(id, _)| id)) else {
            return;
        };
        let property = self
            .active_workspace()
            .doc_properties
            .iter()
            .find(|property| property.id == id && ADDABLE_PROPERTY_KINDS.contains(&property.kind));
        if let Some(property) = property {
            if let Some((_, initial)) = name_target.filter(|(name_id, _)| *name_id == id) {
                let name = property_name(property, self.locale());
                if *initial != name
                    && let Some(target) = self.page_session.property_field_target.as_mut()
                {
                    target.initial.clone_from(&name);
                    self.page_session.property_field.set(name);
                }
            }
            return;
        }

        let closes_definition = open_id == Some(id);
        let clears_field = name_target.is_some_and(|(name_id, _)| name_id == id);
        let restores_focus = self.active_sheet == MobileSheet::DocInfo
            && self.focused_a11y_id.as_deref().is_some_and(|focus| {
                (closes_definition && focus.starts_with(DOC_INFO_DEFINITION_CONTROL_PREFIX))
                    || ((closes_definition || clears_field)
                        && matches!(focus, DOC_INFO_PROPERTY_FIELD | DOC_INFO_PROPERTY_DONE))
                    || focus.strip_prefix(DOC_INFO_DEFINITION_PREFIX) == Some(id)
                    || focus.strip_prefix(DOC_INFO_PROPERTY_PREFIX) == Some(id)
            });
        if clears_field {
            self.cancel_doc_property_field();
            self.page_session.property_field_span.set(None);
        }
        if closes_definition && let Some(info) = self.page_session.doc_info.as_mut() {
            info.editing = None;
            info.reveal_definition = false;
            info.definition_span.set(None);
        }
        if restores_focus {
            self.focused_a11y_id = Some("app.sheet.dialog".to_owned());
        }
    }

    pub(crate) fn toggle_doc_property_definition(&mut self, id: &str) -> bool {
        if !self.doc_property_definition_exists(id) {
            return false;
        }
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        info.add_property_open = false;
        if matches!(&info.editing, Some(PropertyEdit::Definition { property_id, .. }) if property_id == id)
        {
            info.editing = None;
            info.reveal_definition = false;
        } else {
            info.editing = Some(PropertyEdit::Definition {
                property_id: id.to_owned(),
                confirm_delete: false,
            });
            info.reveal_definition = true;
        }
        true
    }

    pub(crate) fn set_doc_property_delete_confirm(&mut self, confirm: bool) -> bool {
        if !self.can_create_workspace_property() {
            return false;
        }
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        let Some(PropertyEdit::Definition { confirm_delete, .. }) = &mut info.editing else {
            return false;
        };
        *confirm_delete = confirm;
        info.reveal_definition = true;
        true
    }

    pub(crate) fn dismiss_doc_property_definition(&mut self) -> bool {
        let Some((_, confirm_delete)) = self.doc_property_definition_open() else {
            return false;
        };
        if confirm_delete && self.set_doc_property_delete_confirm(false) {
            return true;
        }
        if let Some(info) = self.page_session.doc_info.as_mut() {
            info.reveal_definition = false;
            info.editing = None;
        }
        true
    }

    pub(crate) fn doc_property_definition_exists(&self, id: &str) -> bool {
        self.active_workspace()
            .doc_properties
            .iter()
            .any(|property| property.id == id && ADDABLE_PROPERTY_KINDS.contains(&property.kind))
    }

    pub(crate) fn edit_doc_property_definition_scoped(
        &mut self,
        scope: &Scope,
        id: &str,
        change: PropertyDefinitionChange<'_>,
    ) -> bool {
        if self.active_workspace().scope != *scope
            || !self.can_create_workspace_property()
            || !self.doc_property_definition_exists(id)
        {
            return false;
        }
        let ws = self.active_workspace_mut();
        let Some(index) = ws
            .doc_properties
            .iter()
            .position(|property| property.id == id)
        else {
            return false;
        };
        let property = &mut ws.doc_properties[index];
        match change {
            PropertyDefinitionChange::Name(name) if property.name != name => {
                name.clone_into(&mut property.name)
            }
            PropertyDefinitionChange::Visibility(show) if property.show != show => {
                show.clone_into(&mut property.show)
            }
            PropertyDefinitionChange::Delete => {
                ws.doc_properties.remove(index);
            }
            _ => return false,
        }
        ws.navigation_revision = next_revision();
        if matches!(change, PropertyDefinitionChange::Delete)
            && self
                .doc_property_definition_open()
                .is_some_and(|(open, _)| open == id)
            && let Some(info) = self.page_session.doc_info.as_mut()
        {
            info.editing = None;
            info.reveal_definition = false;
        }
        true
    }

    pub(crate) fn start_doc_property_name(&mut self, id: &str, name: String) -> bool {
        if self.doc_property_definition_open() != Some((id, false))
            || !self.can_create_workspace_property()
            || !self.doc_property_definition_exists(id)
        {
            return false;
        }
        let Some(doc_id) = self.page_doc_id().map(str::to_owned) else {
            return false;
        };
        let scope = self.active_workspace().scope.clone();
        self.page_session.property_field.set(name.clone());
        self.page_session.property_field_target = Some(PropertyFieldTarget {
            ws_id: scope.workspace_id.clone(),
            doc_id,
            owner: FieldOwner::PropertyName {
                scope,
                id: id.to_owned(),
            },
            initial: name,
            cell_row: None,
        });
        true
    }

    pub(crate) fn take_doc_property_name(&mut self) -> Option<(Scope, String, String)> {
        let (target, text) =
            self.take_field_if(|owner| matches!(owner, FieldOwner::PropertyName { .. }))?;
        let FieldOwner::PropertyName { scope, id } = target.owner else {
            return None;
        };
        (text != target.initial).then_some((scope, id, text))
    }

    pub(crate) fn doc_property_name_field_shown(&self) -> bool {
        let Some(PropertyFieldTarget {
            owner: FieldOwner::PropertyName { scope, id },
            ..
        }) = &self.page_session.property_field_target
        else {
            return false;
        };
        self.doc_property_definition_open() == Some((id, false))
            && self.active_workspace().scope == *scope
            && self.can_create_workspace_property()
            && self.doc_property_definition_exists(id)
    }

    /// Start to edit the value of property `property_id` of the open document, or stop when
    /// it is the edited one. A `text` or `number` value edits in the field of its row, and a
    /// `date` value in a calendar that starts at its month, or at the month of today.
    pub fn toggle_doc_property_edit(&mut self, property_id: &str) -> bool {
        let Some(doc_id) = self.page_doc_id().map(str::to_owned) else {
            return false;
        };
        let ws_id = self.active_workspace_id().to_owned();
        if !self.can_edit_doc_properties(&ws_id, &doc_id) {
            return false;
        }
        let Some(property) = self
            .active_workspace()
            .doc_properties
            .iter()
            .find(|property| property.id == property_id)
        else {
            return false;
        };
        let value = property.values.get(&doc_id).cloned().unwrap_or_default();
        let edit = match property.kind {
            PropertyKind::Text | PropertyKind::Number => PropertyEdit::Field(property_id.into()),
            PropertyKind::Date => PropertyEdit::Date {
                property_id: property_id.into(),
                month: if value.is_empty() {
                    self.today_date.clone()
                } else {
                    value.clone()
                },
            },
            PropertyKind::Checkbox | PropertyKind::Other => return false,
        };
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        if info
            .editing
            .as_ref()
            .filter(|edit| matches!(edit, PropertyEdit::Field(_) | PropertyEdit::Date { .. }))
            .and_then(PropertyEdit::property_id)
            == Some(property_id)
        {
            info.editing = None;
        } else {
            if matches!(edit, PropertyEdit::Field(_)) {
                self.page_session.property_field.set(value.clone());
                self.page_session.property_field_target = Some(PropertyFieldTarget {
                    ws_id,
                    doc_id,
                    owner: FieldOwner::Property(property_id.to_owned()),
                    initial: value,
                    cell_row: None,
                });
            }
            info.editing = Some(edit);
        }
        true
    }

    /// Move the calendar of the edited `date` value by `step` months.
    pub(crate) fn shift_doc_property_month(&mut self, step: i64) -> bool {
        let month = match self
            .page_session
            .doc_info
            .as_mut()
            .and_then(|info| info.editing.as_mut())
        {
            Some(
                PropertyEdit::Date { month, .. }
                | PropertyEdit::Cell {
                    editor: CellEditor::Date { month },
                    ..
                },
            ) => month,
            _ => return false,
        };
        *month = crate::views::shift_iso_month(month, step);
        true
    }

    /// End the edit of a `text` or `number` value and return its workspace, document,
    /// property, and value, when the field holds a valid value that the user changed and that
    /// differs from the stored one. A field that the user left as it started writes nothing, so
    /// a value that changed meanwhile stays. The text is trimmed as `0.27.5` trims it on
    /// close, and a number reads as one. The field keeps where it belongs, so a sheet that
    /// another sheet replaced still writes it, and a switch to another workspace drops it.
    pub(crate) fn take_doc_property_field(&mut self) -> Option<(String, String, String, String)> {
        let (target, text) =
            self.take_field_if(|owner| matches!(owner, FieldOwner::Property(_)))?;
        let FieldOwner::Property(property_id) = &target.owner else {
            return None;
        };
        if text == target.initial || self.active_workspace_id() != target.ws_id {
            return None;
        }
        let value = text.trim().to_owned();
        let property = self
            .active_workspace()
            .doc_properties
            .iter()
            .find(|property| property.id == *property_id)?;
        let valid = match property.kind {
            PropertyKind::Number => {
                value.is_empty() || value.parse::<f64>().is_ok_and(f64::is_finite)
            }
            _ => true,
        };
        let stored = property
            .values
            .get(&target.doc_id)
            .map_or("", String::as_str);
        let property_id = property_id.clone();
        let PropertyFieldTarget { ws_id, doc_id, .. } = target;
        (valid && stored != value).then_some((ws_id, doc_id, property_id, value))
    }

    /// End the edit of the field when `owns` accepts its owner, and return its target and the
    /// text that it holds.
    pub(crate) fn take_field_if(
        &mut self,
        owns: impl Fn(&FieldOwner) -> bool,
    ) -> Option<(PropertyFieldTarget, String)> {
        let target = self
            .page_session
            .property_field_target
            .take_if(|target| owns(&target.owner))?;
        if !matches!(target.owner, FieldOwner::PropertyName { .. })
            && let Some(info) = self.page_session.doc_info.as_mut()
        {
            let field = target.owner.edit();
            info.editing.take_if(|edit| *edit == field);
        }
        let text = std::mem::take(&mut self.page_session.property_field.text);
        self.page_session.property_field.clear();
        Some((target, text))
    }

    /// End the edit of a `text` or `number` value and write nothing.
    pub(crate) fn cancel_doc_property_field(&mut self) -> bool {
        self.take_field_if(|_| true).is_some()
    }

    /// End the edit of a `date` value of the open `Doc Info` and return the document and the
    /// property.
    pub(crate) fn take_doc_property_date(&mut self) -> Option<(String, String)> {
        let info = self.page_session.doc_info.as_mut()?;
        let Some(PropertyEdit::Date { property_id, .. }) = info
            .editing
            .take_if(|edit| matches!(edit, PropertyEdit::Date { .. }))
        else {
            return None;
        };
        Some((info.doc_id.clone(), property_id))
    }

    /// Whether the field of `Doc Info` shows and takes text: the row of its property value is
    /// in the list and the open document is still writable, or the row of its cell shows and
    /// takes an edit.
    pub(crate) fn doc_property_field_shown(&self) -> bool {
        let Some(PropertyFieldTarget {
            ws_id,
            doc_id,
            owner,
            ..
        }) = &self.page_session.property_field_target
        else {
            return false;
        };
        let field = owner.edit();
        let property_id = match owner {
            FieldOwner::Property(id) => id,
            FieldOwner::PropertyName { .. } => return self.doc_property_name_field_shown(),
            FieldOwner::Cell(cell) => {
                return self.page_session.doc_info.as_ref().is_some_and(|info| {
                    info.editing.as_ref() == Some(&field) && info.database_open.contains(&cell.row)
                }) && self.database_cell(cell).is_some_and(|(row, ..)| {
                    row.doc_id == *doc_id && self.can_edit_database_row(row)
                });
            }
        };
        self.page_session
            .doc_info
            .as_ref()
            .is_some_and(|info| info.doc_id == *doc_id && info.editing.as_ref() == Some(&field))
            && self.can_edit_doc_properties(ws_id, doc_id)
            && self
                .doc_info_properties(doc_id)
                .0
                .iter()
                .any(|(property, _)| property.id == *property_id)
    }

    pub(crate) fn doc_property_field(&mut self) -> TextFieldMut<'_> {
        self.page_session
            .property_field
            .as_mut(CLOUD_FIELD_TEXT_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{doc_backlinks::doc_candidates, domain::PropertyKind};
    use blocksuite_playground_doc::read::DatabaseCellValue;
    use ui_tokens::ThemeMode;

    use super::{PropertyEdit, unique_property_name};
    use crate::{
        Locale, MobileRoute, MobileSheet,
        showcase::{seed_showcase_database_backlink, seed_showcase_state},
        state::{MobileAppState, MobileDocProperty},
    };

    fn doc_info(state: &mut MobileAppState, doc_id: &str) {
        state.open_document(doc_id, 0.0);
        state.open_sheet(MobileSheet::DocInfo, 0.0);
    }

    #[test]
    fn database_backlinks_list_linked_rows_of_untrashed_documents_with_sorted_cells() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").unwrap();
        let rows = state.database_backlinks("doc-arch");
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        let place = (
            row.doc_id.as_str(),
            row.database_id.as_str(),
            row.row_id.as_str(),
        );
        assert_eq!(place, ("doc-sync", "db-roadmap", "row-linked"));
        assert_eq!(row.database_name, "Roadmap");
        let cells: Vec<(&str, &DatabaseCellValue)> = row
            .cells
            .iter()
            .map(|(column, value)| (column.name.as_str(), value))
            .collect();
        let names: Vec<&str> = cells.iter().map(|(name, _)| *name).collect();
        // The title column is no shown type, and the names sort without case.
        assert_eq!(
            names,
            [
                "Done", "Due", "Estimate", "Notes", "Progress", "Status", "Tags", "URL"
            ]
        );
        assert_eq!(cells[2].1.as_f64(), Some(3.0));

        // `(document of the database, its target, trashed, template, rows of doc-arch)`.
        for (source, target, trashed, template, expected) in [
            ("doc-sync", "doc-journal", false, false, 0),
            ("doc-sync", "doc-arch", true, false, 0),
            // A template that links to the document does not show, as in `0.27.5`.
            ("doc-sync", "doc-arch", false, true, 0),
            // A row of the document itself counts toward the limit but does not show.
            ("doc-arch", "doc-arch", false, false, 0),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            seed_showcase_database_backlink(&mut state, source, target).unwrap();
            let ws = state.active_workspace_mut();
            ws.doc_mut(source).unwrap().trashed = trashed;
            if template {
                ws.template_docs.insert(source.to_owned());
            }
            let rows = state.database_backlinks("doc-arch");
            assert_eq!(
                rows.len(),
                expected,
                "{source} -> {target}, trashed {trashed}, template {template}"
            );
        }
    }

    #[test]
    fn database_backlinks_read_documents_that_only_the_store_holds_for_their_opening() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").unwrap();
        let ws = state.active_workspace_mut();
        let bytes = ws.doc_crdt_updates()["doc-sync"].clone();
        ws.remove_doc_crdt_update("doc-sync");
        ws.store_backed = true;
        assert!(state.database_backlinks("doc-arch").is_empty());
        assert!(state.has_store_only_docs());
        let stored = vec![(
            "doc-sync".to_string(),
            doc_candidates("doc-arch", "doc-sync", &bytes),
        )];
        doc_info(&mut state, "doc-arch");
        let info = state.page_session.doc_info.as_ref().unwrap();
        assert!(
            info.database_store_scan,
            "a store-backed workspace reads its store"
        );
        assert!(info.database_rows.is_empty());
        let (first, scope) = (info.opened, state.active_workspace().scope.clone());
        // A read of an earlier opening, or of the same workspace ID under another account,
        // changes nothing; the read of the current opening joins the rows.
        doc_info(&mut state, "doc-arch");
        let opened = state.page_session.doc_info.as_ref().unwrap().opened;
        let mut other = scope.clone();
        other.account_id.push_str("-other");
        for (scope, opened, applied) in [
            (&scope, first, false),
            (&other, opened, false),
            (&scope, opened, true),
        ] {
            assert_eq!(
                state.apply_store_database_rows(scope, opened, &stored),
                applied
            );
        }
        let rows = &state.page_session.doc_info.as_ref().unwrap().database_rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key(), "doc-sync/db-roadmap/row-linked");
    }

    #[test]
    fn database_rows_of_doc_info_expand_and_open_their_database() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").unwrap();
        doc_info(&mut state, "doc-arch");
        let info = state.page_session.doc_info.as_ref().unwrap();
        assert_eq!(info.database_rows.len(), 1);
        assert!(info.database_open.is_empty(), "rows start collapsed");
        assert!(!state.toggle_doc_info_database_row(1));
        for open in [true, false] {
            assert!(state.toggle_doc_info_database_row(0));
            let info = state.page_session.doc_info.as_ref().unwrap();
            assert_eq!(
                info.database_open
                    .contains("doc-sync/db-roadmap/row-linked"),
                open
            );
        }
        assert!(state.activate_doc_info_database_doc(0, 10.0));
        assert_eq!(state.route, MobileRoute::Page("doc-sync".into()));
        assert_eq!(
            state.page_session.pending_reveal_block(),
            Some("db-roadmap")
        );
    }

    #[test]
    fn added_properties_take_a_free_name_and_go_before_the_others() {
        assert_eq!(unique_property_name("Text", &[]), "Text");
        for (taken, expected) in [
            (&["Text"][..], "Text 2"),
            (&["Text", "Text 2"][..], "Text 3"),
            (&["Text 9"][..], "Text"),
            (&["Phase 9", "Phase 10"][..], "Phase 11"),
        ] {
            let name = taken.first().map_or("Text", |first| {
                if first.starts_with("Phase") {
                    "Phase 9"
                } else {
                    "Text"
                }
            });
            assert_eq!(unique_property_name(name, taken), expected, "{taken:?}");
        }
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        doc_info(&mut state, "doc-arch");
        assert!(state.toggle_doc_info_add_property());
        let ws_id = state.active_workspace_id().to_string();
        for (id, kind, name) in [
            ("p1", PropertyKind::Text, "Text"),
            ("p2", PropertyKind::Date, "Date"),
        ] {
            assert!(state.insert_doc_property_scoped(&ws_id, id, kind, name));
        }
        assert!(!state.insert_doc_property_scoped(&ws_id, "p1", PropertyKind::Text, "Text"));
        let shown: Vec<_> = state
            .active_workspace()
            .doc_properties
            .iter()
            .map(|property| (property.id.as_str(), property.show.as_str()))
            .collect();
        assert_eq!(shown, [("p2", "always-show"), ("p1", "always-show")]);
        let info = state.page_session.doc_info.as_ref().unwrap();
        assert!(
            !info.add_property_open,
            "a new property closes the type list"
        );

        // A read-only workspace takes no new property.
        state.active_workspace_mut().catalog_read_only = true;
        assert!(!state.toggle_doc_info_add_property());
        assert!(!state.insert_doc_property_scoped(&ws_id, "p3", PropertyKind::Text, "Text"));
    }

    #[test]
    fn text_number_and_date_edits_return_only_valid_changed_values() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let property = |id: &str, kind, value: Option<&str>| MobileDocProperty {
            id: id.into(),
            name: id.into(),
            kind,
            show: "always-show".into(),
            values: value
                .map(|v| [("doc-arch".to_string(), v.to_string())].into())
                .unwrap_or_default(),
        };
        state.active_workspace_mut().doc_properties = vec![
            property("status", PropertyKind::Text, Some("Draft")),
            property("points", PropertyKind::Number, None),
            property("due", PropertyKind::Date, Some("2026-12-20")),
            property("done", PropertyKind::Checkbox, None),
        ];
        doc_info(&mut state, "doc-arch");
        // `(property, typed text, value to write)`.
        for (id, typed, written) in [
            ("status", "  Final  ", Some("Final")),
            ("status", "Final", None),
            ("points", "abc", None),
            ("points", "12.5", Some("12.5")),
            ("points", "", Some("")),
        ] {
            assert!(state.toggle_doc_property_edit(id));
            assert_eq!(
                state.page_session.property_field.text,
                state
                    .active_workspace()
                    .doc_properties
                    .iter()
                    .find(|p| p.id == id)
                    .unwrap()
                    .values
                    .get("doc-arch")
                    .cloned()
                    .unwrap_or_default()
            );
            assert!(state.doc_property_field_shown());
            state.page_session.property_field.set(typed);
            let taken = state.take_doc_property_field();
            let expected = written.map(|value| {
                let ws = "ws-mobile-rust".to_string();
                (
                    ws,
                    "doc-arch".to_string(),
                    id.to_string(),
                    value.to_string(),
                )
            });
            assert_eq!(taken, expected, "{id} {typed:?}");
            assert!(!state.doc_property_field_shown());
            if let Some((_, _, _, value)) = &taken {
                assert!(state.set_doc_property_scoped("ws-mobile-rust", "doc-arch", id, value));
            }
        }
        assert!(
            !state.toggle_doc_property_edit("done"),
            "a checkbox toggles in place"
        );

        // A date edits in a calendar at its month, which steps by months.
        assert!(state.toggle_doc_property_edit("due"));
        let month = |state: &MobileAppState| {
            state
                .page_session
                .doc_info
                .as_ref()
                .unwrap()
                .editing
                .clone()
        };
        let expected = |month: &str| {
            Some(PropertyEdit::Date {
                property_id: "due".into(),
                month: month.into(),
            })
        };
        assert_eq!(month(&state), expected("2026-12-20"));
        assert!(state.shift_doc_property_month(1));
        assert_eq!(month(&state), expected("2027-01-01"));
        assert_eq!(
            state.take_doc_property_date(),
            Some(("doc-arch".into(), "due".into()))
        );
        assert_eq!(month(&state), None);
        // A tap on the row of the open calendar closes it.
        assert!(state.toggle_doc_property_edit("due"));
        assert!(state.toggle_doc_property_edit("due"));
        assert_eq!(month(&state), None);

        // A field whose row the collapsed list hides takes no text, and still writes on commit.
        state.active_workspace_mut().doc_properties[0].show = "always-hide".into();
        assert!(state.toggle_doc_property_edit("status"));
        assert!(!state.doc_property_field_shown());
        state.page_session.property_field.set("Hidden");
        assert!(state.toggle_doc_info_properties());
        assert!(state.doc_property_field_shown());
        let taken = state.take_doc_property_field();
        assert_eq!(
            taken.map(|(_, _, id, value)| (id, value)),
            Some(("status".into(), "Hidden".into()))
        );
    }

    #[test]
    fn untouched_or_cancelled_fields_write_nothing_and_trashed_documents_take_no_edit() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.active_workspace_mut().doc_properties = vec![MobileDocProperty {
            id: "status".into(),
            name: "Status".into(),
            kind: PropertyKind::Text,
            show: "always-show".into(),
            values: [("doc-arch".to_string(), "  Draft  ".to_string())].into(),
        }];
        doc_info(&mut state, "doc-arch");
        let stored = |state: &MobileAppState| {
            state.active_workspace().doc_properties[0].values["doc-arch"].clone()
        };
        // A value with spaces that the field opened with and closed untouched stays.
        assert!(state.toggle_doc_property_edit("status"));
        assert_eq!(state.page_session.property_field.text, "  Draft  ");
        assert_eq!(state.take_doc_property_field(), None);
        assert_eq!(stored(&state), "  Draft  ");
        // A value that changed elsewhere while the field was open and untouched stays.
        assert!(state.toggle_doc_property_edit("status"));
        assert!(state.set_doc_property_scoped("ws-mobile-rust", "doc-arch", "status", "B"));
        assert_eq!(state.take_doc_property_field(), None);
        assert_eq!(stored(&state), "B");
        // `Escape` drops a typed value.
        assert!(state.toggle_doc_property_edit("status"));
        state.page_session.property_field.set("Typed");
        assert!(state.cancel_doc_property_field());
        assert!(!state.doc_property_field_shown());
        assert_eq!(state.take_doc_property_field(), None);
        assert_eq!(stored(&state), "B");

        // A document in the trash shows its values without an editor.
        let trashed = "doc-arch";
        state
            .active_workspace_mut()
            .doc_mut(trashed)
            .unwrap()
            .trashed = true;
        let ws_id = state.active_workspace_id().to_owned();
        assert!(state.can_write_doc(&ws_id, trashed));
        assert!(!state.can_edit_doc_properties(&ws_id, trashed));
        assert!(!state.toggle_doc_property_edit("status"));
    }

    #[test]
    fn database_backlinks_merge_interleaved_cached_and_stored_across_limit_and_stop_early() {
        use std::collections::BTreeMap;

        use affine_client::doc_backlinks::{
            DatabaseBacklinkScan, MAX_DATABASE_BACKLINK_CANDIDATES, doc_candidates_limited,
            shown_cells_calls,
        };
        use blocksuite_playground_doc::{
            client_id_from_seed,
            schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
            session::PageDocSession,
        };
        use serde_json::json;

        use crate::state::{DocMode, MobileDocRecord};

        let make_db_update =
            |doc_id: &str, db_title: &str, target: &str, rows: usize, seed: u64| {
                let mut page =
                    PageDocSession::new(doc_id, client_id_from_seed(seed)).expect("page");
                page.add_block(
                    "root",
                    BlockSpec::Page {
                        title: doc_id.into(),
                    },
                    None,
                    None,
                    1,
                )
                .expect("root");
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    2,
                )
                .expect("note");
                page.add_block(
                    "db-1",
                    BlockSpec::Database(DatabaseSpec {
                        title: db_title.into(),
                        columns: vec![DatabaseColumnSpec {
                            id: "col-status".into(),
                            column_type: "rich-text".into(),
                            name: "Status".into(),
                            data: json!({}),
                        }],
                        views: vec![DatabaseViewSpec {
                            id: "view-1".into(),
                            name: "Table".into(),
                            mode: "table".into(),
                            raw: json!({"columns": []}),
                        }],
                        cells: BTreeMap::new(),
                    }),
                    Some("note"),
                    None,
                    3,
                )
                .expect("db");
                for idx in 0..rows {
                    page.add_block(
                        &format!("row-{idx:03}"),
                        BlockSpec::EmbedLinkedDoc {
                            page_id: target.into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some("db-1"),
                        None,
                        4 + idx as u64,
                    )
                    .expect("row");
                }
                page.encode_update_v1().expect("encode")
            };

        let cases = [
            // (doc_id, is_cached, rows, is_template)
            ("doc-01", true, 30usize, false),
            ("doc-02", false, 40usize, false),
            ("doc-03", true, 20usize, false),
            ("doc-04", false, 20usize, false), // crosses 100: keeps first 10
            ("doc-05", true, 5usize, false),   // cached after 100: must not scan
            ("doc-06", false, 5usize, false),  // stored after 100: must not push/clone
        ];

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let target = "doc-arch";
        let mut stored = Vec::new();
        let mut reference_scan = DatabaseBacklinkScan::new(target);

        for (idx, (doc_id, is_cached, rows, is_template)) in cases.iter().enumerate() {
            let ws = state.active_workspace_mut();
            ws.docs_mut().push(MobileDocRecord {
                id: (*doc_id).into(),
                title: (*doc_id).into(),
                body_preview: String::new(),
                tags: Vec::new(),
                updated_date_ms: Some(1_000),
                updated_at_ms: 1_000,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            });
            if *is_template {
                ws.template_docs.insert((*doc_id).into());
            }
            let bytes = make_db_update(
                doc_id,
                &format!("DB {doc_id}"),
                target,
                *rows,
                idx as u64 + 10,
            );
            if *is_cached {
                ws.set_doc_crdt_update(doc_id, bytes.clone());
                reference_scan.scan_update(doc_id, &bytes);
            } else {
                let candidates = doc_candidates_limited(
                    target,
                    doc_id,
                    &bytes,
                    MAX_DATABASE_BACKLINK_CANDIDATES,
                );
                reference_scan.push(candidates.clone());
                stored.push(((*doc_id).into(), candidates));
            }
        }

        let expected =
            reference_scan.into_rows(|id| state.active_workspace().template_docs.contains(id));
        let calls_before = shown_cells_calls();
        let got = state.database_backlinks_with(target, &stored);
        let calls_after = shown_cells_calls();

        assert_eq!(got, expected);
        assert_eq!(got.len(), MAX_DATABASE_BACKLINK_CANDIDATES);
        // Only the cached rows before the 100-candidate cutoff (`doc-01` 30 + `doc-03` 20 = 50)
        // project `shown_cells`; `doc-05` after the cutoff is never scanned.
        assert_eq!(calls_after - calls_before, 50);
        // `doc-02` (stored) and `doc-04` (stored, 10 rows) appear; `doc-05` (cached) and
        // `doc-06` (stored) do not.
        assert!(got.iter().any(|row| row.doc_id == "doc-02"));
        assert_eq!(got.iter().filter(|row| row.doc_id == "doc-04").count(), 10);
        assert!(!got.iter().any(|row| row.doc_id == "doc-05"));
        assert!(!got.iter().any(|row| row.doc_id == "doc-06"));
    }
}
