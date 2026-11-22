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
    ToolbarToggleSort,
    ToolbarToggleGroupBy,
    ToolbarRemoveFilter {
        index: usize,
    },
    ToolbarToggleSortDir {
        index: usize,
    },
    ToolbarRemoveSort {
        index: usize,
    },
    ToolbarAddOrFlipSort {
        column_id: String,
    },
    ToolbarSetGroupBy {
        column_id: Option<String>,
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
    RowMenuDuplicate {
        row_id: String,
    },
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
