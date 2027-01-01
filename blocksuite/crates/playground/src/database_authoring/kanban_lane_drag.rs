//! Pointer tracking and drop commits for Kanban lane headers.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
};
use blocksuite_playground_doc::read::{DatabaseData, DatabaseView, DatabaseViewMode};
use ui::{Context, Window};

use crate::PlaygroundView;

use super::{
    DatabaseDragState,
    dnd::{DROP_SETTLE_DURATION_MS, DatabaseDropSettle, DatabaseSettleKind},
};

#[derive(Clone, Debug)]
pub(crate) struct KanbanLaneDrag {
    pub(super) block_id: String,
    view_id: String,
    column_id: String,
    pub(super) key: String,
    start_x: f32,
    grab_x: f32,
    pub(super) ghost: FlowRect,
    pub(super) promoted: bool,
    pub(super) target: Option<LaneDrop>,
}

#[derive(Clone, Debug)]
pub(super) struct LaneDrop {
    key: String,
    side: LaneDropSide,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LaneDropSide {
    Before,
    After,
}

fn lane_key(hit: &DatabaseAuthoringHit) -> Option<&str> {
    match &hit.kind {
        DatabaseAuthoringHitKind::KanbanLaneDropTarget { bucket_key, .. } => Some(bucket_key),
        _ => None,
    }
}

impl PlaygroundView {
    fn reorderable_kanban_view<'a>(
        &self,
        block_id: &str,
        data: &'a DatabaseData,
    ) -> Option<(&'a DatabaseView, String)> {
        let active = self.flow.database_state.state_for(block_id).active_view_id;
        let view = active
            .and_then(|id| data.views.iter().find(|v| v.id == id))
            .or_else(|| data.views.first())?;
        if view.mode != DatabaseViewMode::Kanban {
            return None;
        }
        let group = database::resolve_effective_group_by(view, data)?;
        // The date comparator owns the order of chronological groups.
        let column = data.columns.iter().find(|c| c.id == group.column_id)?;
        (column.column_type != "date" && !group.name.starts_with("date"))
            .then_some((view, group.column_id))
    }

    pub(super) fn kanban_lane_header(&self, block_id: &str, key: &str) -> Option<FlowRect> {
        self.flow
            .database_authoring_hits(block_id)
            .iter()
            .find(|hit| lane_key(hit) == Some(key))?
            .kanban_lane_header()
    }

    pub(super) fn arm_kanban_lane_drag(
        &mut self,
        block_id: &str,
        content_x: f32,
        local_y: f32,
        pos_x: f32,
        window: &Window,
    ) -> bool {
        let lane = self
            .flow
            .database_authoring_hits(block_id)
            .iter()
            .find_map(|hit| {
                let key = lane_key(hit)?;
                let header = hit.kanban_lane_header()?;
                (key != "Ungroups" && header.contains(content_x, local_y)).then_some((key, header))
            });
        let Some((key, header)) = lane else {
            return false;
        };
        let Some((view, column_id)) = self
            .database_data(block_id)
            .and_then(|data| self.reorderable_kanban_view(block_id, data))
        else {
            return false;
        };
        let Some(ghost) = self.database_local_rect_to_screen(block_id, header, true, window) else {
            return false;
        };
        self.database_drag = Some(DatabaseDragState::KanbanLane(KanbanLaneDrag {
            block_id: block_id.to_string(),
            view_id: view.id.clone(),
            column_id,
            key: key.to_string(),
            start_x: pos_x,
            grab_x: pos_x - ghost.x,
            ghost,
            promoted: false,
            target: None,
        }));
        true
    }

    pub(super) fn update_kanban_lane_drag(
        &mut self,
        mut drag: KanbanLaneDrag,
        pos_x: f32,
        pos_y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        drag.promoted |= (pos_x - drag.start_x).abs() >= 4.0;
        if drag.promoted {
            self.auto_scroll_database_drag(&drag.block_id, pos_x, pos_y, true, window);
            let center = |rect: FlowRect| rect.x + rect.w * 0.5;
            let ghost_x = pos_x - drag.grab_x;
            let ghost_center = ghost_x + drag.ghost.w * 0.5;
            // One pass finds the dragged lane and the lane nearest to the ghost center.
            let mut source = None;
            let mut nearest: Option<(&str, FlowRect, f32)> = None;
            for hit in self.flow.database_authoring_hits(&drag.block_id) {
                let Some(key) = lane_key(hit) else {
                    continue;
                };
                if source.is_none() && key == drag.key {
                    source = Some(hit.rect);
                }
                let Some(screen) =
                    self.database_local_rect_to_screen(&drag.block_id, hit.rect, true, window)
                else {
                    continue;
                };
                let distance = (center(screen) - ghost_center).abs();
                if nearest.is_none_or(|(_, _, best)| distance < best) {
                    nearest = Some((key, hit.rect, distance));
                }
            }
            let drop = source.zip(nearest).and_then(|(source, (key, target, _))| {
                if key == drag.key || key == "Ungroups" {
                    return None;
                }
                let after = (target.x > source.x) ^ window.layout_direction().is_rtl();
                let side = if after {
                    LaneDropSide::After
                } else {
                    LaneDropSide::Before
                };
                Some((key, side))
            });
            match (drop, &mut drag.target) {
                (Some((key, side)), Some(target)) if target.key == key => target.side = side,
                (drop, target) => {
                    *target = drop.map(|(key, side)| LaneDrop {
                        key: key.into(),
                        side,
                    });
                }
            }
            drag.ghost.x = ghost_x;
            if let Some(source) = source
                && let Some(rect) =
                    self.database_local_rect_to_screen(&drag.block_id, source, true, window)
            {
                drag.ghost.y = rect.y;
            }
            cx.notify();
        }
        self.database_drag = Some(DatabaseDragState::KanbanLane(drag));
        true
    }

    pub(super) fn kanban_lane_drop_line(
        &self,
        drag: &KanbanLaneDrag,
        window: &Window,
    ) -> Option<FlowRect> {
        let drop = drag.target.as_ref()?;
        let mut target = None;
        let mut height = 0.0_f32;
        for hit in self.flow.database_authoring_hits(&drag.block_id) {
            let Some(key) = lane_key(hit) else {
                continue;
            };
            if target.is_none() && key == drop.key {
                target = Some(hit.rect);
            }
            height = height.max(hit.rect.h);
        }
        let target = target?;
        let right = (drop.side == LaneDropSide::After) ^ window.layout_direction().is_rtl();
        let x = if right {
            target.right() - 2.0
        } else {
            target.x
        };
        self.database_clipped_local_rect_to_screen(
            &drag.block_id,
            FlowRect::new(x, target.y, 2.0, height),
            true,
            window,
        )
    }

    pub(super) fn commit_kanban_lane_drag(
        &mut self,
        drag: KanbanLaneDrag,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.apply_kanban_lane_drop(&drag, now_ms, cx) {
            self.database_settle = Some(DatabaseDropSettle {
                kind: DatabaseSettleKind::KanbanLane {
                    block_id: drag.block_id,
                    key: drag.key,
                    from_rect: drag.ghost,
                },
                start_ms: self.now_ms(cx),
                duration_ms: DROP_SETTLE_DURATION_MS,
            });
        }
        cx.notify();
        true
    }

    fn apply_kanban_lane_drop(
        &mut self,
        drag: &KanbanLaneDrag,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = &drag.target else {
            return false;
        };
        let Some(data) = self.database_data(&drag.block_id) else {
            return false;
        };
        let Some((view, column_id)) = self.reorderable_kanban_view(&drag.block_id, data) else {
            return false;
        };
        if view.id != drag.view_id || column_id != drag.column_id {
            return false;
        }
        let Some((_, group, visible, buckets)) = self.resolve_grouped_buckets(&drag.block_id, data)
        else {
            return false;
        };
        if ![&drag.key, &target.key]
            .into_iter()
            .all(|key| visible.iter().any(|bucket| bucket.key == *key))
        {
            return false;
        }
        let mut keys: Vec<_> = buckets.into_iter().map(|bucket| bucket.key).collect();
        let descending = group.sort.as_deref() == Some("desc");
        if descending {
            keys.reverse();
        }
        if self.is_database_block_write_readonly(&drag.block_id) {
            return false;
        }
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let committed = self
            .page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page_mut(id))
            .is_some_and(|page| {
                page.move_database_kanban_lane(
                    &drag.block_id,
                    &drag.view_id,
                    &keys,
                    &drag.key,
                    (
                        &target.key,
                        (target.side == LaneDropSide::After) ^ descending,
                    ),
                    now_ms,
                )
                .is_ok_and(|commit| commit.is_some())
            });
        if committed {
            self.sync_after_database_mutation(before_sv, cx);
        }
        committed
    }
}
