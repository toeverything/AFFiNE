//! Workspace property definitions and document values in the JS workspace tables.

use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDb, WorkspaceDbTableName};
use blocksuite_playground_doc::{fractional_index::generate_key_between, try_random_client_id};
use serde_json::json;

use crate::{ClientError, ClientResult, session::WorkspaceSession};

const INFO: WorkspaceDbTableName = WorkspaceDbTableName::DocCustomPropertyInfo;
const VALUES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;
const INDEX_RANDOM_SIZE: usize = 32;
const INDEX_RANDOM_DIGITS: &[u8] = b"123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
type IndexRandom = fn(&mut [u8]) -> Result<(), getrandom::Error>;

fn property_index_subkey(key: &str) -> Result<&str, String> {
    if key.len() <= INDEX_RANDOM_SIZE + 1 {
        return Ok(key);
    }
    key.get(..key.len() - INDEX_RANDOM_SIZE - 1)
        .ok_or_else(|| format!("invalid workspace property index: {key}"))
}

// Match the workspace property's JS wrapper around fractional-indexing@3.2.0.
fn property_index_prefix(lower: Option<&str>, upper: Option<&str>) -> Result<String, String> {
    if lower
        .zip(upper)
        .is_some_and(|(lower, upper)| lower >= upper)
    {
        return Err("a should be smaller than b".into());
    }
    let lower_subkey = lower.map(property_index_subkey).transpose()?;
    let upper_subkey = upper.map(property_index_subkey).transpose()?;
    let same_prefix = lower_subkey
        .zip(upper_subkey)
        .is_some_and(|(a, b)| a.starts_with(b) || b.starts_with(a));
    let mut prefix = if same_prefix {
        generate_key_between(lower, upper)?
    } else {
        generate_key_between(lower_subkey, upper_subkey)?
    };
    if let Some(upper) = upper {
        // Apply the JS suffix guard to bare legacy bounds too, including the built-in indices.
        while upper
            .strip_prefix(&prefix)
            .is_some_and(|tail| tail.starts_with('0'))
        {
            prefix = generate_key_between(Some(&prefix), Some(upper))?;
        }
    }
    Ok(prefix)
}

fn generate_property_index(
    lower: Option<&str>,
    upper: Option<&str>,
    random: IndexRandom,
) -> Result<String, String> {
    let mut index = property_index_prefix(lower, upper)?;
    let mut bytes = [0; INDEX_RANDOM_SIZE];
    random(&mut bytes).map_err(|err| err.to_string())?;
    index.push('0');
    index.extend(bytes.into_iter().map(|byte| {
        char::from(INDEX_RANDOM_DIGITS[usize::from(byte) % INDEX_RANDOM_DIGITS.len()])
    }));
    Ok(index)
}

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

    pub fn builtin_property_definition(id: &str) -> Option<DocCustomPropertyInfoRow> {
        let &(_, index, show) = Self::BUILTIN_PROPERTIES
            .iter()
            .find(|(key, _, _)| *key == id)?;
        Some(DocCustomPropertyInfoRow {
            id: id.to_owned(),
            name: None,
            property_type: id.to_owned(),
            show: Some(show.to_owned()),
            index: Some(index.to_owned()),
            icon: None,
            additional_data: None,
            is_deleted: None,
        })
    }

    pub fn workspace_property_unique_id(kind: &str) -> Option<&'static str> {
        (kind == "tags").then_some("tags")
    }

    pub fn can_create_workspace_property(kind: &str) -> bool {
        is_custom_kind(kind)
            || kind == "updatedBy"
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
        let diff = {
            let mut directory = self.directory.lock_directory();
            Self::edit_custom_property_in(directory.db_mut(), id, name, show, delete)?
        };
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
        crate::sort_slice_by(&mut rows, |a, b| {
            Self::workspace_property_order_key(a.index.as_deref(), &a.id).cmp(
                &Self::workspace_property_order_key(b.index.as_deref(), &b.id),
            )
        });
        rows
    }

    /// Order workspace properties by fractional index, then by ID for tied or absent indices.
    pub fn workspace_property_order_key<'a>(
        index: Option<&'a str>,
        id: &'a str,
    ) -> (&'a str, &'a str) {
        (index.unwrap_or_default(), id)
    }

    pub fn custom_property_rows(
        db: &WorkspaceDb,
        doc_id: &str,
    ) -> Vec<(DocCustomPropertyInfoRow, String)> {
        let definitions = Self::custom_property_definitions(db);
        if definitions.is_empty() {
            return Vec::new();
        }
        let mut rows: Vec<(DocCustomPropertyInfoRow, String)> = definitions
            .into_iter()
            .map(|row| (row, String::new()))
            .collect();
        if let Some(table) = db.db_table(VALUES) {
            table.for_each_selected_row_field(&[doc_id], |_, field, read| {
                if let Some(prop_id) = field.strip_prefix("custom:")
                    && let Some((_, value)) = rows.iter_mut().find(|(row, _)| row.id == prop_id)
                    && let Some(text) = read()
                {
                    *value = text;
                }
            });
        }
        rows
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
        Self::create_property_with_index_random(db, name, kind, before, getrandom::fill)
    }

    fn create_property_with_index_random(
        db: &mut WorkspaceDb,
        name: &str,
        kind: &str,
        before: bool,
        random: IndexRandom,
    ) -> ClientResult<Option<(String, Vec<u8>)>> {
        let name = name.trim();
        if name.is_empty() || !Self::can_create_workspace_property(kind) {
            return Ok(None);
        }
        let rows = Self::custom_property_definitions(db);
        let unique_id = Self::workspace_property_unique_id(kind);
        let default_row = rows.iter().find(|row| row.id == kind);
        if unique_id.is_some() && default_row.is_none_or(|row| row.is_deleted != Some(true)) {
            return Ok(None);
        }
        let active = || rows.iter().filter(|row| row.is_deleted != Some(true));
        let taken = |candidate: &str| active().any(|row| row.name.as_deref() == Some(candidate));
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
        let implicit_indexes = Self::BUILTIN_PROPERTIES
            .iter()
            .filter(|(id, _, _)| rows.iter().all(|row| row.id != *id))
            .map(|(_, index, _)| *index);
        let indexes = active()
            .filter_map(|row| row.index.as_deref())
            .chain(implicit_indexes);
        let index = if before {
            let first = indexes
                .filter(|index| generate_key_between(None, Some(index)).is_ok())
                .min();
            generate_key_between(None, first)
        } else {
            let last = indexes
                .filter(|index| property_index_prefix(Some(index), None).is_ok())
                .max();
            generate_property_index(last, None, random)
        }
        .map_err(ClientError::Store)?;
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

    pub fn reorder_workspace_property(
        &mut self,
        source_id: &str,
        target_id: &str,
        after: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let diff = Self::reorder_workspace_property_in(
            self.directory.lock_directory().db_mut(),
            source_id,
            target_id,
            after,
        )?;
        let Some(diff) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(INFO, diff, now_ms)?;
        Ok(true)
    }

    pub fn reorder_workspace_property_in(
        db: &mut WorkspaceDb,
        source_id: &str,
        target_id: &str,
        after: bool,
    ) -> ClientResult<Option<Vec<u8>>> {
        Self::reorder_property_with_index_random(db, source_id, target_id, after, getrandom::fill)
    }

    fn reorder_property_with_index_random(
        db: &mut WorkspaceDb,
        source_id: &str,
        target_id: &str,
        after: bool,
        random: IndexRandom,
    ) -> ClientResult<Option<Vec<u8>>> {
        if source_id == target_id {
            return Ok(None);
        }
        let stored = Self::custom_property_definitions(db);
        let active = stored.iter().filter(|row| row.is_deleted != Some(true));
        let mut rows: Vec<_> = active
            .clone()
            .map(|row| Self::workspace_property_order_key(row.index.as_deref(), &row.id))
            .collect();
        for (id, index, _) in Self::BUILTIN_PROPERTIES {
            if !db.has_db_row_entry(INFO, id)? {
                rows.push(Self::workspace_property_order_key(Some(index), id));
            }
        }
        crate::sort_slice(&mut rows);

        if !rows.iter().any(|&(_, id)| id == source_id)
            || !rows.iter().any(|&(_, id)| id == target_id)
        {
            return Ok(None);
        }
        let indexed: Vec<_> = rows
            .into_iter()
            .filter(|&(index, _)| !index.is_empty())
            .collect();
        let split = match indexed.iter().position(|&(_, id)| id == target_id) {
            Some(target) => target + usize::from(after),
            None if after => indexed.len(),
            None => 0,
        };
        let lower = split.checked_sub(1).map(|i| indexed[i]);
        let upper = indexed.get(split).copied();
        if lower.is_some_and(|(_, id)| id == source_id)
            || upper.is_some_and(|(_, id)| id == source_id)
        {
            return Ok(None);
        }
        let lower = lower.map(|(index, _)| index);
        let upper = upper.map(|(index, _)| index);
        // Equal bounds have no key between them. Keep concurrent rows as they are.
        if lower
            .zip(upper)
            .is_some_and(|(lower, upper)| lower == upper)
        {
            return Ok(None);
        }
        let index = generate_property_index(lower, upper, random).map_err(ClientError::Store)?;
        if active.clone().any(|row| row.id == source_id) {
            return db
                .patch_db_row_fields(INFO, source_id, &[("index", Some(json!(index)))])
                .map_err(|err| ClientError::Store(err.to_string()));
        }
        let Some(mut row) = Self::builtin_property_definition(source_id) else {
            return Ok(None);
        };
        row.index = Some(index);
        db.upsert_db_row(INFO, &row)
            .map(Some)
            .map_err(|err| ClientError::Store(err.to_string()))
    }

    pub fn edit_custom_property_in(
        db: &mut WorkspaceDb,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
    ) -> ClientResult<Option<Vec<u8>>> {
        let table = db.db_table(INFO);
        if table.and_then(|table| table.get_row_bool(id, "isDeleted")) == Some(true) {
            return Ok(None);
        }
        let mut info_live = false;
        let mut current_name = None;
        let mut current_show = None;
        if let Some(table) = table {
            table.for_each_selected_row_field(&[id], |_, field, read| {
                info_live = true;
                if !delete {
                    match field {
                        "name" if name.is_some() => current_name = read(),
                        "show" if show.is_some() => current_show = read(),
                        _ => {}
                    }
                }
            });
        }
        if !info_live {
            return Self::edit_implicit_builtin_property_in(db, id, name, show, delete);
        }
        let mut fields = Vec::new();
        if delete {
            fields.extend([
                ("isDeleted", Some(json!(true))),
                ("additionalData", Some(json!({}))),
            ]);
        } else {
            if let Some(name) = name.filter(|name| current_name.as_deref() != Some(*name)) {
                fields.push(("name", Some(json!(name))));
            }
            if let Some(show) = show.filter(|show| {
                matches!(*show, "always-show" | "always-hide" | "hide-when-empty")
                    && current_show.as_deref().unwrap_or("always-show") != *show
            }) {
                fields.push(("show", Some(json!(show))));
            }
        }
        if fields.is_empty() {
            return Ok(None);
        }
        Ok(db.patch_db_row_fields(INFO, id, &fields)?)
    }

    fn edit_implicit_builtin_property_in(
        db: &mut WorkspaceDb,
        id: &str,
        name: Option<&str>,
        show: Option<&str>,
        delete: bool,
    ) -> ClientResult<Option<Vec<u8>>> {
        let Some(mut row) = Self::builtin_property_definition(id) else {
            return Ok(None);
        };
        if db.has_db_row_entry(INFO, id)? {
            return Ok(None);
        }
        row.name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let show = show.filter(|show| {
            Some(*show) != row.show.as_deref()
                && matches!(*show, "always-show" | "hide-when-empty" | "always-hide")
        });
        if row.name.is_none() && show.is_none() && !delete {
            return Ok(None);
        }
        if let Some(show) = show {
            row.show = Some(show.to_owned());
        }
        row.is_deleted = delete.then_some(true);
        Ok(Some(db.upsert_db_row(INFO, &row)?))
    }

    pub fn set_custom_property_value_in(
        db: &mut WorkspaceDb,
        doc_id: &str,
        id: &str,
        value: &str,
    ) -> ClientResult<Option<Vec<u8>>> {
        let Some(info_table) = db.db_table(INFO) else {
            return Ok(None);
        };
        if info_table.get_row_bool(id, "isDeleted") == Some(true) {
            return Ok(None);
        }
        let mut info_live = false;
        let mut kind = None;
        info_table.for_each_selected_row_field(&[id], |_, field, read| {
            info_live = true;
            if field == "type" {
                kind = read();
            }
        });
        if !info_live {
            return Ok(None);
        }
        let kind = kind.as_deref();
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
        let mut row_live = false;
        let mut prior = None;
        if let Some(values_table) = db.db_table(VALUES) {
            values_table.for_each_selected_row_field(&[doc_id], |_, key, read| {
                row_live = true;
                if key == field {
                    prior = read();
                }
            });
        }
        if prior.as_deref().unwrap_or_default() == value {
            return Ok(None);
        }
        if row_live {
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

    fn property_index(db: &WorkspaceDb, id: &str) -> String {
        db.db_table(INFO)
            .unwrap()
            .get_row::<DocCustomPropertyInfoRow>(id)
            .unwrap()
            .unwrap()
            .index
            .unwrap()
    }

    fn property_replicas(rows: &[(&str, &str)]) -> [WorkspaceDb; 2] {
        let mut base = WorkspaceDb::new("workspace", "user", 1);
        for (id, index) in rows {
            base.upsert_db_row(INFO, &json!({"id": id, "type": "text", "index": index}))
                .unwrap();
        }
        let snapshot = base.db_table(INFO).unwrap().encode_update_v1().unwrap();
        [2, 3].map(|client| {
            let mut db = WorkspaceDb::new("workspace", "user", client);
            db.load_db_table(INFO, &snapshot).unwrap();
            db
        })
    }

    #[test]
    fn workspace_property_index_matches_js_prefixes_and_postfix() {
        let lower = format!("a10{}", "1".repeat(32));
        let upper = format!("a1020{}", "2".repeat(32));
        let random = |bytes: &mut [u8]| {
            for (byte, value) in bytes.iter_mut().zip([0, 60, 61, 255].into_iter().cycle()) {
                *byte = value;
            }
            Ok(())
        };
        for (a, b, prefix) in [
            (None, None, "a0"),
            (None, Some("a0"), "Zz"),
            (Some("a0001"), None, "a1"),
            (Some("a0"), Some("a01"), "a00V"),
            (Some(lower.as_str()), None, "a2"),
            (Some(lower.as_str()), Some(upper.as_str()), "a10201"),
        ] {
            let index = generate_property_index(a, b, random).unwrap();
            assert_eq!(index, format!("{prefix}0{}", "1z1C".repeat(8)));
            assert_eq!(property_index_subkey(&index).unwrap(), prefix);
            assert!(a.is_none_or(|a| a < index.as_str()));
            assert!(b.is_none_or(|b| index.as_str() < b));
        }
        assert!(generate_property_index(Some("a1"), Some("a1"), random).is_err());
    }

    #[test]
    fn property_index_can_precede_a_bare_builtin_index_with_leading_fractional_zeroes() {
        let upper = "a0000001";
        for lower in [None, Some("Zz")] {
            let index = generate_property_index(lower, Some(upper), |bytes| {
                bytes.fill(0);
                Ok(())
            })
            .unwrap();
            assert_eq!(property_index_subkey(&index).unwrap(), "a0000000V");
            assert!(lower.is_none_or(|lower| lower < index.as_str()));
            assert!(index.as_str() < upper);
        }
    }

    #[test]
    fn concurrent_property_reorders_converge_and_leave_room_between_the_rows() {
        let [mut left, mut right] = property_replicas(&[
            ("a", "a1"),
            ("b", "a2"),
            ("x", "a3"),
            ("y", "a4"),
            ("z", "a5"),
        ]);
        let first = |bytes: &mut [u8]| {
            bytes.fill(0);
            Ok(())
        };
        let second = |bytes: &mut [u8]| {
            bytes.fill(1);
            Ok(())
        };
        let move_row = |db: &mut WorkspaceDb, source, target, random| {
            WorkspaceSession::reorder_property_with_index_random(db, source, target, true, random)
                .unwrap()
                .unwrap()
        };
        let x = move_row(&mut left, "x", "a", first);
        let y = move_row(&mut right, "y", "a", second);
        left.load_db_table(INFO, &y).unwrap();
        right.load_db_table(INFO, &x).unwrap();
        let ordered = |db: &WorkspaceDb| {
            WorkspaceSession::custom_property_definitions(db)
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ordered(&left), ["a", "x", "y", "b", "z"]);
        assert_eq!(ordered(&left), ordered(&right));
        let x = property_index(&left, "x");
        let y = property_index(&left, "y");
        assert!(x < y);
        assert_eq!(property_index_subkey(&x).unwrap(), "a1V");
        assert_eq!(property_index_subkey(&y).unwrap(), "a1V");

        let insertion = move_row(&mut left, "z", "x", first);
        right.load_db_table(INFO, &insertion).unwrap();
        let z = property_index(&left, "z");
        assert!(x < z && z < y);
        assert_eq!(ordered(&left), ["a", "x", "z", "y", "b"]);
        assert_eq!(ordered(&left), ordered(&right));
    }

    #[test]
    fn concurrent_property_appends_converge_and_allow_a_drop_between_the_rows() {
        let [mut left, mut right] = property_replicas(&[("a", "a1"), ("b", "a2")]);
        let first = |bytes: &mut [u8]| {
            bytes.fill(0);
            Ok(())
        };
        let second = |bytes: &mut [u8]| {
            bytes.fill(1);
            Ok(())
        };
        let append = |db: &mut WorkspaceDb, name, random| {
            WorkspaceSession::create_property_with_index_random(db, name, "text", false, random)
                .unwrap()
                .unwrap()
        };
        let (x_id, x_update) = append(&mut left, "First", first);
        let (y_id, y_update) = append(&mut right, "Second", second);
        left.load_db_table(INFO, &y_update).unwrap();
        right.load_db_table(INFO, &x_update).unwrap();
        let ordered = |db: &WorkspaceDb| {
            WorkspaceSession::custom_property_definitions(db)
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ordered(&left), ["a", "b", x_id.as_str(), y_id.as_str()]);
        assert_eq!(ordered(&left), ordered(&right));
        let x = property_index(&left, &x_id);
        let y = property_index(&left, &y_id);
        assert!(x < y);
        assert_eq!(property_index_subkey(&x).unwrap(), "a3");
        assert_eq!(property_index_subkey(&y).unwrap(), "a3");

        let between = WorkspaceSession::reorder_property_with_index_random(
            &mut left, "a", &x_id, true, first,
        )
        .unwrap()
        .unwrap();
        right.load_db_table(INFO, &between).unwrap();
        let a = property_index(&left, "a");
        assert!(x < a && a < y);
        assert_eq!(ordered(&left), ["b", x_id.as_str(), "a", y_id.as_str()]);
        assert_eq!(ordered(&left), ordered(&right));
    }

    #[test]
    fn reorder_uses_id_ties_across_explicit_and_implicit_properties() {
        let [mut db, _] = property_replicas(&[("z", "a0000001")]);
        let random = |bytes: &mut [u8]| {
            bytes.fill(0);
            Ok(())
        };
        assert!(
            WorkspaceSession::reorder_property_with_index_random(
                &mut db,
                "createdAt",
                "tags",
                true,
                random,
            )
            .unwrap()
            .is_none()
        );
        assert!(
            WorkspaceSession::reorder_property_with_index_random(
                &mut db,
                "createdAt",
                "tags",
                false,
                random,
            )
            .unwrap()
            .is_some()
        );
        assert!(property_index(&db, "createdAt").as_str() < "a0000001");
        assert_eq!(property_index(&db, "z"), "a0000001");
        assert!(db.db_table(INFO).unwrap().get_raw_row("tags").is_none());
    }

    #[test]
    fn property_reorder_leaves_soft_deleted_and_malformed_builtins_untouched() {
        for soft_deleted in [false, true] {
            let [mut db, _] = property_replicas(&[("anchor", "a1")]);
            let definition = if soft_deleted {
                json!({"id": "tags", "type": "tags", "index": "a0000001"})
            } else {
                json!({"id": "tags", "index": "a0000001"})
            };
            db.upsert_db_row(INFO, &definition).unwrap();
            if soft_deleted {
                db.soft_delete_db_row(INFO, "tags").unwrap().unwrap();
            }
            db.drain_pending_updates();
            let prior = db.db_table(INFO).unwrap().encode_update_v1().unwrap();
            for (source, target, after) in [("tags", "anchor", true), ("anchor", "tags", false)] {
                assert!(WorkspaceSession::reorder_workspace_property_in(
                    &mut db, source, target, after,
                )
                .unwrap()
                .is_none());
            }
            assert!(db.pending_updates().is_empty());
            assert_eq!(
                db.db_table(INFO).unwrap().encode_update_v1().unwrap(),
                prior
            );
        }
    }

    #[test]
    fn concurrent_first_visibility_edit_and_reorder_take_the_same_initial_definition() {
        let read_journal = |db: &WorkspaceDb| {
            db.db_table(INFO)
                .unwrap()
                .get_row::<DocCustomPropertyInfoRow>("journal")
                .unwrap()
                .unwrap()
        };
        for left_edits_visibility in [false, true] {
            let [mut left, mut right] = property_replicas(&[("anchor", "a1")]);
            let (visibility, reorder) = if left_edits_visibility {
                (&mut left, &mut right)
            } else {
                (&mut right, &mut left)
            };
            let visibility_update = WorkspaceSession::edit_custom_property_in(
                visibility,
                "journal",
                None,
                Some("always-show"),
                false,
            )
            .unwrap()
            .unwrap();
            let reorder_update = WorkspaceSession::reorder_property_with_index_random(
                reorder,
                "journal",
                "anchor",
                true,
                |bytes| {
                    bytes.fill(0);
                    Ok(())
                },
            )
            .unwrap()
            .unwrap();

            let visible = read_journal(visibility);
            let moved = read_journal(reorder);
            assert_eq!(visible.show.as_deref(), Some("always-show"));
            assert_eq!(visible.index.as_deref(), Some("a0000003"));
            assert_eq!(moved.show.as_deref(), Some("always-hide"));
            assert!(moved.index.as_deref().unwrap() > "a1");
            visibility.load_db_table(INFO, &reorder_update).unwrap();
            reorder.load_db_table(INFO, &visibility_update).unwrap();

            // Both first writes include the built-in defaults, as in the JS store.
            let expected = if left_edits_visibility {
                moved
            } else {
                visible
            };
            assert_eq!(read_journal(&left), expected);
            assert_eq!(read_journal(&right), expected);
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn rejected_property_push_keeps_the_entire_persist_batch_in_fifo_order() {
        use crate::{
            HostKind, remote::RemoteError, session_ops::RowStamp, test_peer::MemoryDocumentPeer,
        };

        let mut session = WorkspaceSession::new(
            "workspace",
            "user",
            1,
            HostKind::Native,
            "server",
            "https://example.com",
            1_000,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(MemoryDocumentPeer::with_push_error(
                RemoteError::ReadOnly,
            )))
            .unwrap();
        session.drain_stamped_persist_updates();
        let old_updates = {
            let mut directory = session.directory.lock_directory();
            [("old-1", "a1"), ("old-2", "a2")].map(|(id, index)| {
                directory
                    .db_mut()
                    .upsert_db_row(INFO, &json!({"id": id, "type": "text", "index": index}))
                    .unwrap()
            })
        };
        assert!(matches!(
            session.edit_custom_property("tags", None, Some("always-hide"), false, 1_020),
            Err(ClientError::Remote(RemoteError::ReadOnly))
        ));

        let updates = session.drain_stamped_persist_updates();
        assert_eq!(updates.len(), 3);
        assert_eq!(updates[0].0.update, old_updates[0]);
        assert_eq!(updates[1].0.update, old_updates[1]);
        assert_eq!(session.pending_persist_count(), 0);
        let mut reopened = WorkspaceDb::new("workspace", "user", 2);
        for (update, stamp) in updates {
            assert_eq!(stamp, RowStamp::UNPROVEN);
            assert_eq!(update.doc_id, INFO.local_doc_id());
            reopened.load_db_table(INFO, &update.update).unwrap();
        }
        assert_eq!(
            reopened
                .db_table(INFO)
                .unwrap()
                .get_row::<DocCustomPropertyInfoRow>("tags")
                .unwrap()
                .unwrap()
                .show
                .as_deref(),
            Some("always-hide")
        );
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn first_builtin_visibility_edit_replays_once_with_its_own_persist_stamp() {
        use crate::{HostKind, session_ops::RowProof, test_peer::MemoryDocumentPeer};

        let mut session = WorkspaceSession::new(
            "workspace",
            "user",
            1,
            HostKind::Native,
            "server",
            "https://example.com",
            1_000,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(MemoryDocumentPeer::default()))
            .unwrap();
        session.drain_stamped_persist_updates();
        let old_row = json!({"id": "old", "type": "text", "index": "a1"});
        let (old_update, base) = {
            let mut dir = session.directory.lock_directory();
            let db = dir.db_mut();
            let old_update = db.upsert_db_row(INFO, &old_row).unwrap();
            (
                old_update,
                db.db_table(INFO).unwrap().encode_update_v1().unwrap(),
            )
        };
        assert_eq!(session.pending_persist_count(), 1);
        assert!(
            !session
                .edit_custom_property("tags", None, Some("always-show"), false, 1_010)
                .unwrap()
        );
        assert_eq!(session.pending_persist_count(), 1);
        assert!(
            session
                .edit_custom_property("tags", None, Some("always-hide"), false, 1_020)
                .unwrap()
        );
        let updates = session.drain_stamped_persist_updates();
        let [(prior, prior_stamp), (visibility, visibility_stamp)] = updates.as_slice() else {
            panic!(
                "expected the prior update and one visibility update, got {}",
                updates.len()
            );
        };
        assert_eq!(prior.doc_id, INFO.local_doc_id());
        assert_eq!(prior.update, old_update);
        assert_eq!(prior_stamp.proof, RowProof::Unproven);
        assert_eq!(visibility.doc_id, INFO.local_doc_id());
        assert_eq!(visibility_stamp.event_ms, Some(1_020));
        assert!(matches!(visibility_stamp.proof, RowProof::Pushed(seq) if seq > 0));

        let mut reopened = WorkspaceDb::new("workspace", "user", 2);
        reopened.load_db_table(INFO, &base).unwrap();
        reopened.load_db_table(INFO, &visibility.update).unwrap();
        let table = reopened.db_table(INFO).unwrap();
        assert_eq!(table.get_raw_row("old"), Some(old_row));
        let tags = table
            .get_row::<DocCustomPropertyInfoRow>("tags")
            .unwrap()
            .unwrap();
        let mut expected = WorkspaceSession::builtin_property_definition("tags").unwrap();
        expected.show = Some("always-hide".into());
        assert_eq!(tags, expected);
    }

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
            [(&*second, Some("Journal 2")), (&*first, Some("Journal"))]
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

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn workspace_property_reorder_stamps_one_row_and_keeps_legacy_indices() {
        use crate::{HostKind, session_ops::RowProof, test_peer::MemoryDocumentPeer};

        let mut session = WorkspaceSession::new(
            "workspace",
            "user",
            1,
            HostKind::Native,
            "server",
            "https://example.com",
            1_000,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(MemoryDocumentPeer::default()))
            .unwrap();
        let input = [
            json!({"id": "a", "type": "text", "index": "a1", "name": "A"}),
            json!({"id": "b", "type": "text", "index": "a1", "name": "B"}),
            json!({"id": "legacy", "type": "text", "name": "Legacy"}),
        ];
        let base = {
            let mut dir = session.directory.lock_directory();
            let db = dir.db_mut();
            for row in &input {
                db.upsert_db_row(INFO, row).unwrap();
            }
            db.db_table(INFO).unwrap().encode_update_v1().unwrap()
        };
        session.drain_stamped_persist_updates();

        assert!(
            !session
                .reorder_workspace_property("tags", "a", true, 1_010)
                .unwrap()
        );
        assert_eq!(session.pending_persist_count(), 0);

        assert!(
            session
                .reorder_workspace_property("tags", "legacy", true, 1_020)
                .unwrap()
        );
        let updates = session.drain_stamped_persist_updates();
        let [(update, stamp)] = updates.as_slice() else {
            panic!("expected one definitions update, got {}", updates.len());
        };
        assert_eq!(update.doc_id, INFO.local_doc_id());
        assert_eq!(stamp.event_ms, Some(1_020));
        assert!(matches!(stamp.proof, RowProof::Pushed(seq) if seq > 0));

        let mut reopened = WorkspaceDb::new("workspace", "user", 2);
        reopened.load_db_table(INFO, &base).unwrap();
        reopened.load_db_table(INFO, &update.update).unwrap();
        let table = reopened.db_table(INFO).unwrap();
        for row in &input {
            let id = row["id"].as_str().unwrap();
            assert_eq!(table.get_raw_row(id).as_ref(), Some(row), "{id}");
        }
        let tags: DocCustomPropertyInfoRow = table.get_row("tags").unwrap().unwrap();
        assert!(tags.index.as_deref().unwrap() > "a1");
        assert_eq!(tags.property_type, "tags");
        assert_eq!(
            WorkspaceSession::custom_property_definitions(&reopened)
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            ["legacy", "a", "b", "tags"]
        );
    }

    #[test]
    fn property_names_use_only_explicit_names_of_live_definitions() {
        for (stored, deleted, expected) in [
            (None, false, ["Project", "Project 2"]),
            (Some("Project"), false, ["Project 2", "Project 3"]),
            (Some("Project"), true, ["Project", "Project 2"]),
        ] {
            let mut db = WorkspaceDb::new("workspace", "user", 1);
            if let Some(name) = stored {
                db.upsert_db_row(
                    INFO,
                    &json!({
                        "id": "template", "type": "template", "name": name, "isDeleted": deleted,
                        "index": "a00000031",
                    }),
                )
                .unwrap();
            }
            for name in expected {
                let (id, _) =
                    WorkspaceSession::create_custom_property_in(&mut db, "Project", "template")
                        .unwrap()
                        .expect("new template");
                let row = db
                    .db_table(INFO)
                    .unwrap()
                    .get_row::<DocCustomPropertyInfoRow>(&id)
                    .unwrap()
                    .expect("definition");
                assert_eq!(
                    row.name.as_deref(),
                    Some(name),
                    "stored={stored:?} deleted={deleted}"
                );
            }
            if let Some(name) = stored {
                let row = db
                    .db_table(INFO)
                    .unwrap()
                    .get_row::<DocCustomPropertyInfoRow>("template")
                    .unwrap()
                    .expect("existing template");
                assert_eq!(row.name.as_deref(), Some(name));
                assert_eq!(row.is_deleted, Some(deleted));
            }
        }
    }

    #[test]
    fn last_editor_definitions_can_repeat_but_document_values_remain_read_only() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        assert!(WorkspaceSession::can_create_workspace_property("updatedBy"));
        assert_eq!(
            WorkspaceSession::workspace_property_unique_id("updatedBy"),
            None
        );
        let (first, _) = WorkspaceSession::create_workspace_property_before_in(
            &mut db,
            "Last edited by",
            "updatedBy",
        )
        .unwrap()
        .expect("first definition");
        let (second, _) =
            WorkspaceSession::create_custom_property_in(&mut db, "Last edited by", "updatedBy")
                .unwrap()
                .expect("second definition");
        assert_ne!(first, second);
        let rows = WorkspaceSession::custom_property_definitions(&db);
        assert_eq!(
            rows.iter()
                .map(|row| (row.id.as_str(), row.name.as_deref()))
                .collect::<Vec<_>>(),
            [
                (first.as_str(), Some("Last edited by")),
                (second.as_str(), Some("Last edited by 2"))
            ]
        );
        for id in [first, second] {
            assert!(
                WorkspaceSession::set_custom_property_value_in(&mut db, "doc", &id, "member")
                    .unwrap()
                    .is_none()
            );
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

    #[test]
    fn lazy_custom_property_ops_handle_semi_corrupt_info_bystander_payloads_and_tombstones() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        db.upsert_db_row(
            INFO,
            &json!({"id": "prop-a", "name": "Alpha", "type": "text", "index": "a0"}),
        )
        .unwrap();
        db.upsert_db_row(
            INFO,
            &json!({"id": "semi-corrupt", "name": "Legacy", "type": "text", "isDeleted": "yes", "index": "a1"}),
        )
        .unwrap();

        // Semi-corrupt INFO row (`"isDeleted": "yes"`) remains writable and editable.
        assert!(
            WorkspaceSession::set_custom_property_value_in(
                &mut db,
                "doc-semi",
                "semi-corrupt",
                "kept",
            )
            .unwrap()
            .is_some()
        );
        assert!(
            WorkspaceSession::edit_custom_property_in(
                &mut db,
                "semi-corrupt",
                Some("Renamed"),
                Some("always-hide"),
                false,
            )
            .unwrap()
            .is_some()
        );
        assert!(
            WorkspaceSession::edit_custom_property_in(
                &mut db,
                "semi-corrupt",
                Some("Renamed"),
                Some("always-hide"),
                false,
            )
            .unwrap()
            .is_none()
        );

        // 3.2 MiB bystander fields in VALUES are skipped on reads and preserved on writes.
        let bystander = "x".repeat(3_200 * 1024);
        let extra = "y".repeat(64 * 1024);
        db.upsert_db_row(
            VALUES,
            &json!({
                "id": "doc-big",
                "custom:prop-a": "initial",
                "custom:bystander": bystander,
                "bigExtra": extra,
            }),
        )
        .unwrap();
        let big_rows = WorkspaceSession::custom_property_rows(&db, "doc-big");
        assert_eq!(
            big_rows
                .iter()
                .map(|(def, val)| (def.id.as_str(), val.as_str()))
                .collect::<Vec<_>>(),
            vec![("prop-a", "initial")]
        );
        // Verify raw VALUES write succeeded on semi-corrupt INFO row before deletion.
        assert_eq!(
            db.db_table(VALUES)
                .unwrap()
                .get_raw_row("doc-semi")
                .unwrap()["custom:semi-corrupt"],
            "kept"
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc-big", "prop-a", "initial")
                .unwrap()
                .is_none()
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc-big", "prop-a", "updated")
                .unwrap()
                .is_some()
        );
        let raw_big = db.db_table(VALUES).unwrap().get_raw_row("doc-big").unwrap();
        assert_eq!(raw_big["custom:prop-a"], "updated");
        assert_eq!(
            raw_big["custom:bystander"].as_str().map(str::len),
            Some(3_200 * 1024)
        );
        assert_eq!(raw_big["bigExtra"].as_str().map(str::len), Some(64 * 1024));

        // Missing/empty/soft-deleted VALUES rows keep exact prior/resurrection semantics.
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc-missing", "prop-a", "")
                .unwrap()
                .is_none()
        );
        db.upsert_db_row(VALUES, &json!({"id": "doc-deleted", "custom:prop-a": "v"}))
            .unwrap();
        db.soft_delete_db_row(VALUES, "doc-deleted").unwrap();
        assert_eq!(
            WorkspaceSession::custom_property_rows(&db, "doc-deleted")[0].1,
            ""
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc-deleted", "prop-a", "")
                .unwrap()
                .is_none()
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(&mut db, "doc-deleted", "prop-a", "new")
                .unwrap()
                .is_none()
        );

        // Soft-deleting semi-corrupt INFO row blocks subsequent edits and value writes.
        assert!(
            WorkspaceSession::edit_custom_property_in(&mut db, "semi-corrupt", None, None, true)
                .unwrap()
                .is_some()
        );
        assert!(
            WorkspaceSession::edit_custom_property_in(
                &mut db,
                "semi-corrupt",
                Some("AfterDelete"),
                None,
                false,
            )
            .unwrap()
            .is_none()
        );
        assert!(
            WorkspaceSession::set_custom_property_value_in(
                &mut db,
                "doc-semi",
                "semi-corrupt",
                "after-delete",
            )
            .unwrap()
            .is_none()
        );
    }
}
