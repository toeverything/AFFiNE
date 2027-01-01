//! Click dispatch for paint-only hover-revealed controls (`OPEN` / `…` row and card ops, Link
//! edit trigger, Kanban lane header `+` at start, Calendar day `+ New row`, and Calendar 6px
//! event resize handles).

use blocksuite_editor::database::{self, DatabaseAuthoringHitKind};
use ui::{Context, Window};

use crate::PlaygroundView;

use super::{
    DatabaseDragState,
    hover::{
        DatabaseHoverTargetKind, calendar_day_new_row_rect, kanban_card_ops_rects,
        link_cell_edit_rect, table_row_ops_rects,
    },
};

impl PlaygroundView {
    pub(super) fn scroll_card_move_submenu(
        &mut self,
        block: &str,
        dy: f32,
        limit: f32,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &mut self.flow.database_state.authoring_mut(block).row_menu {
            let next = (menu.move_to_scroll_y as f32 + dy)
                .clamp(0.0, limit)
                .round() as u32;
            if next != menu.move_to_scroll_y {
                menu.move_to_scroll_y = next;
                cx.notify();
            }
        }
    }

    pub(super) fn update_card_move_submenu(
        &mut self,
        block: &str,
        hit: &DatabaseAuthoringHitKind,
        cx: &mut Context<Self>,
    ) {
        if matches!(hit, DatabaseAuthoringHitKind::RowMenuMoveToGroup { .. }) {
            return;
        }
        let view = self.flow.database_state.state_for(block);
        let show_move = matches!(hit, DatabaseAuthoringHitKind::RowMenuOpenMoveTo);
        if view
            .authoring
            .row_menu
            .is_some_and(|menu| menu.move_to_open != show_move)
            && let Some(menu) = &mut self.flow.database_state.authoring_mut(block).row_menu
        {
            menu.move_to_open = show_move;
            menu.move_to_scroll_y = 0;
            cx.notify();
        }
    }

    pub(super) fn update_calc_submenu(
        &mut self,
        block: &str,
        hit: &DatabaseAuthoringHitKind,
        cx: &mut Context<Self>,
    ) {
        let next = match hit {
            DatabaseAuthoringHitKind::View(database::DatabaseViewAction::OpenCalcGroup {
                group,
            }) => Some(*group),
            DatabaseAuthoringHitKind::View(database::DatabaseViewAction::SetCalc {
                calc, ..
            }) if calc == "none" => None,
            _ => return,
        };
        if self
            .flow
            .database_state
            .state_for(block)
            .authoring
            .calc_menu
            .is_some_and(|menu| menu.open_group != next)
            && let Some(menu) = &mut self.flow.database_state.authoring_mut(block).calc_menu
        {
            menu.open_group = next;
            cx.notify();
        }
    }

    pub(super) fn try_dispatch_database_menu_action(
        &mut self,
        block_id: &str,
        kind: &DatabaseAuthoringHitKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        match kind {
            DatabaseAuthoringHitKind::View(database::DatabaseViewAction::CopyDatabaseLink) => {
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(window, cx);
                self.copy_page_block_link(&[block_id.to_string()], cx);
                self.clear_database_hover(cx);
                cx.notify();
                true
            }
            DatabaseAuthoringHitKind::View(database::DatabaseViewAction::CopyDatabase) => {
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(window, cx);
                let ids = [block_id.to_string()];
                if let Some(slice) = self.slice_for_block_ids(&ids)
                    && self.write_clipboard_slice(&slice, cx) == 0
                {
                    self.show_timed_context_toast(
                        blocksuite_editor::i18n::Key::EditorCommonCopiedToClipboard.t(self.locale),
                        cx,
                    );
                }
                self.clear_database_hover(cx);
                cx.notify();
                true
            }
            DatabaseAuthoringHitKind::View(database::DatabaseViewAction::DeleteDatabase) => {
                if self.is_database_block_write_readonly(block_id) {
                    return true;
                }
                self.flow
                    .database_state
                    .authoring_mut(block_id)
                    .dismiss_popovers();
                self.sync_database_authoring_input(None, cx);
                self.clear_database_hover(cx);
                if let Some(w) = window {
                    let _ = self.delete_blocks_by_ids(&[block_id.to_string()], w, cx);
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Screen-space center of the paint-only Calendar `+ New row` strip for `day_index`.
    #[cfg(test)]
    pub(super) fn calendar_day_new_row_screen_center(
        &self,
        block_id: &str,
        day_index: i64,
        window: &Window,
    ) -> Option<ui::Point<ui::Pixels>> {
        let day_r = self
            .flow
            .database_authoring_hits(block_id)
            .iter()
            .find_map(|h| match h.kind {
                DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index: d }
                    if d == day_index =>
                {
                    Some(h.rect)
                }
                _ => None,
            })?;
        let sr = self.database_local_rect_to_screen(
            block_id,
            calendar_day_new_row_rect(day_r),
            false,
            window,
        )?;
        Some(ui::point(
            ui::px(sr.x + sr.w * 0.5),
            ui::px(sr.y + sr.h * 0.5),
        ))
    }

    /// Dispatch clicks on paint-only hover-revealed controls. Returns `true` when consumed.
    pub(crate) fn try_click_database_hover_ops(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.database_hover_is_current()
            || self.database_hover.block_id.as_deref() != Some(block_id)
        {
            return false;
        }
        let Some(target) = self.database_hover.target.clone() else {
            return false;
        };
        let readonly = self.is_database_block_write_readonly(block_id);
        let code_scroll = self
            .flow_layout()
            .and_then(|l| l.block(block_id).and_then(|b| b.body.code_scroll));
        let scroll_x = self.database_block_scroll_x(block_id, code_scroll);
        let sx = local_x + scroll_x;

        match target {
            DatabaseHoverTargetKind::TableRow {
                row_id,
                title_rect,
                link_cell,
                ..
            } => {
                if let Some(tr) = title_rect {
                    let scrolls = self.table_rect_scrolls(block_id, tr);
                    let tx = if scrolls { sx } else { local_x };
                    let (peek_r, menu_r) = table_row_ops_rects(tr);
                    if peek_r.contains(tx, local_y) {
                        self.open_database_record_sheet(block_id, &row_id, cx);
                        self.clear_database_hover(cx);
                        return true;
                    }
                    if !readonly && menu_r.contains(tx, local_y) {
                        let hit = database::DatabaseAuthoringHit {
                            rect: menu_r,
                            kind: DatabaseAuthoringHitKind::OpenRowMenu {
                                row_id,
                                origin_bucket_key: None,
                            },
                            scrolls_x: scrolls,
                        };
                        return self
                            .dispatch_database_authoring_hit(block_id, &hit, tx, window, cx);
                    }
                }
                if !readonly
                    && let Some((col_id, lr)) = link_cell
                    && link_cell_edit_rect(lr).contains(sx, local_y)
                {
                    let hit = database::DatabaseAuthoringHit {
                        rect: lr,
                        kind: DatabaseAuthoringHitKind::EditCell {
                            row_id,
                            column_id: col_id,
                            col_type: "link".to_string(),
                        },
                        scrolls_x: true,
                    };
                    return self.dispatch_database_authoring_hit(block_id, &hit, sx, window, cx);
                }
                false
            }
            DatabaseHoverTargetKind::TableGroup {
                bucket_key,
                group_rect,
                ..
            } if !readonly => {
                let rtl = window
                    .as_deref()
                    .is_some_and(|w| w.layout_direction().is_rtl());
                let (add_r, menu_r) = database::group_header_ops_rects(group_rect, rtl);
                let Some(column_id) = self.database_data(block_id).and_then(|data| {
                    let view = self
                        .flow
                        .database_state
                        .ui_state(block_id)
                        .and_then(|s| s.active_view_id.as_ref())
                        .and_then(|id| data.views.iter().find(|v| &v.id == id))
                        .or_else(|| data.views.first())?;
                    view.group_by.as_ref().map(|gb| gb.column_id.clone())
                }) else {
                    return false;
                };
                if add_r.contains(local_x, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: add_r,
                        kind: DatabaseAuthoringHitKind::KanbanLaneMenuAddCard {
                            column_id,
                            bucket_key,
                        },
                        scrolls_x: false,
                    };
                    return self
                        .dispatch_database_authoring_hit(block_id, &hit, local_x, window, cx);
                }
                if menu_r.contains(local_x, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: menu_r,
                        kind: DatabaseAuthoringHitKind::KanbanLaneMenu {
                            column_id,
                            bucket_key,
                        },
                        scrolls_x: false,
                    };
                    return self
                        .dispatch_database_authoring_hit(block_id, &hit, local_x, window, cx);
                }
                false
            }
            DatabaseHoverTargetKind::KanbanCard {
                row_id,
                card_rect,
                bucket_key,
                ..
            } => {
                let (peek_r, menu_r) = kanban_card_ops_rects(card_rect);
                if peek_r.contains(sx, local_y) {
                    self.open_database_record_sheet(block_id, &row_id, cx);
                    self.clear_database_hover(cx);
                    return true;
                }
                if !readonly && menu_r.contains(sx, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: menu_r,
                        kind: DatabaseAuthoringHitKind::OpenRowMenu {
                            row_id,
                            origin_bucket_key: Some(bucket_key),
                        },
                        scrolls_x: true,
                    };
                    return self.dispatch_database_authoring_hit(block_id, &hit, sx, window, cx);
                }
                false
            }
            DatabaseHoverTargetKind::KanbanLane {
                column_id,
                bucket_key,
                lane_rect,
                seed_value,
                ..
            } if !readonly => {
                let rtl = window
                    .as_deref()
                    .is_some_and(|w| w.layout_direction().is_rtl());
                let (add_r, menu_r) = database::group_header_ops_rects(
                    crate::block_flow::FlowRect::new(
                        lane_rect.x,
                        lane_rect.y,
                        lane_rect.w,
                        database::KANBAN_LANE_HEADER_HEIGHT,
                    ),
                    rtl,
                );
                if add_r.contains(sx, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: add_r,
                        kind: DatabaseAuthoringHitKind::KanbanAddRowAtStart {
                            column_id,
                            seed_value,
                        },
                        scrolls_x: true,
                    };
                    return self.dispatch_database_authoring_hit(block_id, &hit, sx, window, cx);
                }
                if menu_r.contains(sx, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: menu_r,
                        kind: DatabaseAuthoringHitKind::KanbanLaneMenu {
                            column_id,
                            bucket_key,
                        },
                        scrolls_x: true,
                    };
                    return self.dispatch_database_authoring_hit(block_id, &hit, sx, window, cx);
                }
                false
            }
            DatabaseHoverTargetKind::CalendarDay {
                day_index,
                day_rect,
                ..
            } if !readonly => {
                let new_r = calendar_day_new_row_rect(day_rect);
                if new_r.contains(local_x, local_y) {
                    let hit = database::DatabaseAuthoringHit {
                        rect: new_r,
                        kind: DatabaseAuthoringHitKind::CalendarAddRowOnDay { day_index },
                        scrolls_x: false,
                    };
                    return self
                        .dispatch_database_authoring_hit(block_id, &hit, local_x, window, cx);
                }
                false
            }
            DatabaseHoverTargetKind::CalendarEvent {
                row_id,
                day_index,
                resize_edge: Some(is_end),
                ..
            } if !readonly => {
                let auth = self.flow.database_state.authoring_mut(block_id);
                auth.calendar_resize_end = Some(is_end);
                auth.calendar_drag = Some(database::CalendarDragState {
                    row_id: row_id.clone(),
                    origin_day: day_index,
                    target_day: day_index,
                });
                self.database_drag = Some(DatabaseDragState::CalendarResize {
                    block_id: block_id.to_string(),
                    row_id,
                    origin_day: day_index,
                    target_day: day_index,
                    is_end,
                });
                if let Some(w) = window {
                    self.editor_focus.focus(w, cx);
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }
}
