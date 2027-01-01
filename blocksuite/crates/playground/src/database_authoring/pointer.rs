//! Desktop pointer move and release handling for active `affine:database` drags (column resize,
//! progress scrub, calendar reschedule and resize, and row, column, and card reorder).

use blocksuite_editor::database::{
    self, CalendarDragState, ColumnResizePreview, DatabaseAuthoringHitKind, ProgressScrubPreview,
};
use ui::{Context, MouseButton, MouseMoveEvent, Window, point, px};

use super::{DatabaseDragState, snapshot_database};
use crate::PlaygroundView;

impl PlaygroundView {
    /// Scroll an open column submenu (`Number Format >` or `Type >`) independently of its parent
    /// column menu without dismissing either card.
    pub(crate) fn scroll_database_submenu(
        &mut self,
        dy: f32,
        max_scroll: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        if dy == 0.0 || max_scroll <= 0.0 {
            return false;
        }
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let auth = self.flow.database_state.authoring_mut(&block_id);
        if auth.column_menu.is_none() {
            return false;
        }
        let mut axis =
            blocksuite_editor::scroll::ScrollAxis::new(auth.column_submenu_scroll_y, max_scroll);
        if axis.apply(dy) {
            auth.column_submenu_scroll_y = axis.offset;
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn scroll_database_panel(
        &mut self,
        dy: f32,
        height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let state = self.flow.database_state.state_for(&block_id);
        if state.more_views_open {
            let snap = self.snapshot.clone();
            let Some(db) = snap
                .as_deref()
                .and_then(|s| snapshot_database(s, &block_id))
            else {
                return false;
            };
            let max = database::more_views_scroll_limit(
                db,
                height,
                !self.is_database_block_write_readonly(&block_id),
            );
            if self
                .flow
                .database_state
                .scroll_more_views(&block_id, dy, max)
            {
                cx.notify();
                return true;
            }
            return false;
        }
        if state.authoring.column_menu.is_none() && state.authoring.toolbar_panel.is_none() {
            return self.scroll_open_select_popover(dy, window, cx);
        }
        let snap = self.snapshot.clone();
        let Some(db) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &block_id))
        else {
            return false;
        };
        let max = if let Some(menu) = &state.authoring.column_menu {
            database::column_menu_scroll_limit(
                db,
                state.active_view_id.as_deref(),
                menu,
                height,
                self.form_factor.is_touch_form_factor(),
            )
        } else if state.authoring.toolbar_panel.is_some() {
            self.flow_layout()
                .and_then(|layout| self.database_popover_overlay(&layout, window))
                .filter(|(bid, _)| bid == &block_id)
                .map(|(_, ov)| ov.toolbar_scroll_limit)
                .unwrap_or_else(|| {
                    database::toolbar_panel_scroll_limit_at(
                        db,
                        &state,
                        height,
                        self.flow.database_state.clock_ms,
                    )
                })
        } else {
            return false;
        };
        let auth = self.flow.database_state.authoring_mut(&block_id);
        let mut axis = blocksuite_editor::scroll::ScrollAxis::new(auth.toolbar_scroll_y, max);
        if axis.apply(dy) {
            auth.toolbar_scroll_y = axis.offset;
            auth.group_submenu = None;
            if let Some(menu) = &mut auth.column_menu {
                menu.type_submenu_open = false;
                auth.number_format_open = false;
                auth.column_submenu_scroll_y = 0.0;
            }
            cx.notify();
            return true;
        }
        false
    }

    /// Continue an active database column resize, progress scrub, or calendar reschedule drag,
    /// or update desktop Calendar day-cell hover (`+` button visibility) when idle.
    pub(crate) fn database_authoring_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pos_x = f32::from(event.position.x);
        let pos_y = f32::from(event.position.y);
        if self
            .database_drag
            .as_ref()
            .is_some_and(|drag| self.is_database_block_write_readonly(drag.block_id()))
        {
            // The view or block turned read-only/locked during the drag: drop it with its previews.
            self.dismiss_all_database_authoring(None, cx);
            self.update_database_hover(Some((pos_x, pos_y)), window, cx);
            return false;
        }
        // Each arm writes the drag back, so a move never copies its strings.
        let Some(mut drag) = self.database_drag.take() else {
            self.update_database_hover(Some((pos_x, pos_y)), window, cx);
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.database_drag = Some(drag);
            return self.database_authoring_mouse_up(window, cx);
        }
        match drag {
            DatabaseDragState::ColumnResize {
                ref block_id,
                ref column_id,
                start_x,
                start_scroll_x,
                start_width,
                min_width,
            } => {
                if let Some((local_x, _)) =
                    self.database_block_local_coords(block_id, pos_x, pos_y, window)
                {
                    let is_rtl = window.layout_direction().is_rtl();
                    let delta = if is_rtl {
                        start_x - local_x
                    } else {
                        local_x - start_x
                    };
                    let next_w = (start_width + delta).max(min_width).round() as i32;
                    if is_rtl && let Some(start_scroll) = start_scroll_x {
                        // Clamp at 0.0 (symmetric with LTR clamping at `max_scroll` when narrowing
                        // a column while scrolled to the far end of an overflow container).
                        let actual_delta = next_w as f32 - start_width;
                        self.overlays
                            .set_code_scroll_x(block_id, (start_scroll + actual_delta).max(0.0));
                    }
                    match &mut self
                        .flow
                        .database_state
                        .authoring_mut(block_id)
                        .column_resize
                    {
                        Some(preview) if preview.column_id == *column_id => {
                            preview.preview_width_px = next_w;
                        }
                        slot => {
                            *slot = Some(ColumnResizePreview {
                                column_id: column_id.clone(),
                                preview_width_px: next_w,
                            });
                        }
                    }
                    cx.notify();
                }
                self.database_drag = Some(drag);
                true
            }
            DatabaseDragState::ProgressScrub {
                ref block_id,
                ref row_id,
                ref column_id,
                bar_x,
                bar_w,
                press_x,
                scrolls_x,
            } => {
                if let Some((local_x, _)) =
                    self.database_block_local_coords(block_id, pos_x, pos_y, window)
                {
                    let scroll_x = if scrolls_x {
                        let code_scroll = self.active_overlay_target().and_then(|(_, l, _)| {
                            l.block(block_id).and_then(|b| b.body.code_scroll)
                        });
                        self.database_block_scroll_x(block_id, code_scroll)
                    } else {
                        0.0
                    };
                    let x = if self.database_record_sheet.is_some() {
                        pos_x
                    } else {
                        local_x + scroll_x
                    };
                    let value = database::progress_from_bar_x(x, bar_x, bar_w);
                    match &mut self
                        .flow
                        .database_state
                        .authoring_mut(block_id)
                        .progress_preview
                    {
                        Some(preview)
                            if preview.row_id == *row_id && preview.column_id == *column_id =>
                        {
                            preview.value = value;
                            cx.notify();
                        }
                        _ if (x - press_x).abs() < 4.0 => {}
                        slot => {
                            *slot = Some(ProgressScrubPreview {
                                row_id: row_id.clone(),
                                column_id: column_id.clone(),
                                value,
                            });
                            cx.notify();
                        }
                    }
                }
                self.database_drag = Some(drag);
                true
            }
            DatabaseDragState::CalendarReschedule {
                ref block_id,
                ref row_id,
                origin_day,
                ref mut target_day,
                grab_day_offset,
                ref mut pointer_screen,
                start_screen,
                ref mut promoted,
                ..
            } => {
                if !*promoted && (pos_x - start_screen.0).hypot(pos_y - start_screen.1) < 4.0 {
                    *pointer_screen = (pos_x, pos_y);
                    self.database_drag = Some(drag);
                    return false;
                }
                if !*promoted {
                    self.finish_inline_targets(
                        crate::overlays::InlineTargetEnd::DiscardPreedit,
                        Some(window),
                        Some(cx),
                    );
                    self.flow
                        .database_state
                        .authoring_mut(block_id)
                        .dismiss_popovers();
                }
                let Some((local_x, local_y)) =
                    self.database_block_local_coords(block_id, pos_x, pos_y, window)
                else {
                    self.database_drag = Some(drag);
                    return true;
                };
                let hovered_day =
                    self.flow
                        .database_authoring_hits(block_id)
                        .iter()
                        .find_map(|h| match h.kind {
                            DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                                if h.rect.contains(local_x, local_y) =>
                            {
                                Some(day_index)
                            }
                            _ => None,
                        });
                let next_day = hovered_day.map_or(*target_day, |day| day - grab_day_offset);
                if !*promoted || next_day != *target_day {
                    let auth = self.flow.database_state.authoring_mut(block_id);
                    auth.calendar_resize_end = None;
                    auth.calendar_drag = Some(CalendarDragState {
                        row_id: row_id.clone(),
                        origin_day,
                        target_day: next_day,
                    });
                }
                *target_day = next_day;
                *pointer_screen = (pos_x, pos_y);
                *promoted = true;
                self.database_drag = Some(drag);
                cx.notify();
                true
            }
            drag @ DatabaseDragState::KanbanMoveCard { .. } => {
                self.update_kanban_card_drag(drag, pos_x, pos_y, window, cx)
            }
            DatabaseDragState::KanbanLane(drag) => {
                self.update_kanban_lane_drag(drag, pos_x, pos_y, window, cx)
            }
            DatabaseDragState::GroupSettingReorder {
                ref mut target_index,
                partition_start,
                partition_end,
                start_y,
                ref mut promoted,
                ref row_rects,
                ..
            } => {
                if !*promoted && (pos_y - start_y).abs() < 4.0 {
                    self.database_drag = Some(drag);
                    return true;
                }
                *promoted = true;
                let next = row_rects
                    .iter()
                    .find_map(|&(idx, r)| (pos_y < r.bottom()).then_some(idx))
                    .or_else(|| row_rects.last().map(|&(idx, _)| idx))
                    .unwrap_or(*target_index)
                    .clamp(partition_start, partition_end);
                if *target_index != next {
                    *target_index = next;
                }
                self.database_drag = Some(drag);
                cx.notify();
                true
            }
            drag @ DatabaseDragState::TableRowReorder { .. } => {
                self.update_table_row_drag(drag, pos_x, pos_y, window, cx)
            }
            drag @ DatabaseDragState::CalendarResize { .. } => {
                self.update_calendar_resize_drag(drag, pos_x, pos_y, window, cx)
            }
            drag @ DatabaseDragState::TableColumnReorder { .. } => {
                self.update_table_column_drag(drag, pos_x, pos_y, window, cx)
            }
            DatabaseDragState::TableArea(drag) => {
                self.update_table_area_drag(drag, pos_x, pos_y, window, cx)
            }
        }
    }

    /// Commit any active database drag on pointer release in a single CRDT undo step.
    pub(crate) fn database_authoring_mouse_up(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.database_drag.take() else {
            return false;
        };
        if self.is_database_block_write_readonly(drag.block_id()) {
            if let DatabaseDragState::ColumnResize {
                block_id,
                start_scroll_x: Some(sx),
                ..
            } = drag
            {
                self.overlays.set_code_scroll_x(&block_id, sx);
            }
            self.dismiss_all_database_authoring(None, cx);
            return false;
        }
        let now_ms = self.now_ms(cx) as u64;
        match drag {
            DatabaseDragState::ColumnResize {
                block_id,
                column_id,
                ..
            } => self.commit_column_resize_drag(block_id, column_id, now_ms, cx),
            DatabaseDragState::ProgressScrub { block_id, .. } => {
                self.commit_progress_scrub_drag(block_id, now_ms, cx)
            }
            drag @ DatabaseDragState::CalendarReschedule { .. } => {
                self.commit_calendar_reschedule_drag(drag, now_ms, window, cx)
            }
            drag @ DatabaseDragState::KanbanMoveCard { .. } => {
                self.commit_kanban_card_drag(drag, now_ms, window, cx)
            }
            DatabaseDragState::KanbanLane(drag) => self.commit_kanban_lane_drag(drag, now_ms, cx),
            DatabaseDragState::GroupSettingReorder {
                block_id,
                group_key,
                from_index,
                target_index,
                promoted,
                ..
            } => {
                if !promoted || target_index == from_index {
                    cx.notify();
                    return true;
                }
                let snap = self.snapshot.clone();
                let Some(db_data) = snap
                    .as_deref()
                    .and_then(|s| snapshot_database(s, &block_id))
                else {
                    cx.notify();
                    return true;
                };
                let offset_at = self.utc_offset_resolver();
                let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                let hit = database::DatabaseAuthoringHit {
                    rect: blocksuite_editor::block_flow::FlowRect::default(),
                    kind: DatabaseAuthoringHitKind::View(
                        database::DatabaseViewAction::ReorderGroup {
                            group_key,
                            to_index: target_index,
                        },
                    ),
                    scrolls_x: false,
                };
                let outcome = {
                    let Some(page) = self
                        .page_id
                        .as_deref()
                        .and_then(|id| self.state.workspace.page_mut(id))
                    else {
                        cx.notify();
                        return true;
                    };
                    let _ = page.stop_capturing();
                    let res = database::handle_authoring_hit(
                        page,
                        &mut self.flow.database_state,
                        &block_id,
                        db_data,
                        &hit,
                        &offset_at,
                        &self.page_titles,
                        now_ms,
                    );
                    let _ = page.stop_capturing();
                    res
                };
                if let Ok(res) = outcome
                    && res.doc_mutated
                {
                    self.sync_after_database_mutation(before_sv, cx);
                } else {
                    cx.notify();
                }
                true
            }
            drag @ DatabaseDragState::TableRowReorder { .. } => {
                self.commit_table_row_drag(drag, now_ms, cx)
            }
            drag @ DatabaseDragState::CalendarResize { .. } => {
                self.commit_calendar_resize_drag(drag, now_ms, cx)
            }
            drag @ DatabaseDragState::TableColumnReorder { .. } => {
                self.commit_table_column_drag(drag, now_ms, window, cx)
            }
            DatabaseDragState::TableArea(drag) => {
                self.commit_table_area_drag(drag, now_ms, window, cx)
            }
        }
    }

    /// Hit-test any open screen-space database popover at `(screen_x, screen_y)`.
    /// Returns `true` when the popover consumed the pointer event.
    pub(crate) fn try_click_database_popover(
        &mut self,
        screen_x: f32,
        screen_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, layout, _)) = self.active_overlay_target() else {
            return false;
        };
        let Some((block_id, overlay)) = self.database_popover_overlay(&layout, window) else {
            return false;
        };
        let Some(target) = overlay.target_at(screen_x, screen_y) else {
            return false;
        };
        let input = match target {
            database::PopoverTarget::Input => true,
            database::PopoverTarget::Item(i) => matches!(
                overlay.hits[i].kind,
                database::DatabaseAuthoringHitKind::ColumnMenuRenameInput
            ),
            database::PopoverTarget::Background => false,
        };
        if input {
            let auth = self.flow.database_state.authoring_mut(&block_id);
            if auth.option_menu.is_some() && auth.option_menu_active_index.is_some() {
                auth.option_menu_active_index = None;
                cx.notify();
            }
            if self
                .flow
                .database_state
                .state_for(&block_id)
                .authoring
                .database_menu
                .as_ref()
                .is_some_and(|menu| !menu.title_focused)
            {
                let has_text = self
                    .database_data(&block_id)
                    .is_some_and(|db| !db.title.plain.is_empty());
                if let Some(menu) = self
                    .flow
                    .database_state
                    .authoring_mut(&block_id)
                    .database_menu
                    .as_mut()
                {
                    menu.title_focused = true;
                    menu.title_has_text = has_text;
                }
                self.sync_database_authoring_input(Some(window), cx);
            }
            if let Some(off) = self.database_inline_character_index_for_point(
                point(px(screen_x), px(screen_y)),
                window,
            ) {
                let _ = self.database_authoring_input_edit(window, cx, |a| {
                    a.input.select(off..off);
                    None
                });
                self.editor_focus.focus(window, cx);
                return true;
            }
        }

        let database::PopoverTarget::Item(index) = target else {
            // Click landed on non-button background inside the popover: keep popover open.
            self.editor_focus.focus(window, cx);
            return true;
        };

        let hit = &overlay.hits[index];
        if let DatabaseAuthoringHitKind::View(database::DatabaseViewAction::DragGroupRow {
            group_key,
            index: from_index,
            partition_start,
            partition_end,
        }) = &hit.kind
        {
            if self.is_database_block_write_readonly(&block_id) {
                self.flow
                    .database_state
                    .authoring_mut(&block_id)
                    .dismiss_popovers();
                self.clear_database_hover(cx);
                cx.notify();
                return true;
            }
            let mut row_rects: Vec<(usize, blocksuite_editor::block_flow::FlowRect)> = overlay
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::View(
                        database::DatabaseViewAction::DragGroupRow { index, .. },
                    ) => Some((*index, h.rect)),
                    _ => None,
                })
                .collect();
            row_rects.sort_by_key(|(idx, _)| *idx);
            self.database_drag = Some(DatabaseDragState::GroupSettingReorder {
                block_id,
                group_key: group_key.clone(),
                from_index: *from_index,
                target_index: *from_index,
                partition_start: *partition_start,
                partition_end: *partition_end,
                start_y: screen_y,
                promoted: false,
                row_rects,
            });
            self.editor_focus.focus(window, cx);
            return true;
        }
        if matches!(
            hit.kind,
            DatabaseAuthoringHitKind::ViewMenu(
                database::ViewMenuAction::MoveLeft
                    | database::ViewMenuAction::MoveRight
                    | database::ViewMenuAction::Duplicate
            ) | DatabaseAuthoringHitKind::SelectToggleOption { .. }
                | DatabaseAuthoringHitKind::SelectCreateOption { .. }
                | DatabaseAuthoringHitKind::SelectOptionMenu { .. }
        ) {
            let _ = self.database_authoring_input_edit(window, cx, |a| a.input.unmark());
        } else if matches!(
            hit.kind,
            DatabaseAuthoringHitKind::SelectSaveOption { .. }
                | DatabaseAuthoringHitKind::SelectDeleteOption { .. }
        ) {
            let _ = self.database_authoring_input_edit(window, cx, |a| {
                a.input.cancel_preedit();
                None
            });
        }
        if let database::DatabaseAuthoringHitKind::SwitchView { view_id } = &hit.kind {
            self.set_database_active_view(&block_id, view_id, cx);
            self.editor_focus.focus(window, cx);
            return true;
        }
        if matches!(
            hit.kind,
            DatabaseAuthoringHitKind::OpenRowPeek { .. }
                | DatabaseAuthoringHitKind::View(
                    database::DatabaseViewAction::CopyDatabaseLink
                        | database::DatabaseViewAction::CopyDatabase
                        | database::DatabaseViewAction::DeleteDatabase
                )
        ) {
            return self.dispatch_database_authoring_hit(
                &block_id,
                hit,
                screen_x,
                Some(window),
                cx,
            );
        }

        if matches!(hit.kind, DatabaseAuthoringHitKind::RowMenuDeleteRows) {
            // `Delete` on the row selection deletes its shown rows in one undo step.
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            if !self.is_database_block_write_readonly(&block_id) {
                self.dispatch_database_navigation(
                    &block_id,
                    database::DatabaseNavKey::Delete,
                    window,
                    cx,
                );
            }
            self.clear_database_hover(cx);
            self.editor_focus.focus(window, cx);
            return true;
        }
        if matches!(hit.kind, DatabaseAuthoringHitKind::RowMenuCopyRows) {
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            self.copy_database_row_selection(&block_id, cx);
            self.clear_database_hover(cx);
            self.editor_focus.focus(window, cx);
            cx.notify();
            return true;
        }

        if let DatabaseAuthoringHitKind::RowMenuMoveToGroup {
            row_id,
            origin_bucket_key,
            target_bucket_key,
            before_row_id,
        } = &hit.kind
        {
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            if !self.is_database_block_write_readonly(&block_id) {
                let now_ms = self.now_ms(cx) as u64;
                let (before_sv, mutated) = self.commit_grouped_database_row_move(
                    &block_id,
                    row_id,
                    origin_bucket_key,
                    target_bucket_key,
                    before_row_id.as_deref(),
                    now_ms,
                );
                if mutated {
                    self.sync_after_database_mutation(before_sv, cx);
                }
            }
            self.clear_database_hover(cx);
            self.editor_focus.focus(window, cx);
            cx.notify();
            return true;
        }

        if self.is_database_block_write_readonly(&block_id) {
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            self.clear_database_hover(cx);
            self.editor_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        let snap = self.snapshot.clone();
        let Some(db_data) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &block_id))
        else {
            return true;
        };
        let keep_capturing = matches!(
            hit.kind,
            database::DatabaseAuthoringHitKind::KanbanLaneMenuAddCard { .. }
                | database::DatabaseAuthoringHitKind::RowMenuInsertAbove { .. }
                | database::DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }
        );
        let before_sel = keep_capturing.then(|| self.selection_snapshot()).flatten();
        let now_ms = self.now_ms(cx) as u64;
        let offset_at = self.utc_offset_resolver();
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let outcome = {
            let Some(page) = self
                .page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page_mut(id))
            else {
                return true;
            };
            let _ = page.stop_capturing();
            let res = database::handle_authoring_hit(
                page,
                &mut self.flow.database_state,
                &block_id,
                &db_data,
                hit,
                &offset_at,
                &self.page_titles,
                now_ms,
            );
            if keep_capturing {
                if let (Ok(r), Some(before)) = (&res, before_sel)
                    && r.doc_mutated
                {
                    let _ = page.set_undo_selection_snapshot(before);
                }
            } else {
                let _ = page.stop_capturing();
            }
            res
        };
        if let Ok(res) = outcome
            && res.handled
        {
            if matches!(
                hit.kind,
                DatabaseAuthoringHitKind::View(database::DatabaseViewAction::ClearSearch)
            ) {
                self.clear_database_search_hover(cx);
            }
            if self.database_block_has_popover(&block_id) {
                self.overlays.hide_hover();
            }
            self.editor_focus.focus(window, cx);
            if res.doc_mutated {
                self.sync_after_database_mutation(before_sv, cx);
            } else {
                cx.notify();
            }
            self.sync_database_authoring_input(Some(window), cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        HOME_PAGE_ID, PlaygroundTheme,
        database_authoring::{
            tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
            tests_view_controls::Fixture,
        },
        room_client::DocState,
    };

    #[derive(Clone, Copy, Debug)]
    enum Interrupt {
        SetDocument,
        SwitchPage,
        HostReadonly,
        ReadonlyFlag,
    }

    #[test]
    fn kanban_lane_drag_writes_nothing_after_document_page_or_readonly_change() {
        const GHOST: &str = "overlay.kanban_lane_drag_ghost";
        for interrupt in [
            Interrupt::SetDocument,
            Interrupt::SwitchPage,
            Interrupt::HostReadonly,
            Interrupt::ReadonlyFlag,
        ] {
            let f = Fixture::open(PlaygroundTheme::Light);
            f.switch_view("v-kanban");
            let db = f.db.clone();
            let header = |key: &str| {
                f.update(|v, w, _| {
                    let rect = v.kanban_lane_header(&db, key).unwrap();
                    let screen = v
                        .database_clipped_local_rect_to_screen(&db, rect, true, w)
                        .unwrap();
                    (screen.x + 24.0, screen.y + 14.0)
                })
            };
            let encode = |page_id: &str| {
                f.update(|v, _, _| {
                    v.state
                        .workspace
                        .page(page_id)
                        .unwrap()
                        .encode_update_v1()
                        .unwrap()
                })
            };
            let (sx, sy) = header("opt-doing");
            let (ex, ey) = header("opt-todo");
            mouse_down(&f.hw, sx, sy);
            mouse_move(&f.hw, ex, ey, true);
            f.tick();
            f.update(|v, w, _| {
                assert!(v.database_drag.is_some(), "{interrupt:?}");
                assert!(
                    w.frame_snapshot().elements.contains_key(GHOST),
                    "{interrupt:?}"
                );
            });
            let home = encode(HOME_PAGE_ID);
            let shown_page = f.update(|v, _, cx| {
                match interrupt {
                    Interrupt::SetDocument => {
                        let mut doc = DocState::new("db-view-controls-copy", 92).unwrap();
                        doc.workspace.initialize_meta().unwrap();
                        doc.workspace.create_page(HOME_PAGE_ID, "Copy", 1).unwrap();
                        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                        page.apply_remote_update_v1(&home).unwrap();
                        v.set_document(doc, cx);
                    }
                    Interrupt::SwitchPage => {
                        v.state
                            .workspace
                            .create_page("page-copy", "Copy", 1)
                            .unwrap();
                        let page = v.state.workspace.ensure_page("page-copy").unwrap();
                        page.apply_remote_update_v1(&home).unwrap();
                        v.switch_active_page("page-copy", None, false, cx);
                    }
                    Interrupt::HostReadonly => v.set_readonly_immediate(true, cx),
                    Interrupt::ReadonlyFlag => v.database_readonly = true,
                }
                v.page_id.clone().unwrap()
            });
            if !matches!(interrupt, Interrupt::ReadonlyFlag) {
                f.update(|v, w, _| {
                    assert!(v.database_drag.is_none(), "{interrupt:?}");
                    assert!(
                        !w.frame_snapshot().elements.contains_key(GHOST),
                        "{interrupt:?}"
                    );
                });
            }
            let shown = encode(&shown_page);
            mouse_move(&f.hw, ex + 8.0, ey, true);
            f.tick();
            f.update(|v, w, cx| {
                assert!(v.database_drag.is_none(), "{interrupt:?}");
                assert!(
                    !w.frame_snapshot().elements.contains_key(GHOST),
                    "{interrupt:?}"
                );
                match interrupt {
                    Interrupt::HostReadonly => v.set_readonly_immediate(false, cx),
                    Interrupt::ReadonlyFlag => v.database_readonly = false,
                    Interrupt::SetDocument | Interrupt::SwitchPage => {}
                }
            });
            mouse_move(&f.hw, ex, ey, true);
            mouse_up(&f.hw, ex, ey);
            f.tick();
            assert_eq!(encode(&shown_page), shown, "{interrupt:?}");
            if matches!(interrupt, Interrupt::SwitchPage) {
                assert_eq!(encode(HOME_PAGE_ID), home, "{interrupt:?}");
            }
        }
    }

    #[test]
    fn group_settings_drag_reorder_reopen_undo_and_date_scroll_bottom() {
        use blocksuite_editor::database::{
            ActiveToolbarPanel, DatabaseAuthoringHitKind as Hit, DatabaseViewAction,
            GroupSettingSubmenu,
        };

        let f = Fixture::open(PlaygroundTheme::Light);
        let block_id = f.db.clone();

        // 1. Open Kanban view -> GroupSettings, drag first manual group across rows, reopen & undo.
        f.update(|v, _, cx| {
            let db = v.database_data(&block_id).unwrap();
            let kanban_id = db
                .views
                .iter()
                .find(|vw| vw.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
                .unwrap()
                .id
                .clone();
            v.set_database_active_view(&block_id, &kanban_id, cx);
            let auth = v.flow.database_state.authoring_mut(&block_id);
            auth.toolbar_panel = Some(ActiveToolbarPanel::GroupSettings);
            cx.notify();
        });
        f.tick();

        let (drag_rows, first_key) = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let mut rows: Vec<(usize, String, blocksuite_editor::block_flow::FlowRect)> = ov
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    Hit::View(DatabaseViewAction::DragGroupRow {
                        group_key, index, ..
                    }) => Some((*index, group_key.clone(), h.rect)),
                    _ => None,
                })
                .collect();
            rows.sort_by_key(|(idx, _, _)| *idx);
            let first = rows[0].1.clone();
            (rows, first)
        });
        assert!(drag_rows.len() >= 2, "expected multiple draggable groups");
        let start = drag_rows[0].2;
        let dest = drag_rows.last().unwrap().2;
        let x = start.x + 12.0;
        mouse_down(&f.hw, x, start.y + start.h * 0.5);
        mouse_move(&f.hw, x, dest.y + dest.h * 0.5, true);
        f.tick();
        mouse_up(&f.hw, x, dest.y + dest.h * 0.5);
        f.tick();

        // Verify persisted after closing & reopening GroupSettings.
        f.update(|v, _, cx| {
            let auth = v.flow.database_state.authoring_mut(&block_id);
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::GroupSettings);
            cx.notify();
        });
        f.tick();
        let after_order: Vec<String> = f.update(|v, _, _| {
            let db = v.database_data(&block_id).unwrap();
            let kanban = db
                .views
                .iter()
                .find(|vw| vw.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
                .unwrap();
            kanban
                .group_properties
                .iter()
                .map(|g| g.key.clone())
                .collect()
        });
        assert_eq!(
            after_order.last().map(String::as_str),
            Some(first_key.as_str())
        );

        // Undo reverts the single-step drag reorder.
        f.update(|v, _, cx| {
            if let Some(page) = v
                .page_id
                .as_deref()
                .and_then(|id| v.state.workspace.page_mut(id))
            {
                let _ = page.undo();
            }
            v.sync_after_database_mutation(None, cx);
        });
        let undone_order: Vec<String> = f.update(|v, _, _| {
            let db = v.database_data(&block_id).unwrap();
            let kanban = db
                .views
                .iter()
                .find(|vw| vw.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
                .unwrap();
            kanban
                .group_properties
                .iter()
                .map(|g| g.key.clone())
                .collect()
        });
        assert_ne!(undone_order, after_order);

        // 2. Date column in Table with many day groups at non-UTC (+9h): scroll to bottom,
        //    submenu aligns to DateBy row, wheel closes submenu, and Remove grouping is clickable.
        let base_ms: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z
        f.update(|v, _, cx| {
            v.flow.database_state.clock_ms = base_ms;
            v.calendar_clock = Some(std::rc::Rc::new(move || (base_ms, 9 * 60)));
            let table_id = v.database_data(&block_id).unwrap().views[0].id.clone();
            v.set_database_active_view(&block_id, &table_id, cx);
            let page = v
                .page_id
                .as_deref()
                .and_then(|id| v.state.workspace.page_mut(id))
                .unwrap();
            page.add_database_column(
                &block_id,
                None,
                blocksuite_playground_doc::schema::DatabaseColumnSpec {
                    id: "due_r2".into(),
                    column_type: "date".into(),
                    name: "Due R2".into(),
                    data: serde_json::json!({}),
                },
                None,
                200,
            )
            .unwrap();
            for i in 0..12 {
                page.add_database_row_with_cells(
                    &block_id,
                    &format!("day-r2-{i}"),
                    &format!("Day {i}"),
                    vec![(
                        "due_r2".into(),
                        blocksuite_playground_doc::schema::DatabaseCellSpec::Integer(
                            base_ms + i * 86_400_000,
                        ),
                    )],
                    210 + i as u64,
                )
                .unwrap();
            }
            page.set_database_view_group_by(
                &block_id,
                &table_id,
                Some(blocksuite_playground_doc::read::DatabaseGroupBy {
                    kind: "groupBy".into(),
                    column_id: "due_r2".into(),
                    name: "date-day".into(),
                    sort: Some("asc".into()),
                    hide_empty: Some(false),
                }),
                300,
            )
            .unwrap();
            v.sync_after_database_mutation(None, cx);
            let auth = v.flow.database_state.authoring_mut(&block_id);
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::GroupSettings);
            auth.group_submenu = Some(GroupSettingSubmenu::DateBy);
            cx.notify();
        });
        f.tick();

        // Check DateBy submenu Y aligns with DateBy trigger row & scroll limit > 0.
        let (panel_h, max_scroll) = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let trigger_y = ov
                .hits
                .iter()
                .find_map(|h| match h.kind {
                    Hit::View(DatabaseViewAction::ToggleGroupSubmenu {
                        submenu: GroupSettingSubmenu::DateBy,
                    }) => Some(h.rect.y),
                    _ => None,
                })
                .unwrap();
            let sub = ov.submenu_bounds.unwrap();
            assert!(
                (sub.y - trigger_y).abs() <= 2.0,
                "submenu y={} should align with DateBy trigger y={}",
                sub.y,
                trigger_y
            );
            assert!(ov.toolbar_scroll_limit > 0.0);
            (ov.bounds.h, ov.toolbar_scroll_limit)
        });

        // Scroll to bottom -> closes group_submenu and brings Remove grouping into view.
        f.update(|v, w, cx| {
            assert!(v.scroll_database_panel(-(max_scroll + 200.0), panel_h, w, cx));
            assert_eq!(
                v.flow
                    .database_state
                    .state_for(&block_id)
                    .authoring
                    .group_submenu,
                None
            );
        });
        f.tick();

        let remove_pt = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            // Date column must NOT emit DragGroupRow hits.
            assert!(
                !ov.hits
                    .iter()
                    .any(|h| matches!(h.kind, Hit::View(DatabaseViewAction::DragGroupRow { .. }))),
                "date groups must not show drag handles"
            );
            let rm = ov
                .hits
                .iter()
                .find(|h| matches!(h.kind, Hit::ToolbarSetGroupBy { column_id: None }))
                .expect("Remove grouping must be reachable at scroll bottom");
            (rm.rect.x + rm.rect.w * 0.5, rm.rect.y + rm.rect.h * 0.5)
        });
        mouse_down(&f.hw, remove_pt.0, remove_pt.1);
        mouse_up(&f.hw, remove_pt.0, remove_pt.1);
        f.tick();
        f.update(|v, _, _| {
            assert!(
                v.database_data(&block_id).unwrap().views[0]
                    .group_by
                    .is_none()
            );
        });
    }

    #[test]
    fn group_settings_partition_hides_cross_boundary_arrows_and_clamps_drag() {
        use super::DatabaseDragState;
        use blocksuite_editor::database::{
            ActiveToolbarPanel, DatabaseAuthoringHitKind as Hit, DatabaseViewAction,
        };

        let f = Fixture::open(PlaygroundTheme::Light);
        let block_id = f.db.clone();
        let kanban_id = f.update(|v, _, cx| {
            let data = v.database_data(&block_id).unwrap().clone();
            let kanban_id = data
                .views
                .iter()
                .find(|vw| vw.mode == blocksuite_playground_doc::read::DatabaseViewMode::Kanban)
                .expect("kanban view")
                .id
                .clone();
            v.set_database_active_view(&block_id, &kanban_id, cx);
            kanban_id
        });
        f.tick();

        // Hide the first two groups so we have a visible/hidden split (2 visible + 2 hidden).
        let (initial_keys, hidden_pair): (Vec<String>, Vec<String>) = f.update(|v, _, cx| {
            let data = v.database_data(&block_id).unwrap().clone();
            let view = data.views.iter().find(|vw| vw.id == kanban_id).unwrap();
            let (_, _, full) = blocksuite_editor::database::resolve_grouped_view_buckets(
                view,
                &data,
                v.flow.database_state.clock_ms,
                &|_| 0,
                &v.page_titles,
            )
            .unwrap();
            let keys: Vec<String> = full.into_iter().map(|b| b.key).collect();
            assert!(keys.len() >= 4, "need at least 4 groups for dual partition");
            let to_hide = vec![keys[0].clone(), keys[1].clone()];
            let page = v
                .page_id
                .as_deref()
                .and_then(|id| v.state.workspace.page_mut(id))
                .unwrap();
            for k in &to_hide {
                page.set_database_group_hidden(&block_id, &kanban_id, &keys, k, true, 500)
                    .unwrap();
            }
            v.sync_after_database_mutation(None, cx);
            let auth = v.flow.database_state.authoring_mut(&block_id);
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::GroupSettings);
            cx.notify();
            (keys, to_hide)
        });
        f.tick();

        let visible_count = initial_keys.len() - hidden_pair.len();
        let last_visible_idx = visible_count - 1;
        let first_hidden_idx = visible_count;

        // 1. Verify UI arrow hits respect dual-partition boundaries and never cross.
        let (first_vis_rect, last_vis_rect, first_hid_rect, last_hid_rect) = f.update(|v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, ov) = v.database_popover_overlay(&layout, w).unwrap();
            let rows: Vec<(
                String,
                usize,
                usize,
                usize,
                blocksuite_editor::block_flow::FlowRect,
            )> = ov
                .hits
                .iter()
                .filter_map(|h| match &h.kind {
                    Hit::View(DatabaseViewAction::DragGroupRow {
                        group_key,
                        index,
                        partition_start,
                        partition_end,
                    }) => Some((
                        group_key.clone(),
                        *index,
                        *partition_start,
                        *partition_end,
                        h.rect,
                    )),
                    _ => None,
                })
                .collect();
            assert_eq!(rows.len(), initial_keys.len());
            for (key, idx, p_start, p_end, _) in &rows {
                let expected_bounds = if *idx < visible_count {
                    (0, last_visible_idx)
                } else {
                    (first_hidden_idx, rows.len() - 1)
                };
                assert_eq!((*p_start, *p_end), expected_bounds, "partition for {key}");

                let targets: Vec<usize> = ov
                    .hits
                    .iter()
                    .filter_map(|h| match &h.kind {
                        Hit::View(DatabaseViewAction::ReorderGroup {
                            group_key,
                            to_index,
                        }) if group_key == key => Some(*to_index),
                        _ => None,
                    })
                    .collect();
                let mut expected_targets = Vec::new();
                if *idx > *p_start {
                    expected_targets.push(*idx - 1);
                }
                if *idx < *p_end {
                    expected_targets.push(*idx + 1);
                }
                assert_eq!(
                    targets, expected_targets,
                    "arrows for {key} at idx={idx} bounds={expected_bounds:?}"
                );
            }
            (
                rows[0].4,
                rows[last_visible_idx].4,
                rows[first_hidden_idx].4,
                rows[rows.len() - 1].4,
            )
        });

        // 2. Drag last visible row downward across hidden rows -> mid-drag preview clamps to
        //    last_visible_idx and release is a no-op.
        let before_props = f.update(|v, _, _| {
            v.database_data(&block_id)
                .unwrap()
                .views
                .iter()
                .find(|vw| vw.id == kanban_id)
                .unwrap()
                .group_properties
                .clone()
        });
        let drag_x = last_vis_rect.x + 12.0;
        mouse_down(&f.hw, drag_x, last_vis_rect.y + last_vis_rect.h * 0.5);
        mouse_move(&f.hw, drag_x, last_hid_rect.y + last_hid_rect.h * 0.5, true);
        f.tick();
        f.update(|v, _, _| {
            assert!(
                matches!(
                    v.database_drag,
                    Some(DatabaseDragState::GroupSettingReorder {
                        promoted: true,
                        target_index,
                        ..
                    }) if target_index == last_visible_idx
                ),
                "mid-drag preview must clamp to visible partition boundary"
            );
        });
        mouse_up(&f.hw, drag_x, last_hid_rect.y + last_hid_rect.h * 0.5);
        f.tick();
        f.update(|v, _, _| {
            let after_props = &v
                .database_data(&block_id)
                .unwrap()
                .views
                .iter()
                .find(|vw| vw.id == kanban_id)
                .unwrap()
                .group_properties;
            assert_eq!(
                after_props, &before_props,
                "dragging last visible row over hidden rows must not cross or mutate"
            );
        });

        // 3. Drag first hidden row upward across visible rows -> mid-drag preview clamps to
        //    first_hidden_idx and release is a no-op.
        mouse_down(&f.hw, drag_x, first_hid_rect.y + first_hid_rect.h * 0.5);
        mouse_move(&f.hw, drag_x, last_vis_rect.y - 20.0, true);
        f.tick();
        f.update(|v, _, _| {
            assert!(
                matches!(
                    v.database_drag,
                    Some(DatabaseDragState::GroupSettingReorder {
                        promoted: true,
                        target_index,
                        ..
                    }) if target_index == first_hidden_idx
                ),
                "mid-drag preview must clamp to hidden partition boundary"
            );
        });
        mouse_up(&f.hw, drag_x, last_vis_rect.y - 20.0);
        f.tick();
        f.update(|v, _, _| {
            let after_props = &v
                .database_data(&block_id)
                .unwrap()
                .views
                .iter()
                .find(|vw| vw.id == kanban_id)
                .unwrap()
                .group_properties;
            assert_eq!(
                after_props, &before_props,
                "dragging first hidden row over visible rows must not cross or mutate"
            );
        });

        // 4. Positive control: drag first visible row downward to last visible row -> mid-drag
        //    target_index reaches last_visible_idx and release reorders within visible partition.
        mouse_down(&f.hw, drag_x, first_vis_rect.y + first_vis_rect.h * 0.5);
        mouse_move(&f.hw, drag_x, last_vis_rect.y + last_vis_rect.h * 0.5, true);
        f.tick();
        f.update(|v, _, _| {
            assert!(
                matches!(
                    v.database_drag,
                    Some(DatabaseDragState::GroupSettingReorder {
                        promoted: true,
                        target_index,
                        ..
                    }) if target_index == last_visible_idx
                ),
                "same-partition drag must advance target_index to last_visible_idx"
            );
        });
        mouse_up(&f.hw, drag_x, last_vis_rect.y + last_vis_rect.h * 0.5);
        f.tick();
        f.update(|v, _, _| {
            let after_props = &v
                .database_data(&block_id)
                .unwrap()
                .views
                .iter()
                .find(|vw| vw.id == kanban_id)
                .unwrap()
                .group_properties;
            assert_ne!(
                after_props, &before_props,
                "same-partition drag must commit reorder"
            );
            let after_hidden: Vec<&str> = after_props
                .iter()
                .filter(|gp| gp.hide)
                .map(|gp| gp.key.as_str())
                .collect();
            let before_hidden: Vec<&str> = before_props
                .iter()
                .filter(|gp| gp.hide)
                .map(|gp| gp.key.as_str())
                .collect();
            assert_eq!(
                after_hidden, before_hidden,
                "same-partition visible drag must preserve hidden partition order"
            );
        });
    }

    #[test]
    fn table_column_resize_drag_inverts_delta_in_rtl_and_commits_width() {
        use blocksuite_editor::database::DatabaseAuthoringHitKind;

        for (dir, drag_dx, expected_delta) in [
            (ui::Direction::Ltr, 40.0_f32, 40.0_f32),
            (ui::Direction::Ltr, -30.0_f32, -30.0_f32),
            (ui::Direction::Rtl, -40.0_f32, 40.0_f32),
            (ui::Direction::Rtl, 30.0_f32, -30.0_f32),
        ] {
            let f = Fixture::open(PlaygroundTheme::Light);
            f.update(|_, w, cx| {
                w.set_root_layout_direction(dir);
                cx.notify();
            });
            f.tick();

            let db = f.db.clone();
            let (col_id, start_w, handle_screen) = f.update(|v, w, _| {
                let hit = v
                    .flow
                    .database_authoring_hits(&db)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                                if column_id == "col-status"
                        )
                    })
                    .expect("col-status resize handle")
                    .clone();
                let DatabaseAuthoringHitKind::ResizeColumnHandle {
                    column_id,
                    current_width_px,
                } = hit.kind
                else {
                    unreachable!()
                };
                let screen = v
                    .database_local_rect_to_screen(&db, hit.rect, hit.scrolls_x, w)
                    .expect("screen rect for resize handle");
                (
                    column_id,
                    current_width_px,
                    (screen.x + screen.w * 0.5, screen.y + screen.h * 0.5),
                )
            });

            mouse_down(&f.hw, handle_screen.0, handle_screen.1);
            mouse_move(&f.hw, handle_screen.0 + drag_dx, handle_screen.1, true);
            f.tick();

            let preview_w = f.update(|v, _, _| {
                v.flow
                    .database_state
                    .ui_state(&db)
                    .and_then(|s| s.authoring.column_resize.as_ref())
                    .map(|r| r.preview_width_px)
            });
            let expected_w = (start_w as f32 + expected_delta).max(100.0).round() as i32;
            assert_eq!(
                preview_w,
                Some(expected_w),
                "{dir:?} drag_dx={drag_dx}: preview width mismatch"
            );

            mouse_up(&f.hw, handle_screen.0 + drag_dx, handle_screen.1);
            f.tick();

            let committed_w = f.update(|v, _, _| {
                let data = v.database_data(&db).expect("db data");
                let view = data.views.first().expect("table view");
                view.columns
                    .iter()
                    .find(|c| c.id == col_id)
                    .and_then(|c| c.width)
                    .map(|w| w.round() as i32)
            });
            assert_eq!(
                committed_w,
                Some(expected_w),
                "{dir:?} drag_dx={drag_dx}: committed width mismatch"
            );
        }
    }

    #[test]
    fn table_column_resize_rtl_overflow_continuous_drag_tracks_pointer_without_oscillation() {
        use blocksuite_editor::database::DatabaseAuthoringHitKind;

        for explicit_scroll in [None, Some(60.0_f32)] {
            let f = Fixture::open(PlaygroundTheme::Light);
            f.update(|v, w, cx| {
                w.set_root_layout_direction(ui::Direction::Rtl);
                if let Some(sx) = explicit_scroll {
                    v.overlays.set_code_scroll_x(&f.db, sx);
                }
                cx.notify();
            });
            f.tick();

            let db = f.db.clone();
            let (start_w, handle_screen) = f.update(|v, w, _| {
                let hit = v
                    .flow
                    .database_authoring_hits(&db)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                                if column_id == "col-status"
                        )
                    })
                    .expect("col-status resize handle")
                    .clone();
                let DatabaseAuthoringHitKind::ResizeColumnHandle {
                    current_width_px, ..
                } = hit.kind
                else {
                    unreachable!()
                };
                let sr = v
                    .database_local_rect_to_screen(&db, hit.rect, hit.scrolls_x, w)
                    .expect("screen rect");
                (current_width_px, (sr.x + sr.w * 0.5, sr.y + sr.h * 0.5))
            });

            mouse_down(&f.hw, handle_screen.0, handle_screen.1);
            for step in [40.0_f32, 41.0, 42.0, 43.0] {
                let target_x = handle_screen.0 - step;
                mouse_move(&f.hw, target_x, handle_screen.1, true);
                f.tick();
                let (preview_w, live_handle_x) = f.update(|v, w, _| {
                    let pw = v
                        .flow
                        .database_state
                        .ui_state(&db)
                        .and_then(|s| s.authoring.column_resize.as_ref())
                        .map(|r| r.preview_width_px);
                    let hx = v
                        .flow
                        .database_authoring_hits(&db)
                        .iter()
                        .find(|h| {
                            matches!(
                                &h.kind,
                                DatabaseAuthoringHitKind::ResizeColumnHandle { column_id, .. }
                                    if column_id == "col-status"
                            )
                        })
                        .and_then(|h| v.database_local_rect_to_screen(&db, h.rect, h.scrolls_x, w))
                        .map(|sr| sr.x + sr.w * 0.5);
                    (pw, hx)
                });
                let expected_w = start_w + step as i32;
                assert_eq!(
                    preview_w,
                    Some(expected_w),
                    "explicit_scroll={explicit_scroll:?} step={step}: must not oscillate"
                );
                let hx = live_handle_x.expect("live handle screen x");
                assert!(
                    (hx - target_x).abs() <= 1.5,
                    "explicit_scroll={explicit_scroll:?} step={step}: handle {hx} drifted from pointer {target_x}"
                );
            }
            mouse_up(&f.hw, handle_screen.0 - 43.0, handle_screen.1);
            f.tick();
            let committed_w = f.update(|v, _, _| {
                v.database_data(&db)
                    .unwrap()
                    .views
                    .first()
                    .unwrap()
                    .columns
                    .iter()
                    .find(|c| c.id == "col-status")
                    .and_then(|c| c.width)
                    .map(|w| w.round() as i32)
            });
            assert_eq!(
                committed_w,
                Some(start_w + 43),
                "explicit_scroll={explicit_scroll:?}: committed width must be start_w + 43"
            );
        }
    }

    #[test]
    fn rtl_table_row_grip_header_indicator_and_resize_add_border_align() {
        use crate::database_authoring::{
            DatabaseDragState,
            hover::{DatabaseHoverTargetKind, GRIP_GUTTER_W, RowOpHover},
        };
        use blocksuite_editor::database::{
            DatabaseAuthoringHitKind, DatabaseViewAction, ROW_SELECT_GUTTER_W,
        };

        // 1. RTL row grip hover, painted handle, and drag start all share table_left (even with
        //    leftmost column `col-done` being a checkbox column).
        let f = Fixture::open(PlaygroundTheme::Light);
        f.update(|v, w, cx| {
            w.set_root_layout_direction(ui::Direction::Rtl);
            // Scroll to 0 so leftmost `col-done` checkbox and `+` slot are visible.
            v.overlays.set_code_scroll_x(&f.db, 0.0);
            cx.notify();
        });
        f.tick();
        let db = f.db.clone();
        let (grip_pt, expected_handle_x) = f.update(|v, w, _| {
            let hit = v
                .flow
                .database_authoring_hits(&db)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::View(
                            DatabaseViewAction::ToggleRowSelected { .. }
                        )
                    )
                })
                .expect("ToggleRowSelected hit")
                .clone();
            let gutter_x = hit.rect.right();
            let local_grip = blocksuite_editor::block_flow::FlowRect::new(
                gutter_x - GRIP_GUTTER_W,
                hit.rect.y,
                GRIP_GUTTER_W - ROW_SELECT_GUTTER_W,
                hit.rect.h,
            );
            let sr = v
                .database_local_rect_to_screen(&db, local_grip, false, w)
                .expect("grip screen rect");
            ((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5), sr.x)
        });
        mouse_move(&f.hw, grip_pt.0, grip_pt.1, false);
        f.tick();
        f.update(|v, w, _| {
            let target = v
                .database_hover
                .target
                .as_ref()
                .expect("hover target on RTL grip");
            assert!(
                matches!(
                    target,
                    DatabaseHoverTargetKind::TableRow {
                        op_hover: Some(RowOpHover::Grip),
                        ..
                    }
                ),
                "expected RowOpHover::Grip at table_left gutter, got {target:?}"
            );
            let snap = w.frame_snapshot();
            let handle = snap
                .elements
                .get("overlay.table_row_drag_handle")
                .expect("painted overlay.table_row_drag_handle");
            assert!(
                (handle.bounds.x - expected_handle_x).abs() <= 1.5,
                "painted drag handle x={} != table_left gutter x={expected_handle_x}",
                handle.bounds.x
            );
        });
        mouse_down(&f.hw, grip_pt.0, grip_pt.1);
        f.tick();
        f.update(|v, _, _| {
            assert!(
                matches!(
                    v.database_drag,
                    Some(DatabaseDragState::TableRowReorder { .. })
                ),
                "press on RTL table_left grip must start TableRowReorder"
            );
        });
        mouse_up(&f.hw, grip_pt.0, grip_pt.1);
        f.tick();

        // 2. RTL TableHeader hover paints the 3 px resize grip on the physical left edge.
        let hdr_pt = f.update(|v, w, _| {
            let hit = v
                .flow
                .database_authoring_hits(&db)
                .iter()
                .find(|h| {
                    matches!(
                        &h.kind,
                        DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                            if column_id == "col-status"
                    )
                })
                .expect("col-status header")
                .clone();
            let sr = v
                .database_local_rect_to_screen(&db, hit.rect, hit.scrolls_x, w)
                .expect("header screen rect");
            (sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)
        });
        mouse_move(&f.hw, hdr_pt.0, hdr_pt.1, false);
        f.tick();
        f.update(|_, w, _| {
            let snap = w.frame_snapshot();
            let hdr = snap
                .elements
                .get("overlay.table_header_hover")
                .expect("overlay.table_header_hover")
                .bounds;
            let scale = w.scale_factor();
            let scene = w.rendered_scene();
            let has_left_grip = scene.quads.iter().any(|q| {
                let qw = q.bounds.size.width.0 / scale;
                let qx = q.bounds.origin.x.0 / scale;
                let qy = q.bounds.origin.y.0 / scale;
                (qw - 3.0).abs() <= 0.5
                    && qy >= hdr.y
                    && qy <= hdr.y + hdr.height
                    && (qx - (hdr.x + 3.0)).abs() <= 1.0
            });
            assert!(
                has_left_grip,
                "RTL TableHeader hover must paint 3px resize grip at physical left edge of {hdr:?}"
            );
        });

        // 3. ResizeColumnHandle beats AddColumn on their 4 px border overlap (both hover & click).
        for dir in [ui::Direction::Ltr, ui::Direction::Rtl] {
            let f2 = Fixture::open(PlaygroundTheme::Light);
            f2.update(|v, w, cx| {
                w.set_root_layout_direction(dir);
                v.overlays
                    .set_code_scroll_x(&f2.db, if dir.is_rtl() { 0.0 } else { 400.0 });
                cx.notify();
            });
            f2.tick();
            let db2 = f2.db.clone();
            let overlap_pt = f2.update(|v, w, _| {
                let add = v
                    .flow
                    .database_authoring_hits(&db2)
                    .iter()
                    .find(|h| h.kind == DatabaseAuthoringHitKind::AddColumn)
                    .expect("AddColumn hit")
                    .clone();
                // 2 px inside AddColumn adjacent to the logical-last column's resize handle.
                let overlap_x = if dir.is_rtl() {
                    add.rect.right() - 2.0
                } else {
                    add.rect.x + 2.0
                };
                let sr = v
                    .database_local_rect_to_screen(
                        &db2,
                        blocksuite_editor::block_flow::FlowRect::new(
                            overlap_x, add.rect.y, 1.0, add.rect.h,
                        ),
                        add.scrolls_x,
                        w,
                    )
                    .expect("overlap screen rect");
                (sr.x, sr.y + sr.h * 0.5)
            });
            mouse_move(&f2.hw, overlap_pt.0, overlap_pt.1, false);
            f2.tick();
            f2.update(|v, _, _| {
                assert!(
                    matches!(
                        v.database_hover.target.as_ref(),
                        Some(DatabaseHoverTargetKind::TableResizeHandle { .. })
                    ),
                    "{dir:?}: hover on 4px border overlap must resolve to TableResizeHandle"
                );
            });
            mouse_down(&f2.hw, overlap_pt.0, overlap_pt.1);
            f2.tick();
            f2.update(|v, _, _| {
                assert!(
                    matches!(
                        v.database_drag,
                        Some(DatabaseDragState::ColumnResize { .. })
                    ),
                    "{dir:?}: click on 4px border overlap must start ColumnResize"
                );
            });
            mouse_up(&f2.hw, overlap_pt.0, overlap_pt.1);
        }
    }
}
