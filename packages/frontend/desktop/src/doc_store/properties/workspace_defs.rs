//! Workspace property definitions and the custom property values of documents.

use affine_client::{ClientResult, WorkspaceSession};
use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDb};
use serde_json::Value as JsonValue;

use super::{
    DOC_PROPERTIES, DesktopDocStore, PROPERTY_DEFINITIONS, SYSTEM_PROPERTIES,
    encode_property_mirror_update,
};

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
        let now = self.writer_now();
        let session_directory =
            self.with_session(now, |session| Ok(session.directory().shared_directory()));
        let field = format!("custom:{id}");
        let doc_ids: Vec<&str> = self
            .docs
            .values()
            .filter(|entry| !entry.meta.trashed)
            .map(|entry| entry.meta.id.as_str())
            .collect();
        let count_in = |db: &WorkspaceDb| {
            let Some(table) = db.db_table(DOC_PROPERTIES) else {
                return 0;
            };
            let mut count = 0;
            let mut non_string_docs = Vec::new();
            table.for_each_selected_row_field(&doc_ids, |doc_id, key, read| {
                if key == field {
                    if let Some(text) = read() {
                        count += usize::from(!text.is_empty());
                    } else if let Some((id, _)) = self.docs.get_key_value(doc_id) {
                        non_string_docs.push(id.as_str());
                    }
                }
            });
            count
                + non_string_docs
                    .iter()
                    .filter(|doc_id| {
                        table.get_raw_row(doc_id).is_some_and(|row| {
                            row.get(&field).is_some_and(|val| match val {
                                JsonValue::Bool(flag) => *flag,
                                JsonValue::String(text) => !text.is_empty(),
                                JsonValue::Null => false,
                                _ => true,
                            })
                        })
                    })
                    .count()
        };
        match session_directory {
            Some(Ok(directory)) => {
                let guard = directory.lock().unwrap_or_else(|error| error.into_inner());
                count_in(guard.db())
            }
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
        let local_sv = self
            .directory
            .db()
            .db_table(PROPERTY_DEFINITIONS)
            .and_then(|table| table.encode_state_vector_v1().ok());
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
                .db_table(PROPERTY_DEFINITIONS)
                .and_then(|table| encode_property_mirror_update(table, local_sv.as_deref()));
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
                .load_db_table(PROPERTY_DEFINITIONS, &bytes);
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
        let local_sv = self
            .directory
            .db()
            .db_table(PROPERTY_DEFINITIONS)
            .and_then(|table| table.encode_state_vector_v1().ok());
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
                .and_then(|table| encode_property_mirror_update(table, local_sv.as_deref()));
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
}
