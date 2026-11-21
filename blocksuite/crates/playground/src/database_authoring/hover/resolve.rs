//! Pointer-to-hover resolution for `affine:database` blocks and open database popovers.
//!
//! The resolver borrows every string of the hover target from the hit caches and copies one
//! only when the stored hover changes.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        self, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction,
        ROW_SELECT_GUTTER_W, database_authoring_hit_cursor, database_hit_cursor,
    },
};
use ui::{Context, CursorStyle, Window};

use crate::{PlaygroundMode, PlaygroundView};

use super::{
    CardOpHover, GRIP_GUTTER_W, HoverTargetRef, KanbanLaneOpHover, RowOpHover,
    calendar_day_new_row_rect, collect_table_row_rects, kanban_card_ops_rects,
    kanban_lane_header_ops_rects, link_cell_edit_rect, table_row_ops_rects,
};

impl PlaygroundView {
    /// Resolve paint-only [`super::DatabaseHoverState`] and cursor from cached hits and open popovers.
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
        let in_canvas = pos_x >= f32::from(origin.x)
            && pos_y >= f32::from(origin.y)
            && pos_x <= f32::from(origin.x) + f32::from(canvas_size.width)
            && pos_y <= f32::from(origin.y) + f32::from(canvas_size.height);
        let edgeless_blocked = self.mode == PlaygroundMode::Edgeless
            && (self.edgeless.authoring.gesture.is_some()
                || self.edgeless.authoring.space_pan
                || matches!(
                    self.edgeless.authoring.tool,
                    crate::edgeless::EdgelessTool::Hand | crate::edgeless::EdgelessTool::Present
                )
                || self.edgeless.authoring.link_picker.is_some()
                || self.caption_editor.is_some()
                || self
                    .edgeless
                    .authoring
                    .point_in_toolbar(ui::point(ui::px(pos_x), ui::px(pos_y)), origin));
        if self.database_hover_suppressed_by_modal_or_menu()
            || !in_canvas
            || edgeless_blocked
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

        if self.mode == PlaygroundMode::Edgeless {
            let Some((editing_id, true)) = self.edgeless.authoring.editing_spatial_block() else {
                self.clear_database_hover(cx);
                return;
            };
            let editing_id = editing_id.to_string();
            self.sync_active_note_flow(&editing_id, window);
        }
        let Some(target) = self.active_overlay_target_with_bounds() else {
            self.clear_database_hover(cx);
            return;
        };
        let layout = target.layout;
        let transform = target.transform;
        let content_bounds = target.content_bounds;
        let camera_key = self.current_database_hover_camera_key();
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
                    self.update_calc_submenu(&pop_block, &hit.kind, cx);
                    if let Some(nav_idx) = overlay.select_nav_index_for_hit(index)
                        && self
                            .flow
                            .database_state
                            .set_select_active_index_without_relayout(&pop_block, nav_idx)
                    {
                        cx.notify();
                    }
                    (
                        HoverTargetRef::PopoverItem {
                            index,
                            rect: hit.rect,
                        },
                        database_authoring_hit_cursor(&hit.kind, readonly),
                    )
                }
                PopoverTarget::Input => (HoverTargetRef::PopoverBackground, CursorStyle::IBeam),
                PopoverTarget::Background => {
                    (HoverTargetRef::PopoverBackground, CursorStyle::Arrow)
                }
            };
            if self.database_hover.store(
                Some(pop_block.as_str()),
                Some(target),
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        // 2. Locate the database block under the pointer in Page or the active canvas Note.
        if self.mode == PlaygroundMode::Edgeless
            && let Some((editing_id, true)) = self.edgeless.authoring.editing_spatial_block()
            && let Some(slot) = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .position(|i| i.id == editing_id)
        {
            let world_pt = self
                .edgeless
                .camera
                .screen_to_world(ui::point(ui::px(pos_x), ui::px(pos_y)), origin);
            if self
                .edgeless
                .authoring
                .hit_test_world_in(
                    slot + 1..self.edgeless.authoring.painted_items.len(),
                    f32::from(world_pt.x),
                    f32::from(world_pt.y),
                    self.edgeless.camera.zoom,
                )
                .is_some()
            {
                self.clear_database_hover(cx);
                return;
            }
        }
        let (world_x, world_y) = if let Some(transform) = transform {
            transform.screen_to_local(pos_x, pos_y)
        } else {
            let geom = self.current_page_geometry(f32::from(canvas_size.width));
            (
                pos_x - f32::from(origin.x) - geom.column_x,
                pos_y - f32::from(origin.y) + self.scroll_y,
            )
        };
        let in_note_bounds = content_bounds
            .is_none_or(|b| world_y >= b.y && world_y <= b.bottom() && world_x <= b.right());
        let Some(block) = in_note_bounds
            .then(|| {
                layout.blocks.iter().find(|b| {
                    let r = b.rect();
                    b.body.kind == crate::block_flow::FlowKind::Database
                        && world_y >= r.y
                        && world_y <= r.bottom()
                        && world_x >= r.x - 24.0
                        && world_x <= r.right()
                })
            })
            .flatten()
        else {
            self.clear_database_hover(cx);
            return;
        };

        let block_id = block.block_id.as_str();
        let lx = world_x - block.x;
        let ly = world_y - block.y;
        let code_scroll = block.body.code_scroll;
        let scroll_x = self.database_block_scroll_x(block_id, code_scroll);
        let sx = lx + scroll_x;
        let in_scroll_area = code_scroll.is_none_or(|cs| cs.area.contains(lx, ly));

        let editing_row_id = self
            .flow
            .database_state
            .ui_state(block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let is_editing = editing_row_id.is_some() || self.database_input.is_some();
        let auth_hits = self.flow.database_authoring_hits(block_id);
        let base_hits = self.flow.database_hits(block_id);

        // 3. Top-bar / chrome controls: view tabs, N More, + AddView, Filter/Sort/Group,
        //    Calendar nav buttons, Table + AddColumn / + New Record / Group header.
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
            if self.database_hover.store(
                Some(block_id),
                Some(HoverTargetRef::ControlRect {
                    rect: hit.rect,
                    scrolls_x: hit.scrolls_x,
                    radius,
                    calc_group: None,
                }),
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        if let Some(hit) = auth_hits.iter().rev().find(|h| {
            let tx = if h.scrolls_x { sx } else { lx };
            (!h.scrolls_x || in_scroll_area)
                && h.rect.contains(tx, ly)
                && matches!(
                    h.kind,
                    DatabaseAuthoringHitKind::AddView
                        | DatabaseAuthoringHitKind::ToolbarNewRecord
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
            let (radius, calc_group) = match &hit.kind {
                DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu {
                    group_key,
                    ..
                }) => (0.0, Some(group_key.as_str())),
                _ => (4.0, None),
            };
            let target = (!readonly).then_some(HoverTargetRef::ControlRect {
                rect: hit.rect,
                scrolls_x: hit.scrolls_x,
                radius,
                calc_group,
            });
            if self.database_hover.store(
                Some(block_id),
                target,
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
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
            if self.database_hover.store(
                Some(block_id),
                Some(HoverTargetRef::TableResizeHandle {
                    column_id,
                    rect: hit.rect,
                }),
                Some(CursorStyle::ResizeLeftRight),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        if !readonly
            && let Some((col_id, col_rect)) = auth_hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::OpenColumnMenu { column_id } => {
                        Some((column_id.as_str(), h.rect))
                    }
                    _ => None,
                })
                .filter(|(_, r)| {
                    let scrolls = self.table_rect_scrolls(block_id, *r);
                    (!scrolls || in_scroll_area) && r.contains(if scrolls { sx } else { lx }, ly)
                })
                .min_by(|a, b| a.1.x.total_cmp(&b.1.x))
        {
            if self.database_hover.store(
                Some(block_id),
                Some(HoverTargetRef::TableHeader {
                    column_id: col_id,
                    rect: col_rect,
                }),
                Some(CursorStyle::PointingHand),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        // 5. Table rows (including left gutter grip, title cell OPEN / … ops, link edit, cell cursors).
        if let Some((row_id, row_rect)) = table_row_at(auth_hits, lx, sx, ly) {
            let (mut title_rect, mut link_cell) = (None, None);
            for h in auth_hits {
                let DatabaseAuthoringHitKind::EditCell {
                    row_id: rid,
                    column_id,
                    col_type,
                } = &h.kind
                else {
                    continue;
                };
                let in_band = rid == row_id && (h.rect.y - row_rect.y).abs() < 2.0;
                if !in_band {
                    continue;
                }
                if title_rect.is_none() && col_type == "title" {
                    title_rect = Some(h.rect);
                } else if link_cell.is_none()
                    && in_scroll_area
                    && col_type == "link"
                    && h.rect.contains(sx, ly)
                {
                    link_cell = Some((column_id.as_str(), h.rect));
                }
                if title_rect.is_some() && link_cell.is_some() {
                    break;
                }
            }

            let row_editing = editing_row_id == Some(row_id);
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
                    let tx = if self.table_rect_scrolls(block_id, tr) {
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
                    && let Some((col_id, lr)) = link_cell
                    && link_cell_edit_rect(lr).contains(sx, ly)
                {
                    op_hover = Some(RowOpHover::LinkEdit {
                        column_id: col_id,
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
            let target = (!row_editing).then_some(HoverTargetRef::TableRow {
                row_id,
                row_rect,
                title_rect,
                link_cell,
                op_hover,
            });
            if self.database_hover.store(
                Some(block_id),
                target,
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        // 6a. The Calendar empty month hint lies over the first week: it takes the hover, so no
        //     day under it lights up, and its buttons keep the pointing hand.
        if let Some(hit) = base_hits.iter().rev().find(|h| {
            matches!(
                h.kind,
                DatabaseHitKind::CalendarEmptyHint
                    | DatabaseHitKind::CalendarEmptyHintNewRow { .. }
                    | DatabaseHitKind::CalendarEmptyHintDismiss { .. }
            ) && h.rect.contains(lx, ly)
        }) {
            let cursor = database_hit_cursor(&hit.kind, readonly);
            if self.database_hover.store(
                Some(block_id),
                None,
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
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
            let range = self.calendar_event_range(block_id, row_id);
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
                |(start, end): (i64, i64)| start < end || self.calendar_has_end_column(block_id);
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
            if self.database_hover.store(
                Some(block_id),
                (!row_editing).then_some(HoverTargetRef::CalendarEvent {
                    row_id,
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
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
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
            if self.resolve_database_calendar_month(block_id, cx) != (year as i32, month) {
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
            if self.database_hover.store(
                Some(block_id),
                (!is_editing).then_some(HoverTargetRef::CalendarDay {
                    day_index: *day_index,
                    day_rect: hit.rect,
                    is_today,
                    new_row_hovered,
                }),
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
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
                if self.database_hover.store(
                    Some(block_id),
                    (!row_editing).then_some(HoverTargetRef::KanbanCard {
                        row_id,
                        column_id,
                        bucket_key,
                        card_rect: card_hit.rect,
                        lane_rect: lane_hit.rect,
                        footer_rect,
                        seed_value: seed_value.as_ref(),
                        op_hover,
                    }),
                    Some(cursor),
                    self.doc_rev,
                    camera_key,
                ) {
                    cx.notify();
                }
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
            if self.database_hover.store(
                Some(block_id),
                (!is_editing).then_some(HoverTargetRef::KanbanLane {
                    column_id,
                    bucket_key,
                    lane_rect: lane_hit.rect,
                    footer_rect,
                    seed_value: seed_value.as_ref(),
                    op_hover,
                }),
                Some(cursor),
                self.doc_rev,
                camera_key,
            ) {
                cx.notify();
            }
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
        if self.database_hover.store(
            Some(block_id),
            None,
            fallback_cursor,
            self.doc_rev,
            camera_key,
        ) {
            cx.notify();
        }
    }
}

/// The first Table row band in visual order whose box holds block-local `ly` and spans `lx`
/// (with the left grip gutter) and the scrolled `sx`. The bands are the ones that
/// [`collect_table_row_rects`] builds: one pass merges the cells of each band in place and
/// allocates nothing. Cells out of visual order take the allocating path of that function.
fn table_row_at(
    hits: &[DatabaseAuthoringHit],
    lx: f32,
    sx: f32,
    ly: f32,
) -> Option<(&str, FlowRect)> {
    let holds = |band: &FlowRect| {
        ly >= band.y && ly <= band.bottom() && lx >= band.x - GRIP_GUTTER_W && sx <= band.right()
    };
    let unordered = || {
        collect_table_row_rects(hits)
            .into_iter()
            .find(|(_, band)| holds(band))
    };
    let mut has_columns = false;
    let mut found = None;
    let mut earlier_y: Option<f32> = None;
    let mut current: Option<(&str, FlowRect)> = None;
    for hit in hits {
        let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &hit.kind else {
            has_columns |= matches!(hit.kind, DatabaseAuthoringHitKind::OpenColumnMenu { .. });
            continue;
        };
        let rect = hit.rect;
        if let Some((last_id, last)) = &mut current {
            let dy = rect.y - last.y;
            if *last_id == row_id && dy.abs() < 2.0 {
                if dy < 0.0 && earlier_y.is_some_and(|y| rect.y <= y) {
                    return unordered();
                }
                let (left, top) = (last.x.min(rect.x), last.y.min(rect.y));
                let right = last.right().max(rect.right());
                let bottom = last.bottom().max(rect.bottom());
                *last = FlowRect::new(left, top, right - left, bottom - top);
                continue;
            }
            // A band never changes again once a band 2 px or more below it starts.
            if dy < 2.0 || dy.is_nan() {
                return unordered();
            }
            if found.is_none() && holds(last) {
                found = Some((*last_id, *last));
            }
            earlier_y = Some(last.y);
        }
        current = Some((row_id.as_str(), rect));
    }
    if !has_columns {
        return None;
    }
    found.or(current.filter(|(_, band)| holds(band)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(x: f32) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect: FlowRect::new(x, 0.0, 200.0, 40.0),
            kind: DatabaseAuthoringHitKind::OpenColumnMenu {
                column_id: format!("c{x}"),
            },
            scrolls_x: true,
        }
    }

    fn cell(row: &str, x: f32, y: f32, h: f32) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect: FlowRect::new(x, y, 200.0, h),
            kind: DatabaseAuthoringHitKind::EditCell {
                row_id: row.into(),
                column_id: format!("c{x}"),
                col_type: if x == 0.0 { "title" } else { "text" }.into(),
            },
            scrolls_x: true,
        }
    }

    /// Three 200 px columns. Row `r1` wraps its title to 80 px beside two 40 px cells.
    fn table() -> Vec<DatabaseAuthoringHit> {
        let mut hits: Vec<_> = [0.0, 200.0, 400.0].into_iter().map(header).collect();
        for (row, y, title_h) in [("r0", 40.0, 40.0), ("r1", 80.0, 80.0), ("r2", 160.0, 40.0)] {
            hits.push(cell(row, 0.0, y, title_h));
            hits.push(cell(row, 200.0, y, 40.0));
            hits.push(cell(row, 400.0, y + 0.5, 40.0));
        }
        hits
    }

    #[test]
    fn table_row_at_matches_collected_row_bands_with_horizontal_scroll() {
        let ordered = table();
        let mut reversed = ordered.clone();
        reversed[3..].reverse();
        let mut grouped = ordered.clone();
        grouped.push(cell("r0", 0.0, 220.0, 40.0));
        grouped.push(cell("r0", 200.0, 219.0, 40.0));
        let mut crossed = ordered.clone();
        crossed.push(cell("r2", 200.0, 120.0, 40.0));
        let mut no_columns = ordered.clone();
        no_columns.drain(..3);
        let sets = [ordered, reversed, grouped, crossed, no_columns];
        for (set, hits) in sets.iter().enumerate() {
            for scroll_x in [0.0, 150.0] {
                for lx in (-60..660).step_by(7).map(|x| x as f32) {
                    for ly in (0..280).step_by(3).map(|y| y as f32 + 0.5) {
                        let sx = lx + scroll_x;
                        let want = collect_table_row_rects(hits).into_iter().find(|(_, r)| {
                            ly >= r.y
                                && ly <= r.bottom()
                                && lx >= r.x - GRIP_GUTTER_W
                                && sx <= r.right()
                        });
                        assert_eq!(
                            table_row_at(hits, lx, sx, ly),
                            want,
                            "set {set} scroll {scroll_x} at ({lx}, {ly})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn table_row_at_spans_grip_gutter_scrolled_columns_and_short_cells_of_wrapped_rows() {
        let hits = table();
        let r0 = Some(("r0", FlowRect::new(0.0, 40.0, 600.0, 40.5)));
        let r1 = Some(("r1", FlowRect::new(0.0, 80.0, 600.0, 80.0)));
        // (lx, scroll_x, ly, row): the grip gutter left of the first cell while the grid scrolls,
        // the last column while the grid scrolls, and below the short cells of a wrapped row.
        let cases = [
            (2.0 - GRIP_GUTTER_W, 150.0, 60.0, r0),
            (430.0, 150.0, 60.0, r0),
            (300.0, 0.0, 140.0, r1),
            (500.0, 0.0, 150.0, r1),
            (500.0, 150.0, 150.0, None),
        ];
        for (lx, scroll_x, ly, want) in cases {
            assert_eq!(
                table_row_at(&hits, lx, lx + scroll_x, ly),
                want,
                "({lx}, {ly}) scroll {scroll_x}"
            );
        }
    }
}
