//! Document display properties stored in the workspace CRDT.

mod workspace_defs;

use std::{hash::Hash, rc::Rc};

use affine_client::{ClientResult, WorkspaceSession};
use affine_i18n::Key;
use affine_store::{
    directory::DocMode,
    workspace_db::{
        DocCustomPropertyInfoRow, PendingDocUpdate, SettingsRow, UserdataTableName, WorkspaceDb,
        WorkspaceDbTableName, YjsTableDoc,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use ui_i18n::Locale;

use super::{DesktopDocMeta, DesktopDocStore, PageWidth};

const DOC_PROPERTIES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;
const TEMPLATE_DOC_SETTING_KEY: &str = "templateDoc";

pub(crate) const SYSTEM_PROPERTIES: [(&str, &str, &str); 9] = WorkspaceSession::BUILTIN_PROPERTIES;

const PROPERTY_DEFINITIONS: WorkspaceDbTableName = WorkspaceDbTableName::DocCustomPropertyInfo;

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
    pub fn doc_is_template(&self, doc_id: &str) -> bool {
        let read = |db: &WorkspaceDb| {
            db.db_table(DOC_PROPERTIES)
                .and_then(|table| table.get_row_bool(doc_id, "isTemplate"))
                == Some(true)
        };
        self.try_read_connected_property_db(read)
            .unwrap_or_else(|| read(self.directory.db()))
    }

    pub(crate) fn doc_created_by(&self, doc_id: &str) -> Option<String> {
        self.doc_metadata_text(doc_id, "createdBy")
    }

    pub(crate) fn doc_updated_by(&self, doc_id: &str) -> Option<String> {
        self.doc_metadata_text(doc_id, "updatedBy")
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

    /// Keep the member names that the server listed for the cloud workspace `workspace_id`
    /// while it is the active workspace.
    pub(crate) fn set_workspace_member_labels(
        &mut self,
        workspace_id: &str,
        labels: impl IntoIterator<Item = (String, String)>,
    ) -> bool {
        let active = self.active_workspace();
        if active.kind != super::WorkspaceKind::Cloud || active.id != workspace_id {
            return false;
        }
        self.set_member_labels(labels)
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

    /// The published documents of the active workspace that collection filters read: none for
    /// a local workspace, the last list of the server for a cloud one, or `None` before the
    /// server answered.
    pub(crate) fn shared_doc_ids(&self) -> Option<std::collections::BTreeSet<String>> {
        let workspace = self.active_workspace();
        if workspace.kind == super::WorkspaceKind::Local {
            return Some(Default::default());
        }
        let (id, docs) = self.derived.shared_docs.as_ref()?;
        (*id == workspace.id).then(|| docs.clone())
    }

    /// Whether the active workspace publishes `doc_id`: never for a local workspace, the last list
    /// of the server for a cloud one, or `None` before the server answered.
    pub(crate) fn is_doc_shared(&self, doc_id: &str) -> Option<bool> {
        let workspace = self.active_workspace();
        if workspace.kind == super::WorkspaceKind::Local {
            return Some(false);
        }
        let (id, docs) = self.derived.shared_docs.as_ref()?;
        (*id == workspace.id).then(|| docs.contains(doc_id))
    }

    /// Keep the published documents that the server listed for the active cloud workspace
    /// `workspace_id`, and give them to the filters of its collections in memory. The stored
    /// navigation is not read again, so an edit that a connected session holds stays.
    pub(crate) fn set_shared_docs(
        &mut self,
        workspace_id: &str,
        docs: std::collections::BTreeSet<String>,
    ) -> bool {
        let active = self.active_workspace();
        if active.kind != super::WorkspaceKind::Cloud || active.id != workspace_id {
            return false;
        }
        let next = Some((workspace_id.to_owned(), docs));
        if self.derived.shared_docs == next {
            return false;
        }
        self.derived.shared_docs = next;
        self.refresh_shared_filter_scopes();
        self.touch_meta();
        true
    }

    /// Record a publication change of `doc_id` that the server confirmed, while the published
    /// documents of `workspace_id` are known.
    pub(crate) fn set_doc_shared(
        &mut self,
        workspace_id: &str,
        doc_id: &str,
        public: bool,
    ) -> bool {
        let Some((id, docs)) = self.derived.shared_docs.as_ref() else {
            return false;
        };
        if id != workspace_id || docs.contains(doc_id) == public {
            return false;
        }
        let mut docs = docs.clone();
        if public {
            docs.insert(doc_id.to_owned());
        } else {
            docs.remove(doc_id);
        }
        self.set_shared_docs(workspace_id, docs)
    }

    pub(crate) fn doc_author_label(&self, doc_id: &str, locale: Locale) -> Option<&str> {
        if self.active_workspace().kind == super::WorkspaceKind::Local {
            Some(Key::DocPageHeaderLocalUser.t(locale))
        } else {
            self.member_display_name(&self.doc_created_by(doc_id)?)
        }
    }

    /// Hash the template flag, author IDs, and Edgeless theme under one workspace read lock.
    pub(crate) fn hash_doc_properties_meta(
        &self,
        doc_id: &str,
        state: &mut impl std::hash::Hasher,
    ) {
        let read = |db: &WorkspaceDb| {
            let Some(table) = db.db_table(DOC_PROPERTIES) else {
                return (false, None, None, None);
            };
            let is_template = table.get_row_bool(doc_id, "isTemplate") == Some(true);
            let mut created_by = None;
            let mut updated_by = None;
            let mut theme = None;
            table.for_each_selected_row_field(&[doc_id], |_, key, read| match key {
                "createdBy" => created_by = read(),
                "updatedBy" => updated_by = read(),
                "edgelessColorTheme" => theme = read(),
                _ => {}
            });
            (is_template, created_by, updated_by, theme)
        };
        let (is_template, created_by, updated_by, theme) = self
            .try_read_connected_property_db(read)
            .unwrap_or_else(|| read(self.directory.db()));
        (
            is_template,
            created_by.as_deref(),
            updated_by.as_deref(),
            theme.as_deref(),
        )
            .hash(state);
    }

    /// Borrow the template flag, author IDs, and Edgeless theme from a document property row.
    #[cfg(test)]
    pub(crate) fn doc_properties_meta(
        row: Option<&JsonValue>,
    ) -> (bool, Option<&str>, Option<&str>, Option<&str>) {
        let field = |key| row.and_then(|row| row.get(key));
        (
            field("isTemplate").and_then(JsonValue::as_bool) == Some(true),
            field("createdBy").and_then(JsonValue::as_str),
            field("updatedBy").and_then(JsonValue::as_str),
            field("edgelessColorTheme").and_then(JsonValue::as_str),
        )
    }

    fn doc_metadata_text(&self, doc_id: &str, key: &str) -> Option<String> {
        let read = |db: &WorkspaceDb| read_doc_property_text(db, doc_id, key);
        self.try_read_connected_property_db(read)
            .unwrap_or_else(|| read(self.directory.db()))
    }

    /// Returns the persisted `db$docProperties.edgelessColorTheme` for `doc_id`, if set.
    pub fn doc_edgeless_color_theme(&self, doc_id: &str) -> Option<String> {
        self.doc_metadata_text(doc_id, "edgelessColorTheme")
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
        let existing = read_doc_property_text(self.directory.db(), doc_id, "journal");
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
        let local_sv = self
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.encode_state_vector_v1().ok());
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
                .and_then(|table| encode_property_mirror_update(table, local_sv.as_deref())))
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
        let visible_ids: Vec<_> = self
            .docs
            .values()
            .filter(|entry| !entry.meta.trashed)
            .map(|entry| entry.meta.id.as_str())
            .collect();
        let read = |db: &WorkspaceDb| {
            let mut docs = Vec::new();
            if let Some(table) = db.db_table(DOC_PROPERTIES) {
                table.for_each_selected_row_bool(&visible_ids, "isTemplate", |id, is_template| {
                    if is_template && let Some(entry) = self.docs.get(id) {
                        docs.push(&entry.meta);
                    }
                });
            }
            docs
        };
        let docs = self
            .try_read_connected_property_db(read)
            .unwrap_or_else(|| read(self.directory.db()));
        let mut keyed: Vec<(String, &DesktopDocMeta)> = docs
            .into_iter()
            .map(|meta| (meta.title.to_lowercase(), meta))
            .collect();
        affine_client::sort_slice_by(&mut keyed, |a, b| {
            a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id))
        });
        keyed.into_iter().map(|(_, meta)| meta).collect()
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
        let local_db = self.directory.db();
        let local_user_id = local_db.user_id().to_owned();
        let local_sv = local_db
            .userdata_table(UserdataTableName::Settings)
            .and_then(|table| table.encode_state_vector_v1().ok());
        let session_sync = self.with_session(now, |session| {
            let (doc_id, diff, pending) = {
                let mut dir = session.directory().lock_directory();
                let db = dir.db_mut();
                let doc_id = UserdataTableName::Settings.local_doc_id(db.user_id());
                let diff = db
                    .upsert_userdata_row(UserdataTableName::Settings, &row)
                    .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
                let pending = db.drain_pending_updates();
                (doc_id, diff, pending)
            };
            let mut to_persist = pending;
            if !diff.is_empty()
                && diff != [0, 0]
                && !to_persist
                    .iter()
                    .any(|u| u.doc_id == doc_id && u.update == diff)
            {
                to_persist.push(PendingDocUpdate {
                    doc_id,
                    update: diff,
                });
            }
            for upd in &to_persist {
                if !upd.update.is_empty() && upd.update != [0, 0] {
                    let _ = session.queue_doc_update(&upd.doc_id, upd.update.clone(), now);
                }
            }
            if !to_persist.is_empty() {
                session.enqueue_pending_persist_updates(to_persist);
            }
            let dir = session.directory().lock_directory();
            let db = dir.db();
            let mirror_sv = local_sv
                .as_deref()
                .filter(|_| local_user_id == db.user_id());
            Ok(db
                .userdata_table(UserdataTableName::Settings)
                .and_then(|table| encode_property_mirror_update(table, mirror_sv)))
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

fn read_doc_property_text(db: &WorkspaceDb, doc_id: &str, key: &str) -> Option<String> {
    let table = db.db_table(DOC_PROPERTIES)?;
    let mut text = None;
    table.for_each_selected_row_field(&[doc_id], |_, field, read| {
        if field == key {
            text = read();
        }
    });
    text
}

pub(super) fn encode_property_mirror_update(
    table: &YjsTableDoc,
    local_sv: Option<&[u8]>,
) -> Option<Vec<u8>> {
    local_sv
        .and_then(|sv| table.encode_diff_v1(sv).ok())
        .or_else(|| table.encode_update_v1().ok())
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
    fn connected_property_and_settings_writes_fill_mirror_gaps_and_deletions() {
        const NOW: i64 = 1_764_350_000;
        const DOC: &str = "doc-arch";
        let settings = UserdataTableName::Settings;
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let db = store.directory.db_mut();
        db.upsert_db_row(DOC_PROPERTIES, &json!({"id": DOC, "obsolete": "old"}))
            .unwrap();
        db.upsert_db_row(
            DOC_PROPERTIES,
            &json!({"id": "doc-sync", "isTemplate": true}),
        )
        .unwrap();
        for key in ["kept", "deleted"] {
            db.upsert_userdata_row(
                settings,
                &SettingsRow {
                    key: key.into(),
                    value: json!("old"),
                },
            )
            .unwrap();
        }
        let props_base = db
            .db_table(DOC_PROPERTIES)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let settings_base = db
            .userdata_table(settings)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let root = db.root().encode_update_v1().unwrap();
        let space = db.space_id().to_owned();
        let user = db.user_id().to_owned();
        let cid = blocksuite_playground_doc::try_random_client_id().unwrap();
        let mut replica = WorkspaceDb::from_root_update_v1(&space, &user, cid, &root, &[]).unwrap();
        replica.load_db_table(DOC_PROPERTIES, &props_base).unwrap();
        replica
            .load_userdata_table(settings, &settings_base)
            .unwrap();
        let session = WorkspaceSession::from_workspace_db(
            replica,
            cid,
            affine_client::HostKind::Native,
            "",
            "",
            NOW,
        )
        .unwrap();
        store.bind_writer(crate::doc_store::SessionWriter::new(
            space,
            std::sync::Arc::new(std::sync::Mutex::new(session)),
            Default::default(),
            NOW,
        ));

        assert!(store.set_doc_page_width(DOC, PageWidth::Full));
        store
            .with_session(NOW, |session| {
                let mut dir = session.directory().lock_directory();
                let db = dir.db_mut();
                db.patch_db_row_fields(DOC_PROPERTIES, DOC, &[("obsolete", None)])?;
                db.soft_delete_db_row(DOC_PROPERTIES, "doc-sync")?;
                db.upsert_userdata_row(
                    settings,
                    &SettingsRow {
                        key: "kept".into(),
                        value: json!("new"),
                    },
                )?;
                db.soft_delete_userdata_row(settings, "deleted")?;
                Ok(())
            })
            .unwrap()
            .unwrap();

        let props = |db: &WorkspaceDb| {
            let table = db.db_table(DOC_PROPERTIES).unwrap();
            (
                table.get_raw_row(DOC).unwrap(),
                table.is_soft_deleted("doc-sync").unwrap(),
                table.encode_state_vector_v1().unwrap(),
            )
        };
        let settings_state = |db: &WorkspaceDb| {
            let table = db.userdata_table(settings).unwrap();
            (
                table.get_raw_row("kept").unwrap(),
                table.is_soft_deleted("deleted").unwrap(),
                table.get_raw_row(TEMPLATE_DOC_SETTING_KEY),
                table.encode_state_vector_v1().unwrap(),
            )
        };
        let (old_props, old_doc_deleted, _) = props(store.directory.db());
        assert_ne!(old_props["pageWidth"], PageWidth::Full.as_wire());
        assert_eq!(old_props["obsolete"], "old");
        assert!(!old_doc_deleted);
        let (old_setting, old_settings_deleted, _, _) = settings_state(store.directory.db());
        assert_eq!(old_setting["value"], "old");
        assert!(!old_settings_deleted);

        assert!(store.patch_doc_property_field(DOC, "createdBy", json!("author"), DocMode::Page));
        let next = TemplateDocSettings {
            enable_page_template: true,
            page_template_id: Some(DOC.into()),
            ..Default::default()
        };
        assert!(store.set_template_settings(next.clone()));

        let local_props = props(store.directory.db());
        assert_eq!(local_props.0["pageWidth"], PageWidth::Full.as_wire());
        assert_eq!(local_props.0["createdBy"], "author");
        assert_eq!(local_props.0.get("obsolete"), None);
        assert!(local_props.1);
        let local_settings = settings_state(store.directory.db());
        assert_eq!(local_settings.0["value"], "new");
        assert!(local_settings.1);
        assert_eq!(store.template_settings(), next);
        store
            .with_session(NOW, |session| {
                let dir = session.directory().lock_directory();
                assert_eq!(local_props, props(dir.db()));
                assert_eq!(local_settings, settings_state(dir.db()));
                Ok(())
            })
            .unwrap()
            .unwrap();
    }

    #[test]
    fn template_order_and_metadata_hash_match_raw_rows_with_a_busy_writer() {
        use std::hash::Hasher;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct HashBytes(Vec<u8>);
        impl Hasher for HashBytes {
            fn finish(&self) -> u64 {
                0
            }

            fn write(&mut self, bytes: &[u8]) {
                self.0.extend_from_slice(bytes);
            }
        }

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        for (doc_id, title, template) in [
            ("doc-arch", "Ä", json!(true)),
            ("doc-sync", "ä", json!(true)),
            ("doc-trash", "0", json!("true")),
        ] {
            if let Some(entry) = store.docs.get_mut(doc_id) {
                entry.meta.title = title.to_owned();
            }
            store
                .directory
                .db_mut()
                .upsert_db_row(
                    DOC_PROPERTIES,
                    &json!({
                        "id": doc_id, "isTemplate": template, "createdBy": "author", "updatedBy": "editor",
                        "edgelessColorTheme": "dark", "bystander": "x".repeat(8192),
                    }),
                )
                .unwrap();
        }
        let compare_to_raw = |store: &DesktopDocStore| {
            let table = store.directory.db().db_table(DOC_PROPERTIES).unwrap();
            let expected_meta = |id| table.get_raw_row(id);
            let mut expected: Vec<_> = store
                .docs
                .values()
                .filter(|entry| {
                    !entry.meta.trashed
                        && DesktopDocStore::doc_properties_meta(
                            expected_meta(&entry.meta.id).as_ref(),
                        )
                        .0
                })
                .map(|entry| &entry.meta)
                .collect();
            expected.sort_by(|a, b| {
                a.title
                    .to_lowercase()
                    .cmp(&b.title.to_lowercase())
                    .then_with(|| a.id.cmp(&b.id))
            });
            assert_eq!(store.template_docs(), expected);
            for id in ["doc-arch", "doc-sync", "doc-trash", "absent"] {
                let mut expected = HashBytes::default();
                let mut actual = HashBytes::default();
                let row = expected_meta(id);
                let tuple = DesktopDocStore::doc_properties_meta(row.as_ref());
                tuple.hash(&mut expected);
                store.hash_doc_properties_meta(id, &mut actual);
                assert_eq!(actual.0, expected.0, "{id}");
                assert_eq!(store.doc_is_template(id), tuple.0);
                assert_eq!(store.doc_created_by(id).as_deref(), tuple.1);
                assert_eq!(store.doc_updated_by(id).as_deref(), tuple.2);
                assert_eq!(store.doc_edgeless_color_theme(id).as_deref(), tuple.3);
            }
        };
        compare_to_raw(&store);
        let db = store.directory.db();
        let session = WorkspaceSession::new(
            db.space_id(),
            db.user_id(),
            17,
            affine_client::HostKind::Native,
            "",
            "",
            1,
        )
        .unwrap();
        let directory = session.directory().shared_directory();
        store.bind_writer(crate::doc_store::SessionWriter::new(
            db.space_id().to_owned(),
            Arc::new(Mutex::new(session)),
            Default::default(),
            1,
        ));
        assert!(store.template_docs().is_empty());
        let _guard = directory.lock().unwrap();
        assert!(store.try_read_connected_property_db(|_| ()).is_none());
        compare_to_raw(&store);
    }

    #[test]
    fn property_count_matches_raw_values_and_skips_deleted_rows() {
        use y_octo::{Any, DocOptions, Value};

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let doc = DocOptions::from_identity(1024, DOC_PROPERTIES.local_doc_id()).build();
        let mut row = doc.get_or_create_map("doc-arch").unwrap();
        let cases = [
            ("text", Any::String("set".into()), true),
            ("empty", Any::String("".into()), false),
            ("true", Any::True, true),
            ("false", Any::False, false),
            ("number", Any::Integer(0), true),
            ("array", Any::Array(Vec::new()), true),
            ("object", Any::Object(Default::default()), true),
            ("nan", Any::Float64(f64::NAN.into()), false),
            ("inf", Any::Float64(f64::INFINITY.into()), false),
            ("null", Any::Null, false),
            ("undefined", Any::Undefined, false),
        ];
        for (key, value, _) in &cases {
            row.insert(format!("custom:{key}"), Value::Any(value.clone()))
                .unwrap();
        }
        store
            .directory
            .db_mut()
            .load_db_table(DOC_PROPERTIES, &doc.encode_update_v1().unwrap())
            .unwrap();
        for (key, _, expected) in cases {
            let row = store
                .directory
                .db()
                .db_table(DOC_PROPERTIES)
                .unwrap()
                .get_raw_row("doc-arch")
                .unwrap();
            let value = &row[format!("custom:{key}")];
            if key == "array" {
                assert_eq!(value, &json!([]));
            }
            let old = match value {
                JsonValue::Bool(flag) => *flag,
                JsonValue::String(text) => !text.is_empty(),
                JsonValue::Null => false,
                _ => true,
            };
            assert_eq!(old, expected, "{key}");
            assert_eq!(
                store.workspace_property_doc_count(key),
                usize::from(old),
                "{key}"
            );
        }
        assert!(
            store
                .directory
                .db_mut()
                .soft_delete_db_row(DOC_PROPERTIES, "doc-arch")
                .unwrap()
                .is_some()
        );
        assert_eq!(store.workspace_property_doc_count("text"), 0);
        store
            .directory
            .db_mut()
            .upsert_db_row(
                DOC_PROPERTIES,
                &json!({
                    "id": "doc-arch", "custom:text": "set",
                }),
            )
            .unwrap();
        store.docs.get_mut("doc-arch").unwrap().meta.trashed = true;
        assert_eq!(store.workspace_property_doc_count("text"), 0);
    }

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
        assert!(
            !re_ids.iter().any(|id| id == "doc-arch"),
            "the source file holds no page: {re_ids:?}"
        );
        assert!(has_bob, "missing {bob_doc_id} in {re_ids:?}");

        let _ = std::fs::remove_file(&path1);
        let _ = std::fs::remove_file(&path2);
    }

    #[test]
    fn set_template_settings_preserves_prior_pending_updates() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::{
            LOCAL_USER_ID,
            workspace_db::{FolderRow, WorkspaceDb, WorkspaceDbTableName},
        };

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let space_id = store.active_workspace().id.clone();

        let mut ws_db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, 77);
        ws_db.initialize_meta().expect("init meta");
        ws_db.drain_pending_updates();
        let ws_session = WorkspaceSession::from_workspace_db(
            ws_db,
            77,
            HostKind::Native,
            "https://app.affine.pro",
            "https://app.affine.pro",
            T_INIT,
        )
        .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));

        let folders_doc_id = WorkspaceDbTableName::Folders.local_doc_id();
        {
            let guard = shared.lock().unwrap();
            let mut dir = guard.directory().lock_directory();
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::Folders,
                    &FolderRow {
                        id: "folder-prior-1935".into(),
                        index: "a0".into(),
                        parent_id: None,
                        data: "Prior Folder".into(),
                        folder_type: "folder".into(),
                    },
                )
                .expect("seed prior folder pending update");
        }

        let settings = TemplateDocSettings {
            enable_page_template: true,
            page_template_id: Some("tpl-doc-1".into()),
            journal_template_id: None,
        };
        assert!(store.set_template_settings(settings));

        let settings_doc_id = UserdataTableName::Settings.local_doc_id(LOCAL_USER_ID);
        let mut guard = shared.lock().unwrap();
        assert!(
            guard.has_pending_push(&folders_doc_id),
            "set_template_settings must queue remote sync for prior db$folders pending update"
        );
        assert!(
            guard.has_pending_push(&settings_doc_id),
            "set_template_settings must queue remote sync for userdata$settings update"
        );
        let persisted = guard.drain_persist_updates();
        assert!(
            persisted.iter().any(|u| u.doc_id == folders_doc_id),
            "set_template_settings must forward prior db$folders pending update, got: {:?}",
            persisted.iter().map(|u| &u.doc_id).collect::<Vec<_>>()
        );
        assert!(
            persisted.iter().any(|u| u.doc_id == settings_doc_id),
            "set_template_settings must persist userdata$settings update"
        );
    }
}
