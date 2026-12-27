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
            let max =
                database::more_views_scroll_limit(db, height, !self.is_database_write_readonly());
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
            database::toolbar_panel_scroll_limit(db, &state, height)
        } else {
            return false;
        };
        let auth = self.flow.database_state.authoring_mut(&block_id);
        let mut axis = blocksuite_editor::scroll::ScrollAxis::new(auth.toolbar_scroll_y, max);
        if axis.apply(dy) {
            auth.toolbar_scroll_y = axis.offset;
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
        if self.is_database_write_readonly() {
            if self.database_drag.is_some() {
                // The view turned read-only during the drag: drop it with its previews.
                self.dismiss_all_database_authoring(None, cx);
            }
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
                start_width,
                min_width,
            } => {
                if let Some((local_x, _)) =
                    self.database_block_local_coords(block_id, pos_x, pos_y, window)
                {
                    let code_scroll = self
                        .active_overlay_target()
                        .and_then(|(_, l, _)| l.block(block_id).and_then(|b| b.body.code_scroll));
                    let scroll_x = self.database_block_scroll_x(block_id, code_scroll);
                    let frozen = self.flow.database_authoring_hits(block_id).iter().any(|hit| {
                        !hit.scrolls_x && matches!(&hit.kind,
                            DatabaseAuthoringHitKind::ResizeColumnHandle { column_id: id, .. } if id == column_id)
                    });
                    let cur_x = if frozen { local_x } else { local_x + scroll_x };
                    let next_w = (start_width + (cur_x - start_x)).max(min_width).round() as i32;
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
        if self.is_database_write_readonly() {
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
            if !self.is_database_write_readonly() {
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
            if !self.is_database_write_readonly() {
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
}
