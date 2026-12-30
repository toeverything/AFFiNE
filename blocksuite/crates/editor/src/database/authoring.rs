//! Unified authoring state types, floating popover dispatcher, keyboard handler, and drag
//! commit helpers for `affine:database`.

use std::collections::BTreeMap;

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseView, DatabaseViewMode},
    session::PageDocSession,
};

use crate::block_flow::FlowRect;

pub(super) use super::authoring_hits::{DatabaseAuthoringHit, DatabaseAuthoringHitKind};

use super::{
    DatabaseFlowState,
    authoring_dispatch::handle_authoring_hit,
    cell_editor::{ParsedCellInput, next_editable_cell, next_tag_color, parse_cell_draft},
    column_ops,
    filter_sort_bar::FilterDraftState,
    query::CompiledDatabaseFilter,
    sort_database_rows_with_titles,
};

/// Block-local anchor for a floating database popover.
/// Apply horizontal scroll when `scrolls_x` is true.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DatabasePopoverAnchor {
    pub rect: FlowRect,
    pub scrolls_x: bool,
}

/// Active column header menu popover state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColumnMenuState {
    pub column_id: String,
    pub rename_draft: String,
    pub type_submenu_open: bool,
}

/// Live column resize drag preview (whole px, zero CRDT writeback until pointer release).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColumnResizePreview {
    pub column_id: String,
    pub preview_width_px: i32,
}

/// Live progress scrub drag preview (0..=100, zero CRDT writeback until pointer release).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProgressScrubPreview {
    pub row_id: String,
    pub column_id: String,
    pub value: i64,
}

/// Active in-place cell editor (Table, Kanban, or Calendar).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActiveCellEditor {
    pub row_id: String,
    pub column_id: String,
    pub col_type: String,
    pub draft: String,
    /// Validation message of the draft.
    pub error: Option<crate::i18n::Key>,
    pub select_filter: String,
    pub calendar_day_index: Option<i64>,
}

/// Currently open top toolbar dropdown panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActiveToolbarPanel {
    ViewOptions,
    CalendarStart,
    CalendarEnd,
    Filter,
    Sort,
    GroupSettings,
    GroupBy,
    Properties,
    NewView,
    NewProperty,
    /// Name field of a new Kanban group (`+ Add Group`).
    AddGroup,
}

/// Active Calendar cross-day event reschedule drag preview.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CalendarDragState {
    pub row_id: String,
    pub origin_day: i64,
    pub target_day: i64,
}

/// Active Kanban cross-lane card drag preview.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KanbanDragState {
    pub row_id: String,
    pub column_id: String,
    pub target_bucket_key: String,
}

/// All transient authoring UI state for one `affine:database` block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DatePickerMode {
    #[default]
    Days,
    Months(i32),
    Years(i32),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DatabaseAuthoringState {
    pub number_format_open: bool,
    pub column_submenu_scroll_y: f32,
    pub title_editing: bool,
    /// Active database block title `⋯` menu popover state.
    pub database_menu: Option<super::DatabaseMenuState>,
    pub view_menu: Option<super::ViewMenuState>,
    pub column_menu: Option<ColumnMenuState>,
    pub row_menu: Option<super::RowMenuState>,
    pub lane_menu: Option<super::LaneMenuState>,
    pub column_resize: Option<ColumnResizePreview>,
    pub progress_preview: Option<ProgressScrubPreview>,
    pub active_cell: Option<ActiveCellEditor>,
    /// Lane where the active cell was clicked when a row has multiple Kanban cards.
    pub kanban_cell_origin: Option<String>,
    pub option_menu: Option<String>,
    /// Name of the option when its menu opened: a typed name differs from it.
    pub option_menu_name: String,
    /// Keyboard-focused item in an open option `...` menu (`None` = rename input, `Some(0)` =
    /// `Delete`, `Some(1..=10)` = color rows).
    pub option_menu_active_index: Option<usize>,
    pub select_scroll_y: f32,
    pub select_active_index: usize,
    pub toolbar_scroll_y: f32,
    pub toolbar_from_settings: bool,
    pub group_by_from_settings_page: bool,
    pub group_submenu: Option<super::filter_sort_bar::GroupSettingSubmenu>,
    pub toolbar_panel: Option<ActiveToolbarPanel>,
    pub search_open: bool,
    pub sort_step: super::filter_sort_bar::SortPanelStep,
    pub filter_step: super::filter_sort_bar::FilterPanelStep,
    pub filter_draft: FilterDraftState,
    pub(super) pending_filter: Option<serde_json::Value>,
    pub calendar_drag: Option<CalendarDragState>,
    pub calendar_resize_end: Option<bool>,
    pub kanban_drag: Option<KanbanDragState>,
    /// Month `(year, month 1..=12)` the open `Date` picker shows; `None` follows the cell value.
    pub date_picker_month: Option<(i32, u32)>,
    pub(super) date_picker_mode: DatePickerMode,
    /// Active footer `Calculate` menu state (`column_id`, `group_key`, open submenu group).
    pub calc_menu: Option<super::CalcMenuState>,
    /// Name typed into the `+ Add Group` field.
    pub group_name_draft: String,
}

impl DatabaseAuthoringState {
    pub fn clear_active_cell(&mut self) {
        self.active_cell = None;
        self.kanban_cell_origin = None;
        self.option_menu = None;
        self.option_menu_name.clear();
        self.option_menu_active_index = None;
        self.select_active_index = 0;
    }

    pub fn dismiss_popovers(&mut self) {
        self.number_format_open = false;
        self.column_submenu_scroll_y = 0.0;
        self.title_editing = false;
        self.database_menu = None;
        self.view_menu = None;
        self.column_menu = None;
        self.row_menu = None;
        self.lane_menu = None;
        self.clear_active_cell();
        self.option_menu = None;
        self.select_scroll_y = 0.0;
        self.select_active_index = 0;
        self.toolbar_scroll_y = 0.0;
        self.toolbar_panel = None;
        self.toolbar_from_settings = false;
        self.group_by_from_settings_page = false;
        self.group_submenu = None;
        self.search_open = false;
        self.sort_step = super::filter_sort_bar::SortPanelStep::default();
        self.filter_step = super::filter_sort_bar::FilterPanelStep::default();
        self.pending_filter = None;
        self.date_picker_month = None;
        self.date_picker_mode = DatePickerMode::Days;
        self.calc_menu = None;
        self.group_name_draft.clear();
    }
}

/// Keyboard input routed to an active database authoring target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseAuthoringKey {
    Enter,
    Escape,
    Tab,
    ShiftTab,
    Up,
    Down,
    Backspace,
    Text(String),
}

/// Outcome of handling one database authoring event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthoringActionResult {
    pub handled: bool,
    pub doc_mutated: bool,
}

pub(super) fn resolve_active_view<'a>(
    data: &'a DatabaseData,
    flow_state: &DatabaseFlowState,
    block_id: &str,
) -> Option<&'a DatabaseView> {
    let ui_state = flow_state.state_for(block_id);
    super::view_tabs::active_render_view(data, ui_state.active_view_id.as_deref())
}

/// Handle a keyboard event while a database column menu, in-place cell editor, or filter panel
/// is open. Supports `Enter` commit, `Escape` cancel, and `Tab` / `Shift+Tab` cell stepping.
#[allow(clippy::too_many_arguments)]
pub fn handle_authoring_key(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    key: DatabaseAuthoringKey,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    if flow_state.mobile_readonly {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    }

    if let Some(option_id) = flow_state.state_for(block_id).authoring.option_menu.clone()
        && let Some(res) = super::select_popover::handle_option_menu_key(
            page, flow_state, block_id, data, &option_id, &key, now_ms,
        )?
    {
        return Ok(res);
    }
    if let Some(menu) = flow_state.state_for(block_id).authoring.column_menu {
        match key {
            DatabaseAuthoringKey::Escape => {
                flow_state.authoring_mut(block_id).column_menu = None;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Enter => {
                let trimmed = menu.rename_draft.trim();
                let mutated = if !trimmed.is_empty() {
                    page.rename_database_column(block_id, &menu.column_id, trimmed, now_ms)?
                        .is_some()
                } else {
                    false
                };
                flow_state.authoring_mut(block_id).column_menu = None;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: mutated,
                });
            }
            DatabaseAuthoringKey::Backspace => {
                if let Some(m) = flow_state.authoring_mut(block_id).column_menu.as_mut() {
                    m.rename_draft.pop();
                }
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Text(s) => {
                if let Some(m) = flow_state.authoring_mut(block_id).column_menu.as_mut() {
                    m.rename_draft.push_str(&s);
                }
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Tab
            | DatabaseAuthoringKey::ShiftTab
            | DatabaseAuthoringKey::Up
            | DatabaseAuthoringKey::Down => {
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
        }
    }

    if let Some(editor) = flow_state.state_for(block_id).authoring.active_cell {
        let is_select = matches!(editor.col_type.as_str(), "select" | "multi-select");
        match key {
            DatabaseAuthoringKey::Escape => {
                flow_state.authoring_mut(block_id).clear_active_cell();
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Up | DatabaseAuthoringKey::Down => {
                if !is_select {
                    return Ok(AuthoringActionResult {
                        handled: false,
                        doc_mutated: false,
                    });
                }
                let options = data
                    .columns
                    .iter()
                    .find(|c| c.id == editor.column_id)
                    .map(|c| c.select_options())
                    .unwrap_or_default();
                let query = editor.select_filter.trim();
                let untitled = crate::i18n::Key::EditorCommonUntitled.t(crate::i18n::Locale::En);
                let (filtered, create_requested) =
                    super::select_popover::select_filtered_and_create(&options, query, untitled);
                let total = filtered.len() + usize::from(create_requested);
                let auth = flow_state.authoring_mut(block_id);
                if total > 0 {
                    let cur = auth.select_active_index.min(total - 1);
                    auth.select_active_index = if key == DatabaseAuthoringKey::Up {
                        (cur + total - 1) % total
                    } else {
                        (cur + 1) % total
                    };
                } else {
                    auth.select_active_index = 0;
                }
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Backspace => {
                if is_select && editor.select_filter.is_empty() {
                    let last_id = data
                        .cells
                        .get(&(editor.row_id.clone(), editor.column_id.clone()))
                        .and_then(|v| v.as_string_list().pop());
                    if let Some(option_id) = last_id {
                        let hit = DatabaseAuthoringHit {
                            rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
                            kind: DatabaseAuthoringHitKind::SelectRemoveTag {
                                row_id: editor.row_id.clone(),
                                column_id: editor.column_id.clone(),
                                option_id,
                            },
                            scrolls_x: false,
                        };
                        return handle_authoring_hit(
                            page,
                            flow_state,
                            block_id,
                            data,
                            &hit,
                            offset_at_ms,
                            &std::collections::BTreeMap::new(),
                            now_ms,
                        );
                    }
                    return Ok(AuthoringActionResult {
                        handled: true,
                        doc_mutated: false,
                    });
                }
                let auth = flow_state.authoring_mut(block_id);
                if let Some(ed) = auth.active_cell.as_mut() {
                    if is_select {
                        ed.select_filter.pop();
                        auth.select_scroll_y = 0.0;
                        auth.select_active_index = 0;
                    } else {
                        ed.draft.pop();
                        ed.error = None;
                    }
                }
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Text(s) => {
                let auth = flow_state.authoring_mut(block_id);
                if let Some(ed) = auth.active_cell.as_mut() {
                    if is_select {
                        ed.select_filter.push_str(&s);
                        auth.select_scroll_y = 0.0;
                        auth.select_active_index = 0;
                    } else {
                        ed.draft.push_str(&s);
                        ed.error = None;
                    }
                }
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Enter
            | DatabaseAuthoringKey::Tab
            | DatabaseAuthoringKey::ShiftTab => {
                let forward = key != DatabaseAuthoringKey::ShiftTab;
                let step_after = matches!(
                    key,
                    DatabaseAuthoringKey::Tab | DatabaseAuthoringKey::ShiftTab
                );
                let mut mutated = false;
                if is_select {
                    if key == DatabaseAuthoringKey::Enter {
                        let options = data
                            .columns
                            .iter()
                            .find(|c| c.id == editor.column_id)
                            .map(|c| c.select_options())
                            .unwrap_or_default();
                        let query = editor.select_filter.trim();
                        let untitled =
                            crate::i18n::Key::EditorCommonUntitled.t(crate::i18n::Locale::En);
                        let (filtered, create_requested) =
                            super::select_popover::select_filtered_and_create(
                                &options, query, untitled,
                            );
                        let active_idx =
                            flow_state.state_for(block_id).authoring.select_active_index;
                        let total = filtered.len() + usize::from(create_requested);
                        if total > 0 {
                            let idx = active_idx.min(total - 1);
                            let kind = if idx < filtered.len() {
                                DatabaseAuthoringHitKind::SelectToggleOption {
                                    row_id: editor.row_id.clone(),
                                    column_id: editor.column_id.clone(),
                                    option_id: filtered[idx].id.clone(),
                                }
                            } else {
                                let color = next_tag_color(options.len()).to_string();
                                DatabaseAuthoringHitKind::SelectCreateOption {
                                    row_id: editor.row_id.clone(),
                                    column_id: editor.column_id.clone(),
                                    label: query.to_string(),
                                    color,
                                }
                            };
                            let hit = DatabaseAuthoringHit {
                                rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
                                kind,
                                scrolls_x: false,
                            };
                            return handle_authoring_hit(
                                page,
                                flow_state,
                                block_id,
                                data,
                                &hit,
                                offset_at_ms,
                                &std::collections::BTreeMap::new(),
                                now_ms,
                            );
                        }
                    }
                } else {
                    let initial = data
                        .rows
                        .iter()
                        .find(|r| r.row_id == editor.row_id)
                        .map(|row| {
                            super::resolve_initial_cell_draft(
                                data,
                                row,
                                &editor.column_id,
                                &editor.col_type,
                                offset_at_ms,
                            )
                        });
                    let unchanged = initial.as_deref() == Some(editor.draft.as_str());
                    if !unchanged {
                        match parse_cell_draft(&editor.col_type, &editor.draft, offset_at_ms) {
                            Ok(ParsedCellInput::RowTitle(title)) => {
                                mutated = page
                                    .set_database_row_title(
                                        block_id,
                                        &editor.row_id,
                                        &title,
                                        now_ms,
                                    )?
                                    .is_some();
                            }
                            Ok(ParsedCellInput::Cell(spec)) => {
                                mutated = page
                                    .set_database_cell_value(
                                        block_id,
                                        &editor.row_id,
                                        &editor.column_id,
                                        spec,
                                        now_ms,
                                    )?
                                    .is_some();
                            }
                            Err(err) => {
                                if let Some(ed) =
                                    flow_state.authoring_mut(block_id).active_cell.as_mut()
                                {
                                    ed.error = Some(err);
                                }
                                return Ok(AuthoringActionResult {
                                    handled: true,
                                    doc_mutated: false,
                                });
                            }
                        }
                    }
                }

                if step_after {
                    let view = resolve_active_view(data, flow_state, block_id);
                    let compiled_filter = view
                        .and_then(|v| v.filter.as_ref())
                        .map(|f| CompiledDatabaseFilter::compile(f, data));
                    let filtered_rows: Vec<_> = data
                        .rows
                        .iter()
                        .filter(|r| {
                            compiled_filter
                                .as_ref()
                                .is_none_or(|f| f.matches(data, r, page_titles))
                        })
                        .cloned()
                        .collect();
                    let ordered_rows = sort_database_rows_with_titles(
                        &filtered_rows,
                        view.and_then(|v| v.sort.as_ref()),
                        data,
                        page_titles,
                    );
                    let cols: Vec<(String, String)> = match view {
                        Some(v) => match v.mode {
                            DatabaseViewMode::Kanban => {
                                let title_id = super::render_kanban::kanban_title_column_id(data);
                                let mut out = vec![(title_id.to_string(), "title".to_string())];
                                for c in super::render_kanban::kanban_visible_columns(v, data) {
                                    out.push((c.id.clone(), c.column_type.clone()));
                                }
                                out
                            }
                            DatabaseViewMode::Calendar => {
                                let title_id = data
                                    .columns
                                    .iter()
                                    .find(|c| c.column_type == "title")
                                    .map_or("title", |c| c.id.as_str());
                                vec![(title_id.to_string(), "title".to_string())]
                            }
                            _ => column_ops::resolve_visible_columns(v, data)
                                .into_iter()
                                .map(|c| (c.id, c.col_type))
                                .collect(),
                        },
                        None => data
                            .columns
                            .iter()
                            .map(|c| (c.id.clone(), c.column_type.clone()))
                            .collect(),
                    };
                    if let Some((nr, nc, nty)) = next_editable_cell(
                        &ordered_rows,
                        &cols,
                        &editor.row_id,
                        &editor.column_id,
                        forward,
                    ) {
                        let next_draft = ordered_rows
                            .iter()
                            .find(|r| r.row_id == nr)
                            .map(|row| {
                                super::resolve_initial_cell_draft(
                                    data,
                                    row,
                                    &nc,
                                    &nty,
                                    offset_at_ms,
                                )
                            })
                            .unwrap_or_default();
                        let next_origin = if nr != editor.row_id {
                            view.filter(|v| v.mode == DatabaseViewMode::Kanban)
                                .and_then(|v| {
                                    let gb = super::resolve_effective_group_by(v, data)?;
                                    let buckets = super::group_view_rows_with_titles(
                                        &ordered_rows,
                                        v,
                                        &gb,
                                        data,
                                        now_ms as i64,
                                        offset_at_ms,
                                        page_titles,
                                    );
                                    let matching: Vec<&str> = buckets
                                        .iter()
                                        .filter(|b| b.rows.iter().any(|r| r.row_id == nr))
                                        .map(|b| b.key.as_str())
                                        .collect();
                                    if matching.len() > 1 {
                                        let prev = flow_state
                                            .state_for(block_id)
                                            .authoring
                                            .kanban_cell_origin
                                            .clone();
                                        prev.filter(|p| matching.contains(&p.as_str())).or_else(
                                            || matching.first().copied().map(str::to_string),
                                        )
                                    } else {
                                        None
                                    }
                                })
                        } else {
                            None
                        };
                        let auth = flow_state.authoring_mut(block_id);
                        if nr != editor.row_id {
                            auth.kanban_cell_origin = next_origin;
                        }
                        auth.active_cell = Some(ActiveCellEditor {
                            row_id: nr,
                            column_id: nc,
                            col_type: nty,
                            draft: next_draft,
                            error: None,
                            select_filter: String::new(),
                            calendar_day_index: None,
                        });
                        return Ok(AuthoringActionResult {
                            handled: true,
                            doc_mutated: mutated,
                        });
                    }
                }

                flow_state.authoring_mut(block_id).clear_active_cell();
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: mutated,
                });
            }
        }
    }

    if flow_state.state_for(block_id).authoring.toolbar_panel == Some(ActiveToolbarPanel::Filter) {
        match key {
            DatabaseAuthoringKey::Escape => {
                let auth = flow_state.authoring_mut(block_id);
                auth.toolbar_panel = None;
                auth.pending_filter = None;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Backspace => {
                flow_state.authoring_mut(block_id).filter_draft.value.pop();
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Text(s) => {
                flow_state
                    .authoring_mut(block_id)
                    .filter_draft
                    .value
                    .push_str(&s);
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
            DatabaseAuthoringKey::Enter => {
                let hit = DatabaseAuthoringHit {
                    rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
                    kind: DatabaseAuthoringHitKind::FilterDraftApply,
                    scrolls_x: false,
                };
                return handle_authoring_hit(
                    page,
                    flow_state,
                    block_id,
                    data,
                    &hit,
                    offset_at_ms,
                    &std::collections::BTreeMap::new(),
                    now_ms,
                );
            }
            DatabaseAuthoringKey::Tab
            | DatabaseAuthoringKey::ShiftTab
            | DatabaseAuthoringKey::Up
            | DatabaseAuthoringKey::Down => {
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            }
        }
    }

    if key == DatabaseAuthoringKey::Escape {
        let st = flow_state.state_for(block_id);
        if st.authoring.toolbar_panel.is_some()
            || st.authoring.row_menu.is_some()
            || st.authoring.lane_menu.is_some()
            || st.more_views_open
        {
            let _ = flow_state.close_more_views(block_id);
            flow_state.authoring_mut(block_id).dismiss_popovers();
            return Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            });
        }
    }

    Ok(AuthoringActionResult {
        handled: false,
        doc_mutated: false,
    })
}

/// Commit a completed column width resize drag into `view.columns` in one undo step.
pub fn commit_column_resize(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    column_id: &str,
    width_px: f32,
    now_ms: u64,
) -> DocResult<bool> {
    flow_state.authoring_mut(block_id).column_resize = None;
    let Some(view) = resolve_active_view(data, flow_state, block_id) else {
        return Ok(false);
    };
    let commit = page.set_database_view_column_width(
        block_id,
        &view.id,
        column_id,
        f64::from(width_px),
        now_ms,
    )?;
    Ok(commit.is_some())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ParagraphType,
        },
        session::PageDocSession,
    };
    use serde_json::json;

    use super::*;
    use crate::database::group::group_database_rows;
    use crate::database::query::eval_database_filter;

    fn seed_editor_db() -> (PageDocSession, String) {
        let mut page = PageDocSession::new("page-ed-auth", 7).expect("page");
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Editor Auth".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        let db_id = "db-1".to_string();
        let mut cells = BTreeMap::new();
        cells.insert(
            "r1".into(),
            BTreeMap::from([
                ("c-status".into(), DatabaseCellSpec::Text("s-todo".into())),
                (
                    "c-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["t-ui".into()]),
                ),
                ("c-num".into(), DatabaseCellSpec::Number(100.0)),
                ("c-prog".into(), DatabaseCellSpec::Integer(30)),
                ("c-chk".into(), DatabaseCellSpec::Bool(false)),
                (
                    "c-date".into(),
                    DatabaseCellSpec::Integer(1_773_014_400_000),
                ),
                (
                    "c-url".into(),
                    DatabaseCellSpec::Text("https://affine.pro".into()),
                ),
                ("c-txt".into(), DatabaseCellSpec::RichText("hello".into())),
            ]),
        );
        cells.insert(
            "r2".into(),
            BTreeMap::from([
                ("c-status".into(), DatabaseCellSpec::Text("s-done".into())),
                ("c-num".into(), DatabaseCellSpec::Number(250.0)),
                ("c-prog".into(), DatabaseCellSpec::Integer(90)),
                ("c-chk".into(), DatabaseCellSpec::Bool(true)),
                (
                    "c-date".into(),
                    DatabaseCellSpec::Integer(1_773_100_800_000),
                ),
            ]),
        );
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Sprint".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "s-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "s-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "t-ui", "value": "UI", "color": "var(--affine-tag-purple)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-num".into(),
                        column_type: "number".into(),
                        name: "Points".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-prog".into(),
                        column_type: "progress".into(),
                        name: "Progress".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-chk".into(),
                        column_type: "checkbox".into(),
                        name: "Done".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-date".into(),
                        column_type: "date".into(),
                        name: "Due".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-url".into(),
                        column_type: "link".into(),
                        name: "URL".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-txt".into(),
                        column_type: "rich-text".into(),
                        name: "Notes".into(),
                        data: json!({}),
                    },
                ],
                views: vec![
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({ "columns": [] }),
                    },
                    DatabaseViewSpec {
                        id: "v-cal".into(),
                        name: "Calendar".into(),
                        mode: "calendar".into(),
                        raw: json!({ "date": { "startColumnId": "c-date" } }),
                    },
                ],
                cells,
            }),
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        for (id, text) in [("r1", "Alpha"), ("r2", "Beta")] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some(&db_id),
                None,
                4,
            )
            .unwrap();
        }
        (page, db_id)
    }

    fn snap_db(page: &PageDocSession, db_id: &str) -> DatabaseData {
        let snap = page.read_page_snapshot().unwrap();
        let BlockContent::Database(db) = &snap.block(db_id).unwrap().content else {
            panic!("expected database");
        };
        db.clone()
    }

    #[test]
    fn option_color_swatch_keeps_a_peer_rename_while_save_name_writes_the_typed_name() {
        use DatabaseAuthoringHitKind as Hit;
        let (mut local, id) = seed_editor_db();
        local.stop_capturing().unwrap();
        let mut peer = PageDocSession::new("page-ed-auth", 8).unwrap();
        peer.apply_remote_update_v1(&local.encode_update_v1().unwrap())
            .unwrap();
        let option = |page: &PageDocSession| {
            let db = snap_db(page, &id);
            let col = db.columns.iter().find(|c| c.id == "c-status").unwrap();
            let o = col
                .select_options()
                .into_iter()
                .find(|o| o.id == "s-todo")
                .unwrap();
            (o.value, o.color)
        };
        let mut state = DatabaseFlowState::default();
        let open_menu = |page: &mut PageDocSession, state: &mut DatabaseFlowState| {
            let data = snap_db(page, &id);
            for kind in [
                Hit::EditCell {
                    row_id: "r1".into(),
                    column_id: "c-status".into(),
                    col_type: "select".into(),
                },
                Hit::SelectOptionMenu {
                    option_id: "s-todo".into(),
                },
            ] {
                let hit = DatabaseAuthoringHit {
                    kind,
                    rect: FlowRect::new(0.0, 0.0, 10.0, 10.0),
                    scrolls_x: false,
                };
                handle_authoring_hit(
                    page,
                    state,
                    &id,
                    &data,
                    &hit,
                    &|_| 0,
                    &std::collections::BTreeMap::new(),
                    10,
                )
                .unwrap();
            }
        };
        let click = |page: &mut PageDocSession, state: &mut DatabaseFlowState, kind| {
            let data = snap_db(page, &id);
            let hit = DatabaseAuthoringHit {
                kind,
                rect: FlowRect::new(0.0, 0.0, 10.0, 10.0),
                scrolls_x: false,
            };
            handle_authoring_hit(
                page,
                state,
                &id,
                &data,
                &hit,
                &|_| 0,
                &std::collections::BTreeMap::new(),
                20,
            )
            .unwrap()
        };
        // 1. The menu opens on `Todo`; a peer renames the option before the swatch click.
        open_menu(&mut local, &mut state);
        let before = peer.encode_state_vector_v1().unwrap();
        peer.upsert_database_select_option(
            &id,
            "c-status",
            "s-todo",
            "Peer name",
            "var(--affine-tag-blue)",
            15,
        )
        .unwrap();
        local
            .apply_remote_update_v1(&peer.encode_diff_v1(&before).unwrap())
            .unwrap();
        let red = "var(--affine-tag-red)".to_string();
        assert!(
            click(
                &mut local,
                &mut state,
                Hit::SelectSaveOption {
                    color: Some(red.clone())
                }
            )
            .doc_mutated
        );
        assert_eq!(option(&local), ("Peer name".to_string(), red));
        // 2. A typed name goes out with a swatch color, and `Save name` keeps the live color.
        let green = "var(--affine-tag-green)".to_string();
        for (typed, color, expected) in [
            ("Ready", Some(green.clone()), ("Ready", green.clone())),
            ("Typed", None, ("Typed", green.clone())),
        ] {
            open_menu(&mut local, &mut state);
            if let Some(ed) = state.authoring_mut(&id).active_cell.as_mut() {
                ed.select_filter = typed.into();
            }
            assert!(click(&mut local, &mut state, Hit::SelectSaveOption { color }).doc_mutated);
            assert_eq!(option(&local), (expected.0.to_string(), expected.1));
        }
    }

    #[test]
    fn ungroup_of_a_multi_select_lane_removes_only_that_tag_in_one_undo_step() {
        use DatabaseAuthoringHitKind as Hit;
        let (mut page, id) = seed_editor_db();
        let tags = |db: &DatabaseData| {
            db.cells
                .get(&("r1".to_string(), "c-tags".to_string()))
                .map(|v| v.as_string_list())
                .unwrap_or_default()
        };
        page.set_database_cell_value(
            &id,
            "r1",
            "c-tags",
            DatabaseCellSpec::MultiSelect(vec!["t-ui".into(), "t-x".into()]),
            50,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        let before = snap_db(&page, &id);
        let hit = DatabaseAuthoringHit {
            kind: Hit::KanbanLaneCards {
                column_id: "c-tags".into(),
                bucket_key: "t-ui".into(),
                rows: vec!["r1".into()],
                delete: false,
            },
            rect: FlowRect::new(0.0, 0.0, 100.0, 24.0),
            scrolls_x: false,
        };
        let mut state = DatabaseFlowState::default();
        let result = handle_authoring_hit(
            &mut page,
            &mut state,
            &id,
            &before,
            &hit,
            &|_| 0,
            &std::collections::BTreeMap::new(),
            100,
        )
        .unwrap();
        assert!(result.doc_mutated);
        assert_eq!(tags(&snap_db(&page, &id)), ["t-x"]);
        page.undo().unwrap();
        assert_eq!(tags(&snap_db(&page, &id)), ["t-ui", "t-x"]);
    }

    #[test]
    fn view_and_lane_actions_and_chip_removal_are_isolated_undo_steps() {
        use DatabaseAuthoringHitKind as Hit;
        use blocksuite_playground_doc::read::DatabaseViewMode;
        let actions = [
            Hit::SetColumnHidden {
                column_id: "c-prog".into(),
                hidden: true,
            },
            Hit::ReorderProperty {
                column_id: "c-prog".into(),
                to_index: 1,
            },
            Hit::CreateView {
                mode: DatabaseViewMode::Table,
            },
            Hit::CreateView {
                mode: DatabaseViewMode::Calendar,
            },
            Hit::CreateView {
                mode: DatabaseViewMode::Kanban,
            },
            Hit::SelectRemoveTag {
                row_id: "r1".into(),
                column_id: "c-tags".into(),
                option_id: "t-ui".into(),
            },
            Hit::SelectRemoveTag {
                row_id: "r1".into(),
                column_id: "c-status".into(),
                option_id: "s-todo".into(),
            },
            Hit::KanbanLaneCards {
                column_id: "c-status".into(),
                bucket_key: "s-todo".into(),
                rows: vec!["r1".into(), "r2".into()],
                delete: false,
            },
            Hit::KanbanLaneCards {
                column_id: "c-status".into(),
                bucket_key: "s-todo".into(),
                rows: vec!["r1".into(), "r2".into()],
                delete: true,
            },
        ];
        for kind in actions {
            let (mut page, id) = seed_editor_db();
            let before = snap_db(&page, &id);
            let mut state = DatabaseFlowState::default();
            page.stop_capturing().unwrap();
            let hit = DatabaseAuthoringHit {
                kind,
                rect: FlowRect::new(0.0, 0.0, 100.0, 24.0),
                scrolls_x: false,
            };
            let result = handle_authoring_hit(
                &mut page,
                &mut state,
                &id,
                &before,
                &hit,
                &|_| 0,
                &std::collections::BTreeMap::new(),
                100,
            )
            .unwrap();
            assert!(result.doc_mutated, "{:?}", hit.kind);
            let after = snap_db(&page, &id);
            assert_eq!(after.columns, before.columns);
            match &hit.kind {
                Hit::CreateView { mode } => assert_eq!(&after.views.last().unwrap().mode, mode),
                Hit::SetColumnHidden { column_id, .. } => assert_eq!(
                    after.views[0]
                        .columns
                        .iter()
                        .find(|c| &c.id == column_id)
                        .unwrap()
                        .hide,
                    Some(true)
                ),
                Hit::ReorderProperty {
                    column_id,
                    to_index,
                } => {
                    assert_eq!(after.views[0].columns[0].id, "title");
                    assert_eq!(&after.views[0].columns[*to_index].id, column_id);
                }
                Hit::KanbanLaneCards { delete: true, .. } => assert!(after.rows.is_empty()),
                Hit::KanbanLaneCards {
                    column_id, rows, ..
                } => {
                    for row in rows {
                        assert!(
                            after
                                .cells
                                .get(&(row.clone(), column_id.clone()))
                                .is_none_or(|v| v.as_string_list().is_empty())
                        );
                    }
                }
                Hit::SelectRemoveTag {
                    row_id, column_id, ..
                } => assert!(
                    after
                        .cells
                        .get(&(row_id.clone(), column_id.clone()))
                        .is_none_or(|v| v.as_string_list().is_empty())
                ),
                _ => unreachable!(),
            }
            assert!(page.undo().unwrap().is_some());
            assert_eq!(snap_db(&page, &id), before, "{:?}", hit.kind);
        }
    }

    #[test]
    fn cell_draft_parsing_matches_blocksuite_stored_values_table_driven() {
        use DatabaseCellSpec::{Integer, Number, RichText, Text};
        use ParsedCellInput::{Cell, RowTitle};
        let utc = |_: i64| 0_i32;
        // `None` is a draft that the cell rejects with an inline message.
        let cases: [(&str, &str, Option<ParsedCellInput>); 21] = [
            ("number", "$1,250.50", Some(Cell(Number(1250.5)))),
            ("number", "50%", Some(Cell(Number(50.0)))),
            ("number", "12.5 %", Some(Cell(Number(12.5)))),
            ("number", "1,234", Some(Cell(Number(1234.0)))),
            ("number", "$12", Some(Cell(Number(12.0)))),
            ("number", "1e3", Some(Cell(Number(1000.0)))),
            ("number", "-3", Some(Cell(Number(-3.0)))),
            ("number", "not-a-num", None),
            ("number", "5a", None),
            ("progress", "120", Some(Cell(Integer(100)))),
            ("progress", "abc", None),
            ("date", "2026-13-45", None),
            (
                "link",
                "affine.pro/docs",
                Some(Cell(Text("https://affine.pro/docs".into()))),
            ),
            (
                "link",
                "HTTPS://Example.com",
                Some(Cell(Text("https://example.com".into()))),
            ),
            (
                "link",
                "mailto:lin@example.com",
                Some(Cell(Text("mailto:lin@example.com".into()))),
            ),
            ("link", "5a", Some(Cell(Text("5a".into())))),
            ("link", "N/A", Some(Cell(Text("N/A".into())))),
            (
                "link",
                "bad url with space",
                Some(Cell(Text("bad url with space".into()))),
            ),
            ("link", "", Some(Cell(Text(String::new())))),
            (
                "rich-text",
                "Any text",
                Some(Cell(RichText("Any text".into()))),
            ),
            ("title", "New Title", Some(RowTitle("New Title".into()))),
        ];
        for (col_type, draft, expected) in cases {
            let res = parse_cell_draft(col_type, draft, &utc);
            assert_eq!(res.ok(), expected, "col_type={col_type} draft={draft:?}");
        }
        assert!(parse_cell_draft("date", "2026-03-10", &utc).is_ok());
    }

    #[test]
    fn authoring_controller_end_to_end_cells_tab_filter_sort_group_calendar() {
        let (mut page, db_id) = seed_editor_db();
        let mut flow_state = DatabaseFlowState::default();
        let utc = |_: i64| 0_i32;
        let dummy_rect = FlowRect::new(0.0, 0.0, 100.0, 20.0);

        // 1. In-place Number edit + Tab steps to next editable cell.
        let db = snap_db(&page, &db_id);
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::EditCell {
                    row_id: "r1".into(),
                    column_id: "c-num".into(),
                    col_type: "number".into(),
                },
                scrolls_x: true,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            100,
        )
        .unwrap();
        flow_state
            .authoring_mut(&db_id)
            .active_cell
            .as_mut()
            .unwrap()
            .draft = "420".into();
        let tab_res = handle_authoring_key(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &BTreeMap::new(),
            DatabaseAuthoringKey::Tab,
            &utc,
            101,
        )
        .unwrap();
        assert!(tab_res.doc_mutated);
        assert_eq!(
            flow_state
                .state_for(&db_id)
                .authoring
                .active_cell
                .as_ref()
                .unwrap()
                .column_id,
            "c-prog"
        );
        assert_eq!(
            snap_db(&page, &db_id).cells[&("r1".into(), "c-num".into())].as_f64(),
            Some(420.0)
        );

        // 2. A progress bar press writes nothing here: the host drives the press and the drag.
        let db = snap_db(&page, &db_id);
        let progress_before = db.cells.get(&("r1".into(), "c-prog".into())).cloned();
        let click = handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::SetProgress {
                    row_id: "r1".into(),
                    column_id: "c-prog".into(),
                },
                scrolls_x: true,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            102,
        )
        .unwrap();
        assert!(click.handled && !click.doc_mutated);
        assert_eq!(
            snap_db(&page, &db_id)
                .cells
                .get(&("r1".into(), "c-prog".into()))
                .cloned(),
            progress_before
        );

        // 3. Multi-select create new option + assign to row.
        let db = snap_db(&page, &db_id);
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::SelectCreateOption {
                    row_id: "r1".into(),
                    column_id: "c-tags".into(),
                    label: "Urgent".into(),
                    color: "var(--affine-tag-red)".into(),
                },
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            103,
        )
        .unwrap();
        assert_eq!(
            snap_db(&page, &db_id).cells[&("r1".into(), "c-tags".into())]
                .as_string_list()
                .len(),
            2
        );

        // 4. Filter (> 300) + Sort (desc) + GroupBy (Status) live evaluation.
        flow_state.authoring_mut(&db_id).filter_draft = FilterDraftState {
            column_id: "c-num".into(),
            function: "greatThan".into(),
            value: "300".into(),
        };
        let db = snap_db(&page, &db_id);
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::FilterDraftApply,
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            110,
        )
        .unwrap();
        let db = snap_db(&page, &db_id);
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::ToolbarSetGroupBy {
                    column_id: Some("c-status".into()),
                },
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            111,
        )
        .unwrap();
        let db = snap_db(&page, &db_id);
        let filtered: Vec<_> = db
            .rows
            .iter()
            .filter(|r| {
                db.views[0]
                    .filter
                    .as_ref()
                    .is_none_or(|f| eval_database_filter(f, &db, r))
            })
            .cloned()
            .collect();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].row_id, "r1");
        let buckets = group_database_rows(
            &filtered,
            db.views[0].group_by.as_ref().unwrap(),
            &[],
            &db,
            0,
            &utc,
        );
        assert!(
            buckets
                .iter()
                .any(|b| b.key == "s-todo" && b.rows.len() == 1)
        );

        // 5. Calendar create row on day + reschedule drag.
        flow_state.set_active_view(&db_id, "v-cal");
        let db = snap_db(&page, &db_id);
        let target_day = 20525_i64; // 2026-03-13
        let cal_view = db.views.iter().find(|view| view.id == "v-cal").unwrap();
        crate::database::create_calendar_row_on_day(
            &mut page, &db_id, cal_view, &db, "r-cal", None, target_day, &utc, 120,
        )
        .unwrap()
        .expect("calendar row");
        let db_after_add = snap_db(&page, &db_id);
        assert_eq!(db_after_add.rows.len(), 3);
        let added_id = db_after_add.rows.last().unwrap().row_id.clone();
        assert_eq!(added_id, "r-cal");
        assert_eq!(
            db_after_add.cells[&(added_id.clone(), "c-date".into())].as_i64(),
            Some(target_day * 86_400_000)
        );

        // Drag added event to target_day + 2.
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db_after_add,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::CalendarDragEventStart {
                    row_id: added_id.clone(),
                    day_index: target_day,
                },
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            121,
        )
        .unwrap();
        handle_authoring_hit(
            &mut page,
            &mut flow_state,
            &db_id,
            &db_after_add,
            &DatabaseAuthoringHit {
                rect: dummy_rect,
                kind: DatabaseAuthoringHitKind::CalendarDayDropTarget {
                    day_index: target_day + 2,
                },
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            122,
        )
        .unwrap();
        assert_eq!(
            snap_db(&page, &db_id).cells[&(added_id, "c-date".into())].as_i64(),
            Some((target_day + 2) * 86_400_000)
        );
    }

    #[test]
    fn add_column_after_reload_never_collides_with_existing_ids() {
        let (mut page, db_id) = seed_editor_db();
        // Seed persisted columns "col-1" and "col-8-1" (matching client_id=8, seq=1) before reload.
        for (cid, cname) in [
            ("col-1", "Persisted Col 1"),
            ("col-8-1", "Persisted Col 8-1"),
        ] {
            page.add_database_column(
                &db_id,
                Some("v-table"),
                blocksuite_playground_doc::schema::DatabaseColumnSpec {
                    id: cid.into(),
                    column_type: "number".into(),
                    name: cname.into(),
                    data: serde_json::json!({}),
                },
                None,
                200,
            )
            .unwrap();
        }
        let saved = page.encode_update_v1().unwrap();

        let mut reloaded = PageDocSession::new("reloaded-db", 8).unwrap();
        reloaded.apply_remote_update_v1(&saved).unwrap();
        let mut fresh_ui = DatabaseFlowState::default();
        let utc = |_: i64| 0;
        let dummy = FlowRect::new(0.0, 0.0, 40.0, 24.0);

        let db_before = snap_db(&reloaded, &db_id);
        let col_count_before = db_before.columns.len();
        handle_authoring_hit(
            &mut reloaded,
            &mut fresh_ui,
            &db_id,
            &db_before,
            &DatabaseAuthoringHit {
                rect: dummy,
                kind: DatabaseAuthoringHitKind::AddColumn,
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            201,
        )
        .unwrap();

        let db_after = snap_db(&reloaded, &db_id);
        assert_eq!(db_after.columns.len(), col_count_before + 1);
        for (cid, cname) in [
            ("col-1", "Persisted Col 1"),
            ("col-8-1", "Persisted Col 8-1"),
        ] {
            let persisted = db_after
                .columns
                .iter()
                .find(|c| c.id == cid)
                .expect("existing persisted column must remain intact");
            assert_eq!(persisted.name, cname);
            assert_eq!(persisted.column_type, "number");
        }
        let added = db_after.columns.last().unwrap();
        assert_ne!(added.id, "col-1");
        assert_ne!(added.id, "col-8-1");
        assert_eq!(added.column_type, "multi-select");
        assert_eq!(added.name, "Column");
        assert!(
            fresh_ui
                .ui_state(&db_id)
                .and_then(|s| s.authoring.column_menu.as_ref())
                .is_some_and(|m| m.column_id == added.id && m.rename_draft == "Column")
        );

        // Reload again into a fresh session and add another column.
        let saved2 = reloaded.encode_update_v1().unwrap();
        let mut reloaded2 = PageDocSession::new("reloaded-db-2", 9).unwrap();
        reloaded2.apply_remote_update_v1(&saved2).unwrap();
        let mut fresh_ui2 = DatabaseFlowState::default();
        let db2_before = snap_db(&reloaded2, &db_id);
        handle_authoring_hit(
            &mut reloaded2,
            &mut fresh_ui2,
            &db_id,
            &db2_before,
            &DatabaseAuthoringHit {
                rect: dummy,
                kind: DatabaseAuthoringHitKind::AddColumn,
                scrolls_x: false,
            },
            &utc,
            &std::collections::BTreeMap::new(),
            202,
        )
        .unwrap();
        let db2_after = snap_db(&reloaded2, &db_id);
        assert_eq!(db2_after.columns.len(), col_count_before + 2);
        let added2 = db2_after.columns.last().unwrap();
        assert_ne!(added2.id, "col-1");
        assert_ne!(added2.id, "col-8-1");
        assert_ne!(added2.id, added.id);
        assert_eq!(added2.column_type, "multi-select");
        assert_eq!(added2.name, "Column 2");
        assert!(
            fresh_ui2
                .ui_state(&db_id)
                .and_then(|s| s.authoring.column_menu.as_ref())
                .is_some_and(|m| m.column_id == added2.id && m.rename_draft == "Column 2")
        );
    }
}
