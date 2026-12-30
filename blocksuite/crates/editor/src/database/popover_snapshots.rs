//! Semantic snapshot IDs for the controls of database popovers that draw their rows as paint
//! primitives: the column, row, view, lane, and calculation menus, the date picker, and the
//! toolbar panels (`Filter`, `Sort`, `Group by`, `Properties`, view settings, `New view`,
//! `New property`, and `+ Add Group`).
//!
//! A popover gets the node `<scope>` over its card, and each hit target gets
//! `<scope>.<item>` with the text that the popover paints inside it. `<item>` names what the
//! target does, with model keys escaped by [`snapshot_id_component`]. An open submenu adds its
//! card `<scope>.<submenu>` and its rows under it. Each control that takes a press has the
//! states `disabled` and `submenu` (the local ID of the submenu that it opens, else `false`),
//! a submenu trigger also has `expanded`, and a control that shows a value has `selected`.
//! The cards and the inputs have `menu_item` `false`, so menu checks skip them.

use std::{borrow::Cow, collections::HashMap};

use blocksuite_playground_doc::read::{DatabaseData, DatabaseView, DatabaseViewMode};
use ui::{AnyElement, harness::SnapshotStorage};
use ui_kit::SnapshotState;

use super::{
    ActiveToolbarPanel, CalcMenuGroup, ColumnAction, DatabaseAuthoringHit,
    DatabaseAuthoringHitKind, DatabaseViewAction, SortPanelStep, ViewMenuAction,
    calculate::canonical_stat_calc, filter_sort_bar::parse_sort_rules,
    popover_overlay::DatabasePopoverSnapshotNode, render::DatabasePrim, snapshot_id_component,
};
use crate::block_flow::FlowRect;

const POPOVER: &str = "overlay.database_popover";

impl DatabasePopoverSnapshotNode {
    /// The marker that carries the states of the node to the frame snapshot, as a child of the
    /// node.
    pub fn meta_marker(&self) -> Option<AnyElement> {
        if self.states.is_empty() {
            return None;
        }
        ui_kit::snapshot_meta(&ui::snap_id!("{POPOVER}.{}", self.suffix), || {
            ui_kit::SnapshotMeta {
                fit: None,
                states: self.states.clone(),
            }
        })
    }
}

/// The scope of a toolbar panel under `overlay.database_popover`.
pub(super) fn toolbar_panel_scope(panel: ActiveToolbarPanel) -> &'static str {
    match panel {
        ActiveToolbarPanel::ViewOptions => "view_settings",
        ActiveToolbarPanel::CalendarStart => "calendar_start",
        ActiveToolbarPanel::CalendarEnd => "calendar_end",
        ActiveToolbarPanel::Filter => "filter",
        ActiveToolbarPanel::Sort => "sort",
        ActiveToolbarPanel::GroupSettings => "group_settings",
        ActiveToolbarPanel::GroupBy => "group_by",
        ActiveToolbarPanel::Properties => "properties",
        ActiveToolbarPanel::NewView => "new_view",
        ActiveToolbarPanel::NewProperty => "new_property",
        ActiveToolbarPanel::AddGroup => "add_group",
    }
}

fn mode_key(mode: &DatabaseViewMode) -> Cow<'static, str> {
    match mode {
        DatabaseViewMode::Table => "table".into(),
        DatabaseViewMode::Kanban => "kanban".into(),
        DatabaseViewMode::Calendar => "calendar".into(),
        DatabaseViewMode::Unknown(raw) => snapshot_id_component(raw).into(),
    }
}

fn key(raw: &str) -> String {
    snapshot_id_component(raw)
}

/// What a hit target does, as the last segments of its snapshot ID.
fn hit_item(kind: &DatabaseAuthoringHitKind) -> Cow<'static, str> {
    use DatabaseAuthoringHitKind as K;
    match kind {
        K::ViewMenu(action) => match action {
            ViewMenuAction::EditView => "edit",
            ViewMenuAction::MoveLeft => "move_left",
            ViewMenuAction::MoveRight => "move_right",
            ViewMenuAction::Duplicate => "duplicate",
            ViewMenuAction::Delete => "delete",
        }
        .into(),
        K::ColumnAction(action) => match action {
            ColumnAction::ToggleNumberFormat => "number_format".into(),
            ColumnAction::SetNumberFormat(format) => format.wire().into(),
            ColumnAction::AdjustNumberDecimals { delta } => if *delta < 0 {
                "decrease_decimals"
            } else {
                "increase_decimals"
            }
            .into(),
            ColumnAction::Duplicate => "duplicate".into(),
            ColumnAction::Filter => "filter".into(),
            ColumnAction::Sort { descending } => {
                if *descending { "sort_desc" } else { "sort_asc" }.into()
            }
        },
        K::CreateProperty { column_type } => format!("type.{}", key(column_type)).into(),
        K::ColumnMenuRenameInput => "rename".into(),
        K::ColumnMenuToggleTypeSubmenu => "type".into(),
        K::ColumnMenuSelectType { target_type, .. } => key(target_type).into(),
        K::ColumnMenuInsertLeft { .. } => "insert_left".into(),
        K::ColumnMenuInsertRight { .. } => "insert_right".into(),
        K::ColumnMenuMoveLeft { .. } => "move_left".into(),
        K::ColumnMenuMoveRight { .. } => "move_right".into(),
        K::ColumnMenuHide { .. } => "hide".into(),
        K::ColumnMenuDelete { .. } => "delete".into(),
        K::SetViewLayout { mode } => format!("layout.{}", mode_key(mode)).into(),
        K::ToolbarToggleFilter => "filter".into(),
        K::ToolbarAddFilter => "add_filter".into(),
        K::ToolbarOpenFilterGroup { index } => format!("rule.{index}.group").into(),
        K::ToolbarToggleSort => "sort".into(),
        K::ToolbarOpenSortRoot => "sort_root".into(),
        K::ToolbarToggleGroupBy => "group_by".into(),
        K::ToolbarProperties => "properties".into(),
        K::ToolbarRemoveFilter { index } => format!("rule.{index}.remove").into(),
        K::ToolbarRemoveSort { index } => format!("rule.{index}.remove").into(),
        K::ToolbarAddOrFlipSort { column_id } => format!("column.{}", key(column_id)).into(),
        K::ToolbarSortOpenColumnMenu { index } => format!("rule.{index}.column").into(),
        K::ToolbarSortOpenOrderMenu { index } => format!("rule.{index}.order").into(),
        K::ToolbarSortSetColumn { index, column_id } => {
            format!("rule.{index}.column.{}", key(column_id)).into()
        }
        K::ToolbarSortSetOrder { index, descending } => format!(
            "rule.{index}.order.{}",
            if *descending { "desc" } else { "asc" }
        )
        .into(),
        K::ToolbarSortStartAdd => "add_sort".into(),
        K::ToolbarClearAllSorts => "delete".into(),
        K::ToolbarClosePanel => "close".into(),
        K::ToolbarSetGroupBy { column_id } => match column_id {
            Some(column_id) => format!("column.{}", key(column_id)).into(),
            None => "remove_grouping".into(),
        },
        K::FilterPickColumn { column_id } => format!("column.{}", key(column_id)).into(),
        K::FilterPickGroup => "add_group".into(),
        K::FilterPanelBack => "back".into(),
        K::FilterGroupToggleOp { index } => format!("group.{index}.op").into(),
        K::FilterGroupRemoveChild { index, child_index } => {
            format!("group.{index}.rule.{child_index}.remove").into()
        }
        K::FilterGroupStartAddRule { index } => format!("group.{index}.add_rule").into(),
        K::FilterGroupDelete { index } => format!("group.{index}.delete").into(),
        K::FilterDraftCycleColumn => "draft.column".into(),
        K::FilterDraftCycleOp => "draft.op".into(),
        K::FilterDraftToggleOption { option_id } => {
            format!("draft.option.{}", key(option_id)).into()
        }
        K::FilterDraftApply => "draft.apply".into(),
        K::SwitchView { view_id } => format!("view.{}", key(view_id)).into(),
        K::OpenViewMenu { view_id } => format!("view.{}.more", key(view_id)).into(),
        K::AddView => "add_view".into(),
        K::CreateView { mode } => format!("create.{}", mode_key(mode)).into(),
        K::SetAllPropertiesHidden { hidden } => {
            if *hidden { "hide_all" } else { "show_all" }.into()
        }
        K::SetColumnHidden { column_id, .. } => format!("property.{}", key(column_id)).into(),
        K::ReorderProperty { column_id, .. } => {
            format!("property.{}.handle", key(column_id)).into()
        }
        K::OpenRowPeek { .. } => "open".into(),
        K::RowMenuOpenMoveTo => "move_to".into(),
        K::RowMenuBackFromMoveTo => "back".into(),
        K::RowMenuMoveToGroup {
            target_bucket_key, ..
        } => format!("group.{}", key(target_bucket_key)).into(),
        K::RowMenuInsertAbove { .. } => "insert_above".into(),
        K::RowMenuInsertBelow { .. } => "insert_below".into(),
        K::RowMenuCopyRows => "copy".into(),
        K::RowMenuDelete { .. } | K::RowMenuDeleteRows => "delete".into(),
        K::KanbanLaneMenuAddCard { .. } => "add_card".into(),
        K::KanbanLaneCards { delete, .. } => if *delete { "delete_cards" } else { "cards" }.into(),
        K::View(action) => view_action_item(action),
        K::SelectToggleOption { option_id, .. } => format!("option.{}", key(option_id)).into(),
        K::SelectRemoveTag { option_id, .. } => {
            format!("selected.{}.remove", key(option_id)).into()
        }
        K::SelectCreateOption { .. } => "create".into(),
        K::SelectOptionMenu { option_id } => format!("option.{}.more", key(option_id)).into(),
        K::SelectSaveOption { .. } => "save".into(),
        K::SelectDeleteOption { .. } => "delete".into(),
        other => snapshot_id_component(&format!("{other:?}"))
            .split(['{', '(', ' '])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .into(),
    }
}

fn view_action_item(action: &DatabaseViewAction) -> Cow<'static, str> {
    use DatabaseViewAction as A;
    match action {
        A::DatePickerStepMonth { delta } => if *delta < 0 {
            "month.prev"
        } else {
            "month.next"
        }
        .into(),
        A::DatePickerToggleMonths => "months".into(),
        A::DatePickerToggleYears => "years".into(),
        A::DatePickerChoose { year, month } => match month {
            Some(month) => format!("choose.{year}-{month:02}").into(),
            None => format!("choose.{year}").into(),
        },
        A::DatePickerToday => "today".into(),
        A::DatePickerPick { day_index } => format!("day.{day_index}").into(),
        A::DatePickerClear => "clear".into(),
        A::ToggleSearch => "search".into(),
        A::ToggleViewOptions => "view_options".into(),
        A::OpenCalendarDate { end } => if *end { "end_date" } else { "start_date" }.into(),
        A::OpenCalendarSetup => "setup".into(),
        A::SetCalendarDateColumn { column_id, .. } => match column_id {
            Some(column_id) => format!("column.{}", key(column_id)).into(),
            None => "none".into(),
        },
        A::CreateCalendarDateColumn { .. } => "create".into(),
        A::ClearSearch => "clear".into(),
        A::OpenCalcMenu { column_id, .. } => format!("calc.{}", key(column_id)).into(),
        A::OpenCalcGroup { group } => format!("group.{}", group.snapshot_key()).into(),
        A::SetCalc { calc, .. } => format!("calc.{}", key(calc)).into(),
        A::OpenDatabaseMenu => "database_menu".into(),
        A::CopyDatabaseLink => "copy_link".into(),
        A::CopyDatabase => "copy".into(),
        A::DeleteDatabase => "delete".into(),
        A::OpenAddGroup => "add_group".into(),
        A::CreateGroup => "create".into(),
        A::OpenGroupSelect => "group_by".into(),
        A::BackToGroupSettings => "back".into(),
        A::ToggleGroupSubmenu { submenu } => submenu.snapshot_key().into(),
        A::SetGroupDateMode { mode } => format!("date_mode.{}", key(mode)).into(),
        A::SetGroupDateSort { ascending } => {
            if *ascending { "sort_asc" } else { "sort_desc" }.into()
        }
        A::ToggleGroupHideEmpty => "hide_empty".into(),
        A::SetGroupHidden { group_key, .. } => format!("group.{}.hide", key(group_key)).into(),
        A::SetAllGroupsHidden { .. } => "toggle_all".into(),
        A::ReorderGroup {
            group_key,
            to_index,
        } => format!("group.{}.move.{to_index}", key(group_key)).into(),
        A::DragGroupRow { group_key, .. } => format!("group.{}.drag", key(group_key)).into(),
        A::ToggleRowSelected { row_id } => format!("row.{}", key(row_id)).into(),
        A::ToggleAllRowsSelected { .. } => "all_rows".into(),
        A::DeleteSelectedRows { .. } => "delete_rows".into(),
        A::ClearRowSelection => "clear_rows".into(),
    }
}

/// The text that `prims` paint inside `rect`: lines that overlap it vertically and start
/// inside it horizontally, in paint order.
fn text_inside(rect: FlowRect, prims: &[DatabasePrim]) -> Option<String> {
    let mut text = String::new();
    for prim in prims {
        let DatabasePrim::Text { x, y, layout, .. } = prim else {
            continue;
        };
        let overlap = (y + layout.height()).min(rect.bottom()) - y.max(rect.y);
        if overlap <= 0.0 || *x < rect.x - 0.5 || *x >= rect.right() {
            continue;
        }
        for (_, _, shaped) in layout.line_pieces() {
            text.push_str(&shaped.text);
        }
        text.push(' ');
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// Whether a hit target shows the current value of `view`, or `None` for a target without one.
/// `menu_column` is the column of an open column menu.
fn selected(
    kind: &DatabaseAuthoringHitKind,
    data: &DatabaseData,
    view: &DatabaseView,
    menu_column: Option<&str>,
    group_submenu: Option<super::GroupSettingSubmenu>,
) -> Option<bool> {
    use DatabaseAuthoringHitKind as K;
    let column = |id: &str| data.columns.iter().find(|column| column.id == id);
    match kind {
        K::SwitchView { view_id } => Some(*view_id == view.id),
        K::SetViewLayout { mode } => Some(*mode == view.mode),
        K::ColumnMenuSelectType {
            column_id,
            target_type,
        } => column(column_id).map(|column| column.column_type == *target_type),
        K::ColumnAction(ColumnAction::SetNumberFormat(format)) => {
            let current = column(menu_column?)?
                .data
                .get("format")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("number");
            Some(current == format.wire())
        }
        K::ToolbarSetGroupBy {
            column_id: Some(column_id),
        } => Some(
            super::resolve_effective_group_by(view, data)
                .is_some_and(|group| group.column_id == *column_id),
        ),
        K::View(DatabaseViewAction::SetCalc { column_id, calc }) => Some(
            canonical_stat_calc(
                view.columns
                    .iter()
                    .find(|c| c.id == *column_id)
                    .and_then(|c| c.stat_calc_type.as_deref())
                    .unwrap_or("none"),
            ) == canonical_stat_calc(calc),
        ),
        K::View(DatabaseViewAction::SetCalendarDateColumn { end, column_id }) => {
            let date = view.date.as_ref();
            let current = date.and_then(|date| match end {
                true => date.end_column_id.as_deref(),
                false => date.start_column_id.as_deref(),
            });
            Some(current == column_id.as_deref())
        }
        K::ToolbarSortSetColumn { index, column_id } => parse_sort_rules(view.sort.as_ref())
            .get(*index)
            .map(|rule| rule.column_id == *column_id),
        K::ToolbarSortSetOrder { index, descending } => parse_sort_rules(view.sort.as_ref())
            .get(*index)
            .map(|rule| rule.desc == *descending),
        K::View(DatabaseViewAction::ToggleGroupHideEmpty) => {
            let group_by = super::resolve_effective_group_by(view, data)?;
            let col = data.columns.iter().find(|c| c.id == group_by.column_id)?;
            Some(super::filter_sort_bar::effective_hide_empty(&group_by, col))
        }
        K::View(DatabaseViewAction::SetGroupDateMode { mode }) => {
            let group_by = super::resolve_effective_group_by(view, data)?;
            if group_submenu == Some(super::GroupSettingSubmenu::DateBy)
                && mode.starts_with("date-week")
            {
                Some(group_by.name.starts_with("date-week"))
            } else {
                Some(group_by.name == *mode)
            }
        }
        K::View(DatabaseViewAction::SetGroupDateSort { ascending }) => {
            let group_by = super::resolve_effective_group_by(view, data)?;
            Some((group_by.sort.as_deref() != Some("desc")) == *ascending)
        }
        _ => None,
    }
}

/// One open popover for [`push_popover_snapshots`].
pub(super) struct PopoverScope<'a> {
    /// `None` for a popover with IDs of its own (the tag picker). A scope with a `.` names a
    /// submenu that replaces its menu (`row_menu.move_to_menu`).
    pub scope: Option<&'a str>,
    pub bounds: FlowRect,
    /// The submenu card and the first hit index of its rows.
    pub submenu: Option<(FlowRect, usize)>,
    pub number_format_open: bool,
    pub calc_group: Option<CalcMenuGroup>,
    pub sort_step: SortPanelStep,
    pub group_submenu: Option<super::GroupSettingSubmenu>,
    /// The column of an open column menu.
    pub menu_column: Option<&'a str>,
    pub input: Option<FlowRect>,
    pub input_focused: bool,
    pub data: &'a DatabaseData,
    pub view: &'a DatabaseView,
}

/// The submenu that a trigger opens, as `(scope, segment)`.
fn opens(kind: &DatabaseAuthoringHitKind) -> Option<(&'static str, Cow<'static, str>)> {
    match kind {
        DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu => {
            Some(("column_menu", "type_menu".into()))
        }
        DatabaseAuthoringHitKind::ColumnAction(ColumnAction::ToggleNumberFormat) => {
            Some(("column_menu", "number_format_menu".into()))
        }
        DatabaseAuthoringHitKind::RowMenuOpenMoveTo => Some(("row_menu", "move_to_menu".into())),
        DatabaseAuthoringHitKind::ToolbarSortStartAdd => Some(("sort", "add_sort_menu".into())),
        DatabaseAuthoringHitKind::ToolbarSortOpenColumnMenu { index } => {
            Some(("sort", format!("rule_{index}_column_menu").into()))
        }
        DatabaseAuthoringHitKind::ToolbarSortOpenOrderMenu { index } => {
            Some(("sort", format!("rule_{index}_order_menu").into()))
        }
        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcGroup { group }) => {
            Some(("calc_menu", group.submenu_segment().into()))
        }
        DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleGroupSubmenu { submenu }) => {
            Some(("group_settings", submenu.snapshot_segment().into()))
        }
        _ => None,
    }
}

/// Snapshot nodes for `popover` and each of its `hits`. A repeated ID gets the suffix `_<n>`,
/// counted from 2, so the frame keeps every node at the same level. Builds without snapshot
/// support add none.
pub(super) fn push_popover_snapshots(
    popover: PopoverScope<'_>,
    hits: &[DatabaseAuthoringHit],
    prims: &[DatabasePrim],
    snapshots: &mut Vec<DatabasePopoverSnapshotNode>,
) {
    if SnapshotStorage::<()>::default().is_empty() {
        return;
    }
    let Some(raw_scope) = popover.scope else {
        return;
    };
    let (scope, submenu) = match (raw_scope.split_once('.'), popover.submenu) {
        (Some((scope, segment)), _) => (scope, Some((Cow::Borrowed(segment), popover.bounds, 0))),
        (None, Some((rect, start))) => {
            let segment: Cow<'static, str> = match raw_scope {
                "column_menu" if popover.number_format_open => "number_format_menu".into(),
                "column_menu" => "type_menu".into(),
                "calc_menu" => popover
                    .calc_group
                    .map_or("count_menu", CalcMenuGroup::submenu_segment)
                    .into(),
                "sort" => match popover.sort_step {
                    SortPanelStep::AddSort | SortPanelStep::Root => "add_sort_menu".into(),
                    SortPanelStep::EditColumn { index } => {
                        format!("rule_{index}_column_menu").into()
                    }
                    SortPanelStep::EditOrder { index } => format!("rule_{index}_order_menu").into(),
                },
                "group_settings" => popover
                    .group_submenu
                    .map_or("date_by_menu", super::GroupSettingSubmenu::snapshot_segment)
                    .into(),
                _ => "move_to_menu".into(),
            };
            (raw_scope, Some((segment, rect, start)))
        }
        (None, None) => (raw_scope, None),
    };
    // The submenu paints its card after the rows of its menu, so its rows take their text only
    // from the primitives from its card on. Without the card both read every primitive.
    let prim_start = submenu.as_ref().and_then(|(_, rect, _)| {
        prims
            .iter()
            .position(|prim| matches!(prim, DatabasePrim::Quad { rect: r, .. } if *r == *rect))
    });
    // A card or an input: a node that menu checks skip.
    let node = |suffix: String, rect| DatabasePopoverSnapshotNode {
        suffix,
        rect,
        states: vec![("menu_item", SnapshotState::Flag(false))],
        ..Default::default()
    };
    snapshots.push(node(scope.to_owned(), popover.bounds));
    if let Some((segment, rect, _)) = &submenu {
        snapshots.push(node(format!("{scope}.{segment}"), *rect));
        if scope == "column_menu" && popover.number_format_open {
            let own_prims = prim_start.map_or(prims, |start| &prims[start..]);
            let bar_rect =
                FlowRect::new(rect.x + 6.0, rect.y + 6.0, (rect.w - 12.0).max(1.0), 24.0);
            snapshots.push(DatabasePopoverSnapshotNode {
                text: text_inside(bar_rect, own_prims),
                ..node(format!("{scope}.{segment}.sample"), bar_rect)
            });
        }
    }
    if let Some(rect) = popover.input {
        snapshots.push(DatabasePopoverSnapshotNode {
            focused: popover.input_focused,
            ..node(format!("{scope}.input"), rect)
        });
    }
    let mut seen = HashMap::<String, usize>::new();
    for (index, hit) in hits.iter().enumerate() {
        let in_submenu = submenu
            .as_ref()
            .is_some_and(|(_, _, start)| index >= *start);
        let parent = match &submenu {
            Some((segment, ..)) if in_submenu => format!("{scope}.{segment}"),
            _ => scope.to_owned(),
        };
        let mut suffix = format!("{parent}.{}", hit_item(&hit.kind));
        let count = seen.entry(suffix.clone()).or_default();
        *count += 1;
        if *count > 1 {
            suffix = format!("{suffix}_{count}");
        }
        let own_prims = match prim_start {
            Some(start) if in_submenu => &prims[start..],
            Some(start) => &prims[..start],
            None => prims,
        };
        let non_menu_item = matches!(
            hit.kind,
            DatabaseAuthoringHitKind::ColumnMenuRenameInput
                | DatabaseAuthoringHitKind::ColumnAction(ColumnAction::AdjustNumberDecimals { .. })
                | DatabaseAuthoringHitKind::OpenViewMenu { .. }
                | DatabaseAuthoringHitKind::ToolbarClosePanel
                | DatabaseAuthoringHitKind::FilterPanelBack
                | DatabaseAuthoringHitKind::ToolbarRemoveSort { .. }
                | DatabaseAuthoringHitKind::ToolbarRemoveFilter { .. }
                | DatabaseAuthoringHitKind::FilterGroupRemoveChild { .. }
                | DatabaseAuthoringHitKind::View(DatabaseViewAction::DragGroupRow { .. })
        );
        let mut states = Vec::new();
        if let DatabaseAuthoringHitKind::ColumnAction(ColumnAction::AdjustNumberDecimals {
            delta,
        }) = hit.kind
        {
            let decimals = popover
                .menu_column
                .and_then(|id| popover.data.columns.iter().find(|col| col.id == id))
                .map_or(0, |col| {
                    super::format::effective_number_column_decimals(&col.data)
                });
            let is_disabled = (delta < 0 && decimals == 0)
                || (delta > 0 && decimals >= super::format::MAX_NUMBER_DECIMALS);
            states.push(("menu_item", SnapshotState::Flag(false)));
            states.push(("disabled", SnapshotState::Flag(is_disabled)));
        } else if non_menu_item {
            states.push(("menu_item", SnapshotState::Flag(false)));
        } else {
            let target = opens(&hit.kind);
            states.push(("disabled", SnapshotState::Flag(false)));
            states.push((
                "submenu",
                match target {
                    Some((scope, ref segment)) => {
                        SnapshotState::Text(format!("{POPOVER}.{scope}.{segment}").into())
                    }
                    None => SnapshotState::Flag(false),
                },
            ));
            if let Some((_, segment)) = target {
                let open = submenu
                    .as_ref()
                    .is_some_and(|(open, ..)| open.as_ref() == segment.as_ref());
                states.push(("expanded", SnapshotState::Flag(open)));
            }
            if let Some(flag) = selected(
                &hit.kind,
                popover.data,
                popover.view,
                popover.menu_column,
                popover.group_submenu,
            ) {
                states.push(("selected", SnapshotState::Flag(flag)));
            }
        }
        snapshots.push(DatabasePopoverSnapshotNode {
            text: text_inside(hit.rect, own_prims),
            states,
            ..node(suffix, hit.rect)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_items_name_the_action_and_escape_model_keys() {
        use DatabaseAuthoringHitKind as K;
        let cases = [
            (K::ToolbarSortOpenOrderMenu { index: 1 }, "rule.1.order"),
            (
                K::ToolbarAddOrFlipSort {
                    column_id: "col.a".into(),
                },
                "column.col%2Ea",
            ),
            (K::ToolbarSetGroupBy { column_id: None }, "remove_grouping"),
            (
                K::ColumnMenuSelectType {
                    column_id: "c".into(),
                    target_type: "multi-select".into(),
                },
                "multi-select",
            ),
            (
                K::SetViewLayout {
                    mode: DatabaseViewMode::Kanban,
                },
                "layout.kanban",
            ),
            (K::RowMenuDelete { row_id: "r".into() }, "delete"),
            (K::RowMenuCopyRows, "copy"),
            (K::RowMenuDeleteRows, "delete"),
            (
                K::View(DatabaseViewAction::DatePickerStepMonth { delta: -1 }),
                "month.prev",
            ),
            (K::EditDatabaseTitle, "editdatabasetitle"),
        ];
        for (kind, expected) in cases {
            assert_eq!(hit_item(&kind), expected, "{kind:?}");
        }
    }

    #[test]
    fn sort_submenu_triggers_and_rows_report_distinct_menus_and_selected_state() {
        use std::collections::BTreeMap;

        use DatabaseAuthoringHitKind as K;

        assert_eq!(
            opens(&K::ToolbarSortStartAdd),
            Some(("sort", Cow::Borrowed("add_sort_menu")))
        );
        assert_eq!(
            opens(&K::ToolbarSortOpenColumnMenu { index: 1 }),
            Some(("sort", Cow::Owned("rule_1_column_menu".into())))
        );
        assert_eq!(
            opens(&K::ToolbarSortOpenOrderMenu { index: 0 }),
            Some(("sort", Cow::Owned("rule_0_order_menu".into())))
        );

        let data = DatabaseData {
            title: Default::default(),
            columns: vec![],
            views: vec![],
            rows: vec![],
            cells: BTreeMap::new(),
        };
        let view = DatabaseView {
            id: "v".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![],
            filter: None,
            sort: Some(serde_json::json!({
                "sortBy": [
                    { "ref": { "type": "ref", "name": "col-a" }, "desc": false },
                    { "ref": { "type": "ref", "name": "col-b" }, "desc": true },
                ]
            })),
            group_by: None,
            group_properties: vec![],
            header: None,
            date: None,
            card: None,
            ui: None,
            extra: BTreeMap::new(),
        };
        assert_eq!(
            selected(
                &K::ToolbarSortSetColumn {
                    index: 1,
                    column_id: "col-b".into(),
                },
                &data,
                &view,
                None,
                None,
            ),
            Some(true)
        );
        assert_eq!(
            selected(
                &K::ToolbarSortSetColumn {
                    index: 1,
                    column_id: "col-a".into(),
                },
                &data,
                &view,
                None,
                None,
            ),
            Some(false)
        );
        assert_eq!(
            selected(
                &K::ToolbarSortSetOrder {
                    index: 1,
                    descending: true,
                },
                &data,
                &view,
                None,
                None,
            ),
            Some(true)
        );
        assert_eq!(
            selected(
                &K::ToolbarSortSetOrder {
                    index: 0,
                    descending: true,
                },
                &data,
                &view,
                None,
                None,
            ),
            Some(false)
        );
        // Implicit Kanban (group_by == None) selects first select column & DateBy Week matches date-week-*.
        let mut kanban_data = data.clone();
        kanban_data
            .columns
            .push(blocksuite_playground_doc::read::DatabaseColumn {
                id: "col-status".into(),
                name: "Status".into(),
                column_type: "select".into(),
                data: serde_json::Value::Null,
            });
        let kanban_view = DatabaseView {
            mode: DatabaseViewMode::Kanban,
            group_by: None,
            ..view.clone()
        };
        assert_eq!(
            selected(
                &K::ToolbarSetGroupBy {
                    column_id: Some("col-status".into()),
                },
                &kanban_data,
                &kanban_view,
                None,
                None,
            ),
            Some(true)
        );
        let week_view = DatabaseView {
            group_by: Some(blocksuite_playground_doc::read::DatabaseGroupBy {
                kind: "groupBy".into(),
                column_id: "col-a".into(),
                name: "date-week-mon".into(),
                sort: None,
                hide_empty: None,
            }),
            ..view
        };
        assert_eq!(
            selected(
                &K::View(DatabaseViewAction::SetGroupDateMode {
                    mode: "date-week-sun".into(),
                }),
                &data,
                &week_view,
                None,
                Some(super::super::GroupSettingSubmenu::DateBy),
            ),
            Some(true)
        );
        assert_eq!(
            selected(
                &K::View(DatabaseViewAction::SetGroupDateMode {
                    mode: "date-week-sun".into(),
                }),
                &data,
                &week_view,
                None,
                Some(super::super::GroupSettingSubmenu::StartWeekOn),
            ),
            Some(false)
        );
    }
}
