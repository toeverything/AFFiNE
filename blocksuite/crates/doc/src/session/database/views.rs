//! View configuration CRDT operations for `affine:database`:
//! column width resize, column reorder, footer statistics, filter, sort, and group-by persistence.

use serde_json::{Map as JsonMap, Value as JsonValue, json};
use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{
    DocError, DocResult,
    read::{DatabaseGroupBy, DatabaseViewColumn},
    schema::{default_database_column_width, json_to_session_value, min_database_column_width},
};

use super::{
    PageCommit, PageDocSession, any_to_session_value, ensure_database_block_exists,
    keyed_entries::{entry_field, entry_key, take_keyed_entry, upsert_keyed_field},
    row_mutations::read_database_columns,
};

fn find_view(
    page: &PageDocSession,
    block_id: &str,
    view_id: &str,
) -> DocResult<Option<(TypeTarget, u64, SessionReadValue)>> {
    let views = TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:views"));
    for (index, item) in page.inner().read_array(&views)?.into_iter().enumerate() {
        if entry_key(page, &item, "id")?.as_deref() == Some(view_id) {
            return Ok(Some((views, index as u64, item)));
        }
    }
    Ok(None)
}

pub(super) fn find_view_target_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    view_id: &str,
) -> DocResult<Option<TypeTarget>> {
    let Some((views, index, item)) = find_view(page, block_id, view_id)? else {
        return Ok(None);
    };
    match item {
        SessionReadValue::Map(id) => Ok(Some(TypeTarget::Identity(id))),
        SessionReadValue::Any(Any::Object(obj)) => {
            let upgraded = SessionValue::Map(
                obj.into_iter()
                    .map(|(k, v)| (k, any_to_session_value(v)))
                    .collect(),
            );
            page.inner_mut().array_remove(&views, index, 1)?;
            page.inner_mut()
                .array_insert(&views, index, vec![upgraded])?;
            match page.inner().read_array_at(&views, index)? {
                Some(SessionReadValue::Map(id)) => Ok(Some(TypeTarget::Identity(id))),
                _ => Ok(None),
            }
        }
        _ => unreachable!("Only map entries have a view ID"),
    }
}

fn view_column_to_session_value(col: &DatabaseViewColumn) -> SessionValue {
    let mut entries = vec![(
        "id".to_string(),
        SessionValue::Any(Any::String(col.id.clone())),
    )];
    if let Some(w) = col.width {
        entries.push((
            "width".to_string(),
            SessionValue::Any(Any::Float64(w.into())),
        ));
    }
    if let Some(hide) = col.hide {
        entries.push((
            "hide".to_string(),
            SessionValue::Any(if hide { Any::True } else { Any::False }),
        ));
    }
    if let Some(calc) = &col.stat_calc_type {
        entries.push((
            "statCalcType".to_string(),
            SessionValue::Any(Any::String(calc.clone())),
        ));
    }
    SessionValue::Map(entries)
}

fn group_by_to_json(group_by: &DatabaseGroupBy) -> JsonValue {
    let mut obj = JsonMap::new();
    obj.insert(
        "type".to_string(),
        JsonValue::String(if group_by.kind.is_empty() {
            "groupBy".to_string()
        } else {
            group_by.kind.clone()
        }),
    );
    obj.insert(
        "columnId".to_string(),
        JsonValue::String(group_by.column_id.clone()),
    );
    obj.insert("name".to_string(), JsonValue::String(group_by.name.clone()));
    if let Some(sort) = &group_by.sort {
        obj.insert("sort".to_string(), json!({ "desc": sort == "desc" }));
    }
    if let Some(hide_empty) = group_by.hide_empty {
        obj.insert("hideEmpty".to_string(), JsonValue::Bool(hide_empty));
    }
    JsonValue::Object(obj)
}

/// The `columns` list of a view as a `Y.Array`. A missing or atomic list becomes one first.
fn view_columns_array(page: &mut PageDocSession, view: &TypeTarget) -> DocResult<TypeTarget> {
    let columns = match page.inner().get_map_value(view, "columns")? {
        Some(SessionReadValue::Array(id)) => return Ok(TypeTarget::Identity(id)),
        Some(SessionReadValue::Any(Any::Array(values))) => {
            values.into_iter().map(SessionValue::Any).collect()
        }
        _ => Vec::new(),
    };
    page.inner_mut()
        .map_set(view, "columns".to_string(), SessionValue::Array(columns))?;
    match page.inner().get_map_value(view, "columns")? {
        Some(SessionReadValue::Array(id)) => Ok(TypeTarget::Identity(id)),
        _ => Err(DocError::InvalidState(
            "Database view columns are not an array".into(),
        )),
    }
}

impl PageDocSession {
    fn set_view_column_field_in_view(
        &mut self,
        (block_id, view_id, column_id): (&str, &str, &str),
        view: &SessionReadValue,
        field: &str,
        value: Any,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let columns = entry_field(self, view, "columns")?;
        let current = DatabaseViewColumn::project_column(self, columns.as_ref(), column_id)?;
        let unchanged = match (field, &value) {
            ("width", Any::Float64(width)) => {
                current.and_then(|column| column.width) == Some(width.0)
            }
            ("hide", Any::True | Any::False) => {
                current.and_then(|column| column.hide).unwrap_or(false)
                    == matches!(value, Any::True)
            }
            ("statCalcType", Any::String(calc)) => {
                current
                    .as_ref()
                    .and_then(|column| column.stat_calc_type.as_deref())
                    .unwrap_or("none")
                    == calc
            }
            _ => unreachable!("Unsupported database view column field"),
        };
        if unchanged {
            return Ok(None);
        }
        self.structural_edit(now_ms, move |page| {
            let Some(view) = find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let columns = view_columns_array(page, &view)?;
            upsert_keyed_field(
                page,
                &columns,
                ("id", column_id),
                (field, SessionValue::Any(value)),
            )
        })
    }

    fn set_view_column_field(
        &mut self,
        (block_id, view_id, column_id): (&str, &str, &str),
        field: &str,
        value: Any,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let Some((_, _, view)) = find_view(self, block_id, view_id)? else {
            return Ok(None);
        };
        self.set_view_column_field_in_view(
            (block_id, view_id, column_id),
            &view,
            field,
            value,
            now_ms,
        )
    }

    /// Write a supported footer statistic into one view column in one undo step.
    pub fn set_database_view_column_stat(
        &mut self,
        block_id: &str,
        view_id: &str,
        column_id: &str,
        calc: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let calc = match calc {
            "avg" => "average",
            "none"
            | "count-all"
            | "count-values"
            | "count-unique-values"
            | "count-empty"
            | "count-not-empty"
            | "percent-empty"
            | "percent-not-empty"
            | "sum"
            | "average"
            | "median"
            | "min"
            | "max"
            | "range" => calc,
            _ => return Ok(None),
        };
        self.set_view_column_field(
            (block_id, view_id, column_id),
            "statCalcType",
            Any::String(calc.to_string()),
            now_ms,
        )
    }

    /// Persist one column's width (clamped to [`min_database_column_width`]) into
    /// `prop:views[view_id].columns` in one tracked undo step.
    ///
    /// Returns `Ok(None)` without writing CRDT state or undo history when `column_id` is absent
    /// from the current schema and is not a valid implicit title column for `view_id`.
    pub fn set_database_view_column_width(
        &mut self,
        block_id: &str,
        view_id: &str,
        column_id: &str,
        width: f64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let Some((_, _, view)) = find_view(self, block_id, view_id)? else {
            return Ok(None);
        };
        let schema_columns = read_database_columns(self, block_id)?.unwrap_or_default();
        let kind = if let Some(col) = schema_columns.iter().find(|c| c.id == column_id) {
            col.column_type.as_str()
        } else {
            let header_title_col = entry_field(self, &view, "header")?
                .map(|value| self.export_y_value(&value))
                .transpose()?
                .and_then(|v| {
                    v.as_object()?
                        .get("titleColumn")?
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_string)
                });
            let valid_implicit_title = (schema_columns.is_empty() && column_id == "title")
                || (header_title_col.as_deref() == Some(column_id) && column_id == "title");
            if !valid_implicit_title {
                return Ok(None);
            }
            "title"
        };
        let min_w = f64::from(min_database_column_width(kind));
        let clamped_w = if width.is_finite() {
            width.max(min_w).round()
        } else {
            f64::from(default_database_column_width(kind))
        };
        self.set_view_column_field_in_view(
            (block_id, view_id, column_id),
            &view,
            "width",
            Any::Float64(clamped_w.into()),
            now_ms,
        )
    }

    /// Set `hide: hidden` on one column inside `prop:views[view_id].columns` in one tracked undo
    /// step, appending a view column entry if not yet listed.
    pub fn set_database_view_column_hidden(
        &mut self,
        block_id: &str,
        view_id: &str,
        column_id: &str,
        hidden: bool,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_view_column_field(
            (block_id, view_id, column_id),
            "hide",
            if hidden { Any::True } else { Any::False },
            now_ms,
        )
    }

    /// Reorder one column inside `prop:views[view_id].columns` to `to_index` in one tracked undo
    /// step. Schema columns not yet listed in `view.columns` get an entry first, in their display
    /// order, so reordering is deterministic. Only the moved entry is removed and inserted, so
    /// concurrent edits to the other column entries merge.
    pub fn reorder_database_view_column(
        &mut self,
        block_id: &str,
        view_id: &str,
        column_id: &str,
        to_index: usize,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let Some(schema_columns) = read_database_columns(self, block_id)? else {
            return Err(DocError::BlockNotFound(block_id.to_string()));
        };
        let Some((_, _, view)) = find_view(self, block_id, view_id)? else {
            return Ok(None);
        };
        let columns = entry_field(self, &view, "columns")?
            .map(|value| self.export_y_value(&value))
            .transpose()?;
        let header = entry_field(self, &view, "header")?
            .map(|value| self.export_y_value(&value))
            .transpose()?;
        let header_title_col = header
            .as_ref()
            .and_then(|v| v.as_object())
            .and_then(|obj| obj.get("titleColumn"))
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty());
        let implicit_title_id = header_title_col.map(str::to_string).or_else(|| {
            (schema_columns.is_empty() || column_id == "title").then(|| "title".into())
        });

        // Complete column list in current display order, one entry per column ID.
        let mut ordered: Vec<String> = DatabaseViewColumn::project(columns.as_ref())
            .into_iter()
            .map(|c| c.id)
            .collect();
        let mut title_missing = None;
        if let Some(tid) = implicit_title_id
            && !schema_columns.iter().any(|c| c.id == tid)
            && !ordered.contains(&tid)
        {
            ordered.insert(0, tid.clone());
            title_missing = Some(view_column_to_session_value(&DatabaseViewColumn {
                id: tid,
                width: Some(f64::from(default_database_column_width("title"))),
                hide: None,
                stat_calc_type: None,
            }));
        }
        let mut missing = Vec::new();
        for schema_col in &schema_columns {
            if !ordered.contains(&schema_col.id) {
                ordered.push(schema_col.id.clone());
                missing.push(view_column_to_session_value(&DatabaseViewColumn {
                    id: schema_col.id.clone(),
                    width: Some(f64::from(default_database_column_width(
                        &schema_col.column_type,
                    ))),
                    hide: None,
                    stat_calc_type: None,
                }));
            }
        }
        let Some(from_idx) = ordered.iter().position(|c| c == column_id) else {
            return Ok(None);
        };
        let target_idx = to_index.min(ordered.len().saturating_sub(1));
        let needs_move = from_idx != target_idx;
        if !needs_move && title_missing.is_none() {
            return Ok(None);
        }
        let next_id = if needs_move {
            let moved = ordered.remove(from_idx);
            ordered.insert(target_idx, moved);
            ordered.get(target_idx + 1).cloned()
        } else {
            None
        };

        self.structural_edit(now_ms, move |page| {
            let Some(view) = find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let columns = view_columns_array(page, &view)?;
            if let Some(title_entry) = title_missing {
                page.inner_mut()
                    .array_insert(&columns, 0, vec![title_entry])?;
            }
            if !missing.is_empty() {
                page.inner_mut().array_push(&columns, missing)?;
            }
            if needs_move {
                let Some(moved) = take_keyed_entry(page, &columns, ("id", column_id))? else {
                    return Ok(());
                };
                let mut stored = Vec::new();
                for item in page.inner().read_array(&columns)? {
                    stored.push(entry_key(page, &item, "id")?);
                }
                // Insert before the first entry of the column that follows in the new order.
                let to = next_id
                    .and_then(|next| stored.iter().position(|k| k.as_deref() == Some(&next)))
                    .unwrap_or(stored.len());
                page.inner_mut()
                    .array_insert(&columns, to as u64, vec![moved])?;
            }
            Ok(())
        })
    }

    /// Persist `filter` (`FilterGroup` JSON, or `None` to clear) on `prop:views[view_id]` in one
    /// tracked undo step.
    pub fn set_database_view_filter(
        &mut self,
        block_id: &str,
        view_id: &str,
        filter: Option<JsonValue>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let block_id = block_id.to_string();
        let view_id = view_id.to_string();
        let wire_filter = filter.unwrap_or_else(|| {
            json!({
                "type": "group",
                "op": "and",
                "conditions": []
            })
        });
        self.structural_edit(now_ms, move |page| {
            let Some(view_target) = find_view_target_in_tx(page, &block_id, &view_id)? else {
                return Ok(());
            };
            page.inner_mut().map_set(
                &view_target,
                "filter".to_string(),
                json_to_session_value(&wire_filter),
            )?;
            Ok(())
        })
    }

    /// Persist `sort` (`{ sortBy: [...] }` JSON, or `None` to clear) on `prop:views[view_id]` in
    /// one tracked undo step.
    pub fn set_database_view_sort(
        &mut self,
        block_id: &str,
        view_id: &str,
        sort: Option<JsonValue>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let block_id = block_id.to_string();
        let view_id = view_id.to_string();
        let wire_sort = sort.unwrap_or_else(|| json!({ "sortBy": [] }));
        self.structural_edit(now_ms, move |page| {
            let Some(view_target) = find_view_target_in_tx(page, &block_id, &view_id)? else {
                return Ok(());
            };
            page.inner_mut().map_set(
                &view_target,
                "sort".to_string(),
                json_to_session_value(&wire_sort),
            )?;
            Ok(())
        })
    }

    /// Persist `groupBy` (`Some(DatabaseGroupBy)` or `None` to clear) on `prop:views[view_id]` in
    /// one tracked undo step.
    pub fn set_database_view_group_by(
        &mut self,
        block_id: &str,
        view_id: &str,
        group_by: Option<DatabaseGroupBy>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let block_id = block_id.to_string();
        let view_id = view_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let Some(view_target) = find_view_target_in_tx(page, &block_id, &view_id)? else {
                return Ok(());
            };
            match group_by {
                Some(ref gb) => {
                    let val = json_to_session_value(&group_by_to_json(gb));
                    page.inner_mut()
                        .map_set(&view_target, "groupBy".to_string(), val)?;
                    let _ = super::group_props::group_properties_array(page, &view_target)?;
                }
                None => {
                    if page
                        .inner()
                        .get_map_value(&view_target, "groupBy")?
                        .is_some()
                    {
                        page.inner_mut().map_remove(&view_target, "groupBy")?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Move or reorder `row_id` within a grouped view (`Kanban` or grouped `Table`) by updating
    /// `prop:views[view_id].groupProperties[].manuallyCardSort` (mirroring BlockSuite `0.27.5`
    /// `GroupTrait.moveCardTo` -> `changeRowSort`) and optionally updating the grouping cell in
    /// one tracked undo step, without mutating `sys:children`.
    #[allow(clippy::too_many_arguments)]
    pub fn move_database_grouped_card(
        &mut self,
        block_id: &str,
        view_id: &str,
        row_id: &str,
        ordered_group_keys: &[String],
        origin_group_key: Option<&str>,
        target_group_key: &str,
        current_target_row_ids: &[String],
        next_target_row_ids: &[String],
        group_update: super::DatabaseRowGroupUpdate,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !super::database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        let has_group_update = match &group_update {
            super::DatabaseRowGroupUpdate::None => false,
            super::DatabaseRowGroupUpdate::SetCell { .. } => true,
            super::DatabaseRowGroupUpdate::MoveMultiSelect { remove, add, .. } => remove != add,
        };
        let cross_group = origin_group_key.is_some_and(|orig| orig != target_group_key);
        let order_changes = cross_group || current_target_row_ids != next_target_row_ids;
        if !order_changes && !has_group_update {
            return Ok(None);
        }

        self.structural_edit(now_ms, move |page| {
            let Some(view_target) = find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let arr = super::group_props::group_properties_array(page, &view_target)?;
            if cross_group
                && let Some(orig_key) = origin_group_key
                && let Some(orig_sort) =
                    super::group_props::read_group_card_sort_in_array_tx(page, &arr, orig_key)?
                && orig_sort.iter().any(|id| id == row_id)
            {
                let cleaned: Vec<String> =
                    orig_sort.into_iter().filter(|id| id != row_id).collect();
                super::group_props::upsert_group_card_sort_in_array_tx(
                    page, &arr, orig_key, &cleaned, None,
                )?;
            }
            super::group_props::upsert_group_card_sort_in_array_tx(
                page,
                &arr,
                target_group_key,
                next_target_row_ids,
                Some(ordered_group_keys),
            )?;
            match group_update {
                super::DatabaseRowGroupUpdate::None => {}
                super::DatabaseRowGroupUpdate::SetCell { column_id, value } => {
                    super::write_cell_in_tx(
                        page,
                        block_id,
                        row_id,
                        &column_id,
                        value.into_session_value(),
                    )?;
                }
                super::DatabaseRowGroupUpdate::MoveMultiSelect {
                    column_id,
                    remove,
                    add,
                } => {
                    super::select_options::move_multi_select_group_in_tx(
                        page,
                        block_id,
                        row_id,
                        &column_id,
                        remove.as_deref(),
                        add.as_deref(),
                    )?;
                }
            }
            Ok(())
        })
    }

    /// Append a new view to an `affine:database` block's `prop:views` array in one tracked undo
    /// step.
    pub fn add_database_view(
        &mut self,
        block_id: &str,
        mut view_json: JsonValue,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let raw_id = view_json
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| DocError::InvalidState("database view id must not be empty".into()))?;
        if raw_id.is_empty() || raw_id.trim() != raw_id {
            return Err(DocError::InvalidState(
                "database view id must be non-empty without surrounding whitespace".into(),
            ));
        }
        let view_id = raw_id.to_owned();
        if let Some(view) = view_json.as_object_mut()
            && (view.get("mode").and_then(JsonValue::as_str) == Some("kanban")
                || view.get("groupBy").is_some_and(JsonValue::is_object))
        {
            view.entry("groupProperties")
                .or_insert_with(|| JsonValue::Array(Vec::new()));
        }
        let block_id = block_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let views_target =
                TypeTarget::Path(TypePath::root("blocks").key(&block_id).key("prop:views"));
            let existing = page.inner().read_array(&views_target)?;
            for item in &existing {
                if let SessionReadValue::Map(map_id) = item
                    && let Some(SessionReadValue::Any(Any::String(existing_id))) = page
                        .inner()
                        .get_map_value(&TypeTarget::Identity(map_id.clone()), "id")?
                    && existing_id == view_id
                {
                    return Err(DocError::InvalidState(format!(
                        "duplicate database view id `{view_id}`"
                    )));
                }
            }
            let len = existing.len() as u64;
            page.inner_mut().array_insert(
                &views_target,
                len,
                vec![json_to_session_value(&view_json)],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value as JsonValue, json};
    use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

    use crate::{
        read::{BlockContent, DatabaseViewColumn},
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };

    fn seed_table(client_id: u64) -> PageDocSession {
        seed_table_with_layout(
            client_id,
            vec![
                DatabaseColumnSpec {
                    id: "c-progress".into(),
                    column_type: "number".into(),
                    name: "Progress".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "c-other".into(),
                    column_type: "number".into(),
                    name: "Other".into(),
                    data: json!({}),
                },
            ],
            json!({ "columns": [] }),
        )
    }

    fn seed_table_with_layout(
        client_id: u64,
        columns: Vec<DatabaseColumnSpec>,
        view: JsonValue,
    ) -> PageDocSession {
        let mut page = PageDocSession::new("page-cols", client_id).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Cols".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Table".into(),
                columns,
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: view,
                }],
                cells: Default::default(),
            }),
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        page
    }

    fn view_columns(page: &PageDocSession) -> Vec<DatabaseViewColumn> {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        data.views[0].columns.clone()
    }

    fn stored_columns(page: &PageDocSession) -> TypeTarget {
        let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
        let Some(SessionReadValue::Map(view)) = page.inner().read_array_at(&views, 0).unwrap()
        else {
            panic!("expected a view map");
        };
        let Some(SessionReadValue::Array(columns)) = page
            .inner()
            .get_map_value(&TypeTarget::Identity(view), "columns")
            .unwrap()
        else {
            panic!("expected a column array");
        };
        TypeTarget::Identity(columns)
    }

    fn stored_column_count(page: &PageDocSession) -> usize {
        page.inner()
            .read_array(&stored_columns(page))
            .unwrap()
            .len()
    }

    fn sync(a: &mut PageDocSession, b: &mut PageDocSession) {
        let a_sv = a.encode_state_vector_v1().unwrap();
        let b_sv = b.encode_state_vector_v1().unwrap();
        let to_b = a.encode_diff_v1(&b_sv).unwrap();
        let to_a = b.encode_diff_v1(&a_sv).unwrap();
        a.apply_remote_update_v1(&to_a).unwrap();
        b.apply_remote_update_v1(&to_b).unwrap();
    }

    fn seed_column(atomic: bool, width: Option<i32>, hide: Option<bool>) -> PageDocSession {
        let mut page = seed_table(5);
        let arr = stored_columns(&page);
        let mut fields = vec![
            ("id".into(), Any::String("c-progress".into())),
            ("statCalcType".into(), Any::String("average".into())),
        ];
        if let Some(width) = width {
            fields.push(("width".into(), Any::Integer(width)));
        }
        if let Some(hide) = hide {
            fields.push(("hide".into(), if hide { Any::True } else { Any::False }));
        }
        let entry = if atomic {
            SessionValue::Any(Any::Object(Box::new(fields.into_iter().collect())))
        } else {
            SessionValue::Map(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, SessionValue::Any(value)))
                    .collect(),
            )
        };
        page.structural_edit(4, |page| {
            page.inner_mut().array_push(&arr, vec![entry])?;
            Ok(())
        })
        .unwrap();
        page
    }

    fn replica(page: &PageDocSession, client_id: u64) -> PageDocSession {
        let mut replica = PageDocSession::new("page-cols", client_id).unwrap();
        replica
            .apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        replica
    }

    #[test]
    fn add_and_reorder_preserve_view_column_widths_on_a_replica() {
        let title = ("title", Some(260.0));
        let checkbox = ("done", Some(180.0));
        let note = ("notes", Some(180.0));
        let custom_title = ("title", Some(316.0));
        let custom_checkbox = ("done", Some(122.0));
        let custom = json!({
            "columns": [{"id": "title", "width": 316}, {"id": "done", "width": 122}],
        });
        for (raw, add, expected) in [
            (json!({ "columns": [] }), true, vec![title, note, checkbox]),
            (json!({}), true, vec![title, note, checkbox]),
            (json!({ "columns": [] }), false, vec![checkbox, title]),
            (
                custom.clone(),
                true,
                vec![custom_title, note, custom_checkbox],
            ),
            (custom, false, vec![custom_checkbox, custom_title]),
        ] {
            let spec = |id: &str, column_type: &str| DatabaseColumnSpec {
                id: id.into(),
                column_type: column_type.into(),
                name: id.into(),
                data: json!({}),
            };
            let mut page = seed_table_with_layout(
                1,
                vec![spec("title", "title"), spec("done", "checkbox")],
                raw,
            );
            let mut other = replica(&page, 2);
            let commit = if add {
                page.add_database_column(
                    "db",
                    Some("v-table"),
                    spec("notes", "rich-text"),
                    Some(1),
                    10,
                )
            } else {
                page.reorder_database_view_column("db", "v-table", "done", 0, 10)
            };
            assert!(commit.unwrap().is_some());
            sync(&mut page, &mut other);
            for session in [&page, &other] {
                let columns = view_columns(session);
                let actual: Vec<_> = columns.iter().map(|c| (c.id.as_str(), c.width)).collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn unchanged_atomic_column_fields_leave_no_update_or_undo_step() {
        let seed = seed_column(true, Some(310), None);
        for noop_id in [10, 20] {
            let mut noop = replica(&seed, noop_id);
            let mut peer = replica(&seed, 30 - noop_id);
            let update = noop.encode_update_v1().unwrap();
            let revision = noop.revision();
            for commit in [
                noop.set_database_view_column_stat("db", "v-table", "c-progress", "average", 6),
                noop.set_database_view_column_width("db", "v-table", "c-progress", 310.0, 7),
                noop.set_database_view_column_hidden("db", "v-table", "c-progress", false, 8),
            ] {
                assert!(commit.unwrap().is_none());
            }
            assert_eq!(noop.encode_update_v1().unwrap(), update);
            assert_eq!(noop.revision(), revision);
            assert!(!noop.can_undo());
            assert_eq!(
                noop.inner().read_array(&stored_columns(&noop)).unwrap(),
                seed.inner().read_array(&stored_columns(&seed)).unwrap()
            );

            peer.set_database_view_column_stat("db", "v-table", "c-progress", "sum", 9)
                .unwrap()
                .unwrap();
            sync(&mut noop, &mut peer);
            let reopened = replica(&peer, 99);
            for page in [&noop, &peer, &reopened] {
                assert_eq!(stored_column_count(page), 1);
                let mut expected = column(310.0, None);
                expected.stat_calc_type = Some("sum".into());
                assert_eq!(view_columns(page), [expected]);
            }
        }
    }

    #[test]
    fn column_visibility_updates_a_duplicate_when_the_first_entry_is_visible() {
        let mut page = seed_column(true, Some(310), None);
        let arr = stored_columns(&page);
        page.structural_edit(5, |page| {
            page.inner_mut().array_push(
                &arr,
                vec![SessionValue::Map(vec![
                    (
                        "id".into(),
                        SessionValue::Any(Any::String("c-progress".into())),
                    ),
                    ("hide".into(), SessionValue::Any(Any::True)),
                ])],
            )?;
            Ok(())
        })
        .unwrap();
        let first = page.inner().read_array_at(&arr, 0).unwrap();
        assert_eq!(view_columns(&page), [column(310.0, Some(true))]);
        page.set_database_view_column_hidden("db", "v-table", "c-progress", false, 6)
            .unwrap()
            .unwrap();
        assert_eq!(view_columns(&page), [column(310.0, Some(false))]);
        assert_eq!(page.inner().read_array_at(&arr, 0).unwrap(), first);
    }

    #[test]
    fn concurrent_resize_and_visibility_keep_fields_without_conflicting_copies() {
        for (atomic, initial_width, initial_hide) in [
            (false, Some(310), Some(true)),
            (false, Some(310), None),
            (true, None, None),
        ] {
            let seed = seed_column(atomic, initial_width, initial_hide);
            let hidden = !initial_hide.unwrap_or(false);
            for resize_id in [10, 20] {
                let mut resize = replica(&seed, resize_id);
                let mut visibility = replica(&seed, 30 - resize_id);
                resize
                    .set_database_view_column_width("db", "v-table", "c-progress", 420.0, 6)
                    .unwrap()
                    .unwrap();
                visibility
                    .set_database_view_column_hidden("db", "v-table", "c-progress", hidden, 6)
                    .unwrap()
                    .unwrap();
                sync(&mut resize, &mut visibility);
                let reopened = replica(&resize, 99);
                for page in [&resize, &visibility, &reopened] {
                    assert_eq!(view_columns(page), [column(420.0, Some(hidden))]);
                    assert_eq!(stored_column_count(page), if atomic { 2 } else { 1 });
                }
            }
        }
    }

    fn width_and_stat_peers(stat_id: u64, width_id: u64) -> (PageDocSession, PageDocSession) {
        let mut stat = seed_table(stat_id);
        let mut width = PageDocSession::new("page-cols", width_id).unwrap();
        width
            .apply_remote_update_v1(&stat.encode_update_v1().unwrap())
            .unwrap();
        stat.set_database_view_column_stat("db", "v-table", "c-progress", "average", 10)
            .unwrap()
            .unwrap();
        width
            .set_database_view_column_width("db", "v-table", "c-progress", 310.0, 11)
            .unwrap()
            .unwrap();
        (stat, width)
    }

    fn column(width: f64, hide: Option<bool>) -> DatabaseViewColumn {
        DatabaseViewColumn {
            id: "c-progress".into(),
            width: Some(width),
            hide,
            stat_calc_type: Some("average".into()),
        }
    }

    #[test]
    fn unchanged_duplicate_column_fields_keep_concurrent_edits() {
        let (block, view, col) = ("db", "v-table", "c-progress");
        for (stat_id, width_id) in [(10, 20), (20, 10)] {
            for (initial_hide, field) in [
                (None, "statCalcType"),
                (None, "width"),
                (None, "hide"),
                (Some(false), "hide"),
                (Some(true), "hide"),
            ] {
                for noop_id in [10, 20] {
                    let (mut stat, mut width) = width_and_stat_peers(stat_id, width_id);
                    if let Some(hidden) = initial_hide {
                        stat.set_database_view_column_hidden(block, view, col, true, 12)
                            .unwrap()
                            .unwrap();
                        if !hidden {
                            stat.set_database_view_column_hidden(block, view, col, false, 13)
                                .unwrap()
                                .unwrap();
                        }
                    }
                    sync(&mut stat, &mut width);
                    let before = column(310.0, initial_hide);
                    assert_eq!(view_columns(&stat), std::slice::from_ref(&before));
                    assert_eq!(view_columns(&width), std::slice::from_ref(&before));

                    let stored = stat.inner().read_array(&stored_columns(&stat)).unwrap();
                    let [SessionReadValue::Map(first), SessionReadValue::Map(_)] =
                        stored.as_slice()
                    else {
                        panic!("expected two column maps");
                    };
                    assert_eq!(
                        stat.inner()
                            .get_map_value(&TypeTarget::Identity(first.clone()), "statCalcType")
                            .unwrap()
                            .is_some(),
                        stat_id < width_id,
                    );

                    let (mut noop, mut peer) = if noop_id == stat_id {
                        (stat, width)
                    } else {
                        (width, stat)
                    };
                    let stack = noop.undo_stack_id();
                    noop.inner_mut()
                        .clear_stack_history(stack, true, true)
                        .unwrap();
                    let update = noop.encode_update_v1().unwrap();
                    let revision = noop.revision();
                    assert!(!noop.can_undo());
                    let mut expected = before.clone();
                    let (same, change) = match field {
                        "statCalcType" => {
                            expected.stat_calc_type = Some("sum".into());
                            (
                                noop.set_database_view_column_stat(block, view, col, "average", 20),
                                peer.set_database_view_column_stat(block, view, col, "sum", 20),
                            )
                        }
                        "width" => {
                            expected.width = Some(420.0);
                            (
                                noop.set_database_view_column_width(block, view, col, 310.0, 20),
                                peer.set_database_view_column_width(block, view, col, 420.0, 20),
                            )
                        }
                        "hide" => {
                            let hidden = initial_hide.unwrap_or(false);
                            expected.hide = Some(!hidden);
                            (
                                noop.set_database_view_column_hidden(block, view, col, hidden, 20),
                                peer.set_database_view_column_hidden(block, view, col, !hidden, 20),
                            )
                        }
                        _ => unreachable!(),
                    };
                    assert!(
                        same.unwrap().is_none(),
                        "{field}, stat client {stat_id}, no-op client {noop_id}, hide {initial_hide:?}",
                    );
                    assert_eq!(noop.encode_update_v1().unwrap(), update);
                    assert_eq!(noop.revision(), revision);
                    assert!(!noop.can_undo());
                    assert!(change.unwrap().is_some());
                    sync(&mut noop, &mut peer);

                    let reopened = replica(&peer, 99);
                    for page in [&noop, &peer, &reopened] {
                        assert_eq!(stored_column_count(page), 2);
                        assert_eq!(view_columns(page), std::slice::from_ref(&expected));
                        if initial_hide == Some(true) {
                            for item in page.inner().read_array(&stored_columns(page)).unwrap() {
                                assert!(!matches!(
                                    super::entry_field(page, &item, "hide").unwrap(),
                                    Some(SessionReadValue::Any(Any::True))
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn concurrent_column_width_and_visibility_edits_keep_both_values() {
        for (stat_id, width_id) in [(10, 20), (20, 10)] {
            for stat_resizes in [false, true] {
                let (mut stat, mut width) = width_and_stat_peers(stat_id, width_id);
                sync(&mut stat, &mut width);
                for page in [&stat, &width] {
                    assert_eq!(stored_column_count(page), 2);
                    assert_eq!(view_columns(page), vec![column(310.0, None)]);
                }

                let (resize, visibility) = if stat_resizes {
                    (&mut stat, &mut width)
                } else {
                    (&mut width, &mut stat)
                };
                resize
                    .set_database_view_column_width("db", "v-table", "c-progress", 420.0, 20)
                    .unwrap()
                    .unwrap();
                visibility
                    .set_database_view_column_hidden("db", "v-table", "c-progress", true, 20)
                    .unwrap()
                    .unwrap();
                sync(resize, visibility);
                for page in [&*resize, &*visibility] {
                    assert_eq!(stored_column_count(page), 2);
                    assert_eq!(view_columns(page), vec![column(420.0, Some(true))]);
                }
                let mut reopened = PageDocSession::new("page-cols", 30).unwrap();
                reopened
                    .apply_remote_update_v1(&resize.encode_update_v1().unwrap())
                    .unwrap();
                assert_eq!(view_columns(&reopened), vec![column(420.0, Some(true))]);

                assert!(
                    visibility
                        .set_database_view_column_hidden("db", "v-table", "c-progress", true, 21)
                        .unwrap()
                        .is_none()
                );
                visibility
                    .set_database_view_column_hidden("db", "v-table", "c-progress", false, 22)
                    .unwrap()
                    .unwrap();
                sync(resize, visibility);
                for page in [&*resize, &*visibility] {
                    assert_eq!(stored_column_count(page), 2);
                    assert_eq!(view_columns(page), vec![column(420.0, Some(false))]);
                }
            }
        }
    }

    #[test]
    fn column_visibility_edit_keeps_late_width_update_to_a_duplicate() {
        for (stat_id, width_id) in [(10, 20), (20, 10)] {
            let (mut stat, mut width) = width_and_stat_peers(stat_id, width_id);
            let update = width
                .encode_diff_v1(&stat.encode_state_vector_v1().unwrap())
                .unwrap();
            stat.apply_remote_update_v1(&update).unwrap();
            assert_eq!(view_columns(&stat), vec![column(310.0, None)]);
            assert_eq!(stored_column_count(&width), 1);

            stat.set_database_view_column_hidden("db", "v-table", "c-progress", true, 20)
                .unwrap()
                .unwrap();
            width
                .set_database_view_column_width("db", "v-table", "c-progress", 420.0, 20)
                .unwrap()
                .unwrap();
            sync(&mut stat, &mut width);
            for page in [&stat, &width] {
                assert_eq!(stored_column_count(page), 2);
                assert_eq!(view_columns(page), vec![column(420.0, Some(true))]);
            }
        }
    }

    #[test]
    fn unchanged_visibility_and_reorder_keep_valid_width_and_extension_fields() {
        for invalid in [
            Any::Integer(0),
            Any::Integer(-1),
            Any::String("auto".into()),
        ] {
            let mut page = seed_table(10);
            let arr = stored_columns(&page);
            let id = Any::String("c-progress".into());
            page.structural_edit(10, |page| {
                page.inner_mut().array_push(
                    &arr,
                    vec![
                        SessionValue::Any(Any::Object(Box::new(
                            [
                                ("id".into(), id.clone()),
                                ("width".into(), invalid),
                                ("statCalcType".into(), Any::String(String::new())),
                                ("hide".into(), Any::False),
                                ("extension".into(), Any::False),
                            ]
                            .into_iter()
                            .collect(),
                        ))),
                        SessionValue::Map(vec![
                            ("id".into(), SessionValue::Any(id)),
                            ("width".into(), SessionValue::Any(Any::Integer(310))),
                            (
                                "statCalcType".into(),
                                SessionValue::Any(Any::String("average".into())),
                            ),
                            ("hide".into(), SessionValue::Any(Any::True)),
                            ("extension".into(), SessionValue::Any(Any::True)),
                        ]),
                        SessionValue::Map(vec![(
                            "id".into(),
                            SessionValue::Any(Any::String("c-other".into())),
                        )]),
                    ],
                )?;
                Ok(())
            })
            .unwrap()
            .unwrap();
            let other = page.inner().read_array_at(&arr, 2).unwrap();
            assert_eq!(view_columns(&page)[0], column(310.0, Some(true)));

            assert!(
                page.set_database_view_column_hidden("db", "v-table", "c-progress", true, 20)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(stored_column_count(&page), 3);
            assert_eq!(view_columns(&page)[0], column(310.0, Some(true)));
            assert_eq!(page.inner().read_array_at(&arr, 2).unwrap(), other);

            page.reorder_database_view_column("db", "v-table", "c-progress", 1, 21)
                .unwrap()
                .unwrap();
            assert_eq!(stored_column_count(&page), 2);
            assert_eq!(view_columns(&page)[1], column(310.0, Some(true)));
            assert_eq!(page.inner().read_array_at(&arr, 0).unwrap(), other);
            let Some(SessionReadValue::Map(moved)) = page.inner().read_array_at(&arr, 1).unwrap()
            else {
                panic!("expected moved column");
            };
            assert_eq!(
                page.inner()
                    .get_map_value(&TypeTarget::Identity(moved), "extension")
                    .unwrap(),
                Some(SessionReadValue::Any(Any::False))
            );
        }
    }

    #[test]
    fn reorder_materializes_implicit_title_at_index_zero_even_when_target_matches() {
        let mut page = seed_table_with_layout(
            1,
            vec![DatabaseColumnSpec {
                id: "c-tag".into(),
                column_type: "multi-select".into(),
                name: "Column".into(),
                data: json!({ "options": [] }),
            }],
            json!({
                "columns": [{ "id": "c-tag", "width": 196 }],
                "header": { "titleColumn": "title", "iconColumn": "type" }
            }),
        );
        let mut other = replica(&page, 2);

        assert!(
            page.reorder_database_view_column("db", "v-table", "title", 0, 10)
                .unwrap()
                .is_some()
        );
        sync(&mut page, &mut other);
        for session in [&page, &other] {
            let columns = view_columns(session);
            let actual: Vec<_> = columns.iter().map(|c| (c.id.as_str(), c.width)).collect();
            assert_eq!(actual, [("title", Some(260.0)), ("c-tag", Some(196.0))]);
        }
    }

    #[test]
    fn set_database_view_column_width_clamps_by_column_type() {
        let cases = [
            ("title", None, 20.0, 100.0),
            ("title", None, 65.0, 100.0),
            ("title", None, 140.0, 140.0),
            ("title", None, f64::NAN, 260.0),
            ("c-check", Some("checkbox"), 10.0, 34.0),
            ("c-check", Some("checkbox"), 34.0, 34.0),
            ("c-check", Some("checkbox"), 65.0, 65.0),
            ("c-check", Some("checkbox"), f64::NAN, 180.0),
            ("c-text", Some("rich-text"), 65.0, 100.0),
            ("c-num", Some("number"), 65.0, 100.0),
            ("c-sel", Some("select"), 65.0, 100.0),
            ("c-msel", Some("multi-select"), 65.0, 100.0),
            ("c-date", Some("date"), 65.0, 100.0),
            ("c-prog", Some("progress"), 65.0, 100.0),
            ("c-link", Some("link"), 65.0, 100.0),
            ("c-ctime", Some("created-time"), 65.0, 100.0),
            ("c-num", Some("number"), 120.4, 120.0),
            ("c-num", Some("number"), f64::INFINITY, 180.0),
            ("c-num", Some("number"), f64::NEG_INFINITY, 180.0),
            ("title", None, f64::INFINITY, 260.0),
            ("title", None, f64::NEG_INFINITY, 260.0),
        ];
        for (col_id, col_type, requested, expected) in cases {
            let columns = col_type
                .map(|ty| {
                    vec![DatabaseColumnSpec {
                        id: col_id.into(),
                        column_type: ty.into(),
                        name: col_id.into(),
                        data: json!({}),
                    }]
                })
                .unwrap_or_default();
            let mut page = seed_table_with_layout(1, columns, json!({ "columns": [] }));
            page.set_database_view_column_width("db", "v-table", col_id, requested, 10)
                .unwrap()
                .unwrap();
            let stored = view_columns(&page)
                .into_iter()
                .find(|c| c.id == col_id)
                .and_then(|c| c.width);
            assert_eq!(
                stored,
                Some(expected),
                "col={col_id} type={col_type:?} requested={requested}"
            );
        }
    }

    #[test]
    fn set_database_view_column_width_ignores_deleted_column_without_crdt_write_or_undo() {
        let mut peer_a = seed_table_with_layout(
            1,
            vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "flag".into(),
                    column_type: "checkbox".into(),
                    name: "Flag".into(),
                    data: json!({}),
                },
            ],
            json!({
                "columns": [
                    { "id": "title", "width": 260 },
                    { "id": "flag", "width": 65 }
                ],
                "header": { "titleColumn": "title", "iconColumn": "type" }
            }),
        );
        let mut peer_b = replica(&peer_a, 2);
        peer_b
            .delete_database_column("db", "flag", 20)
            .unwrap()
            .unwrap();
        sync(&mut peer_a, &mut peer_b);

        let sv_before = peer_a.encode_state_vector_v1().unwrap();
        let can_undo_before = peer_a.can_undo();
        for width in [34.0, f64::NAN, f64::INFINITY] {
            assert!(
                peer_a
                    .set_database_view_column_width("db", "v-table", "flag", width, 30)
                    .unwrap()
                    .is_none(),
                "late width write ({width}) to deleted column must no-op"
            );
        }
        assert_eq!(peer_a.encode_state_vector_v1().unwrap(), sv_before);
        assert_eq!(peer_a.can_undo(), can_undo_before);
        sync(&mut peer_a, &mut peer_b);
        for session in [&peer_a, &peer_b] {
            assert!(
                view_columns(session).iter().all(|c| c.id != "flag"),
                "deleted column must not be resurrected in view.columns"
            );
        }
    }

    #[test]
    fn add_database_view_rejects_empty_and_duplicate_view_ids_without_mutation() {
        let mut page = seed_table(1);
        let sv_before = page.encode_state_vector_v1().unwrap();
        assert!(
            page.add_database_view(
                "db",
                json!({ "id": "", "name": "Empty", "mode": "table" }),
                20,
            )
            .is_err()
        );
        assert!(
            page.add_database_view(
                "db",
                json!({ "id": "   ", "name": "Blank", "mode": "table" }),
                21,
            )
            .is_err()
        );
        assert!(
            page.add_database_view(
                "db",
                json!({ "id": " v ", "name": "Padded", "mode": "table" }),
                22,
            )
            .is_err()
        );
        assert!(
            page.add_database_view(
                "db",
                json!({ "id": "v-table", "name": "Dup", "mode": "table" }),
                23,
            )
            .is_err()
        );
        assert_eq!(page.encode_state_vector_v1().unwrap(), sv_before);
        let snap = page.read_page_snapshot().unwrap();
        let BlockContent::Database(db) = &snap.block("db").unwrap().content else {
            panic!("expected database block");
        };
        assert_eq!(db.views.len(), 1);
    }
}
