//! Pointer-to-hover resolution for `affine:database` blocks and open database popovers.
//!
//! The resolver borrows every string of the hover target from the hit caches and copies one
//! only when the stored hover changes.

mod table;
mod views;

use blocksuite_editor::database::{
    DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, database_authoring_hit_cursor,
    database_hit_cursor,
};
use ui::{Context, CursorStyle, Window};

use crate::{PlaygroundMode, PlaygroundView};

use super::{
    CardOpHover, GRIP_GUTTER_W, HoverTargetRef, KanbanLaneOpHover, RowOpHover,
    calendar_day_new_row_rect, collect_table_row_rects, kanban_card_ops_rects, link_cell_edit_rect,
    table_gutter_x, table_row_ops_rects,
};

#[derive(Clone, Copy)]
struct HoverBlockCtx<'a> {
    block_id: &'a str,
    lx: f32,
    sx: f32,
    ly: f32,
    in_scroll_area: bool,
    readonly: bool,
    hover_revs: (u64, u64, u64),
    camera_key: Option<(u32, u32, u32)>,
}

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
        } else {
            self.sync_page_layout_for_hover(window, cx);
        }
        let Some(target) = self.active_overlay_target_with_bounds() else {
            self.clear_database_hover(cx);
            return;
        };
        let layout = target.layout;
        let transform = target.transform;
        let content_bounds = target.content_bounds;
        let camera_key = self.current_database_hover_camera_key();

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
                        database_authoring_hit_cursor(
                            &hit.kind,
                            self.is_database_block_write_readonly(&pop_block),
                        ),
                    )
                }
                PopoverTarget::Input => (HoverTargetRef::PopoverBackground, CursorStyle::IBeam),
                PopoverTarget::Background => {
                    (HoverTargetRef::PopoverBackground, CursorStyle::Arrow)
                }
            };
            let hover_revs = self.current_database_hover_revs();
            if self.database_hover.store(
                Some(pop_block.as_str()),
                Some(target),
                Some(cursor),
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }
        let hover_revs = self.current_database_hover_revs();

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
            let (wx, wy) = (f32::from(world_pt.x), f32::from(world_pt.y));
            if self
                .edgeless
                .authoring
                .is_occluded_above(slot, wx, wy, self.edgeless.camera.zoom)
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
        let readonly = self.is_database_block_write_readonly(block_id);
        let lx = world_x - block.x;
        let ly = world_y - block.y;
        let code_scroll = block.body.code_scroll;
        let scroll_x = self.database_block_scroll_x(block_id, code_scroll);
        let sx = lx + scroll_x;
        let in_scroll_area = code_scroll.is_none_or(|cs| cs.area.contains(lx, ly));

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
            if let DatabaseHitKind::ToggleGroup { group_key } = &hit.kind {
                let tx = if hit.scrolls_x { sx } else { lx };
                let (add_r, menu_r) = blocksuite_editor::database::group_header_ops_rects(
                    hit.rect,
                    window.layout_direction().is_rtl(),
                );
                let is_editing = self.database_input.is_some();
                let op_hover = if !readonly && !is_editing && add_r.contains(tx, ly) {
                    Some(KanbanLaneOpHover::AddStart)
                } else if !readonly && !is_editing && menu_r.contains(tx, ly) {
                    Some(KanbanLaneOpHover::Menu)
                } else {
                    None
                };
                if self.database_hover.store(
                    Some(block_id),
                    Some(HoverTargetRef::TableGroup {
                        bucket_key: group_key.as_str(),
                        group_rect: hit.rect,
                        op_hover,
                    }),
                    Some(CursorStyle::PointingHand),
                    hover_revs,
                    camera_key,
                ) {
                    cx.notify();
                }
                return;
            }
            let radius = match hit.kind {
                DatabaseHitKind::CalendarPrevMonth
                | DatabaseHitKind::CalendarToday
                | DatabaseHitKind::CalendarNextMonth => 6.0,
                DatabaseHitKind::AddRow => 0.0,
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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        // 3. Table column resize handle takes precedence over `+` AddColumn on their 4 px border overlap.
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
                hover_revs,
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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        // 4. Table column header hover.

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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return;
        }

        let ctx = HoverBlockCtx {
            block_id,
            lx,
            sx,
            ly,
            in_scroll_area,
            readonly,
            hover_revs,
            camera_key,
        };

        // 5. Table rows (including left gutter grip, title cell OPEN / … ops, link edit, cell cursors).
        if self.resolve_table_row_hover(ctx, cx) {
            return;
        }

        // 6–8. Calendar hints/events/days and Kanban cards/lanes.
        if self.resolve_calendar_and_kanban_hover(ctx, window, cx) {
            return;
        }

        // Fallback: check any remaining base hit (e.g. mobile readonly OpenRecord).
        let base_hits = self.flow.database_hits(block_id);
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
            hover_revs,
            camera_key,
        ) {
            cx.notify();
        }
    }
}
