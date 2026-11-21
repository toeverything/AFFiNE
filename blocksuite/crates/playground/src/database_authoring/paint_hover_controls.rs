//! Auxiliary hover controls and markers for `affine:database` overlays.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction,
        desktop_view_tools_hover_only, view_toolbar_active_rules,
    },
    i18n::Key,
    theme::{IconPaint, Palette, TYPOGRAPHY, icons},
};
use blocksuite_playground_doc::read::DatabaseViewMode;
use ui::{AnyElement, Window, canvas, div, prelude::*, px};

use crate::PlaygroundView;

use super::{
    dnd_table::{collect_table_column_rects, collect_table_row_rects},
    hover::{DatabaseHoverTargetKind, KanbanLaneOpHover, kanban_lane_header_ops_rects},
};

/// Shared floating 24×24 icon op button (mirrors JS `.row-op` / `.card-op` / `.group-header-op`).
pub(super) fn paint_op_button(
    rect: FlowRect,
    icon: IconPaint,
    hovered: bool,
    scale: f32,
    palette: &Palette,
    snapshot_id: &'static str,
) -> AnyElement {
    let color = if hovered {
        palette.text_primary
    } else {
        palette.icon
    };
    let mut inner = div()
        .size_full()
        .rounded(px(3.0 * scale))
        .flex()
        .items_center()
        .justify_center();
    if hovered {
        inner = inner.bg(palette.hover);
    }
    let icon_sz = px(16.0 * scale);
    inner = inner.child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
        )
        .w(icon_sz)
        .h(icon_sz),
    );
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(px(4.0 * scale))
        .bg(palette.background)
        .border_1()
        .border_color(palette.border)
        .shadow(palette.theme.shadows("--affine-button-shadow").into())
        .snapshot(snapshot_id, None)
        .child(inner)
        .into_any_element()
}

/// A 14 px row or select-all checkbox centered in its gutter target `rect` (screen space).
fn paint_row_checkbox(
    rect: FlowRect,
    checked: bool,
    partial: bool,
    scale: f32,
    palette: &Palette,
    snapshot_id: ui::SnapshotId,
) -> AnyElement {
    let icon = IconPaint::from_def(if checked {
        &icons::CHECKBOX_CHECKED_SOLID
    } else {
        &icons::CHECKBOX_UNCHECKED
    });
    let color = if checked || partial {
        palette.brand
    } else {
        palette.icon
    };
    let size = 14.0 * scale;
    div()
        .absolute()
        .left(px(rect.x + (rect.w - size) * 0.5))
        .top(px(rect.y + (rect.h.min(34.0 * scale) - size) * 0.5))
        .w(px(size))
        .h(px(size))
        .snapshot(snapshot_id, None)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
            )
            .size_full(),
        )
        .into_any_element()
}

impl PlaygroundView {
    /// Row checkboxes of checked rows and of the hovered row, and the select-all checkbox of a
    /// hovered table or of a table with checked rows.
    pub(super) fn database_row_checkbox_elements(
        &self,
        scale: f32,
        clip: Option<FlowRect>,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.is_database_write_readonly() {
            return out;
        }
        let hover_current = self.database_hover_is_current();
        let hovered_block = hover_current
            .then_some(self.database_hover.block_id.as_deref())
            .flatten();
        let hovered_row = match hover_current
            .then_some(self.database_hover.target.as_ref())
            .flatten()
        {
            Some(DatabaseHoverTargetKind::TableRow { row_id, .. }) => Some(row_id.as_str()),
            _ => None,
        };
        let hovering_table = hover_current
            && matches!(
                self.database_hover.target,
                Some(
                    DatabaseHoverTargetKind::TableRow { .. }
                        | DatabaseHoverTargetKind::TableHeader { .. }
                )
            );
        let mut blocks: Vec<String> = self
            .flow
            .database_state
            .states()
            .filter(|(_, st)| !st.selected_rows.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        if let Some(id) = hovered_block.filter(|id| !blocks.iter().any(|b| b == id)) {
            blocks.push(id.to_string());
        }
        let no_rows = std::collections::BTreeSet::new();
        for block_id in blocks {
            let selected = self
                .flow
                .database_state
                .ui_state(&block_id)
                .map_or(&no_rows, |st| &st.selected_rows);
            let hovered_here = hovered_block == Some(block_id.as_str());
            for hit in self.flow.database_authoring_hits(&block_id) {
                let DatabaseAuthoringHitKind::View(action) = &hit.kind else {
                    continue;
                };
                let (checked, partial, id) = match action {
                    DatabaseViewAction::ToggleRowSelected { row_id } => {
                        let checked = selected.contains(row_id);
                        if !checked && !(hovered_here && hovered_row == Some(row_id.as_str())) {
                            continue;
                        }
                        (
                            checked,
                            false,
                            ui::snap_id!("overlay.table_row_checkbox.{row_id}"),
                        )
                    }
                    DatabaseViewAction::ToggleAllRowsSelected { row_ids } => {
                        let count = row_ids.iter().filter(|id| selected.contains(*id)).count();
                        if count == 0 && !(hovered_here && hovering_table) {
                            continue;
                        }
                        (
                            count == row_ids.len(),
                            count > 0,
                            ui::snap_id!("overlay.table_select_all"),
                        )
                    }
                    _ => continue,
                };
                if let Some(sr) =
                    self.database_local_rect_to_screen(&block_id, hit.rect, false, window)
                    && clip.is_none_or(|c| {
                        sr.bottom() > c.y
                            && sr.y < c.bottom()
                            && sr.right() > c.x
                            && sr.x < c.right()
                    })
                {
                    out.push(paint_row_checkbox(sr, checked, partial, scale, palette, id));
                }
            }
        }
        out
    }

    pub(super) fn paint_hovered_database_view_tools(
        &self,
        block_id: &str,
        content_bounds: Option<FlowRect>,
        palette: &Palette,
        window: &Window,
        out: &mut Vec<AnyElement>,
    ) {
        if self.form_factor.is_touch_form_factor() || self.is_database_write_readonly() {
            return;
        }
        let Some(data) = self.database_data(block_id) else {
            return;
        };
        let state = self.flow.database_state.ui_state(block_id);
        let view = state
            .and_then(|s| s.active_view_id.as_ref())
            .and_then(|id| data.views.iter().find(|v| &v.id == id))
            .or_else(|| data.views.first());
        let mode = view.map_or(&DatabaseViewMode::Table, |v| &v.mode);
        if !desktop_view_tools_hover_only(mode, state) {
            return;
        }
        let (has_filter, has_sort) = view.map_or((false, false), view_toolbar_active_rules);
        let Some((layout, transform)) = self.database_flow_transform(window) else {
            return;
        };
        let Some(block) = layout.block(block_id) else {
            return;
        };
        let (origin, size) = self.canvas_rect(window);
        let view_bounds = FlowRect::new(
            f32::from(origin.x),
            f32::from(origin.y),
            f32::from(size.width),
            f32::from(size.height),
        );
        let hits = self.flow.database_authoring_hits(block_id);
        let tools = hits
            .iter()
            .skip_while(|hit| hit.kind.view_tool_icon().is_none())
            .map_while(|hit| hit.kind.view_tool_icon().map(|tool| (hit, tool)));
        for (hit, (icon, suffix, label)) in tools {
            let local_rect = hit.rect.translated(block.x, block.y);
            if content_bounds.is_some_and(|cb| {
                local_rect.y < cb.y
                    || local_rect.bottom() > cb.bottom()
                    || local_rect.right() > cb.right()
            }) {
                continue;
            }
            let rect = transform.rect_to_screen(&local_rect);
            if !view_bounds.contains(rect.x, rect.y)
                || !view_bounds.contains(rect.right(), rect.bottom())
            {
                continue;
            }
            let icon = IconPaint::from_def(icon);
            let color = match hit.kind {
                DatabaseAuthoringHitKind::ToolbarToggleFilter if has_filter => palette.brand,
                DatabaseAuthoringHitKind::ToolbarToggleSort if has_sort => palette.brand,
                _ => palette.icon,
            };
            let size = px(16.0 * transform.scale);
            out.push(
                div()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                icon.paint(bounds, color, window, cx);
                            },
                        )
                        .w(size)
                        .h(size),
                    )
                    .snapshot(format_args!("{}.{}", block.snapshot_id(), suffix), None)
                    .snapshot_text(label.t(self.locale))
                    .into_any_element(),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_kanban_lane_hover_ops(
        &self,
        block_id: &str,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        op_hover: Option<KanbanLaneOpHover>,
        scale: f32,
        clip: Option<FlowRect>,
        palette: &Palette,
        window: &Window,
        out: &mut Vec<AnyElement>,
    ) {
        let visible = |sr: FlowRect| {
            clip.is_none_or(|c| {
                sr.bottom() > c.y && sr.y < c.bottom() && sr.right() > c.x && sr.x < c.right()
            })
        };
        let (add_local, menu_local) = kanban_lane_header_ops_rects(lane_rect);
        if let Some(sr) =
            self.database_clipped_local_rect_to_screen(block_id, add_local, true, window)
            && visible(sr)
        {
            out.push(paint_op_button(
                sr,
                IconPaint::from_def(&icons::PLUS),
                op_hover == Some(KanbanLaneOpHover::AddStart),
                scale,
                palette,
                "overlay.kanban_lane_op_add",
            ));
        }
        if let Some(sr) =
            self.database_clipped_local_rect_to_screen(block_id, menu_local, true, window)
            && visible(sr)
        {
            out.push(paint_op_button(
                sr,
                IconPaint::from_def(&icons::MORE_HORIZONTAL),
                op_hover == Some(KanbanLaneOpHover::Menu),
                scale,
                palette,
                "overlay.kanban_lane_op_menu",
            ));
        }
        if let Some(fr) = footer_rect
            && let Some(sr) = self.database_clipped_local_rect_to_screen(block_id, fr, true, window)
            && visible(sr)
        {
            let hovered_btn = op_hover == Some(KanbanLaneOpHover::FooterAdd);
            let ink = if hovered_btn {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            let mut el = div()
                .absolute()
                .left(px(sr.x))
                .top(px(sr.y))
                .w(px(sr.w))
                .h(px(sr.h))
                .px(px(6.0 * scale))
                .rounded(px(4.0 * scale))
                .flex()
                .items_center()
                .gap(px(4.0 * scale))
                .text_size(px((TYPOGRAPHY.font_xs_px + 1.0) * scale))
                .text_color(ink)
                .snapshot("overlay.kanban_lane_footer_add", None)
                .child(Key::EditorDatabaseKanbanAdd.t(self.locale));
            if hovered_btn {
                el = el.bg(palette.hover);
            }
            out.push(el.into_any_element());
        }
    }

    /// Paint the 2 px brand column resize guide spanning only the current group (or full table
    /// when ungrouped).
    pub(super) fn push_group_scoped_table_resize_guide(
        &self,
        block_id: &str,
        column_id: &str,
        palette: &Palette,
        window: &Window,
        out: &mut Vec<AnyElement>,
    ) {
        let hits = self.flow.database_authoring_hits(block_id);
        let Some(handle) = hits.iter().find(|h| {
            matches!(
                &h.kind,
                DatabaseAuthoringHitKind::ResizeColumnHandle { column_id: cid, .. } if cid == column_id
            )
        }) else {
            return;
        };
        let cols = collect_table_column_rects(hits);
        let rows = collect_table_row_rects(hits);
        let top = cols.first().map_or(handle.rect.y, |(_, r)| r.y);
        // When grouped, stop at the second group header if present so the guide spans only the
        // first group under the header instead of crossing unrelated group headers.
        let second_group_y = self
            .flow
            .database_hits(block_id)
            .iter()
            .filter(|h| matches!(h.kind, DatabaseHitKind::ToggleGroup { .. }))
            .map(|h| h.rect.y)
            .nth(1);
        let bottom = match second_group_y {
            Some(gy) => rows
                .iter()
                .filter(|(_, r)| r.bottom() <= gy + 1.0)
                .map(|(_, r)| r.bottom())
                .fold(handle.rect.bottom(), f32::max),
            None => rows
                .last()
                .map_or(handle.rect.bottom(), |(_, r)| r.bottom()),
        };
        let guide_x = handle.rect.x + handle.rect.w * 0.5 - 1.0;
        let guide_h = (bottom - top).max(handle.rect.h);
        if let Some(sr) = self.database_local_rect_to_screen(
            block_id,
            FlowRect::new(guide_x, top, 2.0, guide_h),
            handle.scrolls_x,
            window,
        ) {
            out.push(
                div()
                    .absolute()
                    .left(px(sr.x))
                    .top(px(sr.y))
                    .w(px(sr.w.max(1.5)))
                    .h(px(sr.h))
                    .bg(palette.brand)
                    .snapshot("overlay.table_resize_guide", None)
                    .into_any_element(),
            );
        }
    }
}
