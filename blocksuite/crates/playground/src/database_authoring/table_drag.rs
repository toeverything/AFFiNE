//! Table cell area drags from BlockSuite `0.27.5` (`table/pc/controller/selection.ts`).
//! A press on a cell that moves more than 2 px closes the cell editor and selects the area.
//! A drag of the fill handle selects rows in the focused column and fills them on release.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, TableCellRef},
};
use ui::{Context, Window};

use crate::PlaygroundView;

use super::{
    DatabaseDragState,
    dnd_table::{
        collect_table_column_rects, collect_table_row_rects, table_group_at_y, table_group_headers,
    },
    snapshot_database,
};

/// A press that starts a Table area drag once the pointer moves far enough from it.
#[derive(Clone, Debug)]
pub(crate) struct TableAreaDrag {
    pub(super) block_id: String,
    group: Option<String>,
    row_id: String,
    column_id: String,
    start_screen: (f32, f32),
    pub(super) fill: bool,
    pending_checkbox: Option<bool>,
    promoted: bool,
}

/// BlockSuite `isFarEnough`: a drag starts once the pointer moves more than 2 px.
fn far_enough(start: (f32, f32), x: f32, y: f32) -> bool {
    (x - start.0).powi(2) + (y - start.1).powi(2) > 4.0
}

impl PlaygroundView {
    /// Arm an area drag on Table cell `(row_id, column_id)` at block-local `local_y`.
    /// When `fill` is true, arm a fill drag from the focused cell instead.
    /// Skip cells with an open editor so the press places the caret.
    pub(super) fn arm_table_area_drag(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        local_y: f32,
        pos: (f32, f32),
        fill: bool,
    ) -> bool {
        self.arm_table_area_drag_inner(block_id, row_id, column_id, local_y, pos, fill, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn arm_table_area_drag_inner(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        local_y: f32,
        pos: (f32, f32),
        fill: bool,
        pending_checkbox: Option<bool>,
    ) -> bool {
        if self.database_record_sheet.is_some()
            || collect_table_column_rects(&self.flow.database_authoring_hits(block_id)).is_empty()
        {
            return false;
        }
        let st = self.flow.database_state.state_for(block_id);
        if st
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|ed| ed.row_id == row_id && ed.column_id == column_id)
        {
            return false;
        }
        let group = if fill {
            st.focused_group.clone()
        } else {
            self.table_group_at(block_id, local_y)
        };
        self.database_drag = Some(DatabaseDragState::TableArea(TableAreaDrag {
            block_id: block_id.to_string(),
            group,
            row_id: row_id.to_string(),
            column_id: column_id.to_string(),
            start_screen: pos,
            fill,
            pending_checkbox,
            promoted: false,
        }));
        true
    }

    /// Arm an area drag on a desktop Table checkbox cell.
    /// Toggle the checkbox on release if the pointer moves 2 px or less.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn arm_table_checkbox_drag(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        current: bool,
        local_x: f32,
        local_y: f32,
        window: &Window,
    ) -> bool {
        if self.is_database_block_write_readonly(block_id)
            || self.form_factor.is_touch_form_factor()
            || self.database_record_sheet.is_some()
            || self.database_drag.is_some()
        {
            return false;
        }
        let pos = self
            .database_local_rect_to_screen(
                block_id,
                FlowRect::new(local_x, local_y, 1.0, 1.0),
                false,
                window,
            )
            .map_or((local_x, local_y), |r| (r.x, r.y));
        self.arm_table_area_drag_inner(
            block_id,
            row_id,
            column_id,
            local_y,
            pos,
            false,
            Some(current),
        )
    }

    /// Focus a non-editable desktop Table cell (such as `created-time` or `image`) at
    /// `(local_x, local_y)` and arm an area drag from it.
    pub(crate) fn try_arm_table_non_editable_cell_drag(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_database_block_write_readonly(block_id)
            || self.form_factor.is_touch_form_factor()
            || self.database_record_sheet.is_some()
            || self.database_drag.is_some()
        {
            return false;
        }
        let hits = self.flow.database_authoring_hits(block_id);
        let cols = collect_table_column_rects(&hits);
        if cols.is_empty() {
            return false;
        }
        let row_id = collect_table_row_rects(&hits)
            .into_iter()
            .find(|(_, rect)| local_y >= rect.y && local_y <= rect.bottom())
            .map(|(row, _)| row.to_string());
        let code_scroll = self
            .active_overlay_target()
            .and_then(|(_, l, _)| l.block(block_id).and_then(|b| b.body.code_scroll));
        let in_frozen = code_scroll.is_some_and(|cs| cs.area.x > 0.0 && local_x < cs.area.x);
        let x = if in_frozen {
            local_x
        } else {
            local_x + self.database_block_scroll_x(block_id, code_scroll)
        };
        let col_id = cols
            .iter()
            .find(|(_, rect)| x >= rect.x - 4.0 && x <= rect.right() + 4.0)
            .map(|(id, _)| id.clone());
        let (Some(row_id), Some(col_id)) = (row_id, col_id) else {
            return false;
        };
        self.focus_database_table_cell(block_id, &row_id, &col_id, local_y);
        let pos = window
            .as_deref()
            .and_then(|w| {
                self.database_local_rect_to_screen(
                    block_id,
                    FlowRect::new(local_x, local_y, 1.0, 1.0),
                    false,
                    w,
                )
            })
            .map_or((local_x, local_y), |r| (r.x, r.y));
        self.arm_table_area_drag(block_id, &row_id, &col_id, local_y, pos, false);
        cx.notify();
        true
    }

    /// Arm a fill drag from the fill handle of the focused cell of `block_id`.
    pub(super) fn arm_table_fill_drag(&mut self, block_id: &str, pos: (f32, f32)) -> bool {
        let Some((row_id, column_id)) = self
            .flow
            .database_state
            .state_for(block_id)
            .focused_cell
            .clone()
        else {
            return false;
        };
        self.arm_table_area_drag(block_id, &row_id, &column_id, 0.0, pos, true)
    }

    /// Update the selected area during a drag from the start cell to the pointer.
    /// Keep rows inside the start group and clamp columns to the table bounds.
    pub(super) fn update_table_area_drag(
        &mut self,
        mut drag: TableAreaDrag,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !drag.promoted {
            if !far_enough(drag.start_screen, pos_x, pos_y) {
                self.database_drag = Some(DatabaseDragState::TableArea(drag));
                return false;
            }
            drag.promoted = true;
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                Some(window),
                Some(&mut *cx),
            );
            self.flow
                .database_state
                .authoring_mut(&drag.block_id)
                .dismiss_popovers();
            self.sync_database_authoring_input(Some(window), cx);
        }
        self.auto_scroll_database_drag(&drag.block_id, pos_x, pos_y, true, window);
        if let Some((local_x, local_y)) =
            self.database_block_local_coords(&drag.block_id, pos_x, pos_y, window)
        {
            let code_scroll = self
                .active_overlay_target()
                .and_then(|(_, l, _)| l.block(&drag.block_id).and_then(|b| b.body.code_scroll));
            // Keep pointers inside the frozen title column in unscrolled coordinates.
            let in_frozen = code_scroll.is_some_and(|cs| cs.area.x > 0.0 && local_x < cs.area.x);
            let x = if in_frozen {
                local_x
            } else {
                local_x + self.database_block_scroll_x(&drag.block_id, code_scroll)
            };
            let group_headers = table_group_headers(self.flow.database_hits(&drag.block_id));
            let hits = self.flow.database_authoring_hits(&drag.block_id);
            let bands: Vec<(&str, f32)> = collect_table_row_rects(&hits)
                .into_iter()
                .map(|(row, rect)| (row, rect.y))
                .filter(|(_, top)| {
                    table_group_at_y(&group_headers, top + 1.0).map(String::as_str)
                        == drag.group.as_deref()
                })
                .collect();
            // `cellPosition`: the last row whose top lies above the pointer, else the first.
            let end_row = bands
                .iter()
                .rfind(|(_, top)| *top < local_y)
                .or(bands.first())
                .map(|(row, _)| row.to_string());
            let cols = collect_table_column_rects(&hits);
            // Header targets sit 4 px inside their columns.
            let end_col = cols
                .iter()
                .rfind(|(_, rect)| rect.x - 4.0 < x)
                .or(cols.first())
                .map(|(id, _)| id.clone());
            let snap = self.snapshot.clone();
            if let (Some(data), Some(end_row), Some(end_col)) = (
                snap.as_deref()
                    .and_then(|s| snapshot_database(s, &drag.block_id)),
                end_row,
                end_col,
            ) {
                let offset_at = self.utc_offset_resolver();
                self.flow.database_state.select_table_area(
                    &drag.block_id,
                    data,
                    &self.page_titles,
                    &offset_at,
                    TableCellRef {
                        group: drag.group.as_deref(),
                        row_id: &drag.row_id,
                        column_id: &drag.column_id,
                    },
                    TableCellRef {
                        group: drag.group.as_deref(),
                        row_id: &end_row,
                        column_id: &end_col,
                    },
                    drag.fill,
                );
            }
        }
        self.database_drag = Some(DatabaseDragState::TableArea(drag));
        cx.notify();
        true
    }

    /// End an area drag. A fill drag fills its area in one undo step, and an unpromoted
    /// checkbox press toggles its cell on release.
    pub(super) fn commit_table_area_drag(
        &mut self,
        drag: TableAreaDrag,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !drag.promoted {
            if let Some(current) = drag.pending_checkbox {
                self.dispatch_database_hit(
                    &drag.block_id,
                    &database::DatabaseHitKind::ToggleCheckbox {
                        row_id: drag.row_id,
                        column_id: drag.column_id,
                        current,
                    },
                    Some(window),
                    cx,
                );
                return true;
            }
            return false;
        }
        if !drag.fill {
            cx.notify();
            return true;
        }
        let snap = self.snapshot.clone();
        let Some(data) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &drag.block_id))
        else {
            return true;
        };
        if self.is_database_block_write_readonly(&drag.block_id) {
            return true;
        }
        let offset_at = self.utc_offset_resolver();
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
            let res = database::fill_table_area(
                page,
                &mut self.flow.database_state,
                &drag.block_id,
                data,
                &self.page_titles,
                &offset_at,
                now_ms,
            );
            let _ = page.stop_capturing();
            res.unwrap_or(false)
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
        } else {
            cx.notify();
        }
        true
    }
}
