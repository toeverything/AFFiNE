//! Auxiliary hover controls and markers for `affine:database` overlays.

use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect, PageViewport},
    database::{
        DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction,
        desktop_view_tools_hover_only, view_toolbar_active_rules,
    },
    i18n::Key,
    theme::{IconPaint, Palette, TYPOGRAPHY, icons},
};
use blocksuite_playground_doc::read::DatabaseViewMode;
use ui::{AnyElement, FontWeight, Window, canvas, div, prelude::*, px};

use crate::PlaygroundView;

use super::{
    dnd_table::{collect_table_column_rects, collect_table_row_rects},
    geometry::POPOVER_FIELD_FONT,
    hover::{DatabaseHoverTargetKind, KanbanLaneOpHover},
    paint::paint_inline_box_elements,
};

impl PlaygroundView {
    pub(super) fn paint_inline_search_elements(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
        window: &Window,
    ) -> Vec<AnyElement> {
        let Some(session) = self.database_input.as_ref() else {
            return Vec::new();
        };
        let block_id = session.target.block_id();
        let Some(block) = layout.block(block_id) else {
            return Vec::new();
        };
        let Some(local) = self.database_search_local_rect(block_id) else {
            return Vec::new();
        };
        let box_world = local.translated(block.x, block.y);
        if box_world.y < v.scroll_y || box_world.bottom() > v.scroll_y + v.height {
            return Vec::new();
        }
        let page_local_rect = FlowRect::new(
            v.column_x + box_world.x,
            box_world.y - v.scroll_y,
            box_world.w,
            box_world.h,
        );
        let (font_px, weight) = POPOVER_FIELD_FONT;
        paint_inline_box_elements(
            &session.anchored.input,
            &session.scroll_x,
            &session.laid_cache,
            page_local_rect,
            font_px,
            weight,
            palette,
            caret_alpha,
            Some(ui::snap_id!("page.database_search_caret")),
            window,
        )
    }

    pub(super) fn paint_edgeless_inline_box_elements(
        &self,
        window: &Window,
        cx: &ui::Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(session) = self.database_input.as_ref() else {
            return Vec::new();
        };
        if !(matches!(
            session.target,
            super::inline::DatabaseInlineTarget::DatabaseTitle { .. }
        ) || session.target.is_inline_search())
        {
            return Vec::new();
        }
        let Some((rect, (font, weight))) = self.database_inline_screen_box(window) else {
            return Vec::new();
        };
        let (origin, canvas_size) = self.canvas_rect(window);
        let mut vis = FlowRect::new(
            f32::from(origin.x),
            f32::from(origin.y),
            f32::from(canvas_size.width),
            f32::from(canvas_size.height),
        );
        if let Some(t) = self.active_overlay_target_with_bounds()
            && let (Some(cb), Some(tr)) = (t.content_bounds, t.transform)
        {
            let pad = blocksuite_editor::edgeless::NOTE_CARD_PADDING;
            let note = tr.rect_to_screen(&FlowRect::new(cb.x - pad, cb.y, cb.w + pad, cb.h));
            let x = vis.x.max(note.x);
            let y = vis.y.max(note.y);
            let r = vis.right().min(note.right());
            let b = vis.bottom().min(note.bottom());
            vis = FlowRect::new(x, y, (r - x).max(0.0), (b - y).max(0.0));
        }
        if vis.w <= 0.0
            || vis.h <= 0.0
            || rect.x < vis.x
            || rect.y < vis.y
            || rect.right() > vis.right()
            || rect.bottom() > vis.bottom()
        {
            return Vec::new();
        }
        let (dx, dy) = self.view_window_offset();
        paint_inline_box_elements(
            &session.anchored.input,
            &session.scroll_x,
            &session.laid_cache,
            rect.translated(-dx, -dy),
            font,
            weight,
            &self.theme.palette(),
            self.caret_blink_alpha(self.now_ms(cx)),
            None,
            window,
        )
    }
}

/// Shared floating 24×24 icon op button (mirrors JS `.row-op` / `.card-op` / `.group-header-op`).
pub(super) fn paint_op_button(
    rect: FlowRect,
    icon: IconPaint,
    hovered: bool,
    scale: f32,
    palette: &Palette,
    snapshot_id: ui::SnapshotId,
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

/// The `New Record` button of the view tools (`0.27.5` `DataViewHeaderToolsAddRow`): a bordered
/// button with a 20 px `PlusIcon` and a medium 14 px label.
fn paint_new_record_button(
    rect: FlowRect,
    snapshot_id: ui::SnapshotId,
    label: &'static str,
    scale: f32,
    palette: &Palette,
) -> AnyElement {
    let icon = IconPaint::from_def(&icons::PLUS);
    let color = palette.icon;
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .flex()
        .items_center()
        .gap(px(4.0 * scale))
        .px(px(8.0 * scale))
        .rounded(px(4.0 * scale))
        .border_1()
        .border_color(
            palette
                .theme
                .css_var("--affine-v2-layer-insideBorder-border")
                .unwrap_or(palette.border),
        )
        .font_family(blocksuite_editor::theme::FONT_SANS)
        .text_size(px(TYPOGRAPHY.font_sm_px * scale))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .whitespace_nowrap()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
            )
            .flex_shrink(0.0)
            .w(px(20.0 * scale))
            .h(px(20.0 * scale)),
        )
        .child(label)
        .snapshot(snapshot_id, None)
        .snapshot_text(label)
        .into_any_element()
}

/// Hover-revealed `Calculate ⌄` footer label (`0.27.5` `column-stats-column.ts:230`).
pub(crate) fn paint_calc_footer_hover_label(
    rect: FlowRect,
    id: ui::SharedString,
    label: &'static str,
    hovered: bool,
    scale: f32,
    palette: &Palette,
) -> AnyElement {
    let icon = IconPaint::from_def(&icons::ARROW_DOWN_SMALL);
    let color = palette.text_secondary;
    let icon_sz = px(14.0 * scale);
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .id(id)
        .flex()
        .items_center()
        .gap(px(3.0 * scale))
        .overflow_hidden()
        .px(px(8.0 * scale))
        .font_family(blocksuite_editor::theme::FONT_SANS)
        .text_size(px(TYPOGRAPHY.font_xs_px * scale))
        .text_color(color)
        .opacity(if hovered { 1.0 } else { 0.0 })
        .hover(|style| style.opacity(1.0))
        .child(div().flex_1())
        .child(div().min_w(px(0.0)).truncate().child(label))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
            )
            .flex_shrink(0.0)
            .w(icon_sz)
            .h(icon_sz),
        )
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
    /// Return the footer `group_key` resolved on `self.database_hover` (`0.27.5`
    /// `column-stats-column.ts:37`), automatically respecting popover shielding and clipping.
    pub(crate) fn hovered_calc_footer_group(&self, block_id: &str) -> Option<&str> {
        if !self.database_hover_is_current()
            || self.database_block_has_popover(block_id)
            || self.database_hover.block_id.as_deref() != Some(block_id)
        {
            return None;
        }
        match self.database_hover.target.as_ref()? {
            DatabaseHoverTargetKind::ControlRect { calc_group, .. } => calc_group.as_deref(),
            _ => None,
        }
    }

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
            if self.is_database_block_write_readonly(&block_id) {
                continue;
            }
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
        if self.form_factor.is_touch_form_factor()
            || self.is_database_block_write_readonly(block_id)
        {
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
            if hit.kind == DatabaseAuthoringHitKind::ToolbarNewRecord {
                out.push(paint_new_record_button(
                    rect,
                    ui::snap_id!("{}.{}", block.snapshot_id(), suffix),
                    label.t(self.locale),
                    transform.scale,
                    palette,
                ));
                continue;
            }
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
                    .snapshot(ui::snap_id!("{}.{}", block.snapshot_id(), suffix), None)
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
        let (add_local, menu_local) = blocksuite_editor::database::group_header_ops_rects(
            FlowRect::new(
                lane_rect.x,
                lane_rect.y,
                lane_rect.w,
                blocksuite_editor::database::KANBAN_LANE_HEADER_HEIGHT,
            ),
            window.layout_direction().is_rtl(),
        );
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
                ui::snap_id!("overlay.kanban_lane_op_add"),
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
                ui::snap_id!("overlay.kanban_lane_op_menu"),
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
                .snapshot(ui::snap_id!("overlay.kanban_lane_footer_add"), None)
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
                    .snapshot(ui::snap_id!("overlay.table_resize_guide"), None)
                    .into_any_element(),
            );
        }
    }
}
