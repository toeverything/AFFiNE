//! Cursor style mapping for `affine:database` hit targets across Table, Kanban, Calendar, and
//! floating database popovers.

use ui::CursorStyle;

use super::{DatabaseAuthoringHitKind, DatabaseHitKind};

/// Resolve the mouse cursor for a [`DatabaseHitKind`] target.
pub fn database_hit_cursor(kind: &DatabaseHitKind, readonly: bool) -> CursorStyle {
    match kind {
        DatabaseHitKind::SwitchView { .. }
        | DatabaseHitKind::ToggleMoreViews
        | DatabaseHitKind::CalendarPrevMonth
        | DatabaseHitKind::CalendarToday
        | DatabaseHitKind::CalendarNextMonth
        | DatabaseHitKind::OpenRecord { .. }
        | DatabaseHitKind::ToggleGroup { .. }
        | DatabaseHitKind::CalendarEmptyHintDismiss { .. } => CursorStyle::PointingHand,
        DatabaseHitKind::ToggleCheckbox { .. }
        | DatabaseHitKind::CalendarNewRow { .. }
        | DatabaseHitKind::CalendarEmptyHintNewRow { .. }
        | DatabaseHitKind::AddRow => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            }
        }
        DatabaseHitKind::CalendarSelectDay { .. }
        | DatabaseHitKind::CellReadOnly
        | DatabaseHitKind::CalendarEmptyHint => CursorStyle::Arrow,
    }
}

/// Resolve the mouse cursor for a [`DatabaseAuthoringHitKind`] target.
pub fn database_authoring_hit_cursor(
    kind: &DatabaseAuthoringHitKind,
    readonly: bool,
) -> CursorStyle {
    match kind {
        DatabaseAuthoringHitKind::ResizeColumnHandle { .. }
        | DatabaseAuthoringHitKind::CalendarResizeEvent { .. } => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::ResizeLeftRight
            }
        }
        DatabaseAuthoringHitKind::TableFillHandle => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::ResizeUpDown
            }
        }
        DatabaseAuthoringHitKind::SetProgress { .. } => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::ResizeLeftRight
            }
        }
        DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
        | DatabaseAuthoringHitKind::CalendarDragEventStart { .. } => {
            if readonly {
                CursorStyle::PointingHand
            } else {
                CursorStyle::OpenHand
            }
        }
        DatabaseAuthoringHitKind::EditCell { col_type, .. } => {
            if readonly {
                CursorStyle::Arrow
            } else if matches!(
                col_type.as_str(),
                "title" | "rich-text" | "text" | "number" | "date" | "link"
            ) {
                CursorStyle::IBeam
            } else {
                CursorStyle::PointingHand
            }
        }
        DatabaseAuthoringHitKind::ColumnMenuRenameInput
        | DatabaseAuthoringHitKind::EditDatabaseTitle
        | DatabaseAuthoringHitKind::ToolbarSearchInput => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            }
        }
        DatabaseAuthoringHitKind::OpenLinkUrl { .. }
        | DatabaseAuthoringHitKind::OpenRowPeek { .. }
        | DatabaseAuthoringHitKind::SwitchView { .. } => CursorStyle::PointingHand,
        DatabaseAuthoringHitKind::OpenViewMenu { .. }
        | DatabaseAuthoringHitKind::ViewMenu(_)
        | DatabaseAuthoringHitKind::ColumnAction(_)
        | DatabaseAuthoringHitKind::AddColumn
        | DatabaseAuthoringHitKind::View(_)
        | DatabaseAuthoringHitKind::CreateProperty { .. }
        | DatabaseAuthoringHitKind::SetViewLayout { .. }
        | DatabaseAuthoringHitKind::SetAllPropertiesHidden { .. }
        | DatabaseAuthoringHitKind::ToolbarProperties
        | DatabaseAuthoringHitKind::SetColumnHidden { .. }
        | DatabaseAuthoringHitKind::ReorderProperty { .. }
        | DatabaseAuthoringHitKind::CreateView { .. }
        | DatabaseAuthoringHitKind::AddView
        | DatabaseAuthoringHitKind::ToolbarNewRecord
        | DatabaseAuthoringHitKind::OpenColumnMenu { .. }
        | DatabaseAuthoringHitKind::OpenRowMenu { .. }
        | DatabaseAuthoringHitKind::RowMenuBackFromMoveTo
        | DatabaseAuthoringHitKind::RowMenuOpenMoveTo
        | DatabaseAuthoringHitKind::RowMenuMoveToGroup { .. }
        | DatabaseAuthoringHitKind::RowMenuInsertAbove { .. }
        | DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }
        | DatabaseAuthoringHitKind::RowMenuCopyRows
        | DatabaseAuthoringHitKind::RowMenuDeleteRows
        | DatabaseAuthoringHitKind::RowMenuDelete { .. }
        | DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu
        | DatabaseAuthoringHitKind::ColumnMenuSelectType { .. }
        | DatabaseAuthoringHitKind::ColumnMenuInsertLeft { .. }
        | DatabaseAuthoringHitKind::ColumnMenuInsertRight { .. }
        | DatabaseAuthoringHitKind::ColumnMenuMoveLeft { .. }
        | DatabaseAuthoringHitKind::ColumnMenuMoveRight { .. }
        | DatabaseAuthoringHitKind::ColumnMenuHide { .. }
        | DatabaseAuthoringHitKind::ColumnMenuDelete { .. }
        | DatabaseAuthoringHitKind::SelectToggleOption { .. }
        | DatabaseAuthoringHitKind::SelectRemoveTag { .. }
        | DatabaseAuthoringHitKind::SelectCreateOption { .. }
        | DatabaseAuthoringHitKind::SelectOptionMenu { .. }
        | DatabaseAuthoringHitKind::SelectSaveOption { .. }
        | DatabaseAuthoringHitKind::SelectDeleteOption { .. }
        | DatabaseAuthoringHitKind::ToolbarToggleFilter
        | DatabaseAuthoringHitKind::ToolbarAddFilter
        | DatabaseAuthoringHitKind::ToolbarOpenFilterGroup { .. }
        | DatabaseAuthoringHitKind::ToolbarToggleSort
        | DatabaseAuthoringHitKind::ToolbarOpenSortRoot
        | DatabaseAuthoringHitKind::ToolbarToggleGroupBy
        | DatabaseAuthoringHitKind::ToolbarRemoveFilter { .. }
        | DatabaseAuthoringHitKind::ToolbarRemoveSort { .. }
        | DatabaseAuthoringHitKind::ToolbarAddOrFlipSort { .. }
        | DatabaseAuthoringHitKind::ToolbarSortOpenColumnMenu { .. }
        | DatabaseAuthoringHitKind::ToolbarSortOpenOrderMenu { .. }
        | DatabaseAuthoringHitKind::ToolbarSortSetColumn { .. }
        | DatabaseAuthoringHitKind::ToolbarSortSetOrder { .. }
        | DatabaseAuthoringHitKind::ToolbarSortStartAdd
        | DatabaseAuthoringHitKind::ToolbarClearAllSorts
        | DatabaseAuthoringHitKind::ToolbarClosePanel
        | DatabaseAuthoringHitKind::ToolbarSetGroupBy { .. }
        | DatabaseAuthoringHitKind::FilterPickColumn { .. }
        | DatabaseAuthoringHitKind::FilterPickGroup
        | DatabaseAuthoringHitKind::FilterPanelBack
        | DatabaseAuthoringHitKind::FilterGroupToggleOp { .. }
        | DatabaseAuthoringHitKind::FilterGroupRemoveChild { .. }
        | DatabaseAuthoringHitKind::FilterGroupStartAddRule { .. }
        | DatabaseAuthoringHitKind::FilterGroupDelete { .. }
        | DatabaseAuthoringHitKind::FilterDraftCycleColumn
        | DatabaseAuthoringHitKind::FilterDraftCycleOp
        | DatabaseAuthoringHitKind::FilterDraftToggleOption { .. }
        | DatabaseAuthoringHitKind::FilterDraftApply
        | DatabaseAuthoringHitKind::KanbanAddRowInGroup { .. }
        | DatabaseAuthoringHitKind::KanbanAddRowAtStart { .. }
        | DatabaseAuthoringHitKind::KanbanLaneMenu { .. }
        | DatabaseAuthoringHitKind::KanbanLaneMenuAddCard { .. }
        | DatabaseAuthoringHitKind::KanbanLaneCards { .. }
        | DatabaseAuthoringHitKind::CalendarAddRowOnDay { .. } => {
            if readonly {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            }
        }
        DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
        | DatabaseAuthoringHitKind::CalendarDayDropTarget { .. } => CursorStyle::Arrow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_hit_and_authoring_cursor_table() {
        let hit_cases = [
            (
                DatabaseHitKind::SwitchView {
                    view_id: "v1".into(),
                },
                false,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseHitKind::SwitchView {
                    view_id: "v1".into(),
                },
                true,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseHitKind::CalendarToday,
                true,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseHitKind::ToggleCheckbox {
                    row_id: "r1".into(),
                    column_id: "c1".into(),
                    current: false,
                },
                false,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseHitKind::ToggleCheckbox {
                    row_id: "r1".into(),
                    column_id: "c1".into(),
                    current: false,
                },
                true,
                CursorStyle::Arrow,
            ),
            (
                DatabaseHitKind::CalendarSelectDay { day_index: 10 },
                false,
                CursorStyle::Arrow,
            ),
        ];
        for (kind, readonly, expected) in hit_cases {
            assert_eq!(database_hit_cursor(&kind, readonly), expected);
        }

        let auth_cases = [
            (
                DatabaseAuthoringHitKind::ResizeColumnHandle {
                    column_id: "c1".into(),
                    current_width_px: 160,
                },
                false,
                CursorStyle::ResizeLeftRight,
            ),
            (
                DatabaseAuthoringHitKind::SetProgress {
                    row_id: "r1".into(),
                    column_id: "p1".into(),
                },
                false,
                CursorStyle::ResizeLeftRight,
            ),
            (
                DatabaseAuthoringHitKind::SetProgress {
                    row_id: "r1".into(),
                    column_id: "p1".into(),
                },
                true,
                CursorStyle::Arrow,
            ),
            (
                DatabaseAuthoringHitKind::CalendarResizeEvent {
                    row_id: "r1".into(),
                    day_index: 10,
                    is_end: true,
                },
                false,
                CursorStyle::ResizeLeftRight,
            ),
            (
                DatabaseAuthoringHitKind::KanbanCardDragRegion {
                    row_id: "r1".into(),
                    column_id: "c1".into(),
                    origin_bucket_key: "todo".into(),
                },
                false,
                CursorStyle::OpenHand,
            ),
            (
                DatabaseAuthoringHitKind::CalendarDragEventStart {
                    row_id: "r1".into(),
                    day_index: 10,
                },
                false,
                CursorStyle::OpenHand,
            ),
            (
                DatabaseAuthoringHitKind::EditCell {
                    row_id: "r1".into(),
                    column_id: "title".into(),
                    col_type: "title".into(),
                },
                false,
                CursorStyle::IBeam,
            ),
            (
                DatabaseAuthoringHitKind::EditCell {
                    row_id: "r1".into(),
                    column_id: "c-sel".into(),
                    col_type: "select".into(),
                },
                false,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseAuthoringHitKind::OpenLinkUrl {
                    url: "https://affine.pro".into(),
                },
                true,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseAuthoringHitKind::OpenRowPeek {
                    row_id: "r1".into(),
                },
                true,
                CursorStyle::PointingHand,
            ),
            (
                DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index: 10 },
                false,
                CursorStyle::Arrow,
            ),
        ];
        for (kind, readonly, expected) in auth_cases {
            assert_eq!(database_authoring_hit_cursor(&kind, readonly), expected);
        }
    }
}
