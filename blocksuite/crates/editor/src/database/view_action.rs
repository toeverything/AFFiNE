//! Actions of the `Date` picker, Table row selection, toolbar `Search`, footer `Calculate`,
//! and Kanban `+ Add Group` controls, and the keys of their popovers.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseView},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use super::{
    ActiveToolbarPanel, AuthoringActionResult, DatabaseAuthoringKey, DatabaseFlowState,
    authoring::DatePickerMode,
    authoring_id::fresh_database_id,
    calendar_edit::timestamp_on_day,
    cell_editor::next_tag_color,
    date_picker::{MAX_YEAR, MIN_YEAR, shown_month, step_month, year_page},
    day_index_to_local_midnight_ms, local_day_index, resolve_effective_group_by,
    set_database_view_stat_calc,
    table_selection::delete_rows,
};

/// One click on a Table selection, search, statistic, `Date` picker, or group control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseViewAction {
    DatePickerStepMonth {
        delta: i32,
    },
    DatePickerToggleMonths,
    DatePickerToggleYears,
    DatePickerChoose {
        year: i32,
        month: Option<u32>,
    },
    DatePickerToday,
    DatePickerPick {
        day_index: i64,
    },
    DatePickerClear,
    ToggleRowSelected {
        row_id: String,
    },
    /// Header checkbox over the rows `row_ids` the view shows.
    ToggleAllRowsSelected {
        row_ids: Vec<String>,
    },
    /// Selection bar `Delete` over the checked rows `row_ids` the view shows.
    DeleteSelectedRows {
        row_ids: Vec<String>,
    },
    ClearRowSelection,
    ToggleSearch,
    ToggleViewOptions,
    OpenCalendarDate {
        end: bool,
    },
    /// `Select or create date property` of a Calendar view without a date property.
    OpenCalendarSetup,
    SetCalendarDateColumn {
        end: bool,
        column_id: Option<String>,
    },
    CreateCalendarDateColumn {
        end: bool,
    },
    ClearSearch,
    OpenCalcMenu {
        column_id: String,
        group_key: String,
    },
    SetCalc {
        column_id: String,
        calc: String,
    },
    OpenAddGroup,
    CreateGroup,
}

const fn done(doc_mutated: bool) -> AuthoringActionResult {
    AuthoringActionResult {
        handled: true,
        doc_mutated,
    }
}

/// Toggle the toolbar popover `panel`, closing every other popover.
fn toggle_panel(flow_state: &mut DatabaseFlowState, block_id: &str, panel: ActiveToolbarPanel) {
    let auth = flow_state.authoring_mut(block_id);
    let open = auth.toolbar_panel != Some(panel);
    auth.dismiss_popovers();
    auth.toolbar_panel = open.then_some(panel);
}

enum DatePickerCommit {
    Today(i64),
    Pick(i64),
    Clear,
}

/// Update the date cell while preserving its time of day.
fn commit_date(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    action: DatePickerCommit,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let Some(ed) = flow_state.state_for(block_id).authoring.active_cell else {
        return Ok(done(false));
    };
    let stored = data
        .cells
        .get(&(ed.row_id.clone(), ed.column_id.clone()))
        .and_then(DatabaseCellValue::as_i64);
    let day = match action {
        DatePickerCommit::Today(day) | DatePickerCommit::Pick(day) => Some(day),
        DatePickerCommit::Clear => None,
    };
    let next = day.map(|day| match stored {
        Some(ts) => timestamp_on_day(ts, day, offset_at_ms),
        None => day_index_to_local_midnight_ms(day, offset_at_ms),
    });
    let auth = flow_state.authoring_mut(block_id);
    if let DatePickerCommit::Today(today) = action {
        auth.date_picker_month = Some(shown_month(None, None, today));
        auth.date_picker_mode = DatePickerMode::Days;
    } else {
        auth.dismiss_popovers();
    }
    if next == stored {
        return Ok(done(false));
    }
    let spec = next.map_or(DatabaseCellSpec::Null, DatabaseCellSpec::Integer);
    let commit = page.set_database_cell_value(block_id, &ed.row_id, &ed.column_id, spec, now_ms)?;
    Ok(done(commit.is_some()))
}

/// Create a select option named by the `+ Add Group` field in the column that groups `view`.
fn create_group(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let name = flow_state
        .state_for(block_id)
        .authoring
        .group_name_draft
        .trim()
        .to_string();
    let column = resolve_effective_group_by(view, data)
        .and_then(|gb| data.columns.iter().find(|c| c.id == gb.column_id))
        .filter(|c| matches!(c.column_type.as_str(), "select" | "multi-select"));
    let Some(column) = column.filter(|_| !name.is_empty()) else {
        return Ok(done(false));
    };
    flow_state.authoring_mut(block_id).dismiss_popovers();
    let options = column.select_options();
    if options.iter().any(|o| o.value == name) {
        return Ok(done(false));
    }
    let option_id = fresh_database_id(page, data, "opt");
    let color = next_tag_color(options.len());
    let commit =
        page.upsert_database_select_option(block_id, &column.id, &option_id, &name, color, now_ms)?;
    Ok(done(commit.is_some()))
}

/// Apply one [`DatabaseViewAction`] on `block_id` in view `view`.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_view_action(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    action: &DatabaseViewAction,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let today = local_day_index(flow_state.clock_ms, offset_at_ms);
    match action {
        DatabaseViewAction::DatePickerStepMonth { .. }
        | DatabaseViewAction::DatePickerToggleMonths
        | DatabaseViewAction::DatePickerToggleYears
        | DatabaseViewAction::DatePickerChoose { .. } => {
            let auth = flow_state.authoring_mut(block_id);
            let Some(editor) = auth.active_cell.as_ref() else {
                return Ok(done(false));
            };
            let picked = data
                .cells
                .get(&(editor.row_id.clone(), editor.column_id.clone()))
                .and_then(DatabaseCellValue::as_i64)
                .map(|ts| local_day_index(ts, offset_at_ms));
            let shown = shown_month(auth.date_picker_month, picked, today);
            match action {
                DatabaseViewAction::DatePickerStepMonth { delta } => {
                    auth.date_picker_mode = match auth.date_picker_mode {
                        DatePickerMode::Days => {
                            auth.date_picker_month = Some(step_month(shown, *delta));
                            DatePickerMode::Days
                        }
                        DatePickerMode::Months(year) => DatePickerMode::Months(
                            year.saturating_add(*delta).clamp(MIN_YEAR, MAX_YEAR),
                        ),
                        DatePickerMode::Years(year) => DatePickerMode::Years(
                            year.saturating_add(delta.saturating_mul(12))
                                .clamp(MIN_YEAR, MAX_YEAR),
                        ),
                    };
                }
                DatabaseViewAction::DatePickerToggleMonths => {
                    auth.date_picker_mode = match auth.date_picker_mode {
                        DatePickerMode::Months(_) => DatePickerMode::Days,
                        _ => DatePickerMode::Months(shown.0.clamp(MIN_YEAR, MAX_YEAR)),
                    };
                }
                DatabaseViewAction::DatePickerToggleYears => {
                    auth.date_picker_mode = match auth.date_picker_mode {
                        DatePickerMode::Years(_) => DatePickerMode::Days,
                        _ => DatePickerMode::Years(shown.0.clamp(MIN_YEAR, MAX_YEAR)),
                    };
                }
                DatabaseViewAction::DatePickerChoose { year, month } => {
                    let selected = match (auth.date_picker_mode, month) {
                        (DatePickerMode::Months(cursor), Some(month))
                            if cursor == *year && (1..=12).contains(month) =>
                        {
                            Some(*month)
                        }
                        (DatePickerMode::Years(cursor), None)
                            if year_page(cursor).contains(year) =>
                        {
                            Some(shown.1)
                        }
                        _ => None,
                    };
                    if let Some(month) = selected {
                        auth.date_picker_month = Some((*year, month));
                        auth.date_picker_mode = DatePickerMode::Days;
                    }
                }
                _ => {}
            }
            Ok(done(false))
        }
        DatabaseViewAction::DatePickerToday => commit_date(
            page,
            flow_state,
            block_id,
            data,
            DatePickerCommit::Today(today),
            offset_at_ms,
            now_ms,
        ),
        DatabaseViewAction::DatePickerPick { day_index } => commit_date(
            page,
            flow_state,
            block_id,
            data,
            DatePickerCommit::Pick(*day_index),
            offset_at_ms,
            now_ms,
        ),
        DatabaseViewAction::DatePickerClear => commit_date(
            page,
            flow_state,
            block_id,
            data,
            DatePickerCommit::Clear,
            offset_at_ms,
            now_ms,
        ),
        DatabaseViewAction::ToggleRowSelected { row_id } => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            flow_state.toggle_row_selected(block_id, row_id);
            Ok(done(false))
        }
        DatabaseViewAction::ToggleAllRowsSelected { row_ids } => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            flow_state.toggle_rows_selected(block_id, row_ids);
            Ok(done(false))
        }
        DatabaseViewAction::DeleteSelectedRows { row_ids } => {
            delete_rows(page, flow_state, block_id, data, row_ids, now_ms).map(done)
        }
        DatabaseViewAction::ClearRowSelection => {
            flow_state.clear_table_focus(block_id);
            Ok(done(false))
        }
        DatabaseViewAction::OpenCalendarDate { end } => {
            let changed = super::view_settings::commit_name(page, flow_state, block_id, now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.toolbar_from_settings = true;
            auth.toolbar_panel = Some(if *end {
                ActiveToolbarPanel::CalendarEnd
            } else {
                ActiveToolbarPanel::CalendarStart
            });
            Ok(done(changed))
        }
        DatabaseViewAction::OpenCalendarSetup => {
            toggle_panel(flow_state, block_id, ActiveToolbarPanel::CalendarStart);
            Ok(done(false))
        }
        DatabaseViewAction::SetCalendarDateColumn { end, .. }
        | DatabaseViewAction::CreateCalendarDateColumn { end } => {
            let from_settings = flow_state
                .ui_state(block_id)
                .is_some_and(|state| state.authoring.toolbar_from_settings);
            let changed = super::calendar_settings::set_column(
                page, block_id, data, view, *end, action, now_ms,
            )?;
            // The setup menu closes on a pick, as `popFilterableSimpleMenu` does.
            if from_settings {
                super::view_tabs::open_view_settings(flow_state, block_id, view);
            } else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
            }
            Ok(done(changed))
        }
        DatabaseViewAction::ToggleViewOptions => {
            let changed = super::view_settings::commit_name(page, flow_state, block_id, now_ms)?;
            super::view_tabs::open_view_settings(flow_state, block_id, view);
            Ok(done(changed))
        }
        DatabaseViewAction::ToggleSearch => {
            toggle_panel(flow_state, block_id, ActiveToolbarPanel::Search);
            Ok(done(false))
        }
        DatabaseViewAction::ClearSearch => {
            flow_state.set_search_query(block_id, "");
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(done(false))
        }
        DatabaseViewAction::OpenCalcMenu {
            column_id,
            group_key,
        } => {
            let auth = flow_state.authoring_mut(block_id);
            let target = (column_id.clone(), group_key.clone());
            let open = auth.calc_menu.as_ref() != Some(&target);
            auth.dismiss_popovers();
            auth.calc_menu = open.then_some(target);
            Ok(done(false))
        }
        DatabaseViewAction::SetCalc { column_id, calc } => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            set_database_view_stat_calc(page, block_id, view, column_id, calc, now_ms).map(done)
        }
        DatabaseViewAction::OpenAddGroup => {
            toggle_panel(flow_state, block_id, ActiveToolbarPanel::AddGroup);
            Ok(done(false))
        }
        DatabaseViewAction::CreateGroup => {
            create_group(page, flow_state, block_id, data, view, now_ms)
        }
    }
}

impl DatabaseFlowState {
    /// Set the toolbar search query of `block_id`. It filters the rows each view shows.
    pub fn set_search_query(&mut self, block_id: &str, query: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if entry.search_query != query {
            entry.search_query = query.to_string();
            self.mark_dirty(block_id);
        }
    }
}

/// Handle `Enter` and `Escape` in the `Search`, `+ Add Group`, and `Calculate` popovers:
/// `Enter` keeps the search or creates the group, `Escape` clears the search or closes the
/// popover. Returns `None` for any other key or when none of these popovers is open.
#[allow(clippy::too_many_arguments)]
pub fn handle_view_popover_key(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    key: &DatabaseAuthoringKey,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<Option<AuthoringActionResult>> {
    let auth = flow_state.state_for(block_id).authoring;
    let action = match (auth.toolbar_panel, key) {
        (Some(ActiveToolbarPanel::Search), DatabaseAuthoringKey::Escape) => {
            DatabaseViewAction::ClearSearch
        }
        (Some(ActiveToolbarPanel::AddGroup), DatabaseAuthoringKey::Enter) => {
            DatabaseViewAction::CreateGroup
        }
        (
            Some(ActiveToolbarPanel::Search | ActiveToolbarPanel::AddGroup),
            DatabaseAuthoringKey::Enter | DatabaseAuthoringKey::Escape,
        ) => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            return Ok(Some(done(false)));
        }
        _ if auth.calc_menu.is_some() && *key == DatabaseAuthoringKey::Escape => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            return Ok(Some(done(false)));
        }
        _ => return Ok(None),
    };
    let Some(view) = super::authoring::resolve_active_view(data, flow_state, block_id).cloned()
    else {
        return Ok(None);
    };
    handle_view_action(
        page,
        flow_state,
        block_id,
        data,
        &view,
        &action,
        offset_at_ms,
        now_ms,
    )
    .map(Some)
}
