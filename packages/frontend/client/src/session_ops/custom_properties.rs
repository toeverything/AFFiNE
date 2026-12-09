//! Workspace property definitions and document values in the JS workspace tables.

use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDb, WorkspaceDbTableName};
use blocksuite_playground_doc::{fractional_index::generate_key_between, try_random_client_id};
use serde_json::{Value, json};

use crate::{ClientError, ClientResult, session::WorkspaceSession};

const INFO: WorkspaceDbTableName = WorkspaceDbTableName::DocCustomPropertyInfo;
const VALUES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;

impl WorkspaceSession {
    /// The default property definitions in the workspace property table.
    pub const BUILTIN_PROPERTIES: [(&str, &str, &str); 9] = [
        ("tags", "a0000001", "always-show"),
        ("docPrimaryMode", "a0000002", "always-hide"),
        ("journal", "a0000003", "always-hide"),
        ("template", "a00000031", "always-hide"),
        ("createdAt", "a0000004", "always-show"),
        ("updatedAt", "a0000005", "always-show"),
        ("createdBy", "a0000006", "always-hide"),
        ("edgelessTheme", "a0000007", "always-hide"),
        ("pageWidth", "a0000008", "always-hide"),
    ];

    pub fn workspace_property_unique_id(kind: &str) -> Option<&'static str> {
        (kind == "tags").then_some("tags")
    }

    pub fn can_create_workspace_property(kind: &str) -> bool {
        is_custom_kind(kind)
            || Self::BUILTIN_PROPERTIES
                .iter()
                .any(|(id, _, _)| *id == kind)
    }

    pub fn create_workspace_property_before(
        &mut self,
        name: &str,
        kind: &str,
        now_ms: i64,
    ) -> ClientResult<Option<String>> {
        self.create_property(name, kind, now_ms, true)
    }

    pub fn create_custom_property(
        &mut self,
        name: &str,
        kind: &str,
        now_ms: i64,
    ) -> ClientResult<Option<String>> {
        self.create_property(name, kind, now_ms, false)
    }

    fn create_property(
        &mut self,
        name: &str,
        kind: &str,
        now_ms: i64,
        before: bool,
    ) -> ClientResult<Option<String>> {
        let created =
            Self::create_property_in(self.directory.lock_directory().db_mut(), name, kind, before)?;
        let Some((id, diff)) = created else {
            return Ok(None);
        };
        self.push_db_table_update(INFO, diff, now_ms)?;
        Ok(Some(id))
    }

    pub fn edit_custom_property(
        &mut self,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let diff = Self::edit_custom_property_in(
            self.directory.lock_directory().db_mut(),
            id,
            name,
            show,
            delete,
        )?;
        let Some(diff) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(INFO, diff, now_ms)?;
        Ok(true)
    }

    pub fn set_custom_property_value(
        &mut self,
        doc_id: &str,
        id: &str,
        value: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let diff = Self::set_custom_property_value_in(
            self.directory.lock_directory().db_mut(),
            doc_id,
            id,
            value,
        )?;
        let Some(diff) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(VALUES, diff, now_ms)?;
        Ok(true)
    }

    pub fn custom_property_definitions(db: &WorkspaceDb) -> Vec<DocCustomPropertyInfoRow> {
        let mut rows = db
            .db_table(INFO)
            .and_then(|table| table.list_rows::<DocCustomPropertyInfoRow>().ok())
            .unwrap_or_default();
        rows.sort_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
        rows
    }

    pub fn custom_property_rows(
        db: &WorkspaceDb,
        doc_id: &str,
    ) -> Vec<(DocCustomPropertyInfoRow, String)> {
        let definitions = Self::custom_property_definitions(db);
        let Some(values) = db
            .db_table(VALUES)
            .and_then(|table| table.get_raw_row(doc_id))
        else {
            return definitions
                .into_iter()
                .map(|row| (row, String::new()))
                .collect();
        };
        let mut field = String::with_capacity("custom:".len() + 32);
        field.push_str("custom:");
        definitions
            .into_iter()
            .map(|row| {
                field.truncate("custom:".len());
                field.push_str(&row.id);
                let value = values
                    .get(&field)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                (row, value)
            })
            .collect()
    }

    pub fn create_custom_property_in(
        db: &mut WorkspaceDb,
        name: &str,
        kind: &str,
    ) -> ClientResult<Option<(String, Vec<u8>)>> {
        Self::create_property_in(db, name, kind, false)
    }

    pub fn create_workspace_property_before_in(
        db: &mut WorkspaceDb,
        name: &str,
        kind: &str,
    ) -> ClientResult<Option<(String, Vec<u8>)>> {
        Self::create_property_in(db, name, kind, true)
    }

    fn create_property_in(
        db: &mut WorkspaceDb,
        name: &str,
        kind: &str,
        before: bool,
    ) -> ClientResult<Option<(String, Vec<u8>)>> {
        let name = name.trim();
        if name.is_empty()
            || !(is_custom_kind(kind) || before && Self::can_create_workspace_property(kind))
        {
            return Ok(None);
        }
        let rows = Self::custom_property_definitions(db);
        let unique_id = Self::workspace_property_unique_id(kind);
        let default = Self::BUILTIN_PROPERTIES
            .iter()
            .find(|(id, _, _)| *id == kind);
        let default_row = rows.iter().find(|row| row.id == kind);
        if unique_id.is_some() && default_row.is_none_or(|row| row.is_deleted != Some(true)) {
            return Ok(None);
        }
        let active = || rows.iter().filter(|row| row.is_deleted != Some(true));
        let implicit_name = default.is_some()
            && default_row.is_none_or(|row| {
                row.is_deleted != Some(true)
                    && row.property_type == kind
                    && row.name.as_deref().is_none_or(str::is_empty)
            });
        let taken = |candidate: &str| {
            (implicit_name && candidate == name)
                || active().any(|row| row.name.as_deref() == Some(candidate))
        };
        let unique_name = if taken(name) {
            let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
            let suffix = name[stem.len()..].parse::<u64>().ok();
            let (stem, start) = match suffix.and_then(|n| n.checked_add(1)) {
                Some(next) => (stem.to_owned(), next),
                None => (format!("{name} "), 2),
            };
            (start..)
                .map(|suffix| format!("{stem}{suffix}"))
                .find(|candidate| !taken(candidate))
                .unwrap_or_else(|| name.to_owned())
        } else {
            name.to_owned()
        };
        let stored_indexes = active().filter_map(|row| row.index.as_deref());
        let bounds = if before {
            let implicit_indexes = Self::BUILTIN_PROPERTIES
                .iter()
                .filter(|(id, _, _)| rows.iter().all(|row| row.id != *id))
                .map(|(_, index, _)| *index);
            let first = stored_indexes
                .chain(implicit_indexes)
                .filter(|index| generate_key_between(None, Some(index)).is_ok())
                .min();
            (None, first)
        } else {
            let last = stored_indexes
                .rev()
                .find(|index| generate_key_between(Some(index), None).is_ok())
                .unwrap_or("a0000008");
            (Some(last.max("a0000008")), None)
        };
        let index = generate_key_between(bounds.0, bounds.1)
            .map_err(|err| ClientError::Store(err.to_string()))?;
        let id = if let Some(id) = unique_id {
            id.to_owned()
        } else {
            let random =
                try_random_client_id().map_err(|err| ClientError::Store(err.to_string()))?;
            format!("{random:x}")
        };
        let row = DocCustomPropertyInfoRow {
            id: id.clone(),
            name: Some(unique_name),
            property_type: kind.to_owned(),
            show: None,
            index: Some(index),
            icon: None,
            additional_data: None,
            is_deleted: Some(false),
        };
        let diff = db.upsert_db_row(INFO, &row)?;
        Ok(Some((id, diff)))
    }

    pub fn edit_custom_property_in(
        db: &mut WorkspaceDb,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
    ) -> ClientResult<Option<Vec<u8>>> {
        let Some(row) = db.db_table(INFO).and_then(|table| table.get_raw_row(id)) else {
            return Ok(None);
        };
        if row.get("isDeleted").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        let mut fields = Vec::new();
        if delete {
            fields.extend([
                ("isDeleted", Some(json!(true))),
                ("additionalData", Some(json!({}))),
            ]);
        } else {
            if let Some(name) =
                name.filter(|name| row.get("name").and_then(Value::as_str) != Some(name))
            {
                fields.push(("name", Some(json!(name))));
            }
            if let Some(show) = show.filter(|show| {
                matches!(*show, "always-show" | "always-hide" | "hide-when-empty")
                    && row
                        .get("show")
                        .and_then(Value::as_str)
                        .unwrap_or("always-show")
                        != *show
            }) {
                fields.push(("show", Some(json!(show))));
            }
        }
        if fields.is_empty() {
            return Ok(None);
        }
        Ok(db.patch_db_row_fields(INFO, id, &fields)?)
    }

    pub fn set_custom_property_value_in(
        db: &mut WorkspaceDb,
        doc_id: &str,
        id: &str,
        value: &str,
    ) -> ClientResult<Option<Vec<u8>>> {
        let Some(info) = db.db_table(INFO).and_then(|table| table.get_raw_row(id)) else {
            return Ok(None);
        };
        if info.get("isDeleted").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        let kind = info.get("type").and_then(Value::as_str);
        let normalized;
        let value = if kind == Some("text") && value.contains('\r') {
            normalized = value.replace("\r\n", "\n").replace('\r', "\n");
            normalized.trim()
        } else {
            value.trim()
        };
        let valid = match kind {
            Some("text") => true,
            Some("number") => value.is_empty() || value.parse::<f64>().is_ok_and(f64::is_finite),
            Some("checkbox") => matches!(value, "true" | "false"),
            Some("date") => value.is_empty() || valid_date(value),
            _ => false,
        };
        if !valid {
            return Ok(None);
        }
        let field = format!("custom:{id}");
        let row = db
            .db_table(VALUES)
            .and_then(|table| table.get_raw_row(doc_id));
        let prior = row
            .as_ref()
            .and_then(|row| row.get(&field))
            .and_then(Value::as_str);
        if prior.unwrap_or_default() == value {
            return Ok(None);
        }
        if row.is_some() {
            return Ok(db.patch_db_row_fields(VALUES, doc_id, &[(&field, Some(json!(value)))])?);
        }
        if db.has_db_row_entry(VALUES, doc_id)? {
            return Ok(None);
        }
        Ok(Some(db.upsert_db_row(
            VALUES,
            &json!({"id": doc_id, (field): value}),
        )?))
    }
}

fn valid_date(value: &str) -> bool {
    let [a, b, c, d, b'-', e, f, b'-', g, h] = *value.as_bytes() else {
        return false;
    };
    if ![a, b, c, d, e, f, g, h].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let part = |range: std::ops::Range<usize>| value[range].parse::<u32>().unwrap_or_default();
    let (year, month, day) = (part(0..4), part(5..7), part(8..10));
    let days = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

fn is_custom_kind(kind: &str) -> bool {
    matches!(kind, "text" | "number" | "checkbox" | "date")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_property_creation_uses_a_stable_id_only_for_tags() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        assert!(
            WorkspaceSession::create_workspace_property_before_in(&mut db, "Tags", "tags")
                .unwrap()
                .is_none()
        );
        let add = |db: &mut WorkspaceDb, name, kind| {
            WorkspaceSession::create_workspace_property_before_in(db, name, kind)
                .unwrap()
                .expect("new definition")
                .0
        };
        let first = add(&mut db, "Journal", "journal");
        let second = add(&mut db, "Journal", "journal");
        assert_ne!(first, "journal");
        assert_ne!(second, first);
        let rows = WorkspaceSession::custom_property_definitions(&db);
        assert_eq!(
            rows.iter()
                .map(|row| (row.id.as_str(), row.name.as_deref()))
                .collect::<Vec<_>>(),
            [(&*second, Some("Journal 3")), (&*first, Some("Journal 2"))]
        );
        assert!(rows[0].index < rows[1].index);
        assert!(rows[1].index.as_deref().unwrap() < "a0000001");
        for (kind, name) in [("journal", "Journal"), ("tags", "Tags")] {
            db.upsert_db_row(INFO, &json!({"id": kind, "type": kind, "isDeleted": true}))
                .unwrap();
            let id = add(&mut db, name, kind);
            assert_eq!(id == kind, kind == "tags");
            let row = db
                .db_table(INFO)
                .unwrap()
                .get_row::<DocCustomPropertyInfoRow>(kind)
                .unwrap()
                .unwrap();
            assert_eq!(row.is_deleted, Some(kind != "tags"));
        }
    }

    #[test]
    fn text_property_normalizes_line_endings_and_reopens_the_doc_properties_table() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        db.upsert_db_row(INFO, &json!({"id": "summary", "type": "text"}))
            .unwrap();
        db.upsert_db_row(
            VALUES,
            &json!({"id": "doc", "custom:summary": "First line\nSecond line"}),
        )
        .unwrap();
        assert_eq!(
            WorkspaceSession::custom_property_rows(&db, "doc")[0].1,
            "First line\nSecond line"
        );

        let expected = "First line\nSecond line\nThird line";
        assert!(
            WorkspaceSession::set_custom_property_value_in(
                &mut db,
                "doc",
                "summary",
                "  First line\r\nSecond line\rThird line\n  ",
            )
            .unwrap()
            .is_some()
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc", "summary", expected,)
                .unwrap()
                .is_none()
        );

        let mut reopened = WorkspaceDb::new("workspace", "user", 2);
        for table in [INFO, VALUES] {
            let update = db.db_table(table).unwrap().encode_update_v1().unwrap();
            reopened.load_db_table(table, &update).unwrap();
        }
        assert_eq!(
            WorkspaceSession::custom_property_rows(&reopened, "doc")[0].1,
            expected
        );
    }

    #[test]
    fn custom_property_queries_skip_corrupt_and_deleted_rows_and_sort_deterministically() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        assert!(WorkspaceSession::custom_property_definitions(&db).is_empty());
        assert!(WorkspaceSession::custom_property_rows(&db, "doc-1").is_empty());

        let valid_rows = [
            json!({"id": "b", "name": "Beta", "type": "number", "index": "a1"}),
            json!({"id": "a", "name": "Alpha", "type": "text", "index": "a0"}),
            json!({"id": "c", "name": "Gamma", "type": "date", "index": "a1"}),
            json!({"id": "z", "name": "Zeta", "type": "checkbox"}),
            json!({"id": "deleted", "name": "Deleted", "type": "text", "index": "a2"}),
        ];
        for row in valid_rows {
            db.upsert_db_row(INFO, &row).unwrap();
        }
        db.soft_delete_db_row(INFO, "deleted").unwrap();

        let corrupt_rows = [
            json!({"id": "bad-missing-type", "name": "MissingType"}),
            json!({"id": "bad-wrong-type", "type": 123, "name": "WrongType"}),
            json!({"id": "bad-deleted-flag", "type": "text", "isDeleted": "yes"}),
        ];
        for row in corrupt_rows {
            db.upsert_db_row(INFO, &row).unwrap();
        }

        let defs = WorkspaceSession::custom_property_definitions(&db);
        let ordered_ids = defs.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ordered_ids, vec!["z", "a", "b", "c"]);

        db.upsert_db_row(
            VALUES,
            &json!({
                "id": "doc-1",
                "custom:a": "hello",
                "custom:b": "42",
                "custom:c": 12345,
                "custom:deleted": "ignored"
            }),
        )
        .unwrap();

        let cases = [
            (
                "doc-1",
                vec![("z", ""), ("a", "hello"), ("b", "42"), ("c", "")],
            ),
            (
                "doc-missing",
                vec![("z", ""), ("a", ""), ("b", ""), ("c", "")],
            ),
        ];
        for (doc_id, expected) in cases {
            let rows = WorkspaceSession::custom_property_rows(&db, doc_id);
            let actual = rows
                .iter()
                .map(|(row, val)| (row.id.as_str(), val.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "doc_id={doc_id}");
        }
    }
}
