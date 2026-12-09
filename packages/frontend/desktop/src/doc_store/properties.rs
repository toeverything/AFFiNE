//! Document display properties stored in the workspace CRDT.

use std::rc::Rc;

use affine_client::{ClientResult, WorkspaceSession};
use affine_store::{
    directory::DocMode,
    workspace_db::{
        DocCustomPropertyInfoRow, PendingDocUpdate, SettingsRow, UserdataTableName, WorkspaceDb,
        WorkspaceDbTableName, YjsTableDoc,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};

use super::{DesktopDocMeta, DesktopDocStore, PageWidth};

const DOC_PROPERTIES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;
const TEMPLATE_DOC_SETTING_KEY: &str = "templateDoc";

pub(crate) const SYSTEM_PROPERTIES: [(&str, &str, &str); 9] = WorkspaceSession::BUILTIN_PROPERTIES;

const PROPERTY_DEFINITIONS: WorkspaceDbTableName = WorkspaceDbTableName::DocCustomPropertyInfo;

fn insert_system_property(
    db: &mut WorkspaceDb,
    id: &str,
    show: Option<&str>,
    delete: bool,
) -> ClientResult<Option<Vec<u8>>> {
    let Some(&(_, index, default)) = SYSTEM_PROPERTIES.iter().find(|(key, _, _)| *key == id) else {
        return Ok(None);
    };
    let show = show.filter(|show| {
        *show != default && matches!(*show, "always-show" | "hide-when-empty" | "always-hide")
    });
    if show.is_none() && !delete {
        return Ok(None);
    }
    let row = DocCustomPropertyInfoRow {
        id: id.to_owned(),
        name: None,
        property_type: id.to_owned(),
        show: show.map(str::to_owned),
        index: Some(index.to_owned()),
        icon: None,
        additional_data: None,
        is_deleted: delete.then_some(true),
    };
    db.upsert_db_row(PROPERTY_DEFINITIONS, &row)
        .map(Some)
        .map_err(|err| affine_client::ClientError::Store(err.to_string()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDocSettings {
    #[serde(default)]
    pub enable_page_template: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_template_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_template_id: Option<String>,
}

impl DesktopDocStore {
    #[cfg(test)]
    pub(crate) fn custom_property_rows(
        &mut self,
        doc_id: &str,
    ) -> Vec<(DocCustomPropertyInfoRow, String)> {
        let now = self.writer_now();
        match self.with_session(now, |session| {
            let directory = session.directory().lock_directory();
            Ok(WorkspaceSession::custom_property_rows(
                directory.db(),
                doc_id,
            ))
        }) {
            Some(result) => result.unwrap_or_default(),
            None => WorkspaceSession::custom_property_rows(self.directory.db(), doc_id),
        }
    }

    pub fn create_custom_property(
        &mut self,
        doc_id: &str,
        name: &str,
        kind: &str,
    ) -> Option<String> {
        if !self.can_edit_custom_properties(doc_id) {
            return None;
        }
        let now = self.writer_now();
        let id = match self.with_session(now, |session| {
            session.create_custom_property(name, kind, now)
        }) {
            Some(result) => result.ok().flatten(),
            None => {
                WorkspaceSession::create_custom_property_in(self.directory.db_mut(), name, kind)
                    .ok()
                    .flatten()
                    .map(|(id, _)| id)
            }
        };
        if id.is_some() {
            self.touch_meta();
        }
        id
    }

    pub(crate) fn edit_custom_property(
        &mut self,
        doc_id: &str,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
    ) -> bool {
        self.write_custom_property(
            doc_id,
            |session, now| session.edit_custom_property(id, name, show, delete, now),
            |db| WorkspaceSession::edit_custom_property_in(db, id, name, show, delete),
        )
    }

    pub fn workspace_custom_properties(&mut self) -> Vec<DocCustomPropertyInfoRow> {
        self.workspace_property_definitions()
            .into_iter()
            .filter(|row| row.is_deleted != Some(true))
            .collect()
    }

    pub(crate) fn workspace_property_definitions(&mut self) -> Vec<DocCustomPropertyInfoRow> {
        let now = self.writer_now();
        match self.with_session(now, |session| {
            let directory = session.directory().lock_directory();
            Ok(WorkspaceSession::custom_property_definitions(
                directory.db(),
            ))
        }) {
            Some(result) => result.unwrap_or_default(),
            None => WorkspaceSession::custom_property_definitions(self.directory.db()),
        }
    }

    pub fn workspace_property_doc_count(&mut self, id: &str) -> usize {
        let field = format!("custom:{id}");
        let doc_ids: Vec<String> = self
            .docs
            .values()
            .filter(|entry| !entry.meta.trashed)
            .map(|entry| entry.meta.id.clone())
            .collect();
        let count_in = |db: &WorkspaceDb| {
            let Some(table) = db.db_table(DOC_PROPERTIES) else {
                return 0;
            };
            doc_ids
                .iter()
                .filter(|doc_id| {
                    table
                        .get_raw_row(doc_id)
                        .and_then(|row| row.get(&field).cloned())
                        .is_some_and(|val| match val {
                            JsonValue::Bool(flag) => flag,
                            JsonValue::String(text) => !text.is_empty(),
                            JsonValue::Null => false,
                            _ => true,
                        })
                })
                .count()
        };
        let now = self.writer_now();
        match self.with_session(now, |session| {
            Ok(count_in(session.directory().lock_directory().db()))
        }) {
            Some(Ok(count)) => count,
            _ => count_in(self.directory.db()),
        }
    }

    pub fn create_workspace_custom_property(&mut self, name: &str, kind: &str) -> Option<String> {
        self.create_workspace_property(name, kind, false)
    }

    pub(crate) fn create_workspace_property_before(
        &mut self,
        name: &str,
        kind: &str,
    ) -> Option<String> {
        self.create_workspace_property(name, kind, true)
    }

    fn create_workspace_property(
        &mut self,
        name: &str,
        kind: &str,
        before: bool,
    ) -> Option<String> {
        if self.is_readonly_sqlite() {
            return None;
        }
        let now = self.writer_now();
        let (id, table_sync) = match self.with_session(now, |session| {
            let id = if before {
                session.create_workspace_property_before(name, kind, now)?
            } else {
                session.create_custom_property(name, kind, now)?
            };
            let sync = session
                .directory()
                .lock_directory()
                .db()
                .db_table(WorkspaceDbTableName::DocCustomPropertyInfo)
                .and_then(|t| t.encode_update_v1().ok());
            Ok((id, sync))
        }) {
            Some(Ok((id, sync))) => (id, sync),
            Some(Err(_)) => return None,
            None => {
                let db = self.directory.db_mut();
                let created = if before {
                    WorkspaceSession::create_workspace_property_before_in(db, name, kind)
                } else {
                    WorkspaceSession::create_custom_property_in(db, name, kind)
                };
                let id = created.ok().flatten().map(|(id, _)| id);
                (id, None)
            }
        };
        if let Some(bytes) = table_sync {
            let _ = self
                .directory
                .db_mut()
                .load_db_table(WorkspaceDbTableName::DocCustomPropertyInfo, &bytes);
        }
        if id.is_some() {
            self.touch_meta();
        }
        id
    }

    pub fn edit_workspace_custom_property(
        &mut self,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let needs_system_row = |db: &WorkspaceDb| {
            name.is_none()
                && (show.is_some() || delete)
                && db
                    .db_table(PROPERTY_DEFINITIONS)
                    .is_none_or(|table| table.get_raw_row(id).is_none())
        };
        let now = self.writer_now();
        let (changed, table_sync) = match self.with_session(now, |session| {
            let initial = needs_system_row(session.directory().lock_directory().db());
            let changed = if initial {
                let diff = insert_system_property(
                    session.directory().lock_directory().db_mut(),
                    id,
                    show,
                    delete,
                )?;
                if let Some(diff) = diff {
                    session.queue_doc_update(&PROPERTY_DEFINITIONS.local_doc_id(), diff, now)?;
                    true
                } else {
                    false
                }
            } else {
                session.edit_custom_property(id, name, show, delete, now)?
            };
            let sync = session
                .directory()
                .lock_directory()
                .db()
                .db_table(PROPERTY_DEFINITIONS)
                .and_then(|table| table.encode_update_v1().ok());
            Ok((changed, sync))
        }) {
            Some(Ok(result)) => result,
            Some(Err(_)) => return false,
            None => {
                let db = self.directory.db_mut();
                let change = if needs_system_row(db) {
                    insert_system_property(db, id, show, delete)
                } else {
                    WorkspaceSession::edit_custom_property_in(db, id, name, show, delete)
                };
                (change.is_ok_and(|diff| diff.is_some()), None)
            }
        };
        if let Some(bytes) = table_sync {
            let _ = self
                .directory
                .db_mut()
                .load_db_table(PROPERTY_DEFINITIONS, &bytes);
        }
        if changed {
            self.touch_meta();
        }
        changed
    }

    pub fn doc_is_template(&self, doc_id: &str) -> bool {
        self.doc_metadata_field(doc_id, "isTemplate")
            .and_then(|value| value.as_bool())
            == Some(true)
    }

    pub(crate) fn doc_created_by(&self, doc_id: &str) -> Option<String> {
        self.doc_metadata_field(doc_id, "createdBy")?
            .as_str()
            .map(str::to_owned)
    }

    pub(crate) fn set_member_labels(
        &mut self,
        labels: impl IntoIterator<Item = (String, String)>,
    ) -> bool {
        let mut changed = false;
        for (id, label) in labels {
            if self.derived.member_labels.get(&id) != Some(&label) {
                self.derived.member_labels.insert(id, label);
                changed = true;
            }
        }
        if changed {
            self.touch_meta();
        }
        changed
    }

    pub(crate) fn clear_member_labels(&mut self) -> bool {
        if self.derived.member_labels.is_empty() {
            return false;
        }
        self.derived.member_labels.clear();
        self.touch_meta();
        true
    }

    pub(crate) fn member_display_name(&self, user_id: &str) -> Option<&str> {
        self.derived.member_labels.get(user_id).map(String::as_str)
    }

    pub(crate) fn member_labels(&self) -> impl Iterator<Item = (&str, &str)> {
        self.derived
            .member_labels
            .iter()
            .map(|(id, label)| (id.as_str(), label.as_str()))
    }

    pub(crate) fn doc_author_label(
        &self,
        doc_id: &str,
        copy: &'static crate::i18n::PageHeaderStrings,
    ) -> Option<&str> {
        if self.active_workspace().kind == super::WorkspaceKind::Local {
            Some(copy.local_user)
        } else {
            self.member_display_name(&self.doc_created_by(doc_id)?)
        }
    }

    fn doc_metadata_field(&self, doc_id: &str, key: &str) -> Option<JsonValue> {
        let read = |db: &WorkspaceDb| {
            db.db_table(DOC_PROPERTIES)?
                .get_raw_row(doc_id)?
                .get(key)
                .cloned()
        };
        self.try_read_connected_property_db(read)
            .unwrap_or_else(|| read(self.directory.db()))
    }

    /// Returns the persisted `db$docProperties.edgelessColorTheme` for `doc_id`, if set.
    pub fn doc_edgeless_color_theme(&self, doc_id: &str) -> Option<String> {
        self.doc_metadata_field(doc_id, "edgelessColorTheme")?
            .as_str()
            .map(str::to_owned)
    }

    /// Writes `db$docProperties.edgelessColorTheme` for `doc_id` (`"dark"`, `"light"`, or `"system"`).
    pub fn set_doc_edgeless_color_theme(&mut self, doc_id: &str, theme: &str) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        if self.is_readonly_sqlite()
            || entry.meta.trashed
            || self.doc_edgeless_color_theme(doc_id).as_deref() == Some(theme)
        {
            return false;
        }
        let default_mode = entry.meta.default_mode;
        self.patch_doc_property_field(doc_id, "edgelessColorTheme", json!(theme), default_mode)
    }

    /// Ensure `db$docProperties.journal` stores `date` for `doc_id` (and never marks it as a
    /// template), writing only when missing or different.
    pub(crate) fn ensure_doc_journal_property(&mut self, doc_id: &str, date: &str) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        if self.is_readonly_sqlite() || entry.meta.trashed {
            return false;
        }
        let existing = self
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(doc_id))
            .and_then(|row| {
                row.get("journal")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
            });
        if existing.as_deref() == Some(date) {
            return false;
        }
        let default_mode = entry.meta.default_mode;
        self.patch_doc_property_field(doc_id, "journal", json!(date), default_mode)
    }

    pub fn set_doc_is_template(&mut self, doc_id: &str, is_template: bool) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        if self.is_readonly_sqlite()
            || entry.meta.trashed
            || self.doc_is_template(doc_id) == is_template
        {
            return false;
        }
        let default_mode = entry.meta.default_mode;
        self.patch_doc_property_field(doc_id, "isTemplate", json!(is_template), default_mode)
    }

    fn patch_doc_property_field(
        &mut self,
        doc_id: &str,
        key: &str,
        value: JsonValue,
        default_mode: DocMode,
    ) -> bool {
        let now = self.writer_now();
        let session_sync = self.with_session(now, |session| {
            let diff = {
                let mut dir = session.directory().lock_directory();
                patch_local_property(dir.db_mut(), doc_id, key, value.clone(), default_mode)?
            };
            if let Some(bytes) = diff {
                let table_doc_id = DOC_PROPERTIES.local_doc_id();
                let _ = session.queue_doc_update(&table_doc_id, bytes.clone(), now);
                session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                    doc_id: table_doc_id,
                    update: bytes,
                }]);
            }
            Ok(session
                .directory()
                .lock_directory()
                .db()
                .db_table(DOC_PROPERTIES)
                .and_then(|t| t.encode_update_v1().ok()))
        });
        match session_sync {
            Some(Ok(Some(bytes))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_db_table(DOC_PROPERTIES, &bytes);
            }
            Some(Ok(None)) => {}
            Some(Err(_)) => return false,
            None => {
                if patch_local_property(self.directory.db_mut(), doc_id, key, value, default_mode)
                    .is_err()
                {
                    return false;
                }
            }
        }
        self.touch_meta();
        true
    }

    pub fn template_docs(&self) -> Vec<&DesktopDocMeta> {
        let mut docs: Vec<_> = self
            .docs
            .values()
            .filter(|entry| !entry.meta.trashed && self.doc_is_template(&entry.meta.id))
            .map(|entry| &entry.meta)
            .collect();
        docs.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        docs
    }

    pub fn template_settings(&self) -> TemplateDocSettings {
        self.directory
            .db()
            .userdata_table(UserdataTableName::Settings)
            .and_then(|table| {
                table
                    .get_row::<SettingsRow>(TEMPLATE_DOC_SETTING_KEY)
                    .ok()
                    .flatten()
            })
            .and_then(|row| serde_json::from_value::<TemplateDocSettings>(row.value).ok())
            .unwrap_or_default()
    }

    pub fn set_template_settings(&mut self, settings: TemplateDocSettings) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        if self.template_settings() == settings {
            return false;
        }
        let Ok(value) = serde_json::to_value(&settings) else {
            return false;
        };
        let row = SettingsRow {
            key: TEMPLATE_DOC_SETTING_KEY.to_owned(),
            value,
        };
        let now = self.writer_now();
        let session_sync = self.with_session(now, |session| {
            let (doc_id, diff, full) = {
                let mut dir = session.directory().lock_directory();
                let db = dir.db_mut();
                let doc_id = UserdataTableName::Settings.local_doc_id(db.user_id());
                let diff = db
                    .upsert_userdata_row(UserdataTableName::Settings, &row)
                    .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
                let _ = db.drain_pending_updates();
                let full = db
                    .userdata_table(UserdataTableName::Settings)
                    .and_then(|t| t.encode_update_v1().ok());
                (doc_id, diff, full)
            };
            if !diff.is_empty() && diff != [0, 0] {
                let _ = session.queue_doc_update(&doc_id, diff.clone(), now);
                session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                    doc_id,
                    update: diff,
                }]);
            }
            Ok(full)
        });
        match session_sync {
            Some(Ok(Some(bytes))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_userdata_table(UserdataTableName::Settings, &bytes);
            }
            Some(Ok(None)) => {}
            Some(Err(_)) => return false,
            None => {
                if self
                    .directory
                    .db_mut()
                    .upsert_userdata_row(UserdataTableName::Settings, &row)
                    .is_err()
                {
                    return false;
                }
            }
        }
        self.touch_meta();
        true
    }

    pub fn set_custom_property_value(&mut self, doc_id: &str, id: &str, value: &str) -> bool {
        self.write_custom_property(
            doc_id,
            |session, now| session.set_custom_property_value(doc_id, id, value, now),
            |db| WorkspaceSession::set_custom_property_value_in(db, doc_id, id, value),
        )
    }

    fn write_custom_property(
        &mut self,
        doc_id: &str,
        connected: impl FnOnce(&mut WorkspaceSession, i64) -> ClientResult<bool>,
        local: impl FnOnce(&mut WorkspaceDb) -> ClientResult<Option<Vec<u8>>>,
    ) -> bool {
        if !self.can_edit_custom_properties(doc_id) {
            return false;
        }
        let now = self.writer_now();
        let changed = match self.with_session(now, |session| connected(session, now)) {
            Some(result) => result.unwrap_or(false),
            None => local(self.directory.db_mut()).ok().flatten().is_some(),
        };
        if changed {
            self.touch_meta();
        }
        changed
    }

    fn can_edit_custom_properties(&self, doc_id: &str) -> bool {
        !self.is_readonly_sqlite()
            && self
                .get_doc(doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
    }

    pub fn effective_page_full_width(&self, doc_id: &str) -> bool {
        self.get_doc(doc_id)
            .and_then(|entry| entry.meta.page_width)
            .map_or(self.default_full_width, |width| width == PageWidth::Full)
    }

    pub fn set_doc_page_width(&mut self, doc_id: &str, width: PageWidth) -> bool {
        self.set_display_property(
            doc_id,
            "pageWidth",
            width.as_wire(),
            |meta| meta.page_width == Some(width),
            |meta| meta.page_width = Some(width),
            |session, now| session.set_doc_page_width(doc_id, width.as_wire(), now),
        )
    }

    pub fn set_doc_default_mode(&mut self, doc_id: &str, mode: DocMode) -> bool {
        self.set_display_property(
            doc_id,
            "primaryMode",
            mode.as_str(),
            |meta| meta.default_mode == mode,
            |meta| meta.default_mode = mode,
            |session, now| session.set_doc_primary_mode(doc_id, mode.as_str(), now),
        )
    }

    fn set_display_property(
        &mut self,
        doc_id: &str,
        field: &str,
        value: &str,
        unchanged: impl FnOnce(&DesktopDocMeta) -> bool,
        project: impl FnOnce(&mut DesktopDocMeta),
        write: impl FnOnce(&mut WorkspaceSession, i64) -> ClientResult<bool>,
    ) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        if self.is_readonly_sqlite() || entry.meta.trashed || unchanged(&entry.meta) {
            return false;
        }
        let default_mode = entry.meta.default_mode;
        let now = self.writer_now();
        if let Some(result) = self.with_session(now, |session| write(session, now)) {
            if result.is_err() {
                return false;
            }
        } else if patch_local_property(
            self.directory.db_mut(),
            doc_id,
            field,
            json!(value),
            default_mode,
        )
        .is_err()
        {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        project(&mut entry.meta);
        self.touch_meta();
        true
    }
}

fn patch_local_property(
    db: &mut WorkspaceDb,
    doc_id: &str,
    field: &str,
    value: JsonValue,
    default_mode: DocMode,
) -> ClientResult<Option<Vec<u8>>> {
    let fields = [(field, Some(value.clone()))];
    if let Some(diff) = db.patch_db_row_fields(DOC_PROPERTIES, doc_id, &fields)? {
        return Ok(Some(diff));
    }
    if db.has_db_row_entry(DOC_PROPERTIES, doc_id)? {
        return Ok(None);
    }
    let mut row = json!({"id": doc_id, "primaryMode": default_mode.as_str()});
    row[field] = value;
    Ok(Some(db.upsert_db_row(DOC_PROPERTIES, &row)?))
}

pub(crate) type CustomRows = Rc<[(DocCustomPropertyInfoRow, String)]>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CustomRowsKey {
    workspace: usize,
    connected: bool,
    meta_rev: u64,
    definitions: Option<u64>,
    values: Option<u64>,
}

/// Custom property rows of one document, read without blocking the workspace writer and kept until
/// a revision they depend on changes.
#[derive(Default)]
pub(crate) struct CustomPropertyRowsCache {
    doc: String,
    rows: Option<(CustomRowsKey, CustomRows)>,
    pub(crate) builds: u64,
}

impl CustomPropertyRowsCache {
    /// Resolve custom property rows for `doc` without waiting for an active session writer.
    /// Returns `(rows, settled)` where `settled` is `false` when the writer currently holds the
    /// session directory lock.
    pub(crate) fn resolve(&mut self, store: &DesktopDocStore, doc: &str) -> (CustomRows, bool) {
        if self.doc != doc {
            self.doc = doc.to_owned();
            self.rows = None;
        }
        let workspace = store.active_workspace_idx;
        let connected = store.saves_active_workspace();
        let meta_rev = store.derived.meta_rev;
        let key = |db: &WorkspaceDb| CustomRowsKey {
            workspace,
            connected,
            meta_rev,
            definitions: table_revision(db, WorkspaceDbTableName::DocCustomPropertyInfo),
            values: table_revision(db, WorkspaceDbTableName::DocProperties),
        };
        if !connected {
            let db = store.directory.db();
            let rows =
                self.resolve_rows(key(db), || WorkspaceSession::custom_property_rows(db, doc));
            return (rows, true);
        }
        // Read the key and rows under the same lock. A writer can change both tables.
        if let Some(rows) = store.try_read_connected_property_db(|db| {
            self.resolve_rows(key(db), || WorkspaceSession::custom_property_rows(db, doc))
        }) {
            return (rows, true);
        }
        // `self.rows` was cleared above if the document changed.
        let rows = self
            .rows
            .as_ref()
            .filter(|(cached, _)| cached.workspace == workspace && cached.connected)
            .map_or_else(|| Rc::from([]), |(_, rows)| Rc::clone(rows));
        (rows, false)
    }

    fn resolve_rows(
        &mut self,
        key: CustomRowsKey,
        read: impl FnOnce() -> Vec<(DocCustomPropertyInfoRow, String)>,
    ) -> CustomRows {
        if let Some((cached, rows)) = &self.rows
            && key == *cached
        {
            return Rc::clone(rows);
        }
        let rows: CustomRows = read().into();
        self.builds += 1;
        self.rows = Some((key, Rc::clone(&rows)));
        rows
    }
}

fn table_revision(db: &WorkspaceDb, table: WorkspaceDbTableName) -> Option<u64> {
    db.db_table(table).map(YjsTableDoc::revision)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, doc_store::LocalUpdates, editor_host::tests::open_test_shell};

    #[test]
    fn connected_display_properties_skip_repeat_writes_and_reopen_with_favorite() {
        const NOW: i64 = 1_764_301_000;
        const DOC: &str = "doc-arch";
        let storage = Rc::new(LocalUpdates::default());
        let open = || {
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-02", NOW)
                .expect("workspace")
        };
        let (state, sessions) = open();
        let (platform, app, handle, _) = open_test_shell(state, 1280, 800);
        let favorite = app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, storage.clone(), NOW, cx);
                    let store = &mut shell.state.store;
                    let favorite = !store.get_doc(DOC).unwrap().meta.is_favorite;
                    assert_eq!(store.toggle_favorite(DOC), favorite);
                    assert!(store.set_doc_page_width(DOC, PageWidth::Full));
                    assert!(store.set_doc_default_mode(DOC, DocMode::Edgeless));
                    let pending = |store: &mut DesktopDocStore| {
                        store
                            .with_session(NOW, |session| Ok(session.pending_persist_count()))
                            .unwrap()
                            .unwrap()
                    };
                    let count = pending(store);
                    assert!(!store.set_doc_page_width(DOC, PageWidth::Full));
                    assert!(!store.set_doc_default_mode(DOC, DocMode::Edgeless));
                    assert_eq!(pending(store), count);
                    shell.flush_persistence();
                    favorite
                })
                .unwrap()
        });
        platform.run_until_parked();
        let (loaded, _) = open();
        let meta = &loaded.store.get_doc(DOC).unwrap().meta;
        assert_eq!(meta.page_width, Some(PageWidth::Full));
        assert_eq!(meta.default_mode, DocMode::Edgeless);
        assert_eq!(meta.is_favorite, favorite);
    }

    #[test]
    fn workspace_properties_preserve_visibility_values_and_tombstones_across_local_reopen() {
        const NOW: i64 = 1_764_301_000;
        const DOC: &str = "doc-arch";
        const CASES: [(&str, &str); 4] = [
            ("text", "状态"),
            ("number", "0.25"),
            ("checkbox", "false"),
            ("date", "2024-02-29"),
        ];
        let edit = |store: &mut DesktopDocStore| {
            assert!(!store.edit_workspace_custom_property(
                "tags",
                None,
                Some("always-show"),
                false
            ));
            assert!(store.edit_workspace_custom_property(
                "tags",
                None,
                Some("hide-when-empty"),
                false
            ));
            assert!(!store.edit_workspace_custom_property(
                "tags",
                None,
                Some("hide-when-empty"),
                false
            ));
            let ids = CASES.map(|(kind, value)| {
                let id = store
                    .create_custom_property(DOC, kind, kind)
                    .expect("new property");
                assert!(store.set_custom_property_value(DOC, &id, value));
                assert!(!store.set_custom_property_value(DOC, &id, value));
                id
            });
            assert!(store.edit_custom_property(
                DOC,
                &ids[0],
                Some("Status"),
                Some("always-hide"),
                false
            ));
            assert!(!store.edit_custom_property(
                DOC,
                &ids[0],
                Some("Status"),
                Some("always-hide"),
                false
            ));
            assert!(store.edit_custom_property(DOC, &ids[3], None, None, true));
            assert!(!store.edit_custom_property(DOC, &ids[3], None, None, true));
            assert!(!store.set_custom_property_value(DOC, &ids[3], "2025-12-04"));
            ids
        };
        let verify = |store: &mut DesktopDocStore, ids: &[String; 4]| {
            let mut rows = store.custom_property_rows(DOC);
            let builtin = rows
                .iter()
                .position(|(row, _)| row.id == "tags")
                .expect("tags");
            let (builtin, _) = rows.remove(builtin);
            assert_eq!(builtin.property_type, "tags");
            assert_eq!(builtin.index.as_deref(), Some("a0000001"));
            assert_eq!(builtin.show.as_deref(), Some("hide-when-empty"));
            assert_eq!(rows.len(), 4);
            for (((row, value), id), (kind, expected)) in rows.iter().zip(ids).zip(CASES) {
                assert_eq!(&row.id, id);
                assert_eq!(row.property_type, kind);
                assert_eq!(value, expected);
            }
            assert_eq!(rows[0].0.name.as_deref(), Some("Status"));
            assert_eq!(rows[0].0.show.as_deref(), Some("always-hide"));
            assert_eq!(rows[3].0.is_deleted, Some(true));
            assert_eq!(rows[3].0.additional_data, Some(json!({})));
            let values = store
                .directory
                .db()
                .db_table(DOC_PROPERTIES)
                .unwrap()
                .get_raw_row(DOC)
                .unwrap();
            for (id, (_, expected)) in ids.iter().zip(CASES) {
                assert_eq!(values.get(format!("custom:{id}")), Some(&json!(expected)));
                assert_eq!(values.get(id), None);
            }
        };

        let mut offline = DesktopDocStore::seed_showcase("2026-12-02");
        let ids = edit(&mut offline);
        verify(&mut offline, &ids);

        let storage = Rc::new(LocalUpdates::default());
        let open = || {
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-02", NOW)
                .expect("workspace")
        };
        let (state, sessions) = open();
        let (platform, app, handle, _) = open_test_shell(state, 1280, 800);
        let ids = app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, storage.clone(), NOW, cx);
                    let store = &mut shell.state.store;
                    let ids = edit(store);
                    let pending = |store: &mut DesktopDocStore| {
                        store
                            .with_session(NOW, |session| Ok(session.pending_persist_count()))
                            .unwrap()
                            .unwrap()
                    };
                    let count = pending(store);
                    assert!(!store.set_custom_property_value(DOC, &ids[0], CASES[0].1));
                    assert_eq!(pending(store), count);
                    shell.flush_persistence();
                    ids
                })
                .unwrap()
        });
        platform.run_until_parked();
        let (mut reopened, _) = open();
        verify(&mut reopened.store, &ids);
    }

    #[test]
    fn template_flags_workspace_property_management_and_backup_export_work_end_to_end() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        assert!(!store.doc_is_template("doc-arch"));
        assert!(store.set_doc_is_template("doc-arch", true));
        assert!(store.doc_is_template("doc-arch"));
        let templates = store.template_docs();
        assert!(templates.iter().any(|doc| doc.id == "doc-arch"));

        let next_settings = TemplateDocSettings {
            enable_page_template: true,
            page_template_id: Some("doc-arch".into()),
            journal_template_id: Some("doc-arch".into()),
        };
        assert!(store.set_template_settings(next_settings.clone()));
        assert_eq!(store.template_settings(), next_settings);

        let prop_id = store
            .create_workspace_custom_property("Review Status", "text")
            .expect("create custom property");
        assert!(store.set_custom_property_value("doc-sync", &prop_id, "Approved"));
        assert_eq!(store.workspace_property_doc_count(&prop_id), 1);
        assert!(store.edit_workspace_custom_property(
            &prop_id,
            Some("Audit State"),
            Some("hide-when-empty"),
            false,
        ));
        let listed = store.workspace_custom_properties();
        let entry = listed.iter().find(|row| row.id == prop_id).expect("listed");
        assert_eq!(entry.name.as_deref(), Some("Audit State"));
        assert_eq!(entry.show.as_deref(), Some("hide-when-empty"));
        assert!(store.edit_workspace_custom_property(&prop_id, None, None, true));
        assert!(
            store
                .workspace_custom_properties()
                .iter()
                .all(|row| row.id != prop_id)
        );

        let (space_id, _ws_name, updates) = store.export_workspace_updates().expect("updates");
        let update_ids: std::collections::BTreeSet<String> =
            updates.iter().map(|(id, _)| id.clone()).collect();
        assert!(update_ids.contains(&space_id));
        assert!(update_ids.contains("db$docCustomPropertyInfo"));
        assert!(update_ids.contains("db$docProperties"));
        for doc_id in store.docs.keys() {
            assert!(update_ids.contains(doc_id), "missing doc {doc_id}");
        }

        let backup = store
            .export_workspace_backup(10_000)
            .expect("sqlite backup");
        assert!(backup.filename.ends_with(".affine"));
        assert!(!backup.bytes.is_empty());
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path = std::env::temp_dir().join(format!("affine-verify-{nonce:x}.affine"));
        std::fs::write(&path, &backup.bytes).expect("write sqlite backup");
        let (reopened, _) =
            crate::sqlite_loader::open_sqlite_workspace(path.clone()).expect("open sqlite backup");
        assert_eq!(reopened.active_workspace().id, space_id);
        assert!(reopened.doc_is_template("doc-arch"));
        let settings_doc_id =
            UserdataTableName::Settings.local_doc_id(store.directory.db().user_id());
        assert!(update_ids.contains(&settings_doc_id));
        let settings_bytes = reopened
            .sqlite_backing
            .as_ref()
            .expect("sqlite backing")
            .load_doc_update(&settings_doc_id)
            .expect("load settings doc")
            .expect("settings snapshot bytes");
        let mut check_db = WorkspaceDb::new(space_id, store.directory.db().user_id(), 99);
        check_db
            .load_userdata_table(UserdataTableName::Settings, &settings_bytes)
            .expect("decode userdata settings table");
        let saved_row = check_db
            .userdata_table(UserdataTableName::Settings)
            .expect("settings table")
            .get_row::<SettingsRow>(TEMPLATE_DOC_SETTING_KEY)
            .expect("read settings row")
            .expect("template settings row");
        let saved_settings: TemplateDocSettings =
            serde_json::from_value(saved_row.value).expect("decode template settings");
        assert_eq!(saved_settings, next_settings);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sqlite_backup_preserves_blobs_settings_and_queues_crdt_sync() {
        const NOW: i64 = 1_764_350_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let space_id = store.active_workspace().id.clone();
        let user_id = store.directory.db().user_id().to_owned();
        let root_bytes = store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .expect("encode root");
        let cid = blocksuite_playground_doc::try_random_client_id().expect("client id");
        let db = WorkspaceDb::from_root_update_v1(&space_id, &user_id, cid, &root_bytes, &[])
            .expect("workspace db");
        let session = affine_client::WorkspaceSession::from_workspace_db(
            db,
            cid,
            affine_client::HostKind::Native,
            "https://app.affine.pro",
            "https://app.affine.pro",
            NOW,
        )
        .expect("connected sync session");
        store.bind_writer(crate::doc_store::SessionWriter::new(
            space_id,
            std::sync::Arc::new(std::sync::Mutex::new(session)),
            Default::default(),
            NOW,
        ));

        assert!(store.set_doc_is_template("doc-arch", true));
        let next_settings = TemplateDocSettings {
            enable_page_template: true,
            page_template_id: Some("doc-arch".into()),
            journal_template_id: Some("doc-arch".into()),
        };
        assert!(store.set_template_settings(next_settings.clone()));
        store
            .with_session(NOW, |session| {
                let props_doc = DOC_PROPERTIES.local_doc_id();
                let settings_doc = UserdataTableName::Settings.local_doc_id(&user_id);
                assert!(
                    session.doc_sync().has_pending_push(&props_doc),
                    "set_doc_is_template must enqueue CRDT sync update"
                );
                assert!(
                    session.doc_sync().has_pending_push(&settings_doc),
                    "set_template_settings must enqueue CRDT sync update"
                );
                Ok(())
            })
            .expect("with_session")
            .expect("sync assertions");

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let next_settings = TemplateDocSettings {
            enable_page_template: true,
            page_template_id: Some("doc-arch".into()),
            journal_template_id: Some("doc-arch".into()),
        };
        assert!(store.set_doc_is_template("doc-arch", true));
        assert!(store.set_template_settings(next_settings.clone()));

        let image_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 1, 2, 3, 4];
        let attach_bytes = b"attachment-payload-v1".to_vec();
        let blobs = std::collections::BTreeMap::from([
            ("blob-image-1".to_owned(), image_bytes.clone()),
            ("blob-file-2".to_owned(), attach_bytes.clone()),
        ]);
        let backup1 = store
            .export_workspace_backup_with_blobs(&blobs, 10_000)
            .expect("first export with blobs");

        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path1 = std::env::temp_dir().join(format!("affine-rt1-{nonce:x}.affine"));
        let path2 = std::env::temp_dir().join(format!("affine-rt2-{nonce:x}.affine"));
        std::fs::write(&path1, &backup1.bytes).expect("write backup 1");

        let (mut reopened1, _) =
            crate::sqlite_loader::open_sqlite_workspace(path1.clone()).expect("open 1");
        assert_eq!(reopened1.template_settings(), next_settings);
        let loaded_blobs1: std::collections::BTreeMap<String, Vec<u8>> = reopened1
            .sqlite_backing
            .as_ref()
            .expect("backing 1")
            .load_all_blobs()
            .expect("load blobs 1")
            .into_iter()
            .map(|(k, _, data)| (k, data))
            .collect();
        assert_eq!(loaded_blobs1.get("blob-image-1"), Some(&image_bytes));
        assert_eq!(loaded_blobs1.get("blob-file-2"), Some(&attach_bytes));

        let backup2 = reopened1
            .export_workspace_backup(20_000)
            .expect("second export from sqlite");
        std::fs::write(&path2, &backup2.bytes).expect("write backup 2");
        let (reopened2, _) =
            crate::sqlite_loader::open_sqlite_workspace(path2.clone()).expect("open 2");
        assert_eq!(reopened2.template_settings(), next_settings);
        let loaded_blobs2: std::collections::BTreeMap<String, Vec<u8>> = reopened2
            .sqlite_backing
            .as_ref()
            .expect("backing 2")
            .load_all_blobs()
            .expect("load blobs 2")
            .into_iter()
            .map(|(k, _, data)| (k, data))
            .collect();
        assert_eq!(loaded_blobs2.get("blob-image-1"), Some(&image_bytes));
        assert_eq!(loaded_blobs2.get("blob-file-2"), Some(&attach_bytes));

        let _ = std::fs::remove_file(path1);
        let _ = std::fs::remove_file(path2);
    }

    #[test]
    fn backup_exports_unhydrated_session_subdoc_with_original_id_and_body() {
        use affine_store::sqlite::SqliteDocStorage;
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        const NOW: i64 = 1_764_360_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let space_id = store.active_workspace().id.clone();
        let user_id = store.directory.db().user_id().to_owned();
        let root_bytes = store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .expect("encode root");
        let cid = blocksuite_playground_doc::try_random_client_id().expect("client id");
        let db = WorkspaceDb::from_root_update_v1(&space_id, &user_id, cid, &root_bytes, &[])
            .expect("workspace db");
        let mut session = affine_client::WorkspaceSession::from_local_workspace_db(
            db,
            cid,
            affine_client::HostKind::Web,
            NOW,
        )
        .expect("local session");

        let subdoc_id = "subdoc-unhydrated-42";
        let mut subdoc = PageDocSession::new(subdoc_id, cid).expect("subdoc");
        subdoc
            .add_block(
                "sub-root",
                BlockSpec::Page {
                    title: "Hidden Subdoc".into(),
                },
                None,
                None,
                10,
            )
            .expect("root");
        subdoc
            .add_block(
                "sub-note",
                BlockSpec::Note { xywh: None },
                Some("sub-root"),
                None,
                11,
            )
            .expect("note");
        subdoc
            .add_block(
                "sub-para",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Hidden subdoc body".into(),
                },
                Some("sub-note"),
                None,
                12,
            )
            .expect("para");
        session.register_loaded_doc(subdoc_id, subdoc);
        assert!(store.get_doc(subdoc_id).is_none());

        store.bind_writer(crate::doc_store::SessionWriter::new(
            space_id,
            std::sync::Arc::new(std::sync::Mutex::new(session)),
            Default::default(),
            NOW,
        ));
        assert!(store.sqlite_backing.is_none());

        let backup = store
            .export_workspace_backup(NOW + 1_000)
            .expect("backup export");
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path = std::env::temp_dir().join(format!("affine-subdoc-rt-{nonce:x}.affine"));
        std::fs::write(&path, &backup.bytes).expect("write backup");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let raw_bin = rt
            .block_on(async {
                let storage = SqliteDocStorage::new(path.to_string_lossy().into_owned());
                storage.connect().await?;
                let rec = storage.get_doc_snapshot(subdoc_id).await?;
                storage.close().await;
                Ok::<_, anyhow::Error>(rec.map(|r| r.bin))
            })
            .expect("read sqlite")
            .expect("unhydrated subdoc snapshot missing in backup");
        let _ = std::fs::remove_file(&path);

        let mut restored = PageDocSession::new(subdoc_id, cid + 1).expect("restore");
        restored.apply_remote_update_v1(&raw_bin).expect("apply v1");
        let snap = restored.read_page_snapshot().expect("snapshot");
        let root = snap.root.as_ref().expect("root");
        assert!(
            root.children
                .iter()
                .flat_map(|c| c.walk())
                .any(|node| matches!(&node.content, BlockContent::Paragraph { text, .. } if text.plain == "Hidden subdoc body")),
            "restored subdoc must keep full body"
        );
    }

    #[test]
    fn sqlite_reexport_preserves_snapshot_only_multiuser_userdata_settings_records() {
        use affine_store::sqlite::{DocRecord, SqliteDocStorage, millis_to_naive_utc};

        let store = DesktopDocStore::seed_showcase("2026-12-02");
        let space_id = store.active_workspace().id.clone();
        let root_bin = store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .expect("encode root");

        let cid = blocksuite_playground_doc::try_random_client_id().expect("cid");
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let path1 = std::env::temp_dir().join(format!("affine-snap-src-{nonce:x}.affine"));
        let path2 = std::env::temp_dir().join(format!("affine-snap-re-{nonce:x}.affine"));
        let alice_doc_id = "userdata$u-alice$settings";
        let bob_doc_id = "userdata$u-bob$settings";
        let alice_bin = {
            let mut db =
                WorkspaceDb::from_root_update_v1(&space_id, "u-alice", cid, &root_bin, &[])
                    .expect("db");
            db.upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: TEMPLATE_DOC_SETTING_KEY.to_owned(),
                    value: serde_json::json!({ "enablePageTemplate": true }),
                },
            )
            .expect("upsert alice settings");
            let doc = db
                .userdata_table(UserdataTableName::Settings)
                .expect("alice settings");
            doc.encode_update_v1().expect("encode alice settings")
        };
        let bob_bin = {
            let mut db =
                WorkspaceDb::from_root_update_v1(&space_id, "u-bob", cid + 1, &root_bin, &[])
                    .expect("db");
            db.upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: TEMPLATE_DOC_SETTING_KEY.to_owned(),
                    value: serde_json::json!({ "enablePageTemplate": false }),
                },
            )
            .expect("upsert bob settings");
            let doc = db
                .userdata_table(UserdataTableName::Settings)
                .expect("bob settings");
            doc.encode_update_v1().expect("encode bob settings")
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let timestamp = millis_to_naive_utc(1_764_360_000);
        rt.block_on(async {
            let storage = SqliteDocStorage::new(path1.to_string_lossy().into_owned());
            storage.connect().await?;
            storage.set_space_id(&space_id).await?;
            for (doc_id, bin) in [
                (space_id.as_str(), root_bin.as_slice()),
                (alice_doc_id, alice_bin.as_slice()),
                (bob_doc_id, bob_bin.as_slice()),
            ] {
                storage
                    .set_doc_snapshot(&DocRecord {
                        doc_id: doc_id.to_owned(),
                        bin: bin.to_vec(),
                        timestamp,
                    })
                    .await?;
            }
            assert!(storage.get_doc_clocks(None).await?.is_empty());
            storage.close().await;
            Ok::<_, anyhow::Error>(())
        })
        .expect("seed snapshot-only sqlite");

        let (mut reopened, _) =
            crate::sqlite_loader::open_sqlite_workspace(path1.clone()).expect("open snapshot db");
        let reexport = reopened
            .export_workspace_backup(1_764_360_500)
            .expect("reexport backup");
        std::fs::write(&path2, &reexport.bytes).expect("write reexport");

        let (re_ids, has_alice, has_bob) = rt
            .block_on(async {
                let storage = SqliteDocStorage::new(path2.to_string_lossy().into_owned());
                storage.connect().await?;
                let ids = storage.list_doc_ids().await?;
                let a = storage.get_doc_snapshot(alice_doc_id).await?.is_some();
                let b = storage.get_doc_snapshot(bob_doc_id).await?.is_some();
                storage.close().await;
                Ok::<_, anyhow::Error>((ids, a, b))
            })
            .expect("read reexport");
        assert!(has_alice, "missing {alice_doc_id} in {re_ids:?}");
        assert!(has_bob, "missing {bob_doc_id} in {re_ids:?}");

        let _ = std::fs::remove_file(&path1);
        let _ = std::fs::remove_file(&path2);
    }
}
