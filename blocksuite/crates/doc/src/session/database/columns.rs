//! Column schema lifecycle CRDT operations for `affine:database`:
//! add / insert left / insert right, rename, type conversion with safe cell value coercion,
//! and delete with cascading view cleanup.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{
    DocError, DocResult,
    read::BlockContent,
    schema::{
        DatabaseCellSpec, DatabaseColumnSpec, default_database_column_width, json_to_session_value,
    },
};

use super::{
    PageCommit, PageDocSession, any_to_session_value,
    coerce::coerce_column_cells,
    ensure_database_block_exists,
    row_mutations::{live_database_row_ids, read_database_columns, read_database_prop_json},
    write_multi_row_cells_in_tx,
};

fn column_spec_to_session_value(col: &DatabaseColumnSpec) -> SessionValue {
    SessionValue::Map(vec![
        (
            "id".to_string(),
            SessionValue::Any(Any::String(col.id.clone())),
        ),
        (
            "type".to_string(),
            SessionValue::Any(Any::String(col.column_type.clone())),
        ),
        (
            "name".to_string(),
            SessionValue::Any(Any::String(col.name.clone())),
        ),
        ("data".to_string(), json_to_session_value(&col.data)),
    ])
}

fn find_column_index_in_tx(
    page: &PageDocSession,
    block_id: &str,
    column_id: &str,
) -> DocResult<Option<(usize, TypeTarget)>> {
    let cols_target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:columns"));
    let items = page.inner().read_array(&cols_target)?;
    for (idx, item) in items.into_iter().enumerate() {
        match item {
            SessionReadValue::Map(map_id) => {
                let target = TypeTarget::Identity(map_id);
                if matches!(
                    page.inner().get_map_value(&target, "id")?,
                    Some(SessionReadValue::Any(Any::String(ref id))) if id == column_id
                ) {
                    return Ok(Some((idx, target)));
                }
            }
            SessionReadValue::Any(Any::Object(obj)) => {
                if matches!(obj.get("id"), Some(Any::String(id)) if id == column_id) {
                    return Ok(Some((idx, cols_target)));
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

fn prune_filter_node(node: &JsonValue, column_id: &str) -> Option<JsonValue> {
    let obj = node.as_object()?;
    let node_type = obj.get("type").and_then(JsonValue::as_str).unwrap_or("");
    if node_type == "group" {
        let mut next = obj.clone();
        let conds = obj
            .get("conditions")
            .and_then(JsonValue::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|child| prune_filter_node(child, column_id))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        next.insert("conditions".to_string(), JsonValue::Array(conds));
        return Some(JsonValue::Object(next));
    }
    let left_name = obj
        .get("left")
        .and_then(|l| l.get("name"))
        .and_then(JsonValue::as_str);
    if left_name == Some(column_id) {
        None
    } else {
        Some(node.clone())
    }
}

fn prune_sort_json(sort: &JsonValue, column_id: &str) -> Option<JsonValue> {
    let obj = sort.as_object()?;
    let items = obj.get("sortBy").and_then(JsonValue::as_array)?;
    let filtered: Vec<JsonValue> = items
        .iter()
        .filter(|rule| {
            rule.get("ref")
                .and_then(|r| r.get("name"))
                .and_then(JsonValue::as_str)
                != Some(column_id)
        })
        .cloned()
        .collect();
    if filtered.len() == items.len() {
        return None;
    }
    let mut next = obj.clone();
    next.insert("sortBy".to_string(), JsonValue::Array(filtered));
    Some(JsonValue::Object(next))
}

fn view_col_entry(col_id: &str, column_type: &str) -> SessionValue {
    SessionValue::Map(vec![
        (
            "id".to_string(),
            SessionValue::Any(Any::String(col_id.to_string())),
        ),
        (
            "width".to_string(),
            SessionValue::Any(Any::Integer(i32::from(default_database_column_width(
                column_type,
            )))),
        ),
    ])
}

impl PageDocSession {
    /// Add a new column to `prop:columns` (at `insert_index` if provided, else appended) and
    /// mirror it into `view.columns` of the target view (or all Table views when `view_id` is
    /// `None`), materializing `view.columns` first when empty so the column lands in the exact
    /// requested slot, in one tracked undo step.
    pub fn add_database_column(
        &mut self,
        block_id: &str,
        view_id: Option<&str>,
        spec: DatabaseColumnSpec,
        insert_index: Option<usize>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if spec.id.is_empty() {
            return Err(DocError::InvalidState(
                "database column id cannot be empty".into(),
            ));
        }
        let columns = read_database_columns(self, block_id)?;
        if columns
            .as_deref()
            .is_some_and(|cols| cols.iter().any(|c| c.id == spec.id))
        {
            return Err(DocError::InvalidState(format!(
                "database column id `{}` already exists",
                spec.id
            )));
        }
        let existing_row_ids = match columns {
            Some(_) if spec.column_type == "multi-select" => live_database_row_ids(self, block_id)?,
            _ => Vec::new(),
        };
        let columns = columns.unwrap_or_default();

        let block_id = block_id.to_string();
        let view_id = view_id.map(str::to_string);
        self.structural_edit(now_ms, move |page| {
            let db_path = TypePath::root("blocks").key(&block_id);
            let cols_target = TypeTarget::Path(db_path.clone().key("prop:columns"));
            let existing = page.inner().read_array(&cols_target).unwrap_or_default();
            let col_val = column_spec_to_session_value(&spec);
            if let Some(idx) = insert_index {
                let clamped = idx.min(existing.len()) as u64;
                page.session_mut_in_tx()?
                    .array_insert(&cols_target, clamped, vec![col_val])?;
            } else {
                page.session_mut_in_tx()?
                    .array_push(&cols_target, vec![col_val])?;
            }

            // Mirror into view.columns so explicit view column order stays consistent.
            let views_target = TypeTarget::Path(db_path.key("prop:views"));
            if let Ok(views) = page.inner().read_array(&views_target) {
                for view_item in views {
                    let SessionReadValue::Map(view_map_id) = view_item else {
                        continue;
                    };
                    let view_target = TypeTarget::Identity(view_map_id);
                    let vid = match page.inner().get_map_value(&view_target, "id")? {
                        Some(SessionReadValue::Any(Any::String(s))) => s,
                        _ => continue,
                    };
                    let mode = match page.inner().get_map_value(&view_target, "mode")? {
                        Some(SessionReadValue::Any(Any::String(s))) => s,
                        _ => String::new(),
                    };
                    let matches_target = view_id
                        .as_deref()
                        .map_or(mode == "table", |target| target == vid);
                    if !matches_target {
                        continue;
                    }
                    let new_entry = view_col_entry(&spec.id, &spec.column_type);
                    match page.inner().get_map_value(&view_target, "columns")? {
                        Some(SessionReadValue::Array(arr_id)) => {
                            let arr_target = TypeTarget::Identity(arr_id);
                            let cur = page.inner().read_array(&arr_target).unwrap_or_default();
                            if cur.is_empty() && !columns.is_empty() {
                                let mut entries: Vec<SessionValue> = columns
                                    .iter()
                                    .map(|col| view_col_entry(&col.id, &col.column_type))
                                    .collect();
                                if let Some(idx) = insert_index {
                                    let pos = idx.min(entries.len());
                                    entries.insert(pos, new_entry);
                                } else {
                                    entries.push(new_entry);
                                }
                                page.session_mut_in_tx()?.array_push(&arr_target, entries)?;
                            } else if let Some(idx) = insert_index {
                                let clamped = idx.min(cur.len()) as u64;
                                page.session_mut_in_tx()?.array_insert(
                                    &arr_target,
                                    clamped,
                                    vec![new_entry],
                                )?;
                            } else {
                                page.session_mut_in_tx()?
                                    .array_push(&arr_target, vec![new_entry])?;
                            }
                        }
                        None => {
                            let mut entries: Vec<SessionValue> = columns
                                .iter()
                                .map(|col| view_col_entry(&col.id, &col.column_type))
                                .collect();
                            if let Some(idx) = insert_index {
                                let pos = idx.min(entries.len());
                                entries.insert(pos, new_entry);
                            } else {
                                entries.push(new_entry);
                            }
                            page.session_mut_in_tx()?.map_set(
                                &view_target,
                                "columns".to_string(),
                                SessionValue::Array(entries),
                            )?;
                        }
                        _ => {}
                    }
                }
            }
            if spec.column_type == "multi-select" && !existing_row_ids.is_empty() {
                let init_rows: Vec<(String, Vec<(String, SessionValue)>)> = existing_row_ids
                    .into_iter()
                    .map(|row_id| {
                        (
                            row_id,
                            vec![(
                                spec.id.clone(),
                                DatabaseCellSpec::MultiSelect(Vec::new()).into_session_value(),
                            )],
                        )
                    })
                    .collect();
                write_multi_row_cells_in_tx(page, &block_id, init_rows)?;
            }
            Ok(())
        })
    }

    /// Rename one column in `prop:columns` in one tracked undo step.
    pub fn rename_database_column(
        &mut self,
        block_id: &str,
        column_id: &str,
        new_name: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let block_id = block_id.to_string();
        let column_id = column_id.to_string();
        let new_name = new_name.to_string();
        self.structural_edit(now_ms, move |page| {
            let _ = update_column_fields_in_tx(
                page,
                &block_id,
                &column_id,
                vec![("name", SessionValue::Any(Any::String(new_name)))],
            )?;
            Ok(())
        })
    }

    /// Delete a non-title column from `prop:columns`, every view's `columns`/`filter`/`sort`/
    /// `groupBy`/`date` metadata, and every row's `prop:cells[row_id]` map in one tracked undo
    /// step.
    pub fn delete_database_column(
        &mut self,
        block_id: &str,
        column_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if column_id == "title" {
            return Err(DocError::InvalidState(
                "cannot delete the title column".into(),
            ));
        }
        let Some(columns) = read_database_columns(self, block_id)? else {
            return Err(DocError::BlockNotFound(block_id.to_string()));
        };
        let is_title_col = columns
            .iter()
            .find(|c| c.id == column_id)
            .is_some_and(|c| c.column_type == "title");
        if is_title_col {
            return Err(DocError::InvalidState(
                "cannot delete the title column".into(),
            ));
        }

        // Precompute cascading view filter/sort/groupBy/date cleanups from `prop:views`.
        let mut view_cleanups: BTreeMap<
            String,
            (Option<JsonValue>, Option<JsonValue>, bool, bool),
        > = BTreeMap::new();
        let views = read_database_prop_json(self, block_id, "prop:views")?;
        for view in views.iter().filter_map(JsonValue::as_array).flatten() {
            let Some(id) = view.get("id").and_then(JsonValue::as_str) else {
                continue;
            };
            let column_ref = |obj: Option<&JsonValue>, key: &str| {
                obj.and_then(JsonValue::as_object)
                    .and_then(|o| o.get(key))
                    .and_then(JsonValue::as_str)
                    == Some(column_id)
            };
            let next_filter = view.get("filter").and_then(|f| {
                let pruned = prune_filter_node(f, column_id)?;
                (&pruned != f).then_some(pruned)
            });
            let next_sort = view.get("sort").and_then(|s| prune_sort_json(s, column_id));
            let clear_group_by = column_ref(view.get("groupBy"), "columnId");
            let date = view.get("date");
            let clear_date_col =
                column_ref(date, "startColumnId") || column_ref(date, "endColumnId");
            if next_filter.is_some() || next_sort.is_some() || clear_group_by || clear_date_col {
                view_cleanups.insert(
                    id.to_string(),
                    (next_filter, next_sort, clear_group_by, clear_date_col),
                );
            }
        }

        let block_id = block_id.to_string();
        let column_id = column_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let db_path = TypePath::root("blocks").key(&block_id);
            let cols_target = TypeTarget::Path(db_path.clone().key("prop:columns"));
            if let Some((idx, _)) = find_column_index_in_tx(page, &block_id, &column_id)? {
                page.session_mut_in_tx()?
                    .array_remove(&cols_target, idx as u64, 1)?;
            }

            // Remove from every view's `columns`, `filter`, `sort`, `groupBy`, and `date`.
            let views_target = TypeTarget::Path(db_path.clone().key("prop:views"));
            if let Ok(views) = page.inner().read_array(&views_target) {
                for view_item in views {
                    let SessionReadValue::Map(view_map_id) = view_item else {
                        continue;
                    };
                    let view_target = TypeTarget::Identity(view_map_id);
                    if let Some(SessionReadValue::Array(arr_id)) =
                        page.inner().get_map_value(&view_target, "columns")?
                    {
                        let arr_target = TypeTarget::Identity(arr_id);
                        let items = page.inner().read_array(&arr_target).unwrap_or_default();
                        let mut remove_indices = Vec::new();
                        for (i, item) in items.into_iter().enumerate() {
                            let matches_col = match item {
                                SessionReadValue::Map(mid) => matches!(
                                    page.inner().get_map_value(&TypeTarget::Identity(mid), "id")?,
                                    Some(SessionReadValue::Any(Any::String(ref id))) if id == &column_id
                                ),
                                SessionReadValue::Any(Any::Object(obj)) => {
                                    matches!(obj.get("id"), Some(Any::String(id)) if id == &column_id)
                                }
                                _ => false,
                            };
                            if matches_col {
                                remove_indices.push(i as u64);
                            }
                        }
                        for idx in remove_indices.into_iter().rev() {
                            page.session_mut_in_tx()?
                                .array_remove(&arr_target, idx, 1)?;
                        }
                    }

                    let vid = match page.inner().get_map_value(&view_target, "id")? {
                        Some(SessionReadValue::Any(Any::String(s))) => Some(s),
                        _ => None,
                    };
                    if let Some((next_filter, next_sort, clear_gb, clear_date)) =
                        vid.as_deref().and_then(|id| view_cleanups.get(id))
                    {
                        if let Some(f) = next_filter {
                            page.session_mut_in_tx()?.map_set(
                                &view_target,
                                "filter".to_string(),
                                json_to_session_value(f),
                            )?;
                        }
                        if let Some(s) = next_sort {
                            page.session_mut_in_tx()?.map_set(
                                &view_target,
                                "sort".to_string(),
                                json_to_session_value(s),
                            )?;
                        }
                        if *clear_gb {
                            let _ = page.session_mut_in_tx()?.map_remove(&view_target, "groupBy");
                        }
                        if *clear_date {
                            if page.inner().get_map_value(&view_target, "date")?.is_some() {
                                let _ = page.session_mut_in_tx()?.map_remove(&view_target, "date");
                            }
                            if let Some(SessionReadValue::Map(header_id)) =
                                page.inner().get_map_value(&view_target, "header")?
                            {
                                let h_target = TypeTarget::Identity(header_id);
                                if page
                                    .inner()
                                    .get_map_value(&h_target, "dateColumn")?
                                    .is_some()
                                {
                                    let _ = page
                                        .session_mut_in_tx()?
                                        .map_remove(&h_target, "dateColumn");
                                }
                            }
                        }
                    }
                }
            }

            // Remove cell entries for this column across all rows.
            let cells_target = TypeTarget::Path(db_path.key("prop:cells"));
            if let Ok(rows) = page.inner().read_map(&cells_target) {
                for (row_id, row_val) in rows {
                    match row_val {
                        SessionReadValue::Map(row_map_id) => {
                            let row_target = TypeTarget::Identity(row_map_id);
                            if page.inner().get_map_value(&row_target, &column_id)?.is_some() {
                                page.session_mut_in_tx()?
                                    .map_remove(&row_target, &column_id)?;
                            }
                        }
                        SessionReadValue::Any(Any::Object(mut row_obj)) => {
                            if row_obj.remove(&column_id).is_some() {
                                let upgraded = SessionValue::Map(
                                    row_obj
                                        .into_iter()
                                        .map(|(k, v)| (k, any_to_session_value(v)))
                                        .collect(),
                                );
                                page.session_mut_in_tx()?
                                    .map_set(&cells_target, row_id, upgraded)?;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(())
        })
    }

    /// Change a non-title column's type (`rich-text`, `select`, `multi-select`, `number`,
    /// `checkbox`, `date`, `progress`, `link`) and safely coerce all existing cell values
    /// (clearing empty/blank or unparseable cells to `Null` and synthesizing client-scoped select
    /// options when converting into `select`/`multi-select`), in one tracked undo step.
    pub fn change_database_column_type(
        &mut self,
        block_id: &str,
        column_id: &str,
        target_type: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if target_type == "title" {
            return Err(DocError::InvalidState(
                "cannot convert a non-title column to title".into(),
            ));
        }
        let snap = self.read_page_snapshot_arc()?;
        let Some(BlockContent::Database(db)) = snap.block(block_id).map(|b| &b.content) else {
            return Err(DocError::BlockNotFound(block_id.to_string()));
        };
        let Some(old_col) = db.columns.iter().find(|c| c.id == column_id).cloned() else {
            return Ok(None);
        };
        if old_col.column_type == "title" {
            return Err(DocError::InvalidState(
                "cannot change the type of the title column".into(),
            ));
        }
        if old_col.column_type == target_type {
            return Ok(None);
        }

        let (new_data, mut coerced_cells) =
            coerce_column_cells(db, &old_col, column_id, target_type, self.client_id());
        if target_type == "multi-select" {
            for (_, spec) in &mut coerced_cells {
                if *spec == DatabaseCellSpec::Null {
                    *spec = DatabaseCellSpec::MultiSelect(Vec::new());
                }
            }
            let coerced_rows: BTreeSet<&str> =
                coerced_cells.iter().map(|(rid, _)| rid.as_str()).collect();
            let empty_rows: Vec<_> = db
                .rows
                .iter()
                .filter(|row| !coerced_rows.contains(row.row_id.as_str()))
                .map(|row| {
                    (
                        row.row_id.clone(),
                        DatabaseCellSpec::MultiSelect(Vec::new()),
                    )
                })
                .collect();
            coerced_cells.extend(empty_rows);
        }
        let mut pruned_view_filters: BTreeMap<String, JsonValue> = BTreeMap::new();
        for view in &db.views {
            if let Some(f) = &view.filter
                && let Some(pruned) = prune_filter_node(f, column_id)
                && &pruned != f
            {
                pruned_view_filters.insert(view.id.clone(), pruned);
            }
        }

        drop(snap);

        let block_id = block_id.to_string();
        let column_id = column_id.to_string();
        let target_type = target_type.to_string();
        self.structural_edit(now_ms, move |page| {
            if !update_column_fields_in_tx(
                page,
                &block_id,
                &column_id,
                vec![
                    ("type", SessionValue::Any(Any::String(target_type))),
                    ("data", json_to_session_value(&new_data)),
                ],
            )? {
                return Ok(());
            }
            if !pruned_view_filters.is_empty() {
                let views_target =
                    TypeTarget::Path(TypePath::root("blocks").key(&block_id).key("prop:views"));
                if let Ok(views) = page.inner().read_array(&views_target) {
                    for view_item in views {
                        let SessionReadValue::Map(view_map_id) = view_item else {
                            continue;
                        };
                        let view_target = TypeTarget::Identity(view_map_id);
                        if let Some(SessionReadValue::Any(Any::String(vid))) =
                            page.inner().get_map_value(&view_target, "id")?
                            && let Some(next_f) = pruned_view_filters.get(&vid)
                        {
                            page.session_mut_in_tx()?.map_set(
                                &view_target,
                                "filter".to_string(),
                                json_to_session_value(next_f),
                            )?;
                        }
                    }
                }
            }
            let row_updates: Vec<(String, Vec<(String, SessionValue)>)> = coerced_cells
                .into_iter()
                .map(|(row_id, coerced)| {
                    (
                        row_id,
                        vec![(column_id.clone(), coerced.into_session_value())],
                    )
                })
                .collect();
            write_multi_row_cells_in_tx(page, &block_id, row_updates)
        })
    }
}

/// Update fields on `column_id` inside `prop:columns`, folding the new fields directly into the
/// upgraded `SessionValue::Map` if the column was stored as a legacy `Any::Object` scalar.
pub(super) fn update_column_fields_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    column_id: &str,
    fields: Vec<(&str, SessionValue)>,
) -> DocResult<bool> {
    let Some((idx, target)) = find_column_index_in_tx(page, block_id, column_id)? else {
        return Ok(false);
    };
    let cols_target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:columns"));
    if target != cols_target {
        for (k, v) in fields {
            page.session_mut_in_tx()?
                .map_set(&target, k.to_string(), v)?;
        }
        return Ok(true);
    }
    let items = page.inner().read_array(&cols_target)?;
    let Some(SessionReadValue::Any(Any::Object(mut obj))) = items.into_iter().nth(idx) else {
        return Ok(false);
    };
    for (k, _) in &fields {
        obj.remove(*k);
    }
    let mut entries: Vec<(String, SessionValue)> = obj
        .into_iter()
        .map(|(k, v)| (k, any_to_session_value(v)))
        .collect();
    for (k, v) in fields {
        entries.push((k.to_string(), v));
    }
    page.session_mut_in_tx()?
        .array_remove(&cols_target, idx as u64, 1)?;
    page.session_mut_in_tx()?.array_insert(
        &cols_target,
        idx as u64,
        vec![SessionValue::Map(entries)],
    )?;
    Ok(true)
}
