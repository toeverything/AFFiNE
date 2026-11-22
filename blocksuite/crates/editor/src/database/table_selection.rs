//! Table row selection (`0.27.5` row checkboxes and select-all), batch row deletion in one undo
//! step, and keyboard navigation of the focused Table cell.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseRow, DatabaseView, DatabaseViewMode},
    session::PageDocSession,
};

use crate::block_flow::FlowRect;

use super::{
    AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseFlowState,
    DatabaseGroupBucket, authoring::resolve_active_view, column_ops::resolve_visible_columns,
    filter_search_and_sort_view_rows, group_view_rows_with_titles, handle_authoring_hit,
    render::DbRenderCtx,
};

/// Width of the row checkbox target in the gutter left of each Table row.
pub const ROW_SELECT_GUTTER_W: f32 = 18.0;

/// Navigation key for the focused Table cell (no inline editor open).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseNavKey {
    Up,
    Down,
    Left,
    Right,
    Tab,
    ShiftTab,
    ExtendUp,
    ExtendDown,
    ExtendLeft,
    ExtendRight,
    InsertBelow,
    SelectAll,
    Enter,
    Delete,
    Escape,
}

impl DatabaseFlowState {
    /// Check or uncheck one Table row.
    pub fn toggle_row_selected(&mut self, block_id: &str, row_id: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if !entry.selected_rows.remove(row_id) {
            entry.selected_rows.insert(row_id.to_string());
        }
        self.mark_dirty(block_id);
    }

    /// Check exactly the rows `row_ids` (the rows the view shows), or uncheck every row when
    /// each of them is checked already.
    pub fn toggle_rows_selected(&mut self, block_id: &str, row_ids: &[String]) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let all = row_ids.iter().all(|id| entry.selected_rows.contains(id));
        entry.selected_rows = if all {
            BTreeSet::new()
        } else {
            row_ids.iter().cloned().collect()
        };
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
        if entry.selected_rows.is_empty() && entry.focused_cell.is_none() {
            return;
        }
        let shown = shown_table_rows(self, block_id, data, page_titles, offset_at_ms);
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let before = (entry.selected_rows.len(), entry.focused_cell.is_some());
        entry.selected_rows.retain(|id| shown.contains(id));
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
        if entry.selected_rows.is_empty() && entry.focused_cell.is_none() {
            return false;
        }
        entry.selected_rows.clear();
        entry.focused_cell = None;
        entry.cell_range = None;
        entry.focused_group = None;
        self.mark_dirty(block_id);
        true
    }

    /// Move the focused cell to the cell of the open inline editor of a Table view, so keyboard
    /// navigation continues from there once the editor closes. `group_key` is the group the
    /// editor opened in, when the Table is grouped: a row can show in several groups.
    pub fn follow_active_cell(
        &mut self,
        block_id: &str,
        data: &DatabaseData,
        group_key: Option<&str>,
    ) {
        let is_table = resolve_active_view(data, self, block_id).is_none_or(|v| {
            !matches!(
                v.mode,
                DatabaseViewMode::Kanban | DatabaseViewMode::Calendar
            )
        });
        let Some(entry) = self.ui_states.get_mut(block_id) else {
            return;
        };
        let Some(ed) = entry.authoring.active_cell.as_ref() else {
            return;
        };
        let cell = (ed.row_id.clone(), ed.column_id.clone());
        if is_table && (entry.focused_cell.as_ref() != Some(&cell) || entry.cell_range.is_some()) {
            entry.cell_range = None;
            if group_key.is_some() || entry.focused_cell.as_ref() != Some(&cell) {
                entry.focused_group = group_key.map(str::to_string);
            }
            entry.focused_cell = Some(cell);
            self.mark_dirty(block_id);
        }
    }

    /// Whether `block_id` has a focused cell or checked rows that take navigation keys.
    pub fn has_table_focus(&self, block_id: &str) -> bool {
        self.ui_states
            .get(block_id)
            .is_some_and(|s| s.focused_cell.is_some() || !s.selected_rows.is_empty())
    }
}

/// One shown Table row: the group it shows in (`None` when the view is not grouped) and its
/// row id. A multi-select grouping shows one row in each group of its tags.
pub(super) type RowSlot = (Option<String>, String);
type CellPosition = (RowSlot, String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellRange {
    anchor: CellPosition,
    rows: BTreeMap<String, BTreeSet<Option<String>>>,
    pub(super) columns: BTreeSet<String>,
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
/// focus, `Enter` edits the focused cell (or flips a checkbox), `Delete` removes the checked
/// rows the view shows, and `Escape` clears the selection, then the focus.
#[allow(clippy::too_many_arguments)]
pub fn handle_navigation_key(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    key: DatabaseNavKey,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let done = |doc_mutated| AuthoringActionResult {
        handled: true,
        doc_mutated,
    };
    if flow_state.mobile_readonly || !flow_state.has_table_focus(block_id) {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    }
    let ui = flow_state.state_for(block_id);
    match key {
        DatabaseNavKey::Escape => {
            let entry = flow_state
                .ui_states
                .entry(block_id.to_string())
                .or_default();
            if entry.cell_range.take().is_some() {
                flow_state.mark_dirty(block_id);
                return Ok(done(false));
            }
            if entry.selected_rows.is_empty() {
                entry.focused_cell = None;
                entry.focused_group = None;
            } else {
                entry.selected_rows.clear();
            }
            flow_state.mark_dirty(block_id);
            return Ok(done(false));
        }
        DatabaseNavKey::Delete => {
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
        return Ok(done(false));
    };
    if rows.is_empty() || cols.is_empty() {
        return Ok(done(false));
    }
    if key == DatabaseNavKey::SelectAll {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        entry.selected_rows = selectable_row_ids(&rows).into_iter().collect();
        entry.cell_range = None;
        flow_state.mark_dirty(block_id);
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
        }
        entry.focused_cell = Some((rows[next_r].1.clone(), cols[next_c].0.clone()));
        entry.focused_group = rows[next_r].0.clone();
        flow_state.mark_dirty(block_id);
        return Ok(done(false));
    }
    let (row_id, (column_id, col_type)) = (rows[r].1.clone(), cols[c].clone());
    // `EditCell` flips a checkbox in place and ignores columns that cannot be edited.
    let hit = DatabaseAuthoringHit {
        rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
        kind: DatabaseAuthoringHitKind::EditCell {
            row_id,
            column_id,
            col_type,
        },
        scrolls_x: false,
    };
    handle_authoring_hit(
        page,
        flow_state,
        block_id,
        data,
        &hit,
        0.0,
        offset_at_ms,
        now_ms,
    )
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
            handle_navigation_key(&mut page, &mut state, "db", &data, &titles, key, &|_| 0, 1)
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
}
