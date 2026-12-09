//! Paint-only hover resolution and cursor mapping for `affine:database` (`Table`, `Kanban`,
//! `Calendar`, and open database popovers).
//!
//! Hover state lives solely on [`PlaygroundView`] and never mutates `DatabaseUiState`,
//! `DatabaseFlowState::revision`, or `env_rev`, so pointer motion causes zero block relayouts.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        self, DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, ROW_SELECT_GUTTER_W,
        database_authoring_hit_cursor, database_hit_cursor,
    },
};
use blocksuite_playground_doc::schema::DatabaseCellSpec;
use ui::{Context, CursorStyle, Window};

use crate::{PlaygroundMode, PlaygroundView};

use super::dnd_table::{collect_table_column_rects, collect_table_row_rects};

/// Hovered sub-control on a Table row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowOpHover {
    Grip,
    Peek,
    Menu,
    LinkEdit {
        column_id: String,
        cell_rect: FlowRect,
    },
}

/// Hovered sub-control on a Kanban lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KanbanLaneOpHover {
    AddStart,
    Menu,
    FooterAdd,
}

/// Hovered sub-control on a Kanban card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardOpHover {
    Peek,
    Menu,
}

/// Resolved paint-only hover target for one `affine:database` block or open database popover.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DatabaseHoverTargetKind {
    /// Pointer is over an item inside an open database popover (blocks underlying hover).
    PopoverItem {
        index: usize,
        rect: FlowRect,
    },
    /// Pointer is inside an open database popover's background (blocks underlying hover).
    PopoverBackground,
    TableHeader {
        column_id: String,
        rect: FlowRect,
    },
    TableResizeHandle {
        column_id: String,
        rect: FlowRect,
    },
    TableRow {
        row_id: String,
        row_rect: FlowRect,
        title_rect: Option<FlowRect>,
        link_cell: Option<(String, FlowRect)>,
        op_hover: Option<RowOpHover>,
    },
    KanbanLane {
        column_id: String,
        bucket_key: String,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        seed_value: Option<DatabaseCellSpec>,
        op_hover: Option<KanbanLaneOpHover>,
    },
    KanbanCard {
        row_id: String,
        column_id: String,
        bucket_key: String,
        card_rect: FlowRect,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        seed_value: Option<DatabaseCellSpec>,
        op_hover: Option<CardOpHover>,
    },
    CalendarDay {
        day_index: i64,
        day_rect: FlowRect,
        is_today: bool,
        new_row_hovered: bool,
    },
    CalendarEvent {
        row_id: String,
        day_index: i64,
        event_rect: FlowRect,
        start_handle: bool,
        end_handle: bool,
        resize_edge: Option<bool>,
    },
    ControlRect {
        rect: FlowRect,
        scrolls_x: bool,
        radius: f32,
    },
}

/// Unified paint-only hover state for all `affine:database` views.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DatabaseHoverState {
    pub block_id: Option<String>,
    pub target: Option<DatabaseHoverTargetKind>,
    pub cursor: Option<CursorStyle>,
    pub last_pointer: Option<(f32, f32)>,
    pub doc_rev: u64,
    /// `(block_id, row_id, column_id)` of the cell the last press landed on, so a double click
    /// counts only when both presses land on the same cell.
    pub last_press_cell: Option<(String, String, String)>,
}

/// Left gutter of a Table row: the row checkbox right beside the row, the drag grip beyond it.
/// The grip ends 20 px left of the block, where the page still routes a press to the database
/// block, so the grip cursor and a press agree on every pixel.
pub(crate) const GRIP_GUTTER_W: f32 = ROW_SELECT_GUTTER_W + 10.0;

/// Shared square button size (`24×24`, `4px` padding + `16px` SVG) matching `0.27.5` `.row-op`.
pub(crate) const HOVER_BTN_H: f32 = 24.0;

/// Geometry of the `Expand` and `…` icon buttons at the top-inline-end of a Table title cell
/// (`0.27.5` `table/pc/row/row.ts`: `24×24`, `margin-top: 4px`, `gap: 4px`, `margin-right: 8px`).
pub(crate) fn table_row_ops_rects(title_rect: FlowRect) -> (FlowRect, FlowRect) {
    let h = HOVER_BTN_H.min((title_rect.h - 8.0).max(18.0));
    let y = title_rect.y + 4.0;
    let menu_x = (title_rect.right() - HOVER_BTN_H - 8.0).max(title_rect.x + 2.0);
    let peek_x = (menu_x - HOVER_BTN_H - 4.0).max(title_rect.x + 2.0);
    (
        FlowRect::new(peek_x, y, HOVER_BTN_H, h),
        FlowRect::new(menu_x, y, HOVER_BTN_H, h),
    )
}

/// Geometry of the `Expand` and `…` buttons at the top-right of a Kanban card.
pub(crate) fn kanban_card_ops_rects(card_rect: FlowRect) -> (FlowRect, FlowRect) {
    let sz = HOVER_BTN_H;
    let y = card_rect.y + 6.0;
    let menu_x = (card_rect.right() - sz - 6.0).max(card_rect.x + 2.0);
    let peek_x = (menu_x - sz - 4.0).max(card_rect.x + 2.0);
    (
        FlowRect::new(peek_x, y, sz, sz),
        FlowRect::new(menu_x, y, sz, sz),
    )
}

/// Geometry of the `+` (add at start) and `…` (lane menu) buttons in a Kanban lane header.
pub(crate) fn kanban_lane_header_ops_rects(lane_rect: FlowRect) -> (FlowRect, FlowRect) {
    let sz = HOVER_BTN_H;
    let y = lane_rect.y + 8.0;
    let menu_x = (lane_rect.right() - sz - 8.0).max(lane_rect.x + 2.0);
    let add_x = (menu_x - sz - 4.0).max(lane_rect.x + 2.0);
    (
        FlowRect::new(add_x, y, sz, sz),
        FlowRect::new(menu_x, y, sz, sz),
    )
}

/// Geometry of the bottom full-width `+ New row` button inside a Desktop Calendar day cell.
pub(crate) fn calendar_day_new_row_rect(day_rect: FlowRect) -> FlowRect {
    let h = 22.0_f32.min((day_rect.h - 24.0).max(16.0));
    FlowRect::new(
        day_rect.x + 4.0,
        (day_rect.bottom() - h - 4.0).max(day_rect.y + 20.0),
        (day_rect.w - 8.0).max(16.0),
        h,
    )
}

/// Geometry of the Link cell inline-end edit icon button.
pub(crate) fn link_cell_edit_rect(cell_rect: FlowRect) -> FlowRect {
    let sz = HOVER_BTN_H;
    FlowRect::new(
        (cell_rect.right() - sz - 4.0).max(cell_rect.x + 2.0),
        cell_rect.y + (cell_rect.h - sz) * 0.5,
        sz,
        sz,
    )
}

impl PlaygroundView {
    /// Active mouse cursor requested by the database hover or drag state (Page mode).
    pub(crate) fn database_hover_cursor(&self) -> Option<CursorStyle> {
        if self.mode != PlaygroundMode::Page {
            return None;
        }
        if let Some(drag) = &self.database_drag {
            return Some(drag.cursor());
        }
        self.database_hover.cursor
    }

    /// Clear paint-only database hover (e.g. on window leave, mode switch, or modal open).
    pub(crate) fn clear_database_hover(&mut self, cx: &mut Context<Self>) {
        if self.database_hover.block_id.is_some()
            || self.database_hover.target.is_some()
            || self.database_hover.cursor.is_some()
        {
            self.database_hover.block_id = None;
            self.database_hover.target = None;
            self.database_hover.cursor = None;
            cx.notify();
        }
    }

    /// Recompute database hover from the last known screen pointer position (used after scroll).
    pub(crate) fn refresh_database_hover(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pos = self.database_hover.last_pointer;
        self.update_database_hover(pos, window, cx);
    }

    /// True when a fullscreen modal or global command/language menu blocks underlying database hover.
    pub(crate) fn database_hover_suppressed_by_modal_or_menu(&self) -> bool {
        self.pdf_viewer.is_open()
            || self.overlays.image_lightbox().is_some()
            || self.database_record_sheet.is_some()
            || self.overlays.slash_menu().is_some()
            || self.overlays.code_lang_picker().is_some()
    }

    /// Resolve paint-only [`DatabaseHoverState`] and cursor from cached hits and open popovers.
    /// Zero writes to `DatabaseUiState` or `env_rev` → zero block relayouts.
    pub(crate) fn update_database_hover(
        &mut self,
        pos: Option<(f32, f32)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.database_hover.last_pointer = pos;
        let Some((pos_x, pos_y)) = pos else {
            self.clear_database_hover(cx);
            return;
        };
        let (origin, canvas_size) = self.canvas_rect(window);
        if self.database_hover_suppressed_by_modal_or_menu()
            || pos_y < f32::from(origin.y)
            || {
                let (x, y) = self.point_in_view(ui::point(ui::px(pos_x), ui::px(pos_y)));
                self.overlays.shields_point(x, y)
            }
            || self
                .doc_panel_screen_rect(window)
                .is_some_and(|r| r.contains(pos_x, pos_y))
        {
            self.clear_database_hover(cx);
            return;
        }
        if let Some(drag) = &self.database_drag {
            let next_cursor = Some(drag.cursor());
            if self.database_hover.target.is_some() || self.database_hover.cursor != next_cursor {
                self.database_hover.target = None;
                self.database_hover.cursor = next_cursor;
                cx.notify();
            }
            return;
        }

        let Some((_, layout, _)) = self.active_overlay_target() else {
            self.clear_database_hover(cx);
            return;
        };
        let readonly = self.is_database_write_readonly();

        // 1. Popover isolation: an open database popover always captures hover first and blocks
        //    any underlying Table / Kanban / Calendar hover or cursor from bleeding through.
        if let Some((pop_block, overlay)) = self.database_popover_overlay(&layout, window)
            && let Some(target) = overlay.target_at(pos_x, pos_y)
        {
            use blocksuite_editor::database::PopoverTarget;
            let (target, cursor) = match target {
                PopoverTarget::Item(index) => {
                    let hit = &overlay.hits[index];
                    if !overlay.row_move_to_inline {
                        self.update_card_move_submenu(&pop_block, &hit.kind, cx);
                    }
                    (
                        DatabaseHoverTargetKind::PopoverItem {
                            index,
                            rect: hit.rect,
                        },
                        database_authoring_hit_cursor(&hit.kind, readonly),
                    )
                }
                PopoverTarget::Input => (
                    DatabaseHoverTargetKind::PopoverBackground,
                    CursorStyle::IBeam,
                ),
                PopoverTarget::Background => (
                    DatabaseHoverTargetKind::PopoverBackground,
                    CursorStyle::Arrow,
                ),
            };
            self.apply_database_hover(Some(pop_block), Some(target), Some(cursor), cx);
            return;
        }

        if self.mode != PlaygroundMode::Page {
            self.clear_database_hover(cx);
            return;
        }
        // 2. Locate the database block under `(world_x, world_y)`.
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let world_x = pos_x - f32::from(origin.x) - geom.column_x;
        let world_y = pos_y - f32::from(origin.y) + self.scroll_y;
        let Some(block) = layout.blocks.iter().find(|b| {
            let r = b.rect();
            b.body.kind == crate::block_flow::FlowKind::Database
                && world_y >= r.y
                && world_y <= r.bottom()
                && world_x >= r.x - 24.0
                && world_x <= r.right()
        }) else {
            self.clear_database_hover(cx);
            return;
        };

        let block_id = block.block_id.clone();
        let lx = world_x - block.x;
        let ly = world_y - block.y;
        let code_scroll = block.body.code_scroll;
        let scroll_x = code_scroll.map_or(0.0, |cs| self.overlays.code_scroll_x_for(&block_id, cs));
        let sx = lx + scroll_x;
        let in_scroll_area = code_scroll.is_none_or(|cs| cs.area.contains(lx, ly));

        let editing_row_id = self
            .flow
            .database_state
            .ui_state(&block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let is_editing = editing_row_id.is_some() || self.database_input.is_some();
        let auth_hits = self.flow.database_authoring_hits(&block_id);
        let base_hits = self.flow.database_hits(&block_id);

        // 3. Top-bar / chrome controls: view tabs, N More, + AddView, Filter/Sort/Group,
        //    Calendar nav buttons, Table + AddColumn / + New record / Group header.
        if let Some(hit) = base_hits.iter().rev().find(|h| {
            let tx = if h.scrolls_x { sx } else { lx };
            (!h.scrolls_x || in_scroll_area)
                && h.rect.contains(tx, ly)
                && matches!(
                    h.kind,
                    DatabaseHitKind::SwitchView { .. }
                        | DatabaseHitKind::ToggleMoreViews
                        | DatabaseHitKind::CalendarPrevMonth
                        | DatabaseHitKind::CalendarToday
                        | DatabaseHitKind::CalendarNextMonth
                        | DatabaseHitKind::ToggleGroup { .. }
                        | DatabaseHitKind::AddRow
                )
        }) {
            let radius = match hit.kind {
                DatabaseHitKind::CalendarPrevMonth
                | DatabaseHitKind::CalendarToday
                | DatabaseHitKind::CalendarNextMonth => 6.0,
                DatabaseHitKind::AddRow | DatabaseHitKind::ToggleGroup { .. } => 0.0,
                _ => 4.0,
            };
            let cursor = database_hit_cursor(&hit.kind, readonly);
            self.apply_database_hover(
                Some(block_id),
                Some(DatabaseHoverTargetKind::ControlRect {
                    rect: hit.rect,
                    scrolls_x: hit.scrolls_x,
                    radius,
                }),
                Some(cursor),
                cx,
            );
            return;
        }

        if let Some(hit) = auth_hits.iter().rev().find(|h| {
            let tx = if h.scrolls_x { sx } else { lx };
            (!h.scrolls_x || in_scroll_area)
                && h.rect.contains(tx, ly)
                && matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::AddView
                        | DatabaseAuthoringHitKind::View(_)
                        | DatabaseAuthoringHitKind::AddColumn
                        | DatabaseAuthoringHitKind::ToolbarToggleFilter
                        | DatabaseAuthoringHitKind::ToolbarToggleSort
                        | DatabaseAuthoringHitKind::ToolbarToggleGroupBy
                )
                && !matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::View(
                        DatabaseViewAction::ToggleRowSelected { .. }
                            | DatabaseViewAction::ToggleAllRowsSelected { .. }
                    )
                )
        }) {
            let cursor = database_authoring_hit_cursor(&hit.kind, readonly);
            let target = (!readonly).then_some(DatabaseHoverTargetKind::ControlRect {
                rect: hit.rect,
                scrolls_x: hit.scrolls_x,
                radius: 4.0,
            });
            self.apply_database_hover(Some(block_id), target, Some(cursor), cx);
            return;
        }

        // 4. Table column resize handle & column header hover.
        if !readonly
            && let Some(hit) = auth_hits.iter().find(|h| {
                matches!(h.kind, DatabaseAuthoringHitKind::ResizeColumnHandle { .. })
                    && (!h.scrolls_x || in_scroll_area)
                    && h.rect.contains(if h.scrolls_x { sx } else { lx }, ly)
            })
            && let DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. } = &hit.kind
        {
            self.apply_database_hover(
                Some(block_id),
                Some(DatabaseHoverTargetKind::TableResizeHandle {
                    column_id: column_id.clone(),
                    rect: hit.rect,
                }),
                Some(CursorStyle::ResizeLeftRight),
                cx,
            );
            return;
        }

        if !readonly
            && let Some((col_id, col_rect)) = collect_table_column_rects(auth_hits)
                .into_iter()
                .find(|(_, r)| {
                    let scrolls = self.table_rect_scrolls(&block_id, *r);
                    (!scrolls || in_scroll_area) && r.contains(if scrolls { sx } else { lx }, ly)
                })
        {
            self.apply_database_hover(
                Some(block_id),
                Some(DatabaseHoverTargetKind::TableHeader {
                    column_id: col_id,
                    rect: col_rect,
                }),
                Some(CursorStyle::PointingHand),
                cx,
            );
            return;
        }

        // 5. Table rows (including left gutter grip, title cell OPEN / … ops, link edit, cell cursors).
        if let Some((row_id, row_rect)) =
            collect_table_row_rects(auth_hits)
                .into_iter()
                .find(|(_, r)| {
                    ly >= r.y && ly <= r.bottom() && lx >= r.x - GRIP_GUTTER_W && sx <= r.right()
                })
        {
            let row_id = row_id.to_string();
            let title_rect = auth_hits.iter().find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::EditCell {
                    row_id: rid,
                    col_type,
                    ..
                } if rid == &row_id
                    && col_type == "title"
                    && (h.rect.y - row_rect.y).abs() < 2.0 =>
                {
                    Some(h.rect)
                }
                _ => None,
            });
            let link_cell = auth_hits.iter().find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::EditCell {
                    row_id: rid,
                    column_id,
                    col_type,
                } if rid == &row_id
                    && in_scroll_area
                    && col_type == "link"
                    && (h.rect.y - row_rect.y).abs() < 2.0
                    && h.rect.contains(sx, ly) =>
                {
                    Some((column_id.clone(), h.rect))
                }
                _ => None,
            });

            let row_editing = editing_row_id == Some(row_id.as_str());
            let mut op_hover = None;
            let mut cursor = CursorStyle::Arrow;
            if !row_editing {
                if !readonly
                    && lx >= row_rect.x - GRIP_GUTTER_W
                    && lx < row_rect.x - ROW_SELECT_GUTTER_W
                {
                    op_hover = Some(RowOpHover::Grip);
                    cursor = CursorStyle::OpenHand;
                } else if let Some(tr) = title_rect {
                    let (peek_r, menu_r) = table_row_ops_rects(tr);
                    let tx = if self.table_rect_scrolls(&block_id, tr) {
                        sx
                    } else {
                        lx
                    };
                    if peek_r.contains(tx, ly) {
                        op_hover = Some(RowOpHover::Peek);
                        cursor = CursorStyle::PointingHand;
                    } else if !readonly && menu_r.contains(tx, ly) {
                        op_hover = Some(RowOpHover::Menu);
                        cursor = CursorStyle::PointingHand;
                    }
                }
                if op_hover.is_none()
                    && !readonly
                    && let Some((ref col_id, lr)) = link_cell
                    && link_cell_edit_rect(lr).contains(sx, ly)
                {
                    op_hover = Some(RowOpHover::LinkEdit {
                        column_id: col_id.clone(),
                        cell_rect: lr,
                    });
                    cursor = CursorStyle::PointingHand;
                }
            }
            if op_hover.is_none() {
                if let Some(hit) = base_hits.iter().rev().find(|h| {
                    (!h.scrolls_x || in_scroll_area)
                        && h.rect.contains(if h.scrolls_x { sx } else { lx }, ly)
                }) {
                    cursor = database_hit_cursor(&hit.kind, readonly);
                } else if let Some(hit) = auth_hits.iter().rev().find(|h| {
                    (!h.scrolls_x || in_scroll_area)
                        && h.rect.contains(if h.scrolls_x { sx } else { lx }, ly)
                }) {
                    cursor = database_authoring_hit_cursor(&hit.kind, readonly);
                }
            }
            let target = (!row_editing).then_some(DatabaseHoverTargetKind::TableRow {
                row_id,
                row_rect,
                title_rect,
                link_cell,
                op_hover,
            });
            self.apply_database_hover(Some(block_id), target, Some(cursor), cx);
            return;
        }

        // 6. Calendar event capsules (hover tint + left/right 6px resize handles on dual-date views).
        if let Some(hit) = auth_hits.iter().rev().find(|h| {
            matches!(
                h.kind,
                DatabaseAuthoringHitKind::CalendarDragEventStart { .. }
            ) && h.rect.contains(lx, ly)
        }) && let DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index } =
            &hit.kind
        {
            let row_editing = editing_row_id == Some(row_id.as_str());
            let range = self.calendar_event_range(&block_id, row_id);
            let segment_contains = |day| {
                auth_hits.iter().any(|h| {
                    let DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index } = h.kind
                    else {
                        return false;
                    };
                    day_index == day
                        && h.rect.y <= hit.rect.y
                        && hit.rect.y < h.rect.bottom()
                        && hit.rect.x < h.rect.right()
                        && h.rect.x < hit.rect.right()
                })
            };
            // A view with an end date column stretches one-day events too; a view with a start
            // column only keeps them single points.
            let stretchable =
                |(start, end): (i64, i64)| start < end || self.calendar_has_end_column(&block_id);
            let start_handle = range.is_some_and(|r| stretchable(r) && segment_contains(r.0));
            let end_handle = range.is_some_and(|r| stretchable(r) && segment_contains(r.1));
            let rtl = window.layout_direction().is_rtl();
            let at_left = lx <= hit.rect.x + 6.0;
            let at_right = lx >= hit.rect.right() - 6.0;
            let resize_edge = if readonly || row_editing || hit.rect.w < 20.0 {
                None
            } else if start_handle && if rtl { at_right } else { at_left } {
                Some(false)
            } else if end_handle && if rtl { at_left } else { at_right } {
                Some(true)
            } else {
                None
            };
            let cursor = if resize_edge.is_some() {
                CursorStyle::ResizeLeftRight
            } else {
                database_authoring_hit_cursor(&hit.kind, readonly)
            };
            self.apply_database_hover(
                Some(block_id),
                (!row_editing).then_some(DatabaseHoverTargetKind::CalendarEvent {
                    row_id: row_id.clone(),
                    day_index: range.map_or(*day_index, |(start, end)| {
                        if resize_edge == Some(true) {
                            end
                        } else {
                            start
                        }
                    }),
                    event_rect: hit.rect,
                    start_handle,
                    end_handle,
                    resize_edge,
                }),
                Some(cursor),
                cx,
            );
            return;
        }

        // 7. Calendar day cells (paint-only day tint + bottom `+ New row`).
        if let Some(hit) = auth_hits.iter().rev().find(|h| {
            matches!(
                h.kind,
                DatabaseAuthoringHitKind::CalendarDayDropTarget { .. }
            ) && h.rect.contains(lx, ly)
        }) && let DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index } = &hit.kind
        {
            let (year, month, _) = crate::block_flow::civil_from_days(*day_index);
            if self.resolve_database_calendar_month(&block_id, cx) != (year as i32, month) {
                self.clear_database_hover(cx);
                return;
            }
            let offset_at = self.utc_offset_resolver();
            let today_day =
                database::local_day_index(self.flow.database_state.clock_ms, &offset_at);
            let is_today = *day_index == today_day;
            let new_row_hovered =
                !readonly && !is_editing && calendar_day_new_row_rect(hit.rect).contains(lx, ly);
            let cursor = if new_row_hovered {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            };
            self.apply_database_hover(
                Some(block_id),
                (!is_editing).then_some(DatabaseHoverTargetKind::CalendarDay {
                    day_index: *day_index,
                    day_rect: hit.rect,
                    is_today,
                    new_row_hovered,
                }),
                Some(cursor),
                cx,
            );
            return;
        }

        // 8. Kanban cards and lanes.
        if in_scroll_area
            && let Some(lane_hit) = auth_hits.iter().rev().find(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
                ) && h.rect.contains(sx, ly)
            })
            && let DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                column_id,
                bucket_key,
                seed_value,
            } = &lane_hit.kind
        {
            let footer_rect = auth_hits.iter().find_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::KanbanAddRowInGroup { .. }
                    if h.rect.x >= lane_hit.rect.x - 1.0
                        && h.rect.right() <= lane_hit.rect.right() + 1.0 =>
                {
                    Some(h.rect)
                }
                _ => None,
            });
            if let Some(card_hit) = auth_hits.iter().rev().find(|h| {
                matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
                ) && h.rect.contains(sx, ly)
            }) && let DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. } =
                &card_hit.kind
            {
                let row_editing = editing_row_id == Some(row_id.as_str());
                let (peek_r, menu_r) = kanban_card_ops_rects(card_hit.rect);
                let (op_hover, cursor) = if !row_editing && peek_r.contains(sx, ly) {
                    (Some(CardOpHover::Peek), CursorStyle::PointingHand)
                } else if !readonly && !row_editing && menu_r.contains(sx, ly) {
                    (Some(CardOpHover::Menu), CursorStyle::PointingHand)
                } else if let Some(inner) = auth_hits.iter().rev().find(|h| {
                    !matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
                            | DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
                    ) && h.rect.contains(sx, ly)
                }) {
                    (None, database_authoring_hit_cursor(&inner.kind, readonly))
                } else {
                    (
                        None,
                        database_authoring_hit_cursor(&card_hit.kind, readonly),
                    )
                };
                self.apply_database_hover(
                    Some(block_id),
                    (!row_editing).then_some(DatabaseHoverTargetKind::KanbanCard {
                        row_id: row_id.clone(),
                        column_id: column_id.clone(),
                        bucket_key: bucket_key.clone(),
                        card_rect: card_hit.rect,
                        lane_rect: lane_hit.rect,
                        footer_rect,
                        seed_value: seed_value.clone(),
                        op_hover,
                    }),
                    Some(cursor),
                    cx,
                );
                return;
            }

            let (add_r, menu_r) = kanban_lane_header_ops_rects(lane_hit.rect);
            let (op_hover, cursor) = if !readonly && !is_editing && add_r.contains(sx, ly) {
                (Some(KanbanLaneOpHover::AddStart), CursorStyle::PointingHand)
            } else if !readonly && !is_editing && menu_r.contains(sx, ly) {
                (Some(KanbanLaneOpHover::Menu), CursorStyle::PointingHand)
            } else if !readonly && !is_editing && footer_rect.is_some_and(|fr| fr.contains(sx, ly))
            {
                (
                    Some(KanbanLaneOpHover::FooterAdd),
                    CursorStyle::PointingHand,
                )
            } else {
                (None, CursorStyle::Arrow)
            };
            self.apply_database_hover(
                Some(block_id),
                (!is_editing).then_some(DatabaseHoverTargetKind::KanbanLane {
                    column_id: column_id.clone(),
                    bucket_key: bucket_key.clone(),
                    lane_rect: lane_hit.rect,
                    footer_rect,
                    seed_value: seed_value.clone(),
                    op_hover,
                }),
                Some(cursor),
                cx,
            );
            return;
        }

        // Fallback: check any remaining base hit (e.g. mobile readonly OpenRecord).
        let fallback_cursor = base_hits
            .iter()
            .rev()
            .find(|h| {
                let tx = if h.scrolls_x { sx } else { lx };
                h.rect.contains(tx, ly)
            })
            .map(|h| database_hit_cursor(&h.kind, readonly));
        self.apply_database_hover(Some(block_id), None, fallback_cursor, cx);
    }

    fn apply_database_hover(
        &mut self,
        block_id: Option<String>,
        target: Option<DatabaseHoverTargetKind>,
        cursor: Option<CursorStyle>,
        cx: &mut Context<Self>,
    ) {
        if self.database_hover.block_id != block_id
            || self.database_hover.target != target
            || self.database_hover.cursor != cursor
            || self.database_hover.doc_rev != self.doc_rev
        {
            self.database_hover.block_id = block_id;
            self.database_hover.target = target;
            self.database_hover.cursor = cursor;
            self.database_hover.doc_rev = self.doc_rev;
            cx.notify();
        }
    }
}
