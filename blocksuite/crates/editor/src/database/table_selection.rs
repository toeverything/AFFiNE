//! Table row selection (`0.27.5` row checkboxes and select-all), batch row deletion in one undo
//! step, and keyboard navigation of the focused Table cell.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseRow, DatabaseView, DatabaseViewMode},
    session::PageDocSession,
};

use super::{
    AuthoringActionResult, DatabaseAuthoringHitKind, DatabaseFlowState, DatabaseGroupBucket,
    DatabaseNavKey, authoring::resolve_active_view, authoring_hits::edit_cell_hit,
    column_ops::resolve_visible_columns, filter_search_and_sort_view_rows,
    group_view_rows_with_titles, handle_authoring_hit, render::DbRenderCtx,
};

/// Width of the row checkbox target in the gutter left of each Table row.
pub const ROW_SELECT_GUTTER_W: f32 = 18.0;

impl DatabaseFlowState {
    /// Check or uncheck one Table row.
    pub fn toggle_row_selected(&mut self, block_id: &str, row_id: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let order = self
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        if entry.selected_rows.remove(row_id) {
            order.retain(|(_, id)| id != row_id);
        } else {
            entry.selected_rows.insert(row_id.to_string());
            order.push((None, row_id.to_string()));
        }
        self.mark_dirty(block_id);
    }

    /// Check exactly the rows `row_ids` (the rows the view shows), or uncheck every row when
    /// each of them is checked already.
    pub fn toggle_rows_selected(&mut self, block_id: &str, row_ids: &[String]) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let order = self
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        let all = row_ids.iter().all(|id| entry.selected_rows.contains(id));
        if all {
            entry.selected_rows = BTreeSet::new();
            order.clear();
        } else {
            entry.selected_rows = row_ids.iter().cloned().collect();
            *order = row_ids.iter().map(|id| (None, id.clone())).collect();
        }
        self.mark_dirty(block_id);
    }

    /// Keep only the checked rows that the active Table view of `block_id` still shows (see
    /// [`table_row_slots`]), and drop the focus of a row it no longer shows. The host calls
    /// this after each snapshot refresh and search change, so a row that a filter, a search,
    /// a hidden group, or a peer hid is never deleted or counted.
    pub fn prune_row_selection(
        &mut self,
        block_id: &str,
        data: &DatabaseData,
        page_titles: &BTreeMap<String, String>,
        offset_at_ms: &dyn Fn(i64) -> i32,
    ) {
        let Some(entry) = self.ui_states.get(block_id) else {
            return;
        };
        if entry.selected_rows.is_empty()
            && entry.selected_kanban_cards.is_empty()
            && entry.focused_cell.is_none()
        {
            return;
        }
        if super::kanban_keyboard::prune_kanban_selection(
            self,
            block_id,
            data,
            page_titles,
            offset_at_ms,
        ) {
            return;
        }
        let shown = shown_table_rows(self, block_id, data, page_titles, offset_at_ms);
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let before = (entry.selected_rows.len(), entry.focused_cell.is_some());
        entry.selected_rows.retain(|id| shown.contains(id));
        if let Some(order) = self.row_selection_order.get_mut(block_id) {
            order.retain(|(_, id)| entry.selected_rows.contains(id));
        }
        if entry
            .focused_cell
            .as_ref()
            .is_some_and(|(row, _)| !shown.contains(row))
        {
            entry.focused_cell = None;
            entry.cell_range = None;
            entry.focused_group = None;
        }
        if before != (entry.selected_rows.len(), entry.focused_cell.is_some()) {
            self.mark_dirty(block_id);
        }
    }

    /// Drop the row selection and the focused cell of `block_id`. Returns whether either was set.
    pub fn clear_table_focus(&mut self, block_id: &str) -> bool {
        let Some(entry) = self.ui_states.get_mut(block_id) else {
            return false;
        };
        if entry.selected_rows.is_empty()
            && entry.selected_kanban_cards.is_empty()
            && entry.focused_cell.is_none()
        {
            return false;
        }
        entry.selected_rows.clear();
        entry.selected_kanban_cards.clear();
        if let Some(order) = self.row_selection_order.get_mut(block_id) {
            order.clear();
        }
        entry.focused_cell = None;
        entry.cell_range = None;
        entry.focused_group = None;
        self.mark_dirty(block_id);
        true
    }
}

/// One shown Table row: the group it shows in (`None` when the view is not grouped) and its
/// row id. A multi-select grouping shows one row in each group of its tags.
pub(super) type RowSlot = (Option<String>, String);
type CellPosition = (RowSlot, String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellRange {
    pub(super) anchor: CellPosition,
    pub(super) rows: BTreeMap<String, BTreeSet<Option<String>>>,
    pub(super) columns: BTreeSet<String>,
    /// Whether a drag of the fill handle runs over this area.
    pub(super) filling: bool,
}

impl CellRange {
    pub(super) fn contains_row(&self, group: Option<&str>, row: &str) -> bool {
        self.rows
            .get(row)
            .is_some_and(|groups| groups.iter().any(|key| key.as_deref() == group))
    }
}

/// The rows that the Table view `view` shows, in display order. `rows` are the rows that its
/// filter and search let through. A grouped view shows only the rows of each group that
/// `groupProperties[].hide` does not hide and that is not in `collapsed`. Row checkboxes,
/// select-all, the selection bar, `Delete`, and keyboard focus all use these slots.
pub(super) fn table_row_slots(
    view: &DatabaseView,
    data: &DatabaseData,
    rows: &[DatabaseRow],
    collapsed: &BTreeSet<String>,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
) -> Vec<RowSlot> {
    let Some(group_by) = &view.group_by else {
        return rows.iter().map(|r| (None, r.row_id.clone())).collect();
    };
    group_view_rows_with_titles(
        rows,
        view,
        group_by,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    )
    .into_iter()
    .filter(|b| !collapsed.contains(&b.key))
    .flat_map(|b| {
        let key = b.key;
        b.rows
            .into_iter()
            .map(move |r| (Some(key.clone()), r.row_id))
    })
    .collect()
}

/// The groups of the Table in `ctx` when its view is grouped, else `None`. The layout of a
/// grouped Table takes its select-all rows ([`group_row_ids`]) and its body from these groups.
pub(super) fn table_groups(ctx: &DbRenderCtx<'_>) -> Option<Vec<DatabaseGroupBucket>> {
    if matches!(
        ctx.view.mode,
        DatabaseViewMode::Kanban | DatabaseViewMode::Calendar
    ) {
        return None;
    }
    let group_by = ctx.view.group_by.as_ref()?;
    Some(group_view_rows_with_titles(
        ctx.rows,
        ctx.view,
        group_by,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    ))
}

/// The row ids of the groups `groups` that are not in `collapsed`, each once, in display order:
/// [`selectable_row_ids`] of the [`table_row_slots`] of a grouped Table.
pub(super) fn group_row_ids(
    groups: &[DatabaseGroupBucket],
    collapsed: &BTreeSet<String>,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    groups
        .iter()
        .filter(|g| !collapsed.contains(&g.key))
        .flat_map(|g| &g.rows)
        .filter(|r| seen.insert(r.row_id.as_str()))
        .map(|r| r.row_id.clone())
        .collect()
}

/// The row ids of `slots`, each once, in display order.
pub(super) fn selectable_row_ids(slots: &[RowSlot]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    slots
        .iter()
        .filter(|(_, row)| seen.insert(row.as_str()))
        .map(|(_, row)| row.clone())
        .collect()
}

/// The active view of `block_id` when it is a Table, with its shown row slots.
fn active_table_slots<'a>(
    flow_state: &DatabaseFlowState,
    block_id: &str,
    data: &'a DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<(&'a DatabaseView, Vec<RowSlot>)> {
    let view = resolve_active_view(data, flow_state, block_id)?;
    if matches!(
        view.mode,
        DatabaseViewMode::Kanban | DatabaseViewMode::Calendar
    ) {
        return None;
    }
    let ui = flow_state.state_for(block_id);
    let rows = filter_search_and_sort_view_rows(view, data, page_titles, &ui.search_query);
    let slots = table_row_slots(
        view,
        data,
        &rows,
        &ui.collapsed_groups,
        flow_state.clock_ms,
        offset_at_ms,
        page_titles,
    );
    Some((view, slots))
}

/// Rows that the active Table view of `block_id` shows (see [`table_row_slots`]).
fn shown_table_rows(
    flow_state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> BTreeSet<String> {
    active_table_slots(flow_state, block_id, data, page_titles, offset_at_ms)
        .map(|(_, slots)| slots.into_iter().map(|(_, row)| row).collect())
        .unwrap_or_default()
}

/// Delete the rows `row_ids` of `block_id` that still exist in one tracked undo step and clear
/// the selection. The caller passes only checked rows that the view shows. Returns whether the
/// document changed.
pub fn delete_rows(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    row_ids: &[String],
    now_ms: u64,
) -> DocResult<bool> {
    let wanted: HashSet<&str> = row_ids.iter().map(String::as_str).collect();
    let rows: Vec<String> = data
        .rows
        .iter()
        .filter(|r| wanted.contains(r.row_id.as_str()))
        .map(|r| r.row_id.clone())
        .collect();
    flow_state.clear_table_focus(block_id);
    flow_state.authoring_mut(block_id).dismiss_popovers();
    if rows.is_empty() {
        return Ok(false);
    }
    Ok(page
        .delete_database_rows(block_id, &rows, now_ms)?
        .is_some())
}

/// Shown Table row slots and columns `(id, type)` in display order.
pub(super) fn table_grid(
    flow_state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<(Vec<RowSlot>, Vec<(String, String)>)> {
    let (view, slots) = active_table_slots(flow_state, block_id, data, page_titles, offset_at_ms)?;
    let cols = resolve_visible_columns(view, data)
        .into_iter()
        .map(|c| (c.id, c.col_type))
        .collect();
    Some((slots, cols))
}

pub(super) fn grid_position(
    rows: &[RowSlot],
    cols: &[(String, String)],
    ((group, row), col): &CellPosition,
) -> Option<(usize, usize)> {
    let index = rows
        .iter()
        .position(|(g, r)| r == row && g == group)
        .or_else(|| rows.iter().position(|(_, r)| r == row))?;
    Some((index, cols.iter().position(|(c, _)| c == col)?))
}

pub(super) fn focused_position(ui: &super::DatabaseUiState) -> Option<CellPosition> {
    let (row, col) = ui.focused_cell.clone()?;
    Some(((ui.focused_group.clone(), row), col))
}

/// Handle a navigation key for the focused Table cell of `block_id`: arrows and `Tab` move the
/// focus, `Enter` edits the focused cell (or returns a row selection to cell selection), `Delete`
/// removes checked rows or clears focused cells, and `Escape` promotes cell/area selection to row
/// selection or returns row selection to cell/area selection (`0.27.5` `hotkeys.ts`).
#[allow(clippy::too_many_arguments)]
pub fn handle_navigation_key(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    key: DatabaseNavKey,
    kanban_hits: Option<&super::kanban_keyboard::KanbanHitGeometry>,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let done = |doc_mutated| AuthoringActionResult {
        handled: true,
        doc_mutated,
    };
    if flow_state.mobile_readonly
        || flow_state.write_readonly
        || !flow_state.has_table_focus(block_id)
    {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    }
    if resolve_active_view(data, flow_state, block_id)
        .is_some_and(|v| v.mode == DatabaseViewMode::Kanban)
    {
        return super::kanban_keyboard::handle_kanban_navigation_key(
            page,
            flow_state,
            block_id,
            data,
            page_titles,
            key,
            kanban_hits,
            offset_at_ms,
            now_ms,
        );
    }
    let ui = flow_state.state_for(block_id);
    match key {
        DatabaseNavKey::Backspace | DatabaseNavKey::Delete => {
            if ui.selected_rows.is_empty() {
                return super::table_clipboard::clear_table_cells(
                    page,
                    flow_state,
                    block_id,
                    data,
                    page_titles,
                    offset_at_ms,
                    now_ms,
                )
                .map(done);
            }
            let shown = shown_table_rows(flow_state, block_id, data, page_titles, offset_at_ms);
            let rows: Vec<String> = ui.selected_rows.intersection(&shown).cloned().collect();
            return delete_rows(page, flow_state, block_id, data, &rows, now_ms).map(done);
        }
        DatabaseNavKey::InsertBelow if !ui.selected_rows.is_empty() => return Ok(done(false)),
        _ => {}
    }
    let Some((rows, cols)) = table_grid(flow_state, block_id, data, page_titles, offset_at_ms)
    else {
        if key == DatabaseNavKey::Escape {
            flow_state.clear_table_focus(block_id);
        }
        return Ok(done(false));
    };
    if rows.is_empty() || cols.is_empty() {
        if key == DatabaseNavKey::Escape {
            flow_state.clear_table_focus(block_id);
        }
        return Ok(done(false));
    }
    if key == DatabaseNavKey::Escape {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        let order = flow_state
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        if entry.selected_rows.is_empty() {
            let promoted_slots: Vec<RowSlot> = if let Some(range) = &entry.cell_range {
                rows.iter()
                    .filter(|(group, row_id)| range.contains_row(group.as_deref(), row_id))
                    .cloned()
                    .collect()
            } else if let Some((row_id, _)) = &entry.focused_cell {
                rows.iter()
                    .find(|(group, id)| id == row_id && group == &entry.focused_group)
                    .or_else(|| rows.iter().find(|(_, id)| id == row_id))
                    .cloned()
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            entry.selected_rows = promoted_slots.iter().map(|(_, id)| id.clone()).collect();
            *order = promoted_slots;
            entry.cell_range = None;
            entry.focused_cell = None;
            entry.focused_group = None;
        } else {
            apply_rows_to_area(entry, order, &rows, &cols);
        }
        flow_state.mark_dirty(block_id);
        return Ok(done(false));
    }
    if key == DatabaseNavKey::SelectAll {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        let order = flow_state
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        entry.selected_rows = selectable_row_ids(&rows).into_iter().collect();
        *order = rows.clone();
        entry.cell_range = None;
        entry.focused_cell = None;
        entry.focused_group = None;
        flow_state.mark_dirty(block_id);
        return Ok(done(false));
    }
    if !ui.selected_rows.is_empty() {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        let order = flow_state
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        match key {
            DatabaseNavKey::Enter => {
                apply_rows_to_area(entry, order, &rows, &cols);
                flow_state.mark_dirty(block_id);
            }
            DatabaseNavKey::Up
            | DatabaseNavKey::Down
            | DatabaseNavKey::ExtendUp
            | DatabaseNavKey::ExtendDown => {
                let up = matches!(key, DatabaseNavKey::Up | DatabaseNavKey::ExtendUp);
                let append = matches!(key, DatabaseNavKey::ExtendUp | DatabaseNavKey::ExtendDown);
                if navigate_row_selection(entry, order, &rows, up, append) {
                    flow_state.mark_dirty(block_id);
                }
            }
            _ => {}
        }
        return Ok(done(false));
    }
    let focused = focused_position(&ui);
    let position = focused
        .as_ref()
        .and_then(|cell| grid_position(&rows, &cols, cell));
    let Some((r, c)) = position else {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        entry.focused_cell = Some((rows[0].1.clone(), cols[0].0.clone()));
        entry.focused_group = rows[0].0.clone();
        flow_state.mark_dirty(block_id);
        return Ok(done(false));
    };
    if key == DatabaseNavKey::InsertBelow {
        return super::row_ops::handle_row_menu_action(
            page,
            flow_state,
            block_id,
            data,
            &DatabaseAuthoringHitKind::RowMenuInsertBelow {
                row_id: rows[r].1.clone(),
            },
            now_ms,
        );
    }
    let last_c = cols.len() - 1;
    let last_r = rows.len() - 1;
    let (next_r, next_c) = match key {
        DatabaseNavKey::Up | DatabaseNavKey::ExtendUp => (r.saturating_sub(1), c),
        DatabaseNavKey::Down | DatabaseNavKey::ExtendDown => ((r + 1).min(last_r), c),
        DatabaseNavKey::Left | DatabaseNavKey::ExtendLeft => (r, c.saturating_sub(1)),
        DatabaseNavKey::Right | DatabaseNavKey::ExtendRight => (r, (c + 1).min(last_c)),
        DatabaseNavKey::Tab if c == last_c => {
            ((r + 1).min(last_r), if r == last_r { c } else { 0 })
        }
        DatabaseNavKey::Tab => (r, c + 1),
        DatabaseNavKey::ShiftTab if c == 0 => {
            (r.saturating_sub(1), if r == 0 { 0 } else { last_c })
        }
        DatabaseNavKey::ShiftTab => (r, c - 1),
        _ => (r, c),
    };
    let extending = matches!(
        key,
        DatabaseNavKey::ExtendUp
            | DatabaseNavKey::ExtendDown
            | DatabaseNavKey::ExtendLeft
            | DatabaseNavKey::ExtendRight
    );
    let range = if extending {
        let anchor = ui.cell_range.map_or_else(
            || (rows[r].clone(), cols[c].0.clone()),
            |range| range.anchor,
        );
        let (ar, ac) = grid_position(&rows, &cols, &anchor).unwrap_or((r, c));
        let mut selected_rows = BTreeMap::<_, BTreeSet<_>>::new();
        for (group, row) in &rows[ar.min(next_r)..=ar.max(next_r)] {
            selected_rows
                .entry(row.clone())
                .or_default()
                .insert(group.clone());
        }
        Some(CellRange {
            anchor,
            rows: selected_rows,
            columns: cols[ac.min(next_c)..=ac.max(next_c)]
                .iter()
                .map(|(id, _)| id.clone())
                .collect(),
            filling: false,
        })
    } else {
        None
    };
    if key != DatabaseNavKey::Enter {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        entry.cell_range = range;
        if extending {
            entry.selected_rows.clear();
            if let Some(order) = flow_state.row_selection_order.get_mut(block_id) {
                order.clear();
            }
        }
        entry.focused_cell = Some((rows[next_r].1.clone(), cols[next_c].0.clone()));
        entry.focused_group = rows[next_r].0.clone();
        flow_state.mark_dirty(block_id);
        return Ok(done(false));
    }
    let (row_id, (column_id, col_type)) = (rows[r].1.clone(), cols[c].clone());
    // `EditCell` flips a checkbox in place and ignores columns that cannot be edited.
    let hit = edit_cell_hit(row_id, column_id, col_type);
    handle_authoring_hit(
        page,
        flow_state,
        block_id,
        data,
        &hit,
        offset_at_ms,
        &std::collections::BTreeMap::new(),
        now_ms,
    )
}

/// Mirror BlockSuite `rowsToArea`: return a single-group row selection to a cell/area selection
/// on column 0, or clear selection when the selected rows span multiple groups or are no longer
/// shown.
fn apply_rows_to_area(
    entry: &mut super::DatabaseUiState,
    order: &mut Vec<RowSlot>,
    rows: &[RowSlot],
    cols: &[(String, String)],
) {
    let mut group: Option<&Option<String>> = None;
    let mut start: Option<usize> = None;
    let mut end: Option<usize> = None;
    let mut mixed_group = false;
    for (idx, (slot_group, row_id)) in rows.iter().enumerate() {
        if !entry.selected_rows.contains(row_id) {
            continue;
        }
        if let Some(prev) = group {
            if prev != slot_group {
                mixed_group = true;
                break;
            }
        } else {
            group = Some(slot_group);
        }
        start.get_or_insert(idx);
        end = Some(idx);
    }
    entry.selected_rows.clear();
    order.clear();
    let (Some(start), Some(end)) = (start, end) else {
        entry.cell_range = None;
        entry.focused_cell = None;
        entry.focused_group = None;
        return;
    };
    if mixed_group {
        entry.cell_range = None;
        entry.focused_cell = None;
        entry.focused_group = None;
        return;
    }
    let first_col = cols[0].0.clone();
    entry.focused_cell = Some((rows[start].1.clone(), first_col.clone()));
    entry.focused_group = rows[start].0.clone();
    if end > start {
        let mut selected_rows = BTreeMap::<_, BTreeSet<_>>::new();
        for (slot_group, row_id) in &rows[start..=end] {
            selected_rows
                .entry(row_id.clone())
                .or_default()
                .insert(slot_group.clone());
        }
        entry.cell_range = Some(CellRange {
            anchor: (rows[start].clone(), first_col.clone()),
            rows: selected_rows,
            columns: BTreeSet::from([first_col]),
            filling: false,
        });
    } else {
        entry.cell_range = None;
    }
}

/// Mirror BlockSuite `navigateRowSelection` (`selection.ts:551-606`): anchor on the most recently
/// added row within its own group, shrink when `Shift+Arrow` hits an already-selected neighbor,
/// and keep the selection unchanged at group boundaries.
fn navigate_row_selection(
    entry: &mut super::DatabaseUiState,
    order: &mut Vec<RowSlot>,
    rows: &[RowSlot],
    up: bool,
    append: bool,
) -> bool {
    let last_row = order
        .iter()
        .rev()
        .find(|slot| {
            entry.selected_rows.contains(&slot.1)
                && rows
                    .iter()
                    .any(|r| r == *slot || (slot.0.is_none() && r.1 == slot.1))
        })
        .and_then(|slot| {
            rows.iter()
                .find(|r| *r == slot)
                .or_else(|| rows.iter().find(|r| r.1 == slot.1))
                .cloned()
        })
        .or_else(|| {
            rows.iter()
                .rev()
                .find(|(_, id)| entry.selected_rows.contains(id))
                .cloned()
        });
    let Some(last_row) = last_row else {
        return false;
    };
    let group_slots: Vec<&RowSlot> = rows.iter().filter(|(g, _)| *g == last_row.0).collect();
    let Some(last_idx) = group_slots.iter().position(|(_, id)| *id == last_row.1) else {
        return false;
    };
    let target = if up {
        last_idx.checked_sub(1).map(|i| group_slots[i].clone())
    } else {
        group_slots.get(last_idx + 1).map(|&slot| slot.clone())
    };
    let Some(target) = target else {
        return false;
    };
    if append {
        let included = entry.selected_rows.contains(&target.1)
            && (order.is_empty()
                || order
                    .iter()
                    .any(|slot| *slot == target || (slot.0.is_none() && slot.1 == target.1)));
        if included {
            order.retain(|slot| *slot != last_row && !(slot.0.is_none() && slot.1 == last_row.1));
            if !order.iter().any(|(_, id)| *id == last_row.1) {
                entry.selected_rows.remove(&last_row.1);
            }
        } else {
            entry.selected_rows.insert(target.1.clone());
            order.retain(|slot| *slot != target);
            order.push(target);
        }
    } else {
        entry.selected_rows.clear();
        entry.selected_rows.insert(target.1.clone());
        *order = vec![target];
    }
    true
}

impl DatabaseFlowState {
    pub fn follow_active_cell(
        &mut self,
        block_id: &str,
        data: &DatabaseData,
        group_key: Option<&str>,
    ) {
        let Some(entry) = self.ui_states.get(block_id) else {
            return;
        };
        let Some(ed) = entry.authoring.active_cell.as_ref() else {
            return;
        };
        let cell = (ed.row_id.clone(), ed.column_id.clone());
        let resolved_group = group_key
            .map(str::to_string)
            .or_else(|| entry.authoring.kanban_cell_origin.clone());
        self.focus_table_cell(block_id, data, cell, resolved_group.as_deref());
    }

    pub fn focus_table_cell(
        &mut self,
        block_id: &str,
        data: &DatabaseData,
        cell: (String, String),
        group_key: Option<&str>,
    ) {
        if resolve_active_view(data, self, block_id)
            .is_some_and(|v| v.mode == DatabaseViewMode::Calendar)
        {
            return;
        }
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if entry.focused_cell.as_ref() != Some(&cell)
            || entry.cell_range.is_some()
            || !entry.selected_kanban_cards.is_empty()
        {
            entry.cell_range = None;
            entry.selected_kanban_cards.clear();
            if group_key.is_some() || entry.focused_cell.as_ref() != Some(&cell) {
                entry.focused_group = group_key.map(str::to_string);
            }
            entry.focused_cell = Some(cell);
            self.mark_dirty(block_id);
        }
    }

    pub fn has_table_focus(&self, block_id: &str) -> bool {
        self.ui_states.get(block_id).is_some_and(|s| {
            s.focused_cell.is_some()
                || !s.selected_rows.is_empty()
                || !s.selected_kanban_cards.is_empty()
        })
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
    };
    use serde_json::json;
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{
        block_flow::FormFactor,
        database::{DatabasePrim, layout_database_block},
        theme::PlaygroundTheme,
    };

    /// A Table grouped by a multi-select column: `R` is tagged `A` and `B`, `S` only `B`, so the
    /// Table shows the slots `[A:R, B:R, B:S]`.
    fn grouped_tags() -> DatabaseData {
        let column = |id: &str, ty: &str, data| DatabaseColumnSpec {
            id: id.into(),
            column_type: ty.into(),
            name: id.into(),
            data,
        };
        let db = DatabaseSpec {
            title: "Tags".into(),
            columns: vec![
                column("title", "title", json!({})),
                column(
                    "tags",
                    "multi-select",
                    json!({ "options": [
                        { "id": "a", "value": "A", "color": "var(--affine-tag-blue)" },
                        { "id": "b", "value": "B", "color": "var(--affine-tag-green)" }
                    ] }),
                ),
            ],
            views: vec![DatabaseViewSpec {
                id: "v".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({
                    "groupBy": {
                        "type": "groupBy", "columnId": "tags", "name": "multi-select",
                        "hideEmpty": true
                    },
                    "columns": [{ "id": "title", "width": 180 }, { "id": "tags", "width": 160 }]
                }),
            }],
            ..Default::default()
        };
        let mut page = PageDocSession::new("tags", 7).unwrap();
        page.add_block("db", BlockSpec::Database(db), None, None, 1)
            .unwrap();
        for (row, tags) in [("R", vec!["a", "b"]), ("S", vec!["b"])] {
            let tags = DatabaseCellSpec::MultiSelect(tags.into_iter().map(String::from).collect());
            page.add_database_row_with_cells("db", row, row, vec![("tags".into(), tags)], 2)
                .unwrap();
        }
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        data.clone()
    }

    #[test]
    fn arrows_step_through_each_group_slot_of_a_multi_select_row_with_one_focus_outline() {
        let data = grouped_tags();
        let mut page = PageDocSession::new("tags", 8).unwrap();
        let mut state = DatabaseFlowState::default();
        state.ui_states.entry("db".into()).or_default().focused_cell =
            Some(("R".into(), "title".into()));
        let titles = BTreeMap::new();
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let brand = PlaygroundTheme::Light.palette().brand;
        // The y of every focus outline the Table paints.
        let outlines = |state: &DatabaseFlowState| -> Vec<f32> {
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let out = layout_database_block(
                        &data,
                        &state.state_for("db"),
                        760.0,
                        PlaygroundTheme::Light,
                        Direction::Ltr,
                        crate::i18n::Locale::En,
                        FormFactor::Desktop,
                        false,
                        0,
                        &|_| 0,
                        &titles,
                        window,
                    );
                    out.prims
                        .iter()
                        .filter_map(|p| match p {
                            DatabasePrim::Quad {
                                rect,
                                fill: None,
                                border: Some(b),
                                ..
                            } if *b == brand => Some(rect.y),
                            _ => None,
                        })
                        .collect()
                })
            })
            .unwrap()
        };
        let mut last_y = outlines(&state);
        assert_eq!(last_y.len(), 1, "the first slot of `R` is outlined");
        // (key, focused row, outline moves down)
        for (key, row, down) in [
            (DatabaseNavKey::Down, "R", true),
            (DatabaseNavKey::Down, "S", true),
            (DatabaseNavKey::Down, "S", false),
            (DatabaseNavKey::Up, "R", false),
            (DatabaseNavKey::Up, "R", false),
            (DatabaseNavKey::Tab, "R", false),
        ] {
            handle_navigation_key(
                &mut page,
                &mut state,
                "db",
                &data,
                &titles,
                key,
                None,
                &|_| 0,
                1,
            )
            .unwrap();
            let focused = state.state_for("db").focused_cell.unwrap();
            assert_eq!(focused.0, row, "{key:?}");
            let y = outlines(&state);
            assert_eq!(y.len(), 1, "{key:?}: one outline");
            match (key, down) {
                (DatabaseNavKey::Tab, _) => {}
                (_, true) => assert!(y[0] > last_y[0], "{key:?}: {y:?} below {last_y:?}"),
                (DatabaseNavKey::Down, false) => assert_eq!(y, last_y, "the last slot stays"),
                (_, false) => assert!(y[0] < last_y[0], "{key:?}: {y:?} above {last_y:?}"),
            }
            last_y = y;
        }
    }

    fn database_data(page: &PageDocSession) -> DatabaseData {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        data.clone()
    }

    fn row_order(page: &PageDocSession) -> Vec<String> {
        database_data(page)
            .rows
            .into_iter()
            .map(|r| r.row_id)
            .collect()
    }

    #[test]
    fn delete_removes_only_checked_shown_rows_in_display_order_in_one_undo_step() {
        // (rows, search query, rows left after `Delete`). Every row is checked; the query hides
        // the rows it does not match.
        let cases: [(usize, &str, Vec<String>); 3] = [
            (4_000, "", Vec::new()),
            (
                6,
                "Row 1",
                ["r0", "r2", "r3", "r4", "r5"].map(String::from).to_vec(),
            ),
            (6, "no such row", (0..6).map(|i| format!("r{i}")).collect()),
        ];
        for (rows, query, left) in cases {
            let mut page = crate::database::tests::tagged_database_page(rows);
            let before = row_order(&page);
            let data = database_data(&page);
            let mut state = DatabaseFlowState::default();
            {
                let entry = state.ui_states.entry("db".into()).or_default();
                entry.selected_rows = before.iter().cloned().collect();
                entry.search_query = query.into();
            }
            let titles = BTreeMap::new();
            let result = handle_navigation_key(
                &mut page,
                &mut state,
                "db",
                &data,
                &titles,
                DatabaseNavKey::Delete,
                None,
                &|_| 0,
                1_000,
            )
            .unwrap();
            assert_eq!(
                result.doc_mutated,
                left.len() < rows,
                "{rows} rows, {query:?}"
            );
            assert_eq!(row_order(&page), left, "{rows} rows, {query:?}");
            if result.doc_mutated {
                assert!(state.state_for("db").selected_rows.is_empty());
                assert!(page.undo().unwrap().is_some());
                assert_eq!(row_order(&page), before, "one undo restores {rows} rows");
            }
        }
        // Checked ids in any order, with ids of no row, delete the rows in display order.
        let mut page = crate::database::tests::tagged_database_page(5);
        let data = database_data(&page);
        let mut state = DatabaseFlowState::default();
        let ids = ["r4", "gone", "r1", "r3"].map(String::from);
        assert!(delete_rows(&mut page, &mut state, "db", &data, &ids, 1_000).unwrap());
        assert_eq!(row_order(&page), ["r0", "r2"]);
        assert!(!delete_rows(&mut page, &mut state, "db", &data, &[], 1_001).unwrap());
    }

    #[test]
    fn group_row_ids_match_the_selectable_ids_of_the_group_slots() {
        let data = grouped_tags();
        let view = &data.views[0];
        let titles = BTreeMap::new();
        let group_by = view.group_by.as_ref().unwrap();
        let groups =
            group_view_rows_with_titles(&data.rows, view, group_by, &data, 0, &|_| 0, &titles);
        for collapsed in [&[][..], &["a"][..], &["b"][..], &["a", "b"][..]] {
            let collapsed: BTreeSet<String> = collapsed.iter().map(|k| k.to_string()).collect();
            let slots = table_row_slots(view, &data, &data.rows, &collapsed, 0, &|_| 0, &titles);
            assert_eq!(
                group_row_ids(&groups, &collapsed),
                selectable_row_ids(&slots),
                "{collapsed:?}"
            );
        }
    }

    #[test]
    fn escape_promotes_cell_or_area_to_row_selection_and_navigates_or_returns_to_area() {
        let mut page = crate::database::tests::tagged_database_page(4);
        let before = row_order(&page);
        let data = database_data(&page);
        let titles = BTreeMap::new();
        let mut state = DatabaseFlowState::default();
        let nav = |page: &mut PageDocSession, state: &mut DatabaseFlowState, key| {
            handle_navigation_key(page, state, "db", &data, &titles, key, None, &|_| 0, 1_000)
                .unwrap()
        };

        // 1. Single cell -> Escape promotes to row selection; Down/Shift+Down navigate rows;
        //    Escape/Enter returns to column-0 area selection.
        state.ui_states.entry("db".into()).or_default().focused_cell =
            Some(("r0".into(), "title".into()));
        nav(&mut page, &mut state, DatabaseNavKey::Escape);
        assert_eq!(state.state_for("db").focused_cell, None);
        assert_eq!(
            state
                .state_for("db")
                .selected_rows
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["r0"]
        );
        nav(&mut page, &mut state, DatabaseNavKey::Down);
        assert_eq!(
            state
                .state_for("db")
                .selected_rows
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["r1"]
        );
        nav(&mut page, &mut state, DatabaseNavKey::ExtendDown);
        assert_eq!(
            state
                .state_for("db")
                .selected_rows
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["r1", "r2"]
        );
        nav(&mut page, &mut state, DatabaseNavKey::Escape);
        assert!(state.state_for("db").selected_rows.is_empty());
        assert_eq!(
            state.state_for("db").focused_cell,
            Some(("r1".into(), "title".into()))
        );
        assert!(state.state_for("db").cell_range.is_some());

        // 2. Multi-row cell_range -> Escape promotes all covered rows -> Delete removes them
        //    in one undo step.
        nav(&mut page, &mut state, DatabaseNavKey::Escape);
        assert_eq!(
            state
                .state_for("db")
                .selected_rows
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["r1", "r2"]
        );
        // Enter returns row selection to cell/area selection without editing.
        nav(&mut page, &mut state, DatabaseNavKey::Enter);
        assert!(state.state_for("db").selected_rows.is_empty());
        assert!(state.state_for("db").authoring.active_cell.is_none());
        assert_eq!(
            state.state_for("db").focused_cell,
            Some(("r1".into(), "title".into()))
        );
        nav(&mut page, &mut state, DatabaseNavKey::Escape);
        let deleted = nav(&mut page, &mut state, DatabaseNavKey::Delete);
        assert!(deleted.doc_mutated);
        assert_eq!(row_order(&page), ["r0", "r3"]);
        assert!(page.undo().unwrap().is_some());
        assert_eq!(row_order(&page), before);

        // 3. Row-selection navigation: shrink on reverse Shift+Arrow, keep multi-selection at
        //    group boundaries, and never cross groups (`selection.ts:551-606`).
        let selected_vec = |st: &DatabaseFlowState| -> Vec<String> {
            st.state_for("db").selected_rows.iter().cloned().collect()
        };
        state.clear_table_focus("db");
        state.ui_states.entry("db".into()).or_default().focused_cell =
            Some(("r1".into(), "title".into()));
        nav(&mut page, &mut state, DatabaseNavKey::Escape);
        for (label, key, expected) in [
            (
                "extend down to r2",
                DatabaseNavKey::ExtendDown,
                &["r1", "r2"][..],
            ),
            (
                "extend down to r3",
                DatabaseNavKey::ExtendDown,
                &["r1", "r2", "r3"][..],
            ),
            (
                "boundary down keeps multi",
                DatabaseNavKey::Down,
                &["r1", "r2", "r3"][..],
            ),
            (
                "shrink up drops r3",
                DatabaseNavKey::ExtendUp,
                &["r1", "r2"][..],
            ),
            ("shrink up drops r2", DatabaseNavKey::ExtendUp, &["r1"][..]),
            (
                "extend up to r0",
                DatabaseNavKey::ExtendUp,
                &["r0", "r1"][..],
            ),
            (
                "boundary up keeps multi",
                DatabaseNavKey::Up,
                &["r0", "r1"][..],
            ),
        ] {
            nav(&mut page, &mut state, key);
            assert_eq!(selected_vec(&state), expected, "{label}");
        }

        // Cross-group guard on grouped Table `[A:R, B:R, B:S]`.
        let grouped = grouped_tags();
        let mut gpage = PageDocSession::new("tags", 9).unwrap();
        let mut gstate = DatabaseFlowState::default();
        let gnav = |page: &mut PageDocSession, st: &mut DatabaseFlowState, key| {
            handle_navigation_key(page, st, "db", &grouped, &titles, key, None, &|_| 0, 1_000)
                .unwrap()
        };
        {
            let entry = gstate.ui_states.entry("db".into()).or_default();
            entry.focused_cell = Some(("R".into(), "title".into()));
            entry.focused_group = Some("a".into());
        }
        gnav(&mut gpage, &mut gstate, DatabaseNavKey::Escape);
        for (label, key, expected) in [
            ("group A down stays in A", DatabaseNavKey::Down, &["R"][..]),
            (
                "group A shift-down stays in A",
                DatabaseNavKey::ExtendDown,
                &["R"][..],
            ),
        ] {
            gnav(&mut gpage, &mut gstate, key);
            assert_eq!(selected_vec(&gstate), expected, "{label}");
        }
        gstate.clear_table_focus("db");
        {
            let entry = gstate.ui_states.entry("db".into()).or_default();
            entry.focused_cell = Some(("R".into(), "title".into()));
            entry.focused_group = Some("b".into());
        }
        gnav(&mut gpage, &mut gstate, DatabaseNavKey::Escape);
        for (label, key, expected) in [
            ("group B up stays in B", DatabaseNavKey::Up, &["R"][..]),
            ("group B down moves to S", DatabaseNavKey::Down, &["S"][..]),
            (
                "group B shift-up adds R",
                DatabaseNavKey::ExtendUp,
                &["R", "S"][..],
            ),
            (
                "group B shift-down shrinks to S",
                DatabaseNavKey::ExtendDown,
                &["S"][..],
            ),
        ] {
            gnav(&mut gpage, &mut gstate, key);
            assert_eq!(selected_vec(&gstate), expected, "{label}");
        }

        // 4. Switching active view clears `row_selection_order` so later Shift+Up extends
        //    instead of mistaking a stale row as selected.
        state.clear_table_focus("db");
        state.toggle_row_selected("db", "r1");
        state.toggle_row_selected("db", "r2");
        let first_view = data.views[0].id.clone();
        state.set_active_view("db", "other-view");
        state.set_active_view("db", first_view);
        state.toggle_row_selected("db", "r3");
        nav(&mut page, &mut state, DatabaseNavKey::ExtendUp);
        assert_eq!(selected_vec(&state), ["r2", "r3"]);
    }
}
