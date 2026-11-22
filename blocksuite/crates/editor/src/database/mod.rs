//! `affine:database` domain logic, `InlineAxis` LTR/RTL coordinate mapping,
//! `BidiIsolation::LtrIsolate`, query/filter/sort/group evaluation, DST-aware
//! calendar month layout, and Page-mode Table / Kanban / Calendar renderers.

mod accessibility;
mod add_group;
mod authoring;
mod authoring_dispatch;
mod authoring_hits;
mod authoring_id;
mod calculate;
mod calendar;
mod calendar_edit;
mod calendar_empty;
mod calendar_settings;
mod cell_editor;
mod column_actions;
mod column_ops;
pub use column_actions::{ColumnAction, NumberFormat};
mod cursor;
mod date_picker;
mod filter_actions;
mod filter_sort_bar;
mod format;
mod group;
mod group_label;
mod kanban_keyboard;
#[cfg(test)]
mod map_array_tests;
mod popover_overlay;
mod popover_snapshots;
mod query;
mod render;
mod render_calendar;
mod render_chrome;
mod render_kanban;
mod render_kanban_card;
mod render_table;
mod render_table_parts;
mod render_types;
mod rich_cell_cache;
mod row_icon;
mod row_ops;
mod search;
mod select_popover;
mod snapshot_regions;
pub use snapshot_regions::{
    DatabaseSnapshotLayout, DatabaseSnapshotRegion, calendar_date_id, database_snapshots_enabled,
    snapshot_id_component, with_database_snapshots,
};
mod sort_key;
mod table_drag;
mod table_selection;
mod title;
pub use accessibility::{DatabaseAccessibility, DatabaseTableCell, DatabaseViewTab};
pub use title::{DATABASE_TITLE_FONT, DatabaseMenuState};
mod table_clipboard;
pub use table_clipboard::{
    TableClipboardCell, TableClipboardColumn, clear_table_cells, copy_table_cells,
    paste_table_cells,
};
mod view_action;
mod view_config;
mod view_layout;
mod view_settings;
mod view_tabs;
mod wire_entries;
pub use column_ops::column_menu_scroll_limit;
pub use view_tabs::{ViewMenuAction, ViewMenuState, rename_view};

use std::{
    cell::{RefCell, RefMut},
    collections::{BTreeSet, HashMap},
};

use crate::block_flow::FlowRect;

pub use authoring::{
    ActiveCellEditor, ActiveToolbarPanel, AuthoringActionResult, CalendarDragState,
    ColumnMenuState, ColumnResizePreview, DatabaseAuthoringKey, DatabaseAuthoringState,
    DatabasePopoverAnchor, DatePickerMode, KanbanDragState, ProgressScrubPreview,
    commit_column_resize, handle_authoring_key,
};
pub use authoring_dispatch::handle_authoring_hit;
pub use authoring_hits::{DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseNavKey};
pub use calculate::{CalcMenuGroup, CalcMenuState, STAT_CALC_TYPES, compute_stat, stat_calc_label};
pub use calendar::{
    CalendarDayLayout, CalendarEntry, CalendarMonthLayout, CalendarRangeSegment,
    CalendarVisibleRange, create_calendar_month_layout, days_from_civil,
    get_calendar_visible_month_range, local_day_index, weekday_from_days,
};
pub use calendar_edit::{
    create_calendar_row_on_day, create_row_at_start, day_index_to_local_midnight_ms,
    reschedule_calendar_row_to_day, resolve_calendar_date_columns,
};
pub use cell_editor::{
    ParsedCellInput, initial_cell_draft, is_editable_column_type, next_editable_cell,
    next_tag_color, parse_cell_draft, parse_date_input_ms, progress_from_bar_x,
    resolve_initial_cell_draft,
};
pub use column_ops::{
    COLUMN_TYPES, TAG_COLOR_PALETTE, column_type_label, make_new_column_spec, stored_column_order,
};
pub use cursor::{database_authoring_hit_cursor, database_hit_cursor};
pub(crate) use date_picker::{
    CELL_H, CELL_W, FOOTER_H, HEADER_H, MAX_YEAR, MIN_YEAR, PAD, WEEKDAY_H, WEEKDAYS,
    measure_date_picker, month_grid, step_month, year_page,
};
pub use filter_sort_bar::{
    FilterDraftState, FilterPanelStep, SortPanelStep, default_operator_for_column_type,
    desktop_view_tools_hover_only, filter_op_takes_no_arg, normalize_operator_for_column_type,
    toolbar_panel_scroll_limit, view_toolbar_active_rules,
};
pub use format::{
    BidiIsolation, column_icon_name, format_database_created_time, format_database_date,
    format_database_number, format_database_progress, format_number_cell, isolate_bidi,
    isolate_ltr, resolve_rich_text_display, resolve_rich_text_plain, resolve_rich_text_query,
    resolve_tag_accent, resolve_tag_color,
};
pub use group::{DatabaseGroupBucket, group_database_rows_with_titles};
pub use group_label::GroupLabel;
pub(crate) use group_label::{MONTH_SHORT, month_abbr};
pub use kanban_keyboard::KanbanHitGeometry;
pub use popover_overlay::{
    DatabasePopoverGeometry, DatabasePopoverOverlay, DatabasePopoverSnapshotNode, PopoverTarget,
    layout_database_popover_overlay,
};
pub use query::{eval_database_filter_with_titles, sort_database_rows_with_titles};
pub(crate) use render::layout_database_block_cached;
pub use render::{DatabaseLayoutOutput, DatabasePrim, layout_database_block};
pub use render_calendar::resolve_calendar_display_month;
pub use render_types::DatabaseActiveCellLayout;
pub(crate) use row_icon::row_type_icon;
pub use row_ops::{
    LaneMenuState, RowMenuAnchor, RowMenuState, open_focused_row_menu, open_row_menu_at,
    resize_calendar_event_day,
};
pub use search::row_matches_search;
pub use select_popover::{
    SELECT_POPOVER_MAX_HEIGHT, SELECT_POPOVER_WIDTH, keep_select_active_row_visible,
};
pub use table_drag::{TableCellRef, fill_table_area};
pub use table_selection::{CellRange, ROW_SELECT_GUTTER_W, delete_rows, handle_navigation_key};
pub use view_action::{DatabaseViewAction, handle_view_popover_key};
pub use view_config::set_database_view_stat_calc;

/// Unified logical-to-physical horizontal coordinate mapper shared by `affine:table`
/// and `affine:database` (`Table`, `Kanban`, and `Calendar` views).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineAxis {
    pub direction: ui::Direction,
    pub container_width: f32,
}

impl InlineAxis {
    pub const fn new(direction: ui::Direction, container_width: f32) -> Self {
        Self {
            direction,
            container_width,
        }
    }

    pub const fn is_rtl(self) -> bool {
        matches!(self.direction, ui::Direction::Rtl)
    }

    /// Map a logical inline-start offset `logical_x` of an item with `item_width`
    /// into physical `x` within `[0, container_width]`.
    pub fn map_x(self, logical_x: f32, item_width: f32) -> f32 {
        match self.direction {
            ui::Direction::Ltr => logical_x,
            ui::Direction::Rtl => self.container_width - logical_x - item_width,
        }
    }

    /// Exact inverse of [`Self::map_x`]: map physical `visual_x` back to logical inline-start offset.
    pub fn unmap_x(self, visual_x: f32, item_width: f32) -> f32 {
        match self.direction {
            ui::Direction::Ltr => visual_x,
            ui::Direction::Rtl => self.container_width - visual_x - item_width,
        }
    }

    /// Map a logical rectangle into physical coordinates while preserving width and height.
    pub fn map_rect(self, rect: FlowRect) -> FlowRect {
        FlowRect::new(self.map_x(rect.x, rect.w), rect.y, rect.w, rect.h)
    }

    /// Exact inverse of [`Self::map_rect`].
    pub fn unmap_rect(self, rect: FlowRect) -> FlowRect {
        FlowRect::new(self.unmap_x(rect.x, rect.w), rect.y, rect.w, rect.h)
    }

    /// Visual column/lane traversal order for `count` logical items.
    pub fn order_indices(self, count: usize) -> Vec<usize> {
        match self.direction {
            ui::Direction::Ltr => (0..count).collect(),
            ui::Direction::Rtl => (0..count).rev().collect(),
        }
    }

    /// Mirror a `[start_col, start_col + span)` column span within a `total_cols`-column grid
    /// (used for 7-day Calendar week headers and multi-day range bars).
    pub fn map_col_span(self, total_cols: usize, start_col: usize, span: usize) -> usize {
        match self.direction {
            ui::Direction::Ltr => start_col,
            ui::Direction::Rtl => total_cols.saturating_sub(start_col.saturating_add(span)),
        }
    }
}

/// View-layer (zero-CRDT-writeback) state for one `affine:database` block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DatabaseUiState {
    /// Currently selected view id (mirrors `currentViewStorage` in `0.27.5`).
    pub active_view_id: Option<String>,
    /// Currently displayed Calendar `(year, month 1..=12)`.
    pub calendar_month: Option<(i32, u32)>,
    /// Selected local day index in Phone Calendar agenda or Desktop month view.
    pub calendar_selected_day: Option<i64>,
    /// Calendar views whose empty month hint was closed. Zero CRDT writeback.
    pub calendar_empty_hint_dismissed_views: BTreeSet<String>,
    /// Horizontal scroll offset (subpixel logical px) for the touch database view tab strip.
    pub view_tabs_scroll_px: f32,
    /// One-shot hint set when switching `active_view_id` so the next layout pass brings the newly
    /// activated tab into view without overriding subsequent manual horizontal scrolling.
    pub reveal_active_tab: bool,
    /// Whether the Desktop `"N More"` overflow view dropdown is open.
    pub more_views_open: bool,
    /// Whether the mobile read-only notice banner is currently displayed for this block.
    pub mobile_readonly_notice: bool,
    /// Group keys collapsed in Table view.
    pub collapsed_groups: BTreeSet<String>,
    /// Rows checked in the Table view (`0.27.5` row selection). Zero CRDT writeback.
    pub selected_rows: BTreeSet<String>,
    /// Cards selected in the Kanban view as `(bucket_key, row_id)`. Zero CRDT writeback.
    pub selected_kanban_cards: BTreeSet<(String, String)>,
    /// Table cell `(row_id, column_id)` that keyboard navigation moves and `Enter` edits.
    pub focused_cell: Option<(String, String)>,
    /// Group of [`Self::focused_cell`] in a grouped Table, where a multi-select row shows in
    /// each group of its tags. `None` stands for the first group that shows the row.
    pub focused_group: Option<String>,
    pub cell_range: Option<table_selection::CellRange>,
    /// Live search query of the toolbar `Search` field. It filters the visible rows only.
    pub search_query: String,
    /// Transient desktop/writable authoring state (column menu, in-place cell editor, toolbar
    /// panels, resize/reorder/calendar drag previews). Zero CRDT writeback until committed.
    pub authoring: DatabaseAuthoringState,
}

impl DatabaseUiState {
    /// Whether a Calendar date can take a new row while its controls are idle.
    pub fn calendar_can_create_row(&self) -> bool {
        self.authoring.calendar_drag.is_none()
            && !self.authoring.active_cell.as_ref().is_some_and(|cell| {
                cell.col_type == "title"
                    && cell.error.is_none()
                    && cell.calendar_day_index.is_some()
            })
    }
}

/// Host-injected view-layer state for all `affine:database` blocks inside a [`crate::block_flow::BlockFlow`].
#[derive(Debug, Default)]
pub struct DatabaseFlowState {
    /// Private, so each change of the state of one block goes through a method that marks
    /// that block dirty.
    ui_states: HashMap<String, DatabaseUiState>,
    /// Ordered row-selection history per block so `navigateRowSelection` anchors on the most
    /// recently added row within its group (`0.27.5` `selection.ts`) without invalidating layout.
    row_selection_order: HashMap<String, Vec<table_selection::RowSlot>>,
    pub clock_ms: i64,
    pub mobile_readonly: bool,
    /// Whether the host refuses database writes for another reason too (a read-only page or
    /// Edgeless canvas). Controls that only write, such as the Calendar setup target and the
    /// empty month `+ New row`, are left out.
    pub write_readonly: bool,
    revision: u64,
    /// Blocks whose view state changed since the host last took them for a layout pass.
    dirty_blocks: BTreeSet<String>,
    cell_caches: RefCell<Vec<(String, RefCell<rich_cell_cache::DatabaseBlockCellCache>)>>,
    pub(crate) snapshots: snapshot_regions::SnapshotCache,
}

impl Clone for DatabaseFlowState {
    fn clone(&self) -> Self {
        Self {
            ui_states: self.ui_states.clone(),
            row_selection_order: self.row_selection_order.clone(),
            clock_ms: self.clock_ms,
            mobile_readonly: self.mobile_readonly,
            write_readonly: self.write_readonly,
            revision: self.revision,
            dirty_blocks: self.dirty_blocks.clone(),
            cell_caches: RefCell::default(),
            snapshots: Default::default(),
        }
    }
}

impl DatabaseFlowState {
    pub fn snapshot_layout(
        &self,
        block_id: &str,
    ) -> Option<std::cell::Ref<'_, DatabaseSnapshotLayout>> {
        self.snapshots.get(block_id)
    }

    pub(crate) fn cell_cache(
        &self,
        block_id: &str,
    ) -> RefMut<'_, RefCell<rich_cell_cache::DatabaseBlockCellCache>> {
        const MAX_BLOCKS: usize = 16;
        RefMut::map(self.cell_caches.borrow_mut(), |caches| {
            if let Some(index) = caches.iter().position(|(id, _)| id == block_id) {
                caches[index..].rotate_left(1);
            } else {
                if caches.len() == MAX_BLOCKS {
                    caches.remove(0);
                }
                caches.push((block_id.to_owned(), RefCell::default()));
            }
            let last = caches.len() - 1;
            &mut caches[last].1
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn state_for(&self, block_id: &str) -> DatabaseUiState {
        self.ui_states.get(block_id).cloned().unwrap_or_default()
    }

    /// The view state of `block_id`, borrowed; `None` when the block has the default state.
    pub fn ui_state(&self, block_id: &str) -> Option<&DatabaseUiState> {
        self.ui_states.get(block_id)
    }

    /// Each block that has view state, with that state.
    pub fn states(&self) -> impl Iterator<Item = (&String, &DatabaseUiState)> {
        self.ui_states.iter()
    }

    /// Record a change of `block_id`, so the next layout pass lays that block out again and
    /// reuses every other block. Every method that changes the view state of one block calls
    /// this. The host calls it when the layout of a database block reads state the host owns.
    pub fn mark_dirty(&mut self, block_id: &str) {
        self.revision = self.revision.wrapping_add(1);
        if !self.dirty_blocks.contains(block_id) {
            self.dirty_blocks.insert(block_id.to_string());
        }
    }

    /// The blocks whose view state changed since the last call. The host takes them before each
    /// layout pass and adds them to the changed blocks of a pass that reuses unchanged blocks.
    /// A changed block whose state is the default again loses its entry, so the map keeps only
    /// blocks with view state.
    pub fn take_dirty_blocks(&mut self) -> BTreeSet<String> {
        let dirty = std::mem::take(&mut self.dirty_blocks);
        for id in &dirty {
            if self
                .ui_states
                .get(id)
                .is_some_and(|state| *state == DatabaseUiState::default())
            {
                self.ui_states.remove(id);
            }
        }
        dirty
    }

    pub fn set_active_view(&mut self, block_id: &str, view_id: impl Into<String>) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        let next_id = view_id.into();
        if entry.active_view_id.as_deref() != Some(next_id.as_str()) {
            entry.active_view_id = Some(next_id);
            entry.reveal_active_tab = true;
            entry.selected_rows.clear();
            entry.selected_kanban_cards.clear();
            let _ = self.row_selection_order.get_mut(block_id).map(Vec::clear);
            entry.focused_cell = None;
            entry.cell_range = None;
            entry.focused_group = None;
            entry.search_query.clear();
            entry.authoring.search_open = false;
        }
        entry.more_views_open = false;
        self.mark_dirty(block_id);
    }

    pub fn set_calendar_selected_day(&mut self, block_id: &str, day_index: Option<i64>) {
        self.ui_states
            .entry(block_id.to_string())
            .or_default()
            .calendar_selected_day = day_index;
        self.mark_dirty(block_id);
    }

    /// Closes the empty month hint of the Calendar view `view_id` in this view state.
    pub fn dismiss_calendar_empty_hint(&mut self, block_id: &str, view_id: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if entry
            .calendar_empty_hint_dismissed_views
            .insert(view_id.to_string())
        {
            self.mark_dirty(block_id);
        }
    }

    pub fn toggle_more_views(&mut self, block_id: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        entry.more_views_open = !entry.more_views_open;
        if entry.more_views_open {
            entry.authoring.dismiss_popovers();
        }
        self.mark_dirty(block_id);
    }

    pub fn close_more_views(&mut self, block_id: &str) -> bool {
        let Some(entry) = self.ui_states.get_mut(block_id) else {
            return false;
        };
        if !entry.more_views_open {
            return false;
        }
        entry.more_views_open = false;
        self.mark_dirty(block_id);
        true
    }

    /// Scroll the view tabs from their stored offset. See [`Self::scroll_view_tabs_from`].
    pub fn scroll_view_tabs(&mut self, block_id: &str, delta_px: f32, max_px: f32) -> bool {
        let stored = self
            .ui_states
            .get(block_id)
            .map_or(0.0, |state| state.view_tabs_scroll_px);
        self.scroll_view_tabs_from(block_id, stored, delta_px, max_px)
    }

    /// Scroll the view tabs by `delta_px` and stop the reveal of the active tab. While the
    /// reveal is on, the scroll starts from `base_scroll_px`, the offset that the layout shows.
    /// Returns `true` when the offset or the reveal changed. A block without view state gets
    /// an entry only when that happens.
    pub fn scroll_view_tabs_from(
        &mut self,
        block_id: &str,
        base_scroll_px: f32,
        delta_px: f32,
        max_px: f32,
    ) -> bool {
        let state = self.ui_states.get(block_id);
        let revealing = state.is_some_and(|state| state.reveal_active_tab);
        let start = if revealing {
            base_scroll_px
        } else {
            state.map_or(0.0, |state| state.view_tabs_scroll_px)
        };
        let mut axis = crate::scroll::ScrollAxis::new(start, max_px);
        let moved = axis.apply(delta_px);
        if !moved && !revealing {
            return false;
        }
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        entry.reveal_active_tab = false;
        entry.view_tabs_scroll_px = axis.offset;
        self.mark_dirty(block_id);
        true
    }

    pub fn set_calendar_month(&mut self, block_id: &str, month: Option<(i32, u32)>) {
        let state = self.ui_states.entry(block_id.to_string()).or_default();
        state.calendar_month = month;
        state.calendar_selected_day = None;
        self.mark_dirty(block_id);
    }

    pub fn step_calendar_month(&mut self, block_id: &str, current: (i32, u32), delta_months: i32) {
        let total = current.0 * 12 + (current.1 as i32 - 1) + delta_months;
        let next_y = total.div_euclid(12);
        let next_m = (total.rem_euclid(12) + 1) as u32;
        self.set_calendar_month(block_id, Some((next_y, next_m)));
    }

    pub fn set_mobile_readonly_notice(&mut self, block_id: &str, visible: bool) {
        self.ui_states
            .entry(block_id.to_string())
            .or_default()
            .mobile_readonly_notice = visible;
        self.mark_dirty(block_id);
    }

    /// Hide the mobile read-only notice on each block that shows it.
    pub fn clear_mobile_readonly_notices(&mut self) {
        for (id, state) in &mut self.ui_states {
            if std::mem::take(&mut state.mobile_readonly_notice) {
                self.dirty_blocks.insert(id.clone());
                self.revision = self.revision.wrapping_add(1);
            }
        }
    }

    pub fn toggle_group(&mut self, block_id: &str, group_key: &str) {
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if !entry.collapsed_groups.remove(group_key) {
            entry.collapsed_groups.insert(group_key.to_string());
        }
        self.mark_dirty(block_id);
    }

    pub fn authoring_mut(&mut self, block_id: &str) -> &mut DatabaseAuthoringState {
        self.mark_dirty(block_id);
        &mut self
            .ui_states
            .entry(block_id.to_string())
            .or_default()
            .authoring
    }
}

/// Whether [`layout_database_popover_overlay`] lays out a popover for these inputs. It reads the
/// same open states and the columns they need, without filtering or sorting rows or laying out
/// text, so a pointer move can test for an open popover at constant cost.
pub fn database_popover_open(
    data: &blocksuite_playground_doc::read::DatabaseData,
    ui_state: &DatabaseUiState,
    overflow_tabs: &[usize],
    form_factor: crate::block_flow::FormFactor,
    mobile_readonly: bool,
) -> bool {
    if data.views.is_empty() {
        return false;
    }
    let auth = &ui_state.authoring;
    if !mobile_readonly {
        if auth.column_menu.is_some() || auth.row_menu.is_some() || auth.lane_menu.is_some() {
            return true;
        }
        match auth
            .active_cell
            .as_ref()
            .map(|ed| (ed, ed.col_type.as_str()))
        {
            // The option picker needs its column, except while an option menu is open.
            Some((ed, "select" | "multi-select")) => {
                return auth.option_menu.is_some()
                    || data.columns.iter().any(|c| c.id == ed.column_id);
            }
            Some((_, "date")) => return true,
            _ => {}
        }
        if auth.database_menu.is_some()
            || auth.view_menu.is_some()
            || auth.calc_menu.is_some()
            || auth.toolbar_panel.is_some()
        {
            return true;
        }
    }
    !form_factor.is_touch_form_factor() && ui_state.more_views_open && !overflow_tabs.is_empty()
}

/// Interactive action triggered by clicking a region inside a rendered `affine:database` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseHitKind {
    SwitchView {
        view_id: String,
    },
    ToggleMoreViews,
    CalendarPrevMonth,
    CalendarToday,
    CalendarNextMonth,
    CalendarSelectDay {
        day_index: i64,
    },
    CalendarNewRow {
        view_id: String,
        day_index: i64,
    },
    /// The empty month hint itself: it takes presses so that they do not reach the days under it.
    CalendarEmptyHint,
    /// `+ New row` of the empty month hint, on the day `getDefaultCreateDate` picks.
    CalendarEmptyHintNewRow {
        day_index: i64,
    },
    /// The close button of the empty month hint of the Calendar view `view_id`.
    CalendarEmptyHintDismiss {
        view_id: String,
    },
    OpenRecord {
        row_id: String,
    },
    ToggleCheckbox {
        row_id: String,
        column_id: String,
        current: bool,
    },
    ToggleGroup {
        group_key: String,
    },
    AddRow,
    CellReadOnly,
}

/// One clickable hit target inside an `affine:database` block, in block-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseHitTarget {
    pub rect: FlowRect,
    pub kind: DatabaseHitKind,
    /// Whether this target scrolls horizontally with the view's `CodeScroll` content area.
    pub scrolls_x: bool,
}

/// Resolve the effective [`blocksuite_playground_doc::read::DatabaseGroupBy`] for `view`,
/// falling back to the first `select` / `multi-select` / `checkbox` schema column in Kanban mode.
pub fn resolve_effective_group_by(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
) -> Option<blocksuite_playground_doc::read::DatabaseGroupBy> {
    if let Some(gb) = &view.group_by {
        return Some(gb.clone());
    }
    (view.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
        .then(|| {
            data.columns
                .iter()
                .find(|c| {
                    matches!(
                        c.column_type.as_str(),
                        "select" | "multi-select" | "checkbox"
                    )
                })
                .map(|c| blocksuite_playground_doc::read::DatabaseGroupBy {
                    kind: "groupBy".to_string(),
                    column_id: c.id.clone(),
                    name: c.column_type.clone(),
                    sort: None,
                    hide_empty: None,
                })
        })
        .flatten()
}

/// Canonical single-source row grouping for `view` (shared by `render_kanban`, `render_table`,
/// and `PlaygroundView` grouped drag commit), ignoring `manuallyCardSort` when explicit view sort
/// rules are active (`0.27.5` `sortRow`: `if (hasSort) return rows`).
pub fn group_view_rows_with_titles(
    rows: &[blocksuite_playground_doc::read::DatabaseRow],
    view: &blocksuite_playground_doc::read::DatabaseView,
    group_by: &blocksuite_playground_doc::read::DatabaseGroupBy,
    data: &blocksuite_playground_doc::read::DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Vec<DatabaseGroupBucket> {
    let has_active_sort = !filter_sort_bar::parse_sort_rules(view.sort.as_ref()).is_empty();
    let sort_stripped_props;
    let effective_group_props = if has_active_sort {
        sort_stripped_props = view
            .group_properties
            .iter()
            .map(
                |gp| blocksuite_playground_doc::read::DatabaseGroupProperty {
                    key: gp.key.clone(),
                    hide: gp.hide,
                    manually_card_sort: Vec::new(),
                },
            )
            .collect::<Vec<_>>();
        sort_stripped_props.as_slice()
    } else {
        view.group_properties.as_slice()
    };
    group_database_rows_with_titles(
        rows,
        group_by,
        effective_group_props,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    )
}

/// Filter and sort `data.rows` according to `view.filter` and `view.sort` (`0.27.5` single source
/// of truth shared by `render.rs` and `resolve_grouped_view_buckets`).
pub fn filter_and_sort_view_rows(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Vec<blocksuite_playground_doc::read::DatabaseRow> {
    filter_search_and_sort_view_rows(view, data, page_titles, "")
}

/// [`filter_and_sort_view_rows`] that also keeps only the rows matching the toolbar search
/// `query` (see [`row_matches_search`]). An empty query keeps every row.
pub fn filter_search_and_sort_view_rows(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    page_titles: &std::collections::BTreeMap<String, String>,
    query: &str,
) -> Vec<blocksuite_playground_doc::read::DatabaseRow> {
    let sort_rules = sort_key::parse_active_sort_rules(view.sort.as_ref());
    let query = query.trim();
    if view.filter.is_none() && sort_rules.is_empty() && query.is_empty() {
        return data.rows.clone();
    }
    let compiled_filter = view
        .filter
        .as_ref()
        .map(|f| query::CompiledDatabaseFilter::compile(f, data));
    let mut search = search::RowSearch::new(data, query, page_titles);
    let filtered: Vec<&blocksuite_playground_doc::read::DatabaseRow> = data
        .rows
        .iter()
        .filter(|row| {
            compiled_filter
                .as_ref()
                .is_none_or(|f| f.matches(data, row, page_titles))
                && search.as_mut().is_none_or(|s| s.matches(row))
        })
        .collect();
    if sort_rules.is_empty() {
        return filtered.into_iter().cloned().collect();
    }
    sort_key::sort_row_refs_with_rules(&filtered, &sort_rules, data, page_titles)
}

/// Resolve `(group_by, visible_buckets, full_unfiltered_buckets)` for `view` from the single
/// canonical filter -> sort -> group pipeline so rendering and grouped drag commit never diverge.
#[allow(clippy::type_complexity)]
pub fn resolve_grouped_view_buckets(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &blocksuite_playground_doc::read::DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
) -> Option<(
    blocksuite_playground_doc::read::DatabaseGroupBy,
    Vec<DatabaseGroupBucket>,
    Vec<DatabaseGroupBucket>,
)> {
    let group_by = resolve_effective_group_by(view, data)?;
    let ordered = filter_and_sort_view_rows(view, data, page_titles);
    let visible_buckets = group_view_rows_with_titles(
        &ordered,
        view,
        &group_by,
        data,
        now_ms,
        offset_at_ms,
        page_titles,
    );
    let full_buckets = if view.filter.is_some()
        || group_by.hide_empty == Some(true)
        || view.group_properties.iter().any(|gp| gp.hide)
    {
        let full_ordered =
            sort_database_rows_with_titles(&data.rows, view.sort.as_ref(), data, page_titles);
        let mut full_group_by = group_by.clone();
        full_group_by.hide_empty = Some(false);
        let has_active_sort = !filter_sort_bar::parse_sort_rules(view.sort.as_ref()).is_empty();
        let unhidden_props: Vec<blocksuite_playground_doc::read::DatabaseGroupProperty> = view
            .group_properties
            .iter()
            .map(
                |gp| blocksuite_playground_doc::read::DatabaseGroupProperty {
                    key: gp.key.clone(),
                    hide: false,
                    manually_card_sort: if has_active_sort {
                        Vec::new()
                    } else {
                        gp.manually_card_sort.clone()
                    },
                },
            )
            .collect();
        group_database_rows_with_titles(
            &full_ordered,
            &full_group_by,
            &unhidden_props,
            data,
            now_ms,
            offset_at_ms,
            page_titles,
        )
    } else {
        visible_buckets.clone()
    };
    Some((group_by, visible_buckets, full_buckets))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page `p` > note `n` > database `db` with a `title` column, a multi-select `c-tags`
    /// column (`opt-a`, `opt-b`, `opt-c`), a Table view `v-table`, a Kanban view `v-board`
    /// grouped by `c-tags`, and `rows` rows `r0`, `r1`, ... that each carry all three tags.
    pub(super) fn tagged_database_page(
        rows: usize,
    ) -> blocksuite_playground_doc::session::PageDocSession {
        use blocksuite_playground_doc::{
            schema::{
                BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
                ParagraphType,
            },
            session::PageDocSession,
        };
        use serde_json::json;

        let tags =
            || DatabaseCellSpec::MultiSelect(vec!["opt-a".into(), "opt-b".into(), "opt-c".into()]);
        let mut page = PageDocSession::new("page-tagged-db", 7).unwrap();
        page.add_block(
            "p",
            BlockSpec::Page {
                title: "Tags".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("p"), None, 2)
            .unwrap();
        let options: Vec<_> = ["opt-a", "opt-b", "opt-c"]
            .iter()
            .map(|id| json!({ "id": id, "value": id, "color": "var(--affine-tag-red)" }))
            .collect();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Tags".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({ "options": options }),
                    },
                ],
                views: vec![
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({}),
                    },
                    DatabaseViewSpec {
                        id: "v-board".into(),
                        name: "Board".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": { "type": "groupBy", "columnId": "c-tags", "name": "multi-select" }
                        }),
                    },
                ],
                cells: (0..rows)
                    .map(|i| (format!("r{i}"), std::collections::BTreeMap::from([("c-tags".into(), tags())])))
                    .collect(),
            }),
            Some("n"),
            None,
            3,
        )
        .unwrap();
        for i in 0..rows {
            page.add_block(
                format!("r{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Row {i}"),
                },
                Some("db"),
                None,
                4,
            )
            .unwrap();
        }
        let _ = page.stop_capturing();
        page
    }

    #[test]
    fn inline_axis_ltr_rtl_mapping_is_bijective_and_preserves_geometry() {
        let cases = [
            (600.0_f32, 0.0_f32, 120.0_f32),
            (600.0, 120.0, 180.0),
            (600.0, 480.0, 120.0),
            (390.0, 14.5, 92.25),
            (1024.0, 260.0, 200.0),
        ];
        for dir in [ui::Direction::Ltr, ui::Direction::Rtl] {
            for (container_w, logical_x, item_w) in cases {
                let axis = InlineAxis::new(dir, container_w);
                let mapped_x = axis.map_x(logical_x, item_w);
                let unmapped_x = axis.unmap_x(mapped_x, item_w);
                assert!(
                    (unmapped_x - logical_x).abs() < 1e-4,
                    "dir={dir:?} container={container_w} x={logical_x} w={item_w}: mapped={mapped_x} unmapped={unmapped_x}"
                );

                let rect = FlowRect::new(logical_x, 24.0, item_w, 34.0);
                let mapped_rect = axis.map_rect(rect);
                assert_eq!(mapped_rect.w, rect.w, "width must be conserved");
                assert_eq!(mapped_rect.h, rect.h, "height must be conserved");
                assert_eq!(mapped_rect.y, rect.y, "y must be conserved");
                let roundtrip = axis.unmap_rect(mapped_rect);
                assert!((roundtrip.x - rect.x).abs() < 1e-4);
                if dir == ui::Direction::Rtl {
                    assert!(
                        ((mapped_rect.x + mapped_rect.w) - (container_w - rect.x)).abs() < 1e-4
                    );
                }
            }
        }

        // Column order reversal and Calendar 7-day week span mirroring.
        assert_eq!(
            InlineAxis::new(ui::Direction::Ltr, 700.0).order_indices(4),
            vec![0, 1, 2, 3]
        );
        assert_eq!(
            InlineAxis::new(ui::Direction::Rtl, 700.0).order_indices(4),
            vec![3, 2, 1, 0]
        );
        // Week span [1, span=3] (Mon..Wed) mirrors to [3, span=3] in a 7-day RTL grid.
        assert_eq!(
            InlineAxis::new(ui::Direction::Ltr, 700.0).map_col_span(7, 1, 3),
            1
        );
        assert_eq!(
            InlineAxis::new(ui::Direction::Rtl, 700.0).map_col_span(7, 1, 3),
            3
        );
        // Full week [0, span=7] stays at 0 in both directions.
        assert_eq!(
            InlineAxis::new(ui::Direction::Rtl, 700.0).map_col_span(7, 0, 7),
            0
        );
    }

    #[test]
    fn bidi_ltr_isolate_preserves_numeric_currency_date_url_order_in_rtl_context() {
        let samples = [
            format_database_number(12345.67, "currencyUSD", Some(2)),
            format_database_number(0.85, "percent", Some(0)),
            format_database_date(1_772_960_400_000, -300),
            format_database_progress(64).1,
            isolate_ltr("https://affine.pro/docs?v=2"),
            isolate_ltr("team@affine.pro"),
        ];
        for sample in samples {
            assert!(
                sample.starts_with('\u{2066}') && sample.ends_with('\u{2069}'),
                "expected LRI..PDI isolate wrapper, got {sample:?}"
            );
            // Embedded in Arabic and Hebrew phrases, the isolated span stays intact verbatim.
            let arabic = format!("الميزانية: {sample} شهريا");
            let hebrew = format!("תקציב: {sample} לחודש");
            assert!(arabic.contains(&sample));
            assert!(hebrew.contains(&sample));
            // Strip isolate delimiters to verify inner payload has no unintended reordering.
            let inner = sample
                .strip_prefix('\u{2066}')
                .and_then(|s| s.strip_suffix('\u{2069}'))
                .expect("delimiters");
            assert!(!inner.is_empty());
        }
    }

    #[test]
    fn view_tabs_scroll_marks_dirty_when_offset_or_reveal_changes_and_adds_no_empty_state() {
        let mut state = DatabaseFlowState::default();
        // A scroll that stays at offset 0 on a block without view state changes nothing.
        assert!(!state.scroll_view_tabs("db", 1.0, 40.0));
        assert!(!state.scroll_view_tabs_from("db", 0.0, 1.0, 40.0));
        assert_eq!((state.ui_states.len(), state.revision()), (0, 0));

        // A view switch starts the reveal of the active tab. The stored offset stays 0.
        state.set_active_view("db", "v-9");
        state.take_dirty_blocks();
        // (delta, changed, stored offset): the first scroll stays at 0 but stops the reveal.
        for (step, (delta, changed, offset)) in
            [(1.0, true, 0.0), (1.0, false, 0.0), (-12.0, true, 12.0)]
                .into_iter()
                .enumerate()
        {
            assert_eq!(
                state.scroll_view_tabs("db", delta, 40.0),
                changed,
                "step {step}"
            );
            let dirty = state.take_dirty_blocks();
            assert_eq!(dirty.contains("db"), changed, "step {step}");
            let ui = state.state_for("db");
            assert_eq!(
                (ui.reveal_active_tab, ui.view_tabs_scroll_px),
                (false, offset),
                "step {step}"
            );
        }
    }

    #[test]
    fn each_block_view_state_change_marks_its_block_dirty() {
        let changes: [(&str, fn(&mut DatabaseFlowState)); 12] = [
            ("set_active_view", |s| s.set_active_view("db", "v2")),
            ("set_calendar_selected_day", |s| {
                s.set_calendar_selected_day("db", Some(3))
            }),
            ("toggle_more_views", |s| s.toggle_more_views("db")),
            ("close_more_views", |s| {
                s.toggle_more_views("db");
                s.take_dirty_blocks();
                s.close_more_views("db");
            }),
            ("scroll_view_tabs", |s| {
                s.scroll_view_tabs("db", -12.0, 40.0);
            }),
            ("scroll_view_tabs_from", |s| {
                s.scroll_view_tabs_from("db", 0.0, -12.0, 40.0);
            }),
            ("step_calendar_month", |s| {
                s.step_calendar_month("db", (2026, 12), 1)
            }),
            ("set_mobile_readonly_notice", |s| {
                s.set_mobile_readonly_notice("db", true)
            }),
            ("clear_mobile_readonly_notices", |s| {
                s.set_mobile_readonly_notice("db", true);
                s.take_dirty_blocks();
                s.clear_mobile_readonly_notices();
            }),
            ("mark_dirty", |s| s.mark_dirty("db")),
            ("toggle_group", |s| s.toggle_group("db", "todo")),
            ("authoring_mut", |s| {
                s.authoring_mut("db").dismiss_popovers();
            }),
        ];
        for (name, change) in changes {
            let mut state = DatabaseFlowState::default();
            change(&mut state);
            assert_ne!(state.revision(), 0, "{name}");
            assert_eq!(
                state.take_dirty_blocks(),
                BTreeSet::from(["db".to_string()]),
                "{name}"
            );
            assert!(state.take_dirty_blocks().is_empty(), "{name}");
        }
    }

    fn tagged_database_data() -> blocksuite_playground_doc::read::DatabaseData {
        let snapshot = tagged_database_page(2).read_page_snapshot().unwrap();
        match &snapshot.block("db").unwrap().content {
            blocksuite_playground_doc::read::BlockContent::Database(data) => data.clone(),
            _ => panic!("expected a database"),
        }
    }

    #[test]
    fn popover_open_test_agrees_with_the_popover_layout_for_every_open_state() {
        use crate::block_flow::FormFactor;
        use ui::{AppContext, Application, HeadlessPlatform, WindowOptions};

        let data = tagged_database_data();
        let mut no_views = data.clone();
        no_views.views.clear();
        let cell = |column_id: &str, col_type: &str| ActiveCellEditor {
            row_id: "r0".into(),
            column_id: column_id.into(),
            col_type: col_type.into(),
            draft: String::new(),
            error: None,
            select_filter: String::new(),
            calendar_day_index: None,
        };
        let mut states: Vec<(&str, DatabaseUiState)> = Vec::new();
        let mut add = |name, edit: &dyn Fn(&mut DatabaseUiState)| {
            let mut state = DatabaseUiState::default();
            edit(&mut state);
            states.push((name, state));
        };
        add("closed", &|_| {});
        add("column menu", &|s| {
            s.authoring.column_menu = Some(ColumnMenuState {
                column_id: "c-tags".into(),
                rename_draft: "Tags".into(),
                type_submenu_open: false,
            })
        });
        add("row menu", &|s| {
            s.authoring.row_menu = Some(RowMenuState {
                row_id: "r0".into(),
                ..RowMenuState::default()
            })
        });
        add("lane menu", &|s| {
            s.authoring.lane_menu = Some(LaneMenuState {
                column_id: "c-tags".into(),
                bucket_key: "opt-a".into(),
            })
        });
        for (name, column, col_type) in [
            ("select", "c-tags", "select"),
            ("multi-select", "c-tags", "multi-select"),
            ("select of a missing column", "c-missing", "select"),
            (
                "multi-select of a missing column",
                "c-missing",
                "multi-select",
            ),
            ("date", "c-missing", "date"),
            ("text cell", "title", "title"),
        ] {
            add(name, &|s| {
                s.authoring.active_cell = Some(cell(column, col_type))
            });
        }
        add("option menu over a missing column", &|s| {
            s.authoring.active_cell = Some(cell("c-missing", "select"));
            s.authoring.option_menu = Some("opt-a".into());
        });
        add("database menu", &|s| {
            s.authoring.database_menu = Some(DatabaseMenuState {
                title_focused: true,
                title_has_text: true,
            })
        });
        add("calc menu", &|s| {
            s.authoring.calc_menu = Some(CalcMenuState {
                column_id: "title".into(),
                group_key: String::new(),
                open_group: None,
            })
        });
        for panel in [
            ActiveToolbarPanel::Filter,
            ActiveToolbarPanel::Sort,
            ActiveToolbarPanel::GroupBy,
            ActiveToolbarPanel::Properties,
            ActiveToolbarPanel::NewView,
            ActiveToolbarPanel::NewProperty,
            ActiveToolbarPanel::AddGroup,
        ] {
            add("toolbar panel", &|s| {
                s.authoring.toolbar_panel = Some(panel)
            });
        }
        add("more views", &|s| s.more_views_open = true);
        add("more views over a text cell", &|s| {
            s.more_views_open = true;
            s.authoring.active_cell = Some(cell("title", "title"));
        });
        add("more views over a select of a missing column", &|s| {
            s.more_views_open = true;
            s.authoring.active_cell = Some(cell("c-missing", "select"));
        });

        let app =
            Application::with_platform(HeadlessPlatform::new(800, 600, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).expect("register fonts");
            });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let titles = std::collections::BTreeMap::new();
        let mut open = 0;
        for (data_name, data) in [("views", &data), ("no views", &no_views)] {
            for (name, state) in &states {
                for mobile_readonly in [false, true] {
                    for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
                        for overflow in [&[][..], &[1][..]] {
                            let laid_out = app
                                .update(|cx| {
                                    win.update(cx, |_, window, _| {
                                        popover_overlay::layout_database_popover_overlay(
                                            data,
                                            state,
                                            720.0,
                                            DatabasePopoverGeometry {
                                                anchor: crate::block_flow::FlowRect::new(
                                                    56.0, 192.0, 120.0, 28.0,
                                                ),
                                                viewport: crate::block_flow::FlowRect::new(
                                                    0.0, 48.0, 800.0, 552.0,
                                                ),
                                                avoid_keyboard: false,
                                                fit_option_menu_to_viewport: false,
                                                show_copy_link: true,
                                            },
                                            overflow,
                                            crate::theme::PlaygroundTheme::Light,
                                            ui::Direction::Ltr,
                                            crate::i18n::Locale::En,
                                            form_factor,
                                            mobile_readonly,
                                            0,
                                            &|_| 0,
                                            &titles,
                                            window.mouse_position(),
                                            window,
                                        )
                                        .is_some()
                                    })
                                })
                                .unwrap();
                            let tested = database_popover_open(
                                data,
                                state,
                                overflow,
                                form_factor,
                                mobile_readonly,
                            );
                            assert_eq!(
                                tested, laid_out,
                                "{data_name}, {name}, read-only {mobile_readonly}, \
                                 {form_factor:?}, overflow {overflow:?}"
                            );
                            open += usize::from(laid_out);
                        }
                    }
                }
            }
        }
        assert!(open > 0, "some states lay out a popover");
    }

    #[test]
    fn take_dirty_blocks_drops_entries_back_at_the_default_state() {
        let mut state = DatabaseFlowState::default();
        state.authoring_mut("open").toolbar_panel = Some(ActiveToolbarPanel::AddGroup);
        state.toggle_group("collapsed", "g");
        state.authoring_mut("closed").toolbar_panel = Some(ActiveToolbarPanel::AddGroup);
        state.authoring_mut("closed").dismiss_popovers();
        state.toggle_more_views("toggled");
        state.toggle_more_views("toggled");
        let dirty = state.take_dirty_blocks();
        assert_eq!(dirty.len(), 4, "every changed block is dirty");
        let mut kept: Vec<&str> = state.states().map(|(id, _)| id.as_str()).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["collapsed", "open"]);
        assert_eq!(state.state_for("closed"), DatabaseUiState::default());
    }
}

pub(crate) fn frozen_table_area(
    scroll_area: crate::block_flow::FlowRect,
) -> Option<crate::block_flow::FlowRect> {
    (scroll_area.x > 8.0)
        .then(|| crate::block_flow::FlowRect::new(0.0, scroll_area.y, scroll_area.x, scroll_area.h))
}
