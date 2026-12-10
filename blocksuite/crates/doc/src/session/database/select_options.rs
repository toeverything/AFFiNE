//! Select / multi-select option CRUD operations for `affine:database` columns.

use serde_json::{Value as JsonValue, json};
use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{
    DocError, DocResult,
    read::DatabaseCellValue,
    schema::{DatabaseCellSpec, json_to_session_value},
};

use super::{
    PageCommit, PageDocSession,
    columns::update_column_fields_in_tx,
    database_row_exists, ensure_database_block_exists, read_raw_database_cell_value,
    row_mutations::{live_database_row_ids, read_database_columns},
    write_cell_in_tx, write_multi_row_cells_in_tx,
};

#[derive(Clone, Copy)]
enum MultiSelectOp<'a> {
    Toggle(&'a str),
    AddIfAbsent(&'a str),
    RemoveIfPresent(&'a str),
}

#[derive(Clone)]
enum SelectOptionCellUpdate {
    Set(String, DatabaseCellSpec),
    AddMulti(String, String),
}

/// Locate a pre-existing live `Y.Array` at `blocks[block_id].prop:cells[row_id][column_id].value`
/// without mutating or upgrading any legacy `Any::Object` maps.
fn find_live_multi_select_array_in_tx(
    page: &PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
) -> DocResult<Option<TypeTarget>> {
    match read_raw_database_cell_value(page, block_id, row_id, column_id)? {
        Some(SessionReadValue::Array(arr_id)) => Ok(Some(TypeTarget::Identity(arr_id))),
        _ => Ok(None),
    }
}

fn read_existing_multi_select_strings(
    page: &PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
) -> DocResult<Vec<String>> {
    let Some(raw) = read_raw_database_cell_value(page, block_id, row_id, column_id)? else {
        return Ok(Vec::new());
    };
    Ok(page.decode_database_cell_read_value(&raw)?.as_string_list())
}

/// The `data` object of `column_id` with `options` changed by `edit`. `None` when the column
/// does not exist. A missing or non-object `data` reads as an empty object.
fn edit_column_options(
    page: &PageDocSession,
    block_id: &str,
    column_id: &str,
    edit: impl FnOnce(&mut Vec<JsonValue>),
) -> DocResult<Option<JsonValue>> {
    let Some(columns) = read_database_columns(page, block_id)? else {
        return Err(DocError::BlockNotFound(block_id.to_string()));
    };
    let Some(col) = columns.into_iter().find(|c| c.id == column_id) else {
        return Ok(None);
    };
    let mut data_obj = match col.data {
        JsonValue::Object(obj) => obj,
        _ => Default::default(),
    };
    let mut options = data_obj
        .get("options")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    edit(&mut options);
    data_obj.insert("options".to_string(), JsonValue::Array(options));
    Ok(Some(JsonValue::Object(data_obj)))
}

/// The value of one stored cell entry, decoded as the page snapshot decodes it: the `value` field
/// of a cell map or object, else the entry itself.
fn decode_cell_entry(
    page: &PageDocSession,
    entry: SessionReadValue,
) -> DocResult<DatabaseCellValue> {
    let value = match entry {
        SessionReadValue::Map(id) => page
            .inner()
            .get_map_value(&TypeTarget::Identity(id), "value")?,
        SessionReadValue::Any(Any::Object(mut cell)) => {
            cell.remove("value").map(SessionReadValue::Any)
        }
        other => Some(other),
    };
    match value {
        Some(value) => page.decode_database_cell_read_value(&value),
        None => Ok(DatabaseCellValue::Null),
    }
}

/// The rows of `block_id` whose `column_id` cell holds `option_id`, as `(single, multi)`: rows
/// with the option as the single value and rows with the option in a multi-select list.
fn rows_with_option(
    page: &PageDocSession,
    block_id: &str,
    column_id: &str,
    option_id: &str,
) -> DocResult<(Vec<String>, Vec<String>)> {
    let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
    let cells = page.inner().get_map_value(&db_target, "prop:cells")?;
    let (mut single, mut multi) = (Vec::new(), Vec::new());
    for row_id in live_database_row_ids(page, block_id)? {
        let entry = match &cells {
            Some(SessionReadValue::Map(id)) => {
                match page
                    .inner()
                    .get_map_value(&TypeTarget::Identity(id.clone()), &row_id)?
                {
                    Some(SessionReadValue::Map(row)) => page
                        .inner()
                        .get_map_value(&TypeTarget::Identity(row), column_id)?,
                    Some(SessionReadValue::Any(Any::Object(mut row))) => {
                        row.remove(column_id).map(SessionReadValue::Any)
                    }
                    _ => None,
                }
            }
            // A legacy object of rows holds cells only as objects with a `value` field.
            Some(SessionReadValue::Any(Any::Object(rows))) => match rows.get(&row_id) {
                Some(Any::Object(row)) => match row.get(column_id) {
                    Some(cell @ Any::Object(_)) => Some(SessionReadValue::Any(cell.clone())),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let Some(entry) = entry else {
            continue;
        };
        match decode_cell_entry(page, entry)? {
            DatabaseCellValue::Text(s) if s == option_id => single.push(row_id),
            DatabaseCellValue::MultiSelect(items) if items.iter().any(|i| i == option_id) => {
                multi.push(row_id);
            }
            _ => {}
        }
    }
    Ok((single, multi))
}

fn apply_multi_select_op_to_vec(mut items: Vec<String>, op: MultiSelectOp<'_>) -> Vec<String> {
    match op {
        MultiSelectOp::Toggle(id) => {
            if items.iter().any(|s| s == id) {
                items.retain(|s| s != id);
            } else {
                items.push(id.to_string());
            }
        }
        MultiSelectOp::AddIfAbsent(id) => {
            if !items.iter().any(|s| s == id) {
                items.push(id.to_string());
            }
        }
        MultiSelectOp::RemoveIfPresent(id) => {
            items.retain(|s| s != id);
        }
    }
    items
}

fn mutate_multi_select_array_in_place(
    page: &mut PageDocSession,
    arr_target: &TypeTarget,
    op: MultiSelectOp<'_>,
) -> DocResult<()> {
    let items = page.inner().read_array(arr_target)?;
    let matches_idx: Vec<u64> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, v)| match (v, &op) {
            (
                SessionReadValue::Any(Any::String(s)),
                MultiSelectOp::Toggle(id)
                | MultiSelectOp::AddIfAbsent(id)
                | MultiSelectOp::RemoveIfPresent(id),
            ) if s == id => Some(idx as u64),
            _ => None,
        })
        .collect();
    match op {
        MultiSelectOp::Toggle(id) => {
            if matches_idx.is_empty() {
                page.session_mut_in_tx()?.array_push(
                    arr_target,
                    vec![SessionValue::Any(Any::String(id.to_string()))],
                )?;
            } else {
                for &idx in matches_idx.iter().rev() {
                    page.session_mut_in_tx()?.array_remove(arr_target, idx, 1)?;
                }
            }
        }
        MultiSelectOp::AddIfAbsent(id) => {
            if matches_idx.is_empty() {
                page.session_mut_in_tx()?.array_push(
                    arr_target,
                    vec![SessionValue::Any(Any::String(id.to_string()))],
                )?;
            }
        }
        MultiSelectOp::RemoveIfPresent(_) => {
            for &idx in matches_idx.iter().rev() {
                page.session_mut_in_tx()?.array_remove(arr_target, idx, 1)?;
            }
        }
    }
    Ok(())
}

fn mutate_multi_select_cell_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
    op: MultiSelectOp<'_>,
) -> DocResult<()> {
    if let Some(arr_target) = find_live_multi_select_array_in_tx(page, block_id, row_id, column_id)?
    {
        return mutate_multi_select_array_in_place(page, &arr_target, op);
    }
    let existing = read_existing_multi_select_strings(page, block_id, row_id, column_id)?;
    let next = apply_multi_select_op_to_vec(existing, op);
    write_cell_in_tx(
        page,
        block_id,
        row_id,
        column_id,
        DatabaseCellSpec::MultiSelect(next).into_session_value(),
    )
}

pub(super) fn move_multi_select_group_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
    rem: Option<&str>,
    add: Option<&str>,
) -> DocResult<()> {
    if let Some(arr_target) = find_live_multi_select_array_in_tx(page, block_id, row_id, column_id)?
    {
        if let Some(r) = rem {
            mutate_multi_select_array_in_place(
                page,
                &arr_target,
                MultiSelectOp::RemoveIfPresent(r),
            )?;
        }
        if let Some(a) = add {
            mutate_multi_select_array_in_place(page, &arr_target, MultiSelectOp::AddIfAbsent(a))?;
        }
        return Ok(());
    }
    let mut next = read_existing_multi_select_strings(page, block_id, row_id, column_id)?;
    if let Some(r) = rem {
        next = apply_multi_select_op_to_vec(next, MultiSelectOp::RemoveIfPresent(r));
    }
    if let Some(a) = add {
        next = apply_multi_select_op_to_vec(next, MultiSelectOp::AddIfAbsent(a));
    }
    write_cell_in_tx(
        page,
        block_id,
        row_id,
        column_id,
        DatabaseCellSpec::MultiSelect(next).into_session_value(),
    )
}

impl PageDocSession {
    /// Toggle a single `option_id` inside a `multi-select` cell's live `Y.Array` in place, so
    /// concurrent tag edits across collaborators merge losslessly without clobbering sibling tags.
    pub fn toggle_database_multi_select_option(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        option_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if !database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        let column_id = column_id.to_string();
        let option_id = option_id.to_string();
        self.structural_edit(now_ms, move |page| {
            mutate_multi_select_cell_in_tx(
                page,
                &block_id,
                &row_id,
                &column_id,
                MultiSelectOp::Toggle(&option_id),
            )
        })
    }

    /// Move a row between `multi-select` Kanban group lanes (`remove_option_id` -> `add_option_id`)
    /// in place on its `Y.Array` (or single-step upgrade if legacy), preserving all unrelated tags
    /// on the row (`0.27.5` `group-by/define.ts` `removeFromGroup` + `addToGroup`).
    #[allow(clippy::too_many_arguments)]
    pub fn move_database_multi_select_group(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        remove_option_id: Option<&str>,
        add_option_id: Option<&str>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if !database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        if remove_option_id == add_option_id {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        let column_id = column_id.to_string();
        let rem = remove_option_id.map(str::to_string);
        let add = add_option_id.map(str::to_string);
        self.structural_edit(now_ms, move |page| {
            move_multi_select_group_in_tx(
                page,
                &block_id,
                &row_id,
                &column_id,
                rem.as_deref(),
                add.as_deref(),
            )
        })
    }

    /// Create or update (rename / recolor) a select/multi-select option in `column.data.options`
    /// in one tracked undo step.
    pub fn upsert_database_select_option(
        &mut self,
        block_id: &str,
        column_id: &str,
        option_id: &str,
        value: &str,
        color: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.upsert_database_select_option_inner(
            block_id, column_id, option_id, value, color, None, now_ms,
        )
    }

    /// Create or update a select/multi-select option and assign `cell_spec` on `row_id` in a
    /// single tracked `structural_edit` undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_database_select_option_and_set_cell(
        &mut self,
        block_id: &str,
        column_id: &str,
        option_id: &str,
        value: &str,
        color: &str,
        row_id: &str,
        cell_spec: DatabaseCellSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.upsert_database_select_option_inner(
            block_id,
            column_id,
            option_id,
            value,
            color,
            Some(SelectOptionCellUpdate::Set(row_id.to_string(), cell_spec)),
            now_ms,
        )
    }

    /// Create or update a `multi-select` option and append `option_id` in place to `row_id`'s
    /// live `Y.Array` cell in one tracked `structural_edit` undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_database_select_option_and_add_multi(
        &mut self,
        block_id: &str,
        column_id: &str,
        option_id: &str,
        value: &str,
        color: &str,
        row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.upsert_database_select_option_inner(
            block_id,
            column_id,
            option_id,
            value,
            color,
            Some(SelectOptionCellUpdate::AddMulti(
                row_id.to_string(),
                option_id.to_string(),
            )),
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_database_select_option_inner(
        &mut self,
        block_id: &str,
        column_id: &str,
        option_id: &str,
        value: &str,
        color: &str,
        cell_update: Option<SelectOptionCellUpdate>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let entry = json!({
            "id": option_id,
            "value": value,
            "color": color,
        });
        let Some(next_data) = edit_column_options(self, block_id, column_id, |options| {
            if let Some(slot) = options
                .iter_mut()
                .find(|o| o.get("id").and_then(JsonValue::as_str) == Some(option_id))
            {
                *slot = entry;
            } else {
                options.push(entry);
            }
        })?
        else {
            return Ok(None);
        };

        let block_id = block_id.to_string();
        let column_id = column_id.to_string();
        self.structural_edit(now_ms, move |page| {
            if !update_column_fields_in_tx(
                page,
                &block_id,
                &column_id,
                vec![("data", json_to_session_value(&next_data))],
            )? {
                return Ok(());
            }
            match cell_update {
                Some(SelectOptionCellUpdate::Set(row_id, spec)) => {
                    write_cell_in_tx(
                        page,
                        &block_id,
                        &row_id,
                        &column_id,
                        spec.into_session_value(),
                    )?;
                }
                Some(SelectOptionCellUpdate::AddMulti(row_id, opt_id)) => {
                    mutate_multi_select_cell_in_tx(
                        page,
                        &block_id,
                        &row_id,
                        &column_id,
                        MultiSelectOp::AddIfAbsent(&opt_id),
                    )?;
                }
                None => {}
            }
            Ok(())
        })
    }

    /// Delete an option from a `select` / `multi-select` column and strip references to it from
    /// all rows in one tracked undo step.
    pub fn delete_database_select_option(
        &mut self,
        block_id: &str,
        column_id: &str,
        option_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let mut removed = false;
        let Some(next_data) = edit_column_options(self, block_id, column_id, |options| {
            let before_len = options.len();
            options.retain(|o| o.get("id").and_then(JsonValue::as_str) != Some(option_id));
            removed = options.len() != before_len;
        })?
        else {
            return Ok(None);
        };
        if !removed {
            return Ok(None);
        }
        let (clear_single_rows, strip_multi_rows) =
            rows_with_option(self, block_id, column_id, option_id)?;

        let block_id = block_id.to_string();
        let column_id = column_id.to_string();
        let option_id = option_id.to_string();
        self.structural_edit(now_ms, move |page| {
            if !update_column_fields_in_tx(
                page,
                &block_id,
                &column_id,
                vec![("data", json_to_session_value(&next_data))],
            )? {
                return Ok(());
            }
            let mut batch_updates: Vec<(String, Vec<(String, SessionValue)>)> = Vec::new();
            for row_id in clear_single_rows {
                batch_updates.push((
                    row_id,
                    vec![(
                        column_id.clone(),
                        DatabaseCellSpec::Null.into_session_value(),
                    )],
                ));
            }
            for row_id in strip_multi_rows {
                if let Some(arr_target) =
                    find_live_multi_select_array_in_tx(page, &block_id, &row_id, &column_id)?
                {
                    mutate_multi_select_array_in_place(
                        page,
                        &arr_target,
                        MultiSelectOp::RemoveIfPresent(&option_id),
                    )?;
                } else {
                    let existing =
                        read_existing_multi_select_strings(page, &block_id, &row_id, &column_id)?;
                    let next = apply_multi_select_op_to_vec(
                        existing,
                        MultiSelectOp::RemoveIfPresent(&option_id),
                    );
                    batch_updates.push((
                        row_id,
                        vec![(
                            column_id.clone(),
                            DatabaseCellSpec::MultiSelect(next).into_session_value(),
                        )],
                    ));
                }
            }
            write_multi_row_cells_in_tx(page, &block_id, batch_updates)
        })
    }
}
