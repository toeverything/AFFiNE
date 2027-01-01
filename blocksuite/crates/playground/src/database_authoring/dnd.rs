//! Interactive drag-and-drop controllers for `affine:database`:
//! Kanban same-lane & cross-lane card drag with slot resolution, edge auto-scroll, and 160 ms
//! ease-out landing settle; Calendar event drag with multi-day span highlight; Table row &
//! column header drag reorder and hover state.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHitKind},
};

use ui::{Context, Window};

use crate::PlaygroundView;

use super::{DatabaseDragState, snapshot_database};

/// Duration of the post-drop ease-out landing settle animation (ms).
pub(crate) const DROP_SETTLE_DURATION_MS: f64 = 160.0;
/// Edge auto-scroll hot zone inside a wide Kanban/Table block (px).
const HORIZ_AUTO_SCROLL_EDGE_PX: f32 = 48.0;
/// Edge auto-scroll hot zone at the top/bottom of the Page viewport (px).
const VERT_AUTO_SCROLL_EDGE_PX: f32 = 56.0;

#[derive(Clone, Debug)]
pub(crate) enum DatabaseSettleKind {
    KanbanCard {
        block_id: String,
        row_id: String,
        source: FlowRect,
        from_rect: FlowRect,
        to_rect: FlowRect,
    },
    KanbanLane {
        block_id: String,
        key: String,
        from_rect: FlowRect,
    },
    CalendarEvent {
        title: String,
        from_rect: FlowRect,
        to_rect: FlowRect,
    },
}

/// Closed-form 160 ms cubic ease-out landing transition after dropping a Kanban card or
/// Calendar event.
#[derive(Clone, Debug)]
pub(crate) struct DatabaseDropSettle {
    pub kind: DatabaseSettleKind,
    pub start_ms: f64,
    pub duration_ms: f64,
}

impl DatabaseDropSettle {
    /// Progress in `[0.0, 1.0]` and cubic ease-out factor `1 - (1 - t)^3`.
    pub(crate) fn eased_progress(&self, now_ms: f64) -> (f32, f32) {
        let raw = ((now_ms - self.start_ms) / self.duration_ms.max(1.0)).clamp(0.0, 1.0) as f32;
        let inv = 1.0 - raw;
        (raw, 1.0 - inv * inv * inv)
    }

    pub(crate) fn is_finished(&self, now_ms: f64) -> bool {
        now_ms >= self.start_ms + self.duration_ms
    }

    /// Interpolated screen-space rect and tilt angle (degrees) at `now_ms`.
    #[cfg(test)]
    pub(crate) fn current_rect_and_angle(&self, now_ms: f64) -> (FlowRect, f32) {
        self.current_rect_and_angle_to(now_ms, None)
    }

    pub(crate) fn current_rect_and_angle_to(
        &self,
        now_ms: f64,
        override_to: Option<FlowRect>,
    ) -> (FlowRect, f32) {
        let (_, e) = self.eased_progress(now_ms);
        let lerp = |a: f32, b: f32| a + (b - a) * e;
        match &self.kind {
            DatabaseSettleKind::KanbanCard {
                from_rect, to_rect, ..
            } => {
                let dst = override_to.unwrap_or(*to_rect);
                (
                    FlowRect::new(
                        lerp(from_rect.x, dst.x),
                        lerp(from_rect.y, dst.y),
                        lerp(from_rect.w, dst.w),
                        lerp(from_rect.h, dst.h),
                    ),
                    lerp(-3.0, 0.0),
                )
            }
            DatabaseSettleKind::KanbanLane { from_rect, .. } => {
                let dst = override_to.unwrap_or(*from_rect);
                (
                    FlowRect::new(
                        lerp(from_rect.x, dst.x),
                        lerp(from_rect.y, dst.y),
                        dst.w,
                        dst.h,
                    ),
                    0.0,
                )
            }
            DatabaseSettleKind::CalendarEvent {
                from_rect, to_rect, ..
            } => {
                let dst = override_to.unwrap_or(*to_rect);
                (
                    FlowRect::new(
                        lerp(from_rect.x, dst.x),
                        lerp(from_rect.y, dst.y),
                        lerp(from_rect.w, dst.w),
                        lerp(from_rect.h, dst.h),
                    ),
                    0.0,
                )
            }
        }
    }
}

impl PlaygroundView {
    pub(super) fn calendar_event_range(&self, block_id: &str, row_id: &str) -> Option<(i64, i64)> {
        let db = self.database_data(block_id)?;
        let state = self.flow.database_state.state_for(block_id);
        let view = state
            .active_view_id
            .as_ref()
            .and_then(|id| db.views.iter().find(|v| v.id == *id))
            .or_else(|| db.views.first())?;
        let (start_col, end_col) = database::resolve_calendar_date_columns(view, &db);
        let offset = self.utc_offset_resolver();
        let day = |col: &str| {
            db.cells
                .get(&(row_id.to_string(), col.to_string()))
                .and_then(|value| value.as_i64())
                .map(|ms| database::local_day_index(ms, &offset))
        };
        let start = day(start_col?)?;
        let end = end_col.and_then(day).unwrap_or(start).max(start);
        Some((start, end))
    }

    /// Whether the active Calendar view of `block_id` stores an end date in a column of its own.
    pub(super) fn calendar_has_end_column(&self, block_id: &str) -> bool {
        let snap = self.snapshot.clone();
        let Some(db) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return false;
        };
        let state = self.flow.database_state.state_for(block_id);
        let view = state
            .active_view_id
            .as_ref()
            .and_then(|id| db.views.iter().find(|v| v.id == *id))
            .or_else(|| db.views.first());
        view.is_some_and(|view| {
            let (start, end) = database::resolve_calendar_date_columns(view, &db);
            end.is_some_and(|end| start != Some(end))
        })
    }

    /// Edge auto-scroll helper shared by Kanban card drag and Table drag:
    /// scrolls Page `scroll_y` near viewport top/bottom (`56px`) and, when `horizontal` is
    /// true, `code_scroll_x` near block edges (`48px`).
    pub(super) fn auto_scroll_database_drag(
        &mut self,
        block_id: &str,
        pos_x: f32,
        pos_y: f32,
        horizontal: bool,
        window: &Window,
    ) -> bool {
        let mut scrolled = false;
        let vp_w = f32::from(window.viewport_size().width);
        let vp_h = f32::from(window.viewport_size().height);

        // Horizontal edge auto-scroll inside the database block.
        if horizontal
            && self.mode == crate::PlaygroundMode::Page
            && let Some(layout) = self.flow_layout()
            && let Some(block) = layout.block(block_id)
            && let Some(cs) = block.body.code_scroll
            && cs.max_x > 0.0
        {
            let geom = self.current_page_geometry(vp_w);
            let block_left = geom.column_x + block.x + cs.area.x;
            let block_right = block_left + cs.area.w;
            let cur_x = self.database_block_scroll_x(block_id, Some(cs));
            let delta = if pos_x < block_left + HORIZ_AUTO_SCROLL_EDGE_PX {
                let ratio = ((block_left + HORIZ_AUTO_SCROLL_EDGE_PX - pos_x)
                    / HORIZ_AUTO_SCROLL_EDGE_PX)
                    .clamp(0.15, 1.0);
                -14.0 * ratio
            } else if pos_x > block_right - HORIZ_AUTO_SCROLL_EDGE_PX {
                let ratio = ((pos_x - (block_right - HORIZ_AUTO_SCROLL_EDGE_PX))
                    / HORIZ_AUTO_SCROLL_EDGE_PX)
                    .clamp(0.15, 1.0);
                14.0 * ratio
            } else {
                0.0
            };
            if delta.abs() > 0.1 {
                let next = (cur_x + delta).clamp(0.0, cs.max_x);
                if (next - cur_x).abs() > 0.1 {
                    self.overlays.set_code_scroll_x(block_id, next);
                    scrolled = true;
                }
            }
        }

        // Vertical edge auto-scroll of the Page viewport.
        let max_scroll = self.max_scroll;
        if max_scroll > 0.0 {
            let vp_top = f32::from(self.canvas_origin().y);
            let delta_y = if pos_y < vp_top + VERT_AUTO_SCROLL_EDGE_PX {
                let ratio = ((vp_top + VERT_AUTO_SCROLL_EDGE_PX - pos_y)
                    / VERT_AUTO_SCROLL_EDGE_PX)
                    .clamp(0.15, 1.0);
                -14.0 * ratio
            } else if pos_y > vp_h - VERT_AUTO_SCROLL_EDGE_PX {
                let ratio = ((pos_y - (vp_h - VERT_AUTO_SCROLL_EDGE_PX))
                    / VERT_AUTO_SCROLL_EDGE_PX)
                    .clamp(0.15, 1.0);
                14.0 * ratio
            } else {
                0.0
            };
            if delta_y.abs() > 0.1 {
                let next_y = (self.scroll_y + delta_y).clamp(0.0, max_scroll);
                if (next_y - self.scroll_y).abs() > 0.1 {
                    self.scroll_y = next_y;
                    scrolled = true;
                }
            }
        }

        scrolled
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn maybe_arm_kanban_card_drag(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        click_x: f32,
        pos_x: f32,
        pos_y: f32,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    ) {
        let code_scroll = self
            .flow_layout()
            .and_then(|l| l.block(block_id).and_then(|b| b.body.code_scroll));
        let card = self
            .flow
            .database_authoring_hits(block_id)
            .iter()
            .rev()
            .find_map(|h| {
                if h.scrolls_x
                    && let Some(cs) = code_scroll
                    && !cs.area.contains(local_x, local_y)
                {
                    return None;
                }
                let tx = if h.scrolls_x { click_x } else { local_x };
                match &h.kind {
                    DatabaseAuthoringHitKind::KanbanCardDragRegion {
                        row_id,
                        column_id,
                        origin_bucket_key,
                    } if h.rect.contains(tx, local_y) => Some((
                        row_id.clone(),
                        column_id.clone(),
                        origin_bucket_key.clone(),
                        h.rect,
                    )),
                    _ => None,
                }
            });
        if let Some((row_id, column_id, origin_bucket_key, card_rect)) = card {
            self.database_drag = Some(DatabaseDragState::KanbanMoveCard {
                block_id: block_id.to_string(),
                row_id,
                column_id,
                origin_bucket_key: origin_bucket_key.clone(),
                target_bucket_key: origin_bucket_key,
                target_seed: None,
                target_before_row_id: None,
                drop_line_local: None,
                source_card_rect: card_rect,
                grab_offset_x: (click_x - card_rect.x).clamp(0.0, card_rect.w),
                grab_offset_y: (local_y - card_rect.y).clamp(0.0, card_rect.h),
                pointer_screen: (pos_x, pos_y),
                start_x: click_x,
                start_y: local_y,
                promoted: false,
                pending_click,
            });
        }
    }

    pub(super) fn update_kanban_card_drag(
        &mut self,
        drag: DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::KanbanMoveCard {
            block_id,
            row_id,
            column_id,
            origin_bucket_key,
            target_bucket_key,
            target_seed,
            target_before_row_id: prev_before,
            drop_line_local: prev_line,
            source_card_rect,
            grab_offset_x,
            grab_offset_y,
            start_x,
            start_y,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if promoted {
            self.auto_scroll_database_drag(&block_id, pos_x, pos_y, true, window);
        }
        let Some((local_x, local_y)) =
            self.database_block_local_coords(&block_id, pos_x, pos_y, window)
        else {
            self.database_drag = Some(DatabaseDragState::KanbanMoveCard {
                block_id,
                row_id,
                column_id,
                origin_bucket_key,
                target_bucket_key,
                target_seed,
                target_before_row_id: prev_before,
                drop_line_local: prev_line,
                source_card_rect,
                grab_offset_x,
                grab_offset_y,
                pointer_screen: (pos_x, pos_y),
                start_x,
                start_y,
                promoted,
                pending_click,
            });
            return promoted;
        };
        let code_scroll = self
            .active_overlay_target()
            .and_then(|(_, l, _)| l.block(&block_id).and_then(|b| b.body.code_scroll));
        let scroll_x = self.database_block_scroll_x(&block_id, code_scroll);
        let cur_x = local_x + scroll_x;
        if !promoted {
            if (cur_x - start_x).hypot(local_y - start_y) < 5.0 {
                self.database_drag = Some(DatabaseDragState::KanbanMoveCard {
                    block_id,
                    row_id,
                    column_id,
                    origin_bucket_key,
                    target_bucket_key,
                    target_seed,
                    target_before_row_id: prev_before,
                    drop_line_local: prev_line,
                    source_card_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    start_x,
                    start_y,
                    promoted: false,
                    pending_click,
                });
                return false;
            }
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(window),
                Some(cx),
            );
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
        }

        let hits = self.flow.database_authoring_hits(&block_id);
        let hovered_lane = hits.iter().find_map(|h| match &h.kind {
            DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                bucket_key,
                seed_value,
                ..
            } if h.rect.contains(cur_x, local_y) => {
                Some((bucket_key.clone(), seed_value.clone(), h.rect))
            }
            _ => None,
        });
        let (next_key, next_seed, lane_rect) = match hovered_lane {
            Some((k, s, r)) => (k, s, Some(r)),
            None => {
                let fallback_rect = hits.iter().find_map(|h| match &h.kind {
                    DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. }
                        if bucket_key == &target_bucket_key =>
                    {
                        Some(h.rect)
                    }
                    _ => None,
                });
                (
                    target_bucket_key.clone(),
                    target_seed.clone(),
                    fallback_rect,
                )
            }
        };

        // Resolve exact card insertion slot inside `next_key` (1:1 with JS `getCardByPoint`).
        let mut lane_cards: Vec<(String, FlowRect)> = hits
            .iter()
            .filter_map(|h| match &h.kind {
                DatabaseAuthoringHitKind::KanbanCardDragRegion {
                    row_id: cid,
                    origin_bucket_key: bk,
                    ..
                } if bk == &next_key => Some((cid.clone(), h.rect)),
                _ => None,
            })
            .collect();
        lane_cards.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));

        let same_lane = next_key == origin_bucket_key;
        let insert_pos = lane_cards
            .iter()
            .position(|(_, r)| (r.y + r.bottom()) * 0.5 > local_y);
        let (target_before_row_id, drop_line_local) = match insert_pos {
            Some(idx) => {
                let (ref card_id, card_rect) = lane_cards[idx];
                let prev_is_self = idx > 0 && lane_cards[idx - 1].0 == row_id;
                if card_id == &row_id || prev_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_lane).then_some((card_rect.x, card_rect.y - 4.0, card_rect.w)),
                    )
                } else {
                    (
                        Some(card_id.clone()),
                        Some((card_rect.x, card_rect.y - 4.0, card_rect.w)),
                    )
                }
            }
            None => {
                let last_is_self = lane_cards.last().is_some_and(|(id, _)| id == &row_id);
                if last_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_lane)
                            .then(|| {
                                lane_cards
                                    .last()
                                    .map(|(_, lr)| (lr.x, lr.bottom() + 4.0, lr.w))
                            })
                            .flatten(),
                    )
                } else if let Some((_, last_rect)) = lane_cards.last() {
                    (
                        None,
                        Some((last_rect.x, last_rect.bottom() + 4.0, last_rect.w)),
                    )
                } else if let Some(lr) = lane_rect {
                    (
                        None,
                        Some((lr.x + 10.0, lr.y + 42.0, (lr.w - 20.0).max(20.0))),
                    )
                } else {
                    (None, None)
                }
            }
        };

        self.database_drag = Some(DatabaseDragState::KanbanMoveCard {
            block_id: block_id.clone(),
            row_id: row_id.clone(),
            column_id: column_id.clone(),
            origin_bucket_key,
            target_bucket_key: next_key.clone(),
            target_seed: next_seed,
            target_before_row_id,
            drop_line_local,
            source_card_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen: (pos_x, pos_y),
            start_x,
            start_y,
            promoted: true,
            pending_click: None,
        });
        self.flow
            .database_state
            .authoring_mut(&block_id)
            .kanban_drag = Some(database::KanbanDragState {
            row_id,
            column_id,
            target_bucket_key: next_key,
        });
        cx.notify();
        true
    }

    pub(super) fn commit_kanban_card_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::KanbanMoveCard {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key,
            target_before_row_id,
            drop_line_local,
            source_card_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if !promoted {
            if let Some((hit, click_x)) = pending_click {
                let handled = self.dispatch_database_authoring_hit(
                    &block_id,
                    &hit,
                    click_x,
                    Some(window),
                    cx,
                );
                if handled && matches!(hit.kind, DatabaseAuthoringHitKind::EditCell { .. }) {
                    self.place_database_inline_caret_at_point(
                        ui::point(ui::px(pointer_screen.0), ui::px(pointer_screen.1)),
                        window,
                        cx,
                    );
                }
                return handled;
            }
            return false;
        }
        self.flow
            .database_state
            .authoring_mut(&block_id)
            .kanban_drag = None;

        let from_rect = FlowRect::new(
            pointer_screen.0 - grab_offset_x,
            pointer_screen.1 - grab_offset_y,
            source_card_rect.w,
            source_card_rect.h,
        );
        let (before_sv, mutated) = self.commit_grouped_database_row_move(
            &block_id,
            &row_id,
            &origin_bucket_key,
            &target_bucket_key,
            target_before_row_id.as_deref(),
            now_ms,
        );

        // Compute destination screen rect for the 160 ms ease-out settle animation.
        let to_rect = self
            .database_local_rect_to_screen(
                &block_id,
                drop_line_local.map_or(source_card_rect, |(lx, ly, lw)| {
                    FlowRect::new(lx, ly + 4.0, lw, source_card_rect.h)
                }),
                true,
                window,
            )
            .unwrap_or(from_rect);
        self.database_settle = Some(DatabaseDropSettle {
            kind: DatabaseSettleKind::KanbanCard {
                block_id: block_id.clone(),
                row_id: row_id.clone(),
                source: source_card_rect,
                from_rect,
                to_rect,
            },
            start_ms: self.now_ms(cx),
            duration_ms: DROP_SETTLE_DURATION_MS,
        });

        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
            return true;
        }
        cx.notify();
        true
    }

    pub(super) fn commit_calendar_reschedule_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::CalendarReschedule {
            block_id,
            row_id,
            origin_day,
            target_day,
            source_chip_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen,
            event_title,
            promoted,
            ..
        } = drag
        else {
            return false;
        };
        self.flow
            .database_state
            .authoring_mut(&block_id)
            .calendar_drag = None;
        if !promoted {
            self.open_database_record_sheet(&block_id, &row_id, cx);
            if let Some(sheet) = self.database_record_sheet.as_mut() {
                sheet.opened_from_calendar_first_click = true;
            }
            self.clear_database_hover(cx);
            return true;
        }
        let from_rect = FlowRect::new(
            pointer_screen.0 - grab_offset_x,
            pointer_screen.1 - grab_offset_y,
            source_chip_rect.w.max(88.0),
            source_chip_rect.h.max(20.0),
        );
        let target_day_rect = self
            .flow
            .database_authoring_hits(&block_id)
            .iter()
            .find_map(|h| match h.kind {
                DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index }
                    if day_index == target_day =>
                {
                    Some(FlowRect::new(
                        h.rect.x + 3.0,
                        h.rect.y + 22.0,
                        (h.rect.w - 6.0).max(40.0),
                        source_chip_rect.h.max(20.0),
                    ))
                }
                _ => None,
            });
        let to_rect = target_day_rect
            .and_then(|r| self.database_local_rect_to_screen(&block_id, r, false, window))
            .unwrap_or(from_rect);
        self.database_settle = Some(DatabaseDropSettle {
            kind: DatabaseSettleKind::CalendarEvent {
                title: event_title,
                from_rect,
                to_rect,
            },
            start_ms: self.now_ms(cx),
            duration_ms: DROP_SETTLE_DURATION_MS,
        });
        let offset_at = self.utc_offset_resolver();
        let snap = self.snapshot.clone();
        if target_day != origin_day
            && let Some(db_data) = snap
                .as_deref()
                .and_then(|s| snapshot_database(s, &block_id))
        {
            let ui_state = self.flow.database_state.state_for(&block_id);
            let view = ui_state
                .active_view_id
                .as_deref()
                .and_then(|id| db_data.views.iter().find(|v| v.id == id))
                .or_else(|| db_data.views.first())
                .cloned();
            if let Some(view) = view {
                if self.is_database_block_write_readonly(&block_id) {
                    return true;
                }
                let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
                let mutated = {
                    let Some(page) = self
                        .page_id
                        .as_deref()
                        .and_then(|id| self.state.workspace.page_mut(id))
                    else {
                        return true;
                    };
                    let _ = page.stop_capturing();
                    let res = database::reschedule_calendar_row_to_day(
                        page, &block_id, &view, &db_data, &row_id, target_day, &offset_at, now_ms,
                    )
                    .unwrap_or(false);
                    let _ = page.stop_capturing();
                    res
                };
                if mutated {
                    self.sync_after_database_mutation(before_sv, cx);
                    return true;
                }
            }
        }
        cx.notify();
        true
    }
}
