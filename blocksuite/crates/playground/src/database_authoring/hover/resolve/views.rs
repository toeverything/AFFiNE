//! Calendar and Kanban hover resolution for `affine:database` blocks.

use blocksuite_editor::database::{
    self, DatabaseAuthoringHitKind, DatabaseHitKind, database_authoring_hit_cursor,
    database_hit_cursor,
};
use ui::{Context, CursorStyle, Window};

use crate::PlaygroundView;

use super::{
    CardOpHover, HoverBlockCtx, HoverTargetRef, KanbanLaneOpHover, calendar_day_new_row_rect,
    kanban_card_ops_rects,
};

impl PlaygroundView {
    pub(super) fn resolve_calendar_and_kanban_hover(
        &mut self,
        ctx: HoverBlockCtx<'_>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let HoverBlockCtx {
            block_id,
            lx,
            sx,
            ly,
            in_scroll_area,
            readonly,
            hover_revs,
            camera_key,
        } = ctx;
        let editing_row_id = self
            .flow
            .database_state
            .ui_state(block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let is_editing = editing_row_id.is_some() || self.database_input.is_some();
        let auth_hits = self.flow.database_authoring_hits(block_id);
        let base_hits = self.flow.database_hits(block_id);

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
            if self
                .database_hover
                .store(Some(block_id), None, Some(cursor), hover_revs, camera_key)
            {
                cx.notify();
            }
            return true;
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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return true;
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
                return true;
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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return true;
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
                    hover_revs,
                    camera_key,
                ) {
                    cx.notify();
                }
                return true;
            }

            let (add_r, menu_r) = database::group_header_ops_rects(
                crate::block_flow::FlowRect::new(
                    lane_hit.rect.x,
                    lane_hit.rect.y,
                    lane_hit.rect.w,
                    database::KANBAN_LANE_HEADER_HEIGHT,
                ),
                window.layout_direction().is_rtl(),
            );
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
                hover_revs,
                camera_key,
            ) {
                cx.notify();
            }
            return true;
        }

        false
    }
}
