use crate::block_flow::FlowRect;

/// Interactive authoring hit target emitted by Table / Kanban / Calendar renderers.
#[derive(Clone, Debug, PartialEq)]
pub enum DatabaseAuthoringHitKind {
    EditDatabaseTitle,
    OpenViewMenu {
        view_id: String,
    },
    ViewMenu(super::ViewMenuAction),
    ColumnAction(super::ColumnAction),
    AddColumn,
    CreateProperty {
        column_type: String,
    },
    OpenColumnMenu {
        column_id: String,
    },
    ResizeColumnHandle {
        column_id: String,
        current_width_px: i32,
    },
    /// The fill handle at the end corner of the focused Table cell.
    TableFillHandle,
    ColumnMenuRenameInput,
    ColumnMenuToggleTypeSubmenu,
    ColumnMenuSelectType {
        column_id: String,
        target_type: String,
    },
    ColumnMenuInsertLeft {
        column_id: String,
    },
    ColumnMenuInsertRight {
        column_id: String,
    },
    ColumnMenuMoveLeft {
        column_id: String,
    },
    ColumnMenuMoveRight {
        column_id: String,
    },
    ColumnMenuHide {
        column_id: String,
    },
    ColumnMenuDelete {
        column_id: String,
    },
    EditCell {
        row_id: String,
        column_id: String,
        col_type: String,
    },
    SetProgress {
        row_id: String,
        column_id: String,
    },
    SelectToggleOption {
        row_id: String,
        column_id: String,
        option_id: String,
    },
    SelectRemoveTag {
        row_id: String,
        column_id: String,
        option_id: String,
    },
    SelectCreateOption {
        row_id: String,
        column_id: String,
        label: String,
        color: String,
    },
    SelectOptionMenu {
        option_id: String,
    },
    SelectSaveOption {
        color: Option<String>,
    },
    SelectDeleteOption {
        column_id: String,
        option_id: String,
    },
    SetViewLayout {
        mode: blocksuite_playground_doc::read::DatabaseViewMode,
    },
    ToolbarToggleFilter,
    ToolbarAddFilter,
    ToolbarOpenFilterGroup {
        index: usize,
    },
    ToolbarToggleSort,
    ToolbarOpenSortRoot,
    ToolbarToggleGroupBy,
    ToolbarSearchInput,
    ToolbarRemoveFilter {
        index: usize,
    },
    ToolbarRemoveSort {
        index: usize,
    },
    ToolbarAddOrFlipSort {
        column_id: String,
    },
    ToolbarSortOpenColumnMenu {
        index: usize,
    },
    ToolbarSortOpenOrderMenu {
        index: usize,
    },
    ToolbarSortSetColumn {
        index: usize,
        column_id: String,
    },
    ToolbarSortSetOrder {
        index: usize,
        descending: bool,
    },
    ToolbarSortStartAdd,
    ToolbarClearAllSorts,
    ToolbarClosePanel,
    ToolbarSetGroupBy {
        column_id: Option<String>,
    },
    FilterPickColumn {
        column_id: String,
    },
    FilterPickGroup,
    FilterPanelBack,
    FilterGroupToggleOp {
        index: usize,
    },
    FilterGroupRemoveChild {
        index: usize,
        child_index: usize,
    },
    FilterGroupStartAddRule {
        index: usize,
    },
    FilterGroupDelete {
        index: usize,
    },
    FilterDraftCycleColumn,
    FilterDraftCycleOp,
    FilterDraftToggleOption {
        option_id: String,
    },
    FilterDraftApply,
    KanbanAddRowInGroup {
        column_id: String,
        seed_value: Option<blocksuite_playground_doc::schema::DatabaseCellSpec>,
    },
    KanbanCardDragRegion {
        row_id: String,
        column_id: String,
        origin_bucket_key: String,
    },
    KanbanLaneDropTarget {
        column_id: String,
        bucket_key: String,
        seed_value: Option<blocksuite_playground_doc::schema::DatabaseCellSpec>,
    },
    CalendarAddRowOnDay {
        day_index: i64,
    },
    CalendarDragEventStart {
        row_id: String,
        day_index: i64,
    },
    CalendarDayDropTarget {
        day_index: i64,
    },
    SwitchView {
        view_id: String,
    },
    AddView,
    /// `New Record` at the end of the view tools: a new first row opened in the record peek.
    ToolbarNewRecord,
    CreateView {
        mode: blocksuite_playground_doc::read::DatabaseViewMode,
    },
    ToolbarProperties,
    SetAllPropertiesHidden {
        hidden: bool,
    },
    SetColumnHidden {
        column_id: String,
        hidden: bool,
    },
    ReorderProperty {
        column_id: String,
        to_index: usize,
    },
    OpenRowPeek {
        row_id: String,
    },
    OpenRowMenu {
        row_id: String,
        origin_bucket_key: Option<String>,
    },
    RowMenuOpenMoveTo,
    RowMenuBackFromMoveTo,
    RowMenuMoveToGroup {
        row_id: String,
        origin_bucket_key: String,
        target_bucket_key: String,
        before_row_id: Option<String>,
    },
    RowMenuInsertAbove {
        row_id: String,
    },
    RowMenuInsertBelow {
        row_id: String,
    },
    /// Copy the rows of a Table row selection (`Copy` of the multi-row menu).
    RowMenuCopyRows,
    /// Delete the shown rows of a Table row selection (`Delete Rows` of the multi-row menu).
    RowMenuDeleteRows,
    RowMenuDelete {
        row_id: String,
    },
    OpenLinkUrl {
        url: String,
    },
    KanbanAddRowAtStart {
        column_id: String,
        seed_value: Option<blocksuite_playground_doc::schema::DatabaseCellSpec>,
    },
    KanbanLaneMenu {
        column_id: String,
        bucket_key: String,
    },
    KanbanLaneMenuAddCard {
        column_id: String,
        bucket_key: String,
    },
    KanbanLaneCards {
        column_id: String,
        bucket_key: String,
        rows: Vec<String>,
        delete: bool,
    },
    CalendarResizeEvent {
        row_id: String,
        day_index: i64,
        is_end: bool,
    },
    View(super::DatabaseViewAction),
}

/// One positioned authoring hit target in block-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseAuthoringHit {
    pub rect: FlowRect,
    pub kind: DatabaseAuthoringHitKind,
    pub scrolls_x: bool,
}

/// Navigation key for a focused Table or Kanban cell/card (no inline editor open).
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
    Backspace,
    Delete,
    Escape,
}

pub(super) fn edit_cell_hit(
    row_id: String,
    column_id: String,
    col_type: String,
) -> DatabaseAuthoringHit {
    DatabaseAuthoringHit {
        rect: FlowRect::new(0.0, 0.0, 1.0, 1.0),
        kind: DatabaseAuthoringHitKind::EditCell {
            row_id,
            column_id,
            col_type,
        },
        scrolls_x: false,
    }
}
