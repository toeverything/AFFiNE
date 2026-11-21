//! CRDT authoring primitives for `affine:database` (`sys:version = 3`), aligned with
//! BlockSuite `0.27.5` `native2Y` schema and Yjs V1 encoding.

mod cell_text;
mod coerce;
mod columns;
mod fill;
mod group_props;
mod keyed_entries;
mod row_mutations;
mod select_options;
mod views;

pub(crate) use cell_text::parse_legacy_delta_any;
pub use fill::DatabaseFillValue;

use y_octo::{AHashMap, Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{DocError, DocResult, schema::DatabaseCellSpec};

pub(super) use super::{PageCommit, PageDocSession, children_target, descendants};

pub(super) fn any_to_session_value(any: Any) -> SessionValue {
    if let Some(ops) = parse_legacy_delta_any(&any) {
        return SessionValue::Text(ops);
    }
    match any {
        Any::Object(obj) => SessionValue::Map(
            obj.into_iter()
                .map(|(k, v)| (k, any_to_session_value(v)))
                .collect(),
        ),
        Any::Array(items) => {
            SessionValue::Array(items.into_iter().map(any_to_session_value).collect())
        }
        scalar => SessionValue::Any(scalar),
    }
}

/// Single authoritative `prop:cells -> row_id -> column_id -> value` lookup across both live
/// `Y.Map` hierarchies and legacy `Any::Object` envelopes (matching BlockSuite `0.27.5`
/// `data-source.ts:142` `props.cells[rowId]?.[propertyId]` with zero mutation).
pub(super) fn read_raw_database_cell_value(
    page: &PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
) -> DocResult<Option<SessionReadValue>> {
    let extract_cell_obj = |cell_any: Any| -> Option<SessionReadValue> {
        match cell_any {
            Any::Object(mut cell_obj) => match cell_obj.remove("value") {
                Some(v) => Some(SessionReadValue::Any(v)),
                None => Some(SessionReadValue::Any(Any::Object(cell_obj))),
            },
            other => Some(SessionReadValue::Any(other)),
        }
    };

    let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
    match page.inner().get_map_value(&db_target, "prop:cells")? {
        Some(SessionReadValue::Map(cells_id)) => {
            let cells_target = TypeTarget::Identity(cells_id);
            match page.inner().get_map_value(&cells_target, row_id)? {
                Some(SessionReadValue::Map(row_map_id)) => {
                    let row_target = TypeTarget::Identity(row_map_id);
                    match page.inner().get_map_value(&row_target, column_id)? {
                        Some(SessionReadValue::Map(cell_map_id)) => {
                            let cell_target = TypeTarget::Identity(cell_map_id);
                            Ok(page.inner().get_map_value(&cell_target, "value")?)
                        }
                        Some(SessionReadValue::Any(any)) => Ok(extract_cell_obj(any)),
                        Some(other) => Ok(Some(other)),
                        None => Ok(None),
                    }
                }
                Some(SessionReadValue::Any(Any::Object(mut row_obj))) => {
                    Ok(row_obj.remove(column_id).and_then(extract_cell_obj))
                }
                _ => Ok(None),
            }
        }
        Some(SessionReadValue::Any(Any::Object(mut cells_obj))) => match cells_obj.remove(row_id) {
            Some(Any::Object(mut row_obj)) => {
                Ok(row_obj.remove(column_id).and_then(extract_cell_obj))
            }
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

pub(super) fn new_cell_map(column_id: &str, value: SessionValue) -> SessionValue {
    SessionValue::Map(vec![
        (
            "columnId".to_string(),
            SessionValue::Any(Any::String(column_id.to_string())),
        ),
        ("value".to_string(), value),
    ])
}

fn upgrade_cell_object_to_map(
    mut cell_obj: AHashMap<String, Any>,
    column_id: &str,
    value: SessionValue,
) -> SessionValue {
    cell_obj.remove("value");
    let has_col_id = cell_obj.contains_key("columnId");
    let mut entries: Vec<(String, SessionValue)> = cell_obj
        .into_iter()
        .map(|(k, v)| (k, any_to_session_value(v)))
        .collect();
    if !has_col_id {
        entries.push((
            "columnId".to_string(),
            SessionValue::Any(Any::String(column_id.to_string())),
        ));
    }
    entries.push(("value".to_string(), value));
    SessionValue::Map(entries)
}

fn fold_updates_into_row_object(
    mut row_obj: AHashMap<String, Any>,
    cell_updates: Vec<(String, SessionValue)>,
) -> SessionValue {
    let mut updated_entries: Vec<(String, SessionValue)> = Vec::with_capacity(cell_updates.len());
    for (col_id, val) in cell_updates {
        let cell_map = match row_obj.remove(&col_id) {
            Some(Any::Object(cell_obj)) => upgrade_cell_object_to_map(*cell_obj, &col_id, val),
            _ => new_cell_map(&col_id, val),
        };
        updated_entries.push((col_id, cell_map));
    }
    let mut entries: Vec<(String, SessionValue)> = row_obj
        .into_iter()
        .map(|(k, v)| (k, any_to_session_value(v)))
        .collect();
    entries.extend(updated_entries);
    SessionValue::Map(entries)
}

/// Write cell values across one or more rows inside an active transaction, folding any legacy
/// `Any::Object` upgrades at `prop:cells`, `row_id`, or `column_id` into a single `map_set` so
/// `y-octo`'s `UndoManager` never mutates a newly inserted nested `Y.Map` twice in one tx.
pub(super) fn write_multi_row_cells_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_updates: Vec<(String, Vec<(String, SessionValue)>)>,
) -> DocResult<()> {
    if row_updates.is_empty() {
        return Ok(());
    }
    let db_path = TypePath::root("blocks").key(block_id);
    let db_target = TypeTarget::Path(db_path.clone());
    let cells_path = db_path.key("prop:cells");
    let cells_target = TypeTarget::Path(cells_path.clone());

    match page.inner().get_map_value(&db_target, "prop:cells")? {
        Some(SessionReadValue::Map(_)) => {
            for (row_id, cell_updates) in row_updates {
                if cell_updates.is_empty() {
                    continue;
                }
                let existing_row = page.inner().get_map_value(&cells_target, &row_id)?;
                match existing_row {
                    Some(SessionReadValue::Map(row_map_id)) => {
                        let row_path = cells_path.clone().key(&row_id);
                        let row_target = TypeTarget::Path(row_path.clone());
                        let row_id_target = TypeTarget::Identity(row_map_id);
                        for (col_id, val) in cell_updates {
                            match page.inner().get_map_value(&row_id_target, &col_id)? {
                                Some(SessionReadValue::Map(cell_map_id)) => {
                                    let cell_target =
                                        TypeTarget::Path(row_path.clone().key(&col_id));
                                    let has_col_id = page
                                        .inner()
                                        .get_map_value(
                                            &TypeTarget::Identity(cell_map_id),
                                            "columnId",
                                        )?
                                        .is_some();
                                    if !has_col_id {
                                        page.session_mut_in_tx()?.map_set(
                                            &cell_target,
                                            "columnId".to_string(),
                                            SessionValue::Any(Any::String(col_id)),
                                        )?;
                                    }
                                    page.session_mut_in_tx()?.map_set(
                                        &cell_target,
                                        "value".to_string(),
                                        val,
                                    )?;
                                }
                                Some(SessionReadValue::Any(Any::Object(cell_obj))) => {
                                    let upgraded =
                                        upgrade_cell_object_to_map(*cell_obj, &col_id, val);
                                    page.session_mut_in_tx()?.map_set(
                                        &row_target,
                                        col_id,
                                        upgraded,
                                    )?;
                                }
                                Some(_) | None => {
                                    let cell_val = new_cell_map(&col_id, val);
                                    page.session_mut_in_tx()?.map_set(
                                        &row_target,
                                        col_id,
                                        cell_val,
                                    )?;
                                }
                            }
                        }
                    }
                    Some(SessionReadValue::Any(Any::Object(row_obj))) => {
                        let upgraded_row = fold_updates_into_row_object(*row_obj, cell_updates);
                        page.session_mut_in_tx()?
                            .map_set(&cells_target, row_id, upgraded_row)?;
                    }
                    _ => {
                        let entries: Vec<(String, SessionValue)> = cell_updates
                            .into_iter()
                            .map(|(col_id, val)| {
                                let cell_val = new_cell_map(&col_id, val);
                                (col_id, cell_val)
                            })
                            .collect();
                        page.session_mut_in_tx()?.map_set(
                            &cells_target,
                            row_id,
                            SessionValue::Map(entries),
                        )?;
                    }
                }
            }
        }
        Some(SessionReadValue::Any(Any::Object(mut cells_obj))) => {
            let mut updated_rows: Vec<(String, SessionValue)> =
                Vec::with_capacity(row_updates.len());
            for (row_id, cell_updates) in row_updates {
                if cell_updates.is_empty() {
                    continue;
                }
                let row_map = match cells_obj.remove(&row_id) {
                    Some(Any::Object(row_obj)) => {
                        fold_updates_into_row_object(*row_obj, cell_updates)
                    }
                    _ => SessionValue::Map(
                        cell_updates
                            .into_iter()
                            .map(|(col_id, val)| {
                                let cell_val = new_cell_map(&col_id, val);
                                (col_id, cell_val)
                            })
                            .collect(),
                    ),
                };
                updated_rows.push((row_id, row_map));
            }
            let mut upgraded: Vec<(String, SessionValue)> = cells_obj
                .into_iter()
                .map(|(k, v)| (k, any_to_session_value(v)))
                .collect();
            upgraded.extend(updated_rows);
            page.session_mut_in_tx()?.map_set(
                &db_target,
                "prop:cells".to_string(),
                SessionValue::Map(upgraded),
            )?;
        }
        None => {
            let mut rows_vec: Vec<(String, SessionValue)> = Vec::with_capacity(row_updates.len());
            for (row_id, cell_updates) in row_updates {
                if cell_updates.is_empty() {
                    continue;
                }
                let entries: Vec<(String, SessionValue)> = cell_updates
                    .into_iter()
                    .map(|(col_id, val)| {
                        let cell_val = new_cell_map(&col_id, val);
                        (col_id, cell_val)
                    })
                    .collect();
                rows_vec.push((row_id, SessionValue::Map(entries)));
            }
            page.session_mut_in_tx()?.map_set(
                &db_target,
                "prop:cells".to_string(),
                SessionValue::Map(rows_vec),
            )?;
        }
        Some(_) => {
            return Err(DocError::InvalidState(
                "database prop:cells has unsupported scalar representation".into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn write_row_cells_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_id: &str,
    cell_updates: Vec<(String, SessionValue)>,
) -> DocResult<()> {
    write_multi_row_cells_in_tx(page, block_id, vec![(row_id.to_string(), cell_updates)])
}

pub(super) fn write_cell_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_id: &str,
    column_id: &str,
    value: SessionValue,
) -> DocResult<()> {
    write_row_cells_in_tx(page, block_id, row_id, vec![(column_id.to_string(), value)])
}

pub(super) fn database_row_exists(page: &PageDocSession, block_id: &str, row_id: &str) -> bool {
    let children_target =
        TypeTarget::Path(TypePath::root("blocks").key(block_id).key("sys:children"));
    page.inner()
        .read_array(&children_target)
        .ok()
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| matches!(item, SessionReadValue::Any(Any::String(id)) if id == row_id))
        })
}

pub(super) fn ensure_database_block_exists(page: &PageDocSession, block_id: &str) -> DocResult<()> {
    let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
    let children_val = page
        .inner()
        .get_map_value(&db_target, "sys:children")
        .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;
    if !matches!(children_val, Some(SessionReadValue::Array(_))) {
        return Err(DocError::BlockNotFound(block_id.to_string()));
    }
    Ok(())
}

impl PageDocSession {
    /// Toggle or set a boolean (`checkbox`) cell inside an `affine:database` block as one
    /// tracked undo step, preserving sibling columns and any unknown extension keys.
    pub fn set_database_cell_bool(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        checked: bool,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_database_cell_value(
            block_id,
            row_id,
            column_id,
            DatabaseCellSpec::Bool(checked),
            now_ms,
        )
    }

    /// Set any typed cell value (`rich-text`, `select`, `multi-select`, `number`, `progress`,
    /// `date`, `checkbox`, `link`, or `Null`) inside an `affine:database` block as one tracked
    /// undo step, preserving sibling columns and unknown extension keys.
    pub fn set_database_cell_value(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        value: DatabaseCellSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        let column_id = column_id.to_string();
        self.structural_edit(now_ms, move |page| {
            write_cell_in_tx(
                page,
                &block_id,
                &row_id,
                &column_id,
                value.into_session_value(),
            )
        })
    }

    /// Update the plain title text of one `affine:database` row block via minimal incremental
    /// `Y.Text` splice so untouched prefix/suffix marks and concurrent edits are preserved.
    pub fn set_database_row_title(
        &mut self,
        block_id: &str,
        row_id: &str,
        title: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        let text_target = TypeTarget::Path(TypePath::root("blocks").key(row_id).key("prop:text"));
        let existing = self
            .inner()
            .read_text_string(&text_target)
            .unwrap_or_default();
        if existing == title {
            return Ok(None);
        }
        let old_chars: Vec<char> = existing.chars().collect();
        let new_chars: Vec<char> = title.chars().collect();
        let prefix = old_chars
            .iter()
            .zip(&new_chars)
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = old_chars[prefix..]
            .iter()
            .rev()
            .zip(new_chars[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let start_u16: u64 = old_chars[..prefix]
            .iter()
            .map(|c| c.len_utf16() as u64)
            .sum();
        let del_u16: u64 = old_chars[prefix..old_chars.len() - suffix]
            .iter()
            .map(|c| c.len_utf16() as u64)
            .sum();
        let ins: String = new_chars[prefix..new_chars.len() - suffix].iter().collect();
        self.splice_database_row_title(block_id, row_id, start_u16, del_u16, &ins, now_ms)
    }

    /// Append a new empty `affine:paragraph` row block under an `affine:database` block AND
    /// pre-initialize its shared `Y.Map` entry in `prop:cells[row_id]` (including empty shared
    /// `Y.Array` cells for `multi-select` columns) within the same tracked commit.
    pub fn add_database_row(
        &mut self,
        block_id: &str,
        row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.add_database_row_with_cells_inner(block_id, row_id, "", Vec::new(), now_ms, true)
    }

    /// Like [`Self::add_database_row`], but leaves the 500 ms undo capture window open after
    /// committing so immediate typing into the auto-focused cell merges into one Undo step.
    pub fn add_database_row_capturing(
        &mut self,
        block_id: &str,
        row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.add_database_row_with_cells_inner(block_id, row_id, "", Vec::new(), now_ms, false)
    }

    /// Append a new `affine:paragraph` row block with initial title and cell values under an
    /// `affine:database` block in one tracked undo step (used by Calendar day `+` creation and
    /// Kanban lane creation).
    pub fn add_database_row_with_cells(
        &mut self,
        block_id: &str,
        row_id: &str,
        title: &str,
        initial_cells: Vec<(String, DatabaseCellSpec)>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.add_database_row_with_cells_inner(block_id, row_id, title, initial_cells, now_ms, true)
    }

    /// Like [`Self::add_database_row_with_cells`], leaving the 500 ms undo capture window open so
    /// immediate typing into the newly focused card title merges into a single Undo step.
    pub fn add_database_row_capturing_with_cells(
        &mut self,
        block_id: &str,
        row_id: &str,
        title: &str,
        initial_cells: Vec<(String, DatabaseCellSpec)>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.add_database_row_with_cells_inner(
            block_id,
            row_id,
            title,
            initial_cells,
            now_ms,
            false,
        )
    }

    fn add_database_row_with_cells_inner(
        &mut self,
        block_id: &str,
        row_id: &str,
        title: &str,
        initial_cells: Vec<(String, DatabaseCellSpec)>,
        now_ms: u64,
        close_capture_after: bool,
    ) -> DocResult<PageCommit> {
        self.insert_database_row_at_with_cells(
            block_id,
            row_id,
            None,
            title,
            initial_cells,
            close_capture_after,
            now_ms,
        )
    }
}

/// Optional grouping-column update bundled with [`PageDocSession::move_database_row`] so
/// cross-lane Kanban drops reorder `sys:children` and update the group column in one Undo step.
#[derive(Clone, Debug)]
pub enum DatabaseRowGroupUpdate {
    None,
    SetCell {
        column_id: String,
        value: DatabaseCellSpec,
    },
    MoveMultiSelect {
        column_id: String,
        remove: Option<String>,
        add: Option<String>,
    },
}

impl PageDocSession {
    /// Reorder `row_id` within `block_id`'s `sys:children` (before `before_row_id`, or to the
    /// end when `None`) and optionally apply a grouping-column update in a single tracked undo
    /// step. Returns `Ok(None)` when neither order nor group changes, or when a non-`None`
    /// `before_row_id` anchor was concurrently deleted.
    pub fn move_database_row(
        &mut self,
        block_id: &str,
        row_id: &str,
        before_row_id: Option<&str>,
        group_update: DatabaseRowGroupUpdate,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let (dedup_ids, had_dups) = self.unique_children_with_dups(block_id)?;
        let Some(from_idx) = dedup_ids.iter().position(|id| id == row_id) else {
            return Ok(None);
        };
        let target_idx = match before_row_id {
            Some(target_id) if target_id == row_id => from_idx,
            Some(target_id) => {
                let mut remaining = dedup_ids.iter().filter(|id| id.as_str() != row_id);
                match remaining.position(|id| id == target_id) {
                    Some(pos) => pos,
                    None => return Ok(None),
                }
            }
            None => dedup_ids.len().saturating_sub(1),
        };
        let order_changes = target_idx != from_idx || had_dups;
        let has_group_update = match &group_update {
            DatabaseRowGroupUpdate::None => false,
            DatabaseRowGroupUpdate::SetCell { .. } => true,
            DatabaseRowGroupUpdate::MoveMultiSelect { remove, add, .. } => remove != add,
        };
        if !order_changes && !has_group_update {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        self.structural_edit(now_ms, move |page| {
            if order_changes {
                if had_dups {
                    page.dedup_children_in_tx(&block_id)?;
                }
                let arr_target =
                    TypeTarget::Path(TypePath::root("blocks").key(&block_id).key("sys:children"));
                page.session_mut_in_tx()?
                    .array_remove(&arr_target, from_idx as u64, 1)?;
                page.session_mut_in_tx()?.array_insert(
                    &arr_target,
                    target_idx as u64,
                    vec![SessionValue::Any(Any::String(row_id.clone()))],
                )?;
            }
            match group_update {
                DatabaseRowGroupUpdate::None => {}
                DatabaseRowGroupUpdate::SetCell { column_id, value } => {
                    write_cell_in_tx(
                        page,
                        &block_id,
                        &row_id,
                        &column_id,
                        value.into_session_value(),
                    )?;
                }
                DatabaseRowGroupUpdate::MoveMultiSelect {
                    column_id,
                    remove,
                    add,
                } => {
                    select_options::move_multi_select_group_in_tx(
                        page,
                        &block_id,
                        &row_id,
                        &column_id,
                        remove.as_deref(),
                        add.as_deref(),
                    )?;
                }
            }
            Ok(())
        })
    }

    /// Reschedule a Calendar row by shifting its `start_column_id` (and preserving duration by
    /// shifting `end_column_id` when present) in one tracked undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn reschedule_database_calendar_row(
        &mut self,
        block_id: &str,
        row_id: &str,
        start_col_id: &str,
        end_col_id: Option<&str>,
        new_start_ms: i64,
        new_end_ms: Option<i64>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !database_row_exists(self, block_id, row_id) {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        let start_col_id = start_col_id.to_string();
        let end_col_id = end_col_id.map(str::to_string);
        self.structural_edit(now_ms, move |page| {
            let mut updates = vec![(
                start_col_id,
                DatabaseCellSpec::Integer(new_start_ms).into_session_value(),
            )];
            if let (Some(end_col), Some(end_ms)) = (end_col_id, new_end_ms) {
                updates.push((
                    end_col,
                    DatabaseCellSpec::Integer(end_ms).into_session_value(),
                ));
            }
            write_row_cells_in_tx(page, &block_id, &row_id, updates)
        })
    }
}
