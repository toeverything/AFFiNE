//! Paint-only hover overlay for `affine:database` (`Table`, `Kanban`, `Calendar`, and popovers).
//!
//! Renders hover fills, the `4×12` JS Table row grip, Table/Kanban `OPEN` & `…` op buttons,
//! Kanban lane header `+` / `…` & footer `+ Add`, Calendar day hover tint & `+ New row`,
//! Calendar event hover tint & `6px` resize handles, and group-scoped column resize guides.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::ROW_SELECT_GUTTER_W,
    i18n::Key,
    theme::{IconPaint, Palette, TYPOGRAPHY, icons},
};
use ui::{AnyElement, Div, FontWeight, Hsla, Window, div, prelude::*, px};

use crate::PlaygroundView;

use super::hover::{
    CardOpHover, DatabaseHoverTargetKind, GRIP_GUTTER_W, KanbanLaneOpHover, RowOpHover,
    calendar_day_new_row_rect, kanban_card_ops_rects, link_cell_edit_rect, table_row_ops_rects,
};
use super::paint::{hover_ops_cluster_rect, paint_hover_ops_backdrop};
use super::paint_hover_controls::paint_op_button;

/// Shared hover fill quad (mirrors JS `.dv-hover` / `hover`). A caller that names it in the
/// frame snapshot adds `.snapshot(..)` before `.into_any_element()`.
pub(super) fn paint_hover_fill(rect: FlowRect, radius: f32, color: Hsla) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(px(radius))
        .bg(color)
}

impl PlaygroundView {
    /// Paint-only hover overlay elements for `self.database_hover` (zero layout invalidation).
    pub(crate) fn database_hover_overlay_elements(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        let target_info = self.active_overlay_target_with_bounds();
        let scale = target_info
            .as_ref()
            .and_then(|t| t.transform)
            .map_or(1.0, |t| t.scale);
        let content_bounds = target_info.as_ref().and_then(|t| t.content_bounds);
        let clip = target_info.as_ref().and_then(|t| {
            let (cb, tr) = (t.content_bounds?, t.transform?);
            let pad = blocksuite_editor::edgeless::NOTE_CARD_PADDING;
            let note_screen = tr.rect_to_screen(&FlowRect::new(cb.x - pad, cb.y, cb.w + pad, cb.h));
            let (origin, size) = self.canvas_rect(window);
            let x = note_screen.x.max(f32::from(origin.x));
            let y = note_screen.y.max(f32::from(origin.y));
            let r = note_screen
                .right()
                .min(f32::from(origin.x) + f32::from(size.width));
            let b = note_screen
                .bottom()
                .min(f32::from(origin.y) + f32::from(size.height));
            Some(FlowRect::new(x, y, (r - x).max(0.0), (b - y).max(0.0)))
        });
        let wrap_clipped = |out: Vec<AnyElement>| -> Vec<AnyElement> {
            match clip {
                Some(c) if !out.is_empty() && (c.w <= 0.0 || c.h <= 0.0) => Vec::new(),
                Some(c) if !out.is_empty() => vec![
                    div()
                        .absolute()
                        .left(px(c.x))
                        .top(px(c.y))
                        .w(px(c.w))
                        .h(px(c.h))
                        .overflow_hidden()
                        .child(div().absolute().left(px(-c.x)).top(px(-c.y)).children(out))
                        .into_any_element(),
                ],
                _ => out,
            }
        };
        let mut out = self.paint_database_overflow_indicators(scale, clip, palette, window);
        out.extend(self.database_row_checkbox_elements(scale, clip, palette, window));
        if self.database_drag.is_some()
            || self.database_hover_suppressed_by_modal_or_menu()
            || !self.database_hover_is_current()
            || self.database_hover.last_pointer.is_some_and(|(px, py)| {
                let (vx, vy) = self.point_in_view(ui::point(ui::px(px), ui::px(py)));
                self.overlays.shields_point(vx, vy)
                    || self
                        .doc_panel_screen_rect(window)
                        .is_some_and(|r| r.contains(px, py))
            })
        {
            return wrap_clipped(out);
        }
        let Some(block_id) = self.database_hover.block_id.as_deref() else {
            return wrap_clipped(out);
        };
        let Some(target) = self.database_hover.target.as_ref() else {
            self.paint_hovered_database_view_tools(
                block_id,
                content_bounds,
                palette,
                window,
                &mut out,
            );
            return wrap_clipped(out);
        };
        let readonly = self.is_database_block_write_readonly(block_id);
        // The row whose cell is being edited never shows its `OPEN` and `…` buttons.
        let editing_row = self
            .flow
            .database_state
            .ui_state(block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let row_editing = |row_id: &str| editing_row == Some(row_id);
        let visible = |sr: FlowRect| {
            clip.is_none_or(|c| {
                sr.bottom() > c.y && sr.y < c.bottom() && sr.right() > c.x && sr.x < c.right()
            })
        };

        match target {
            DatabaseHoverTargetKind::PopoverItem { .. }
            | DatabaseHoverTargetKind::PopoverBackground => {}
            DatabaseHoverTargetKind::ControlRect {
                rect,
                scrolls_x,
                radius,
                ..
            } => {
                // An open popover takes the hover; a control under it can change size meanwhile.
                if !self.database_block_has_popover(block_id)
                    && let Some(sr) = if *scrolls_x {
                        self.database_clipped_local_rect_to_screen(block_id, *rect, true, window)
                    } else {
                        self.database_local_rect_to_screen(block_id, *rect, false, window)
                    }
                    && visible(sr)
                {
                    out.push(
                        paint_hover_fill(sr, *radius * scale, palette.hover).into_any_element(),
                    );
                }
            }
            DatabaseHoverTargetKind::TableHeader { rect, .. } => {
                let scrolls = self.table_rect_scrolls(block_id, *rect);
                if let Some(sr) =
                    self.database_clipped_local_rect_to_screen(block_id, *rect, scrolls, window)
                    && visible(sr)
                {
                    out.push(
                        paint_hover_fill(sr, 0.0, palette.hover)
                            .snapshot(ui::snap_id!("overlay.table_header_hover"), None)
                            .into_any_element(),
                    );
                    // Logical-end `.control-r` 4 px × 32 % resize grip bar; hide when the
                    // logical-end edge is clipped outside the horizontal scroll viewport.
                    let is_rtl = window.layout_direction().is_rtl();
                    let end_visible = self
                        .database_local_rect_to_screen(block_id, *rect, scrolls, window)
                        .is_some_and(|raw| {
                            if is_rtl {
                                (sr.x - raw.x).abs() < 1.0
                            } else {
                                (sr.right() - raw.right()).abs() < 1.0
                            }
                        });
                    if end_visible {
                        let grip_h = (sr.h * 0.45).clamp(10.0 * scale, 16.0 * scale);
                        let grip_x = if is_rtl {
                            sr.x + 3.0 * scale
                        } else {
                            (sr.right() - 6.0 * scale).max(sr.x)
                        };
                        let grip = FlowRect::new(
                            grip_x,
                            sr.y + (sr.h - grip_h) * 0.5,
                            3.0 * scale,
                            grip_h,
                        );
                        out.push(
                            paint_hover_fill(grip, 1.5 * scale, palette.placeholder.opacity(0.75))
                                .into_any_element(),
                        );
                    }
                }
            }
            DatabaseHoverTargetKind::TableResizeHandle { column_id, .. } => {
                self.push_group_scoped_table_resize_guide(
                    block_id, column_id, palette, window, &mut out,
                );
            }
            DatabaseHoverTargetKind::TableRow {
                row_id,
                row_rect,
                title_rect,
                link_cell,
                op_hover,
                ..
            } => {
                // 1. Left-gutter JS `4×12` vertical bar grip (replaces Edgeless 6-dot pill).
                let gutter_x =
                    super::dnd_table::table_gutter_x(self.flow.database_authoring_hits(block_id))
                        .unwrap_or(row_rect.x);
                let handle_local = FlowRect::new(
                    gutter_x - GRIP_GUTTER_W,
                    row_rect.y + ((row_rect.h - 12.0) * 0.5).max(2.0) - 4.0,
                    GRIP_GUTTER_W - ROW_SELECT_GUTTER_W - 2.0,
                    20.0,
                );
                if !readonly
                    && let Some(sr) =
                        self.database_local_rect_to_screen(block_id, handle_local, false, window)
                    && visible(sr)
                {
                    let grip_hovered = matches!(op_hover, Some(RowOpHover::Grip));
                    let bar_w = if grip_hovered { 2.0 } else { 4.0 } * scale;
                    let bar_color = if grip_hovered {
                        palette.brand
                    } else {
                        palette.placeholder
                    };
                    out.push(
                        div()
                            .absolute()
                            .left(px(sr.x))
                            .top(px(sr.y))
                            .w(px(sr.w))
                            .h(px(sr.h))
                            .flex()
                            .items_center()
                            .justify_center()
                            .snapshot(ui::snap_id!("overlay.table_row_drag_handle"), None)
                            .child(
                                div()
                                    .w(px(bar_w))
                                    .h(px(12.0 * scale))
                                    .rounded(px(2.0 * scale))
                                    .bg(bar_color),
                            )
                            .into_any_element(),
                    );
                }

                // 2. Title cell inline-end 24×24 Expand + `…` icon buttons (`0.27.5` `row.ts`).
                if let Some(tr) = title_rect
                    && !row_editing(row_id)
                {
                    let (peek_local, menu_local) = table_row_ops_rects(*tr);
                    let scrolls = self.table_rect_scrolls(block_id, *tr);
                    let peek_sr = self
                        .database_clipped_local_rect_to_screen(
                            block_id, peek_local, scrolls, window,
                        )
                        .filter(|sr| visible(*sr));
                    let menu_sr = (!readonly)
                        .then(|| {
                            self.database_clipped_local_rect_to_screen(
                                block_id, menu_local, scrolls, window,
                            )
                            .filter(|sr| visible(*sr))
                        })
                        .flatten();
                    if let Some(cluster) = hover_ops_cluster_rect(peek_sr, menu_sr, scale) {
                        out.push(paint_hover_ops_backdrop(
                            cluster,
                            16.0 * scale,
                            palette.background,
                            window.layout_direction().is_rtl(),
                        ));
                    }
                    if let Some(sr) = peek_sr {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::CENTER_PEEK),
                            matches!(op_hover, Some(RowOpHover::Peek)),
                            scale,
                            palette,
                            ui::snap_id!("overlay.table_row_op_peek"),
                        ));
                    }
                    if let Some(sr) = menu_sr {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::MORE_HORIZONTAL),
                            matches!(op_hover, Some(RowOpHover::Menu)),
                            scale,
                            palette,
                            ui::snap_id!("overlay.table_row_op_menu"),
                        ));
                    }
                }

                // 3. Link cell hover edit icon button.
                if !readonly
                    && let Some((_, lr)) = link_cell
                    && let Some(sr) = self.database_clipped_local_rect_to_screen(
                        block_id,
                        link_cell_edit_rect(*lr),
                        true,
                        window,
                    )
                    && visible(sr)
                {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::PEN),
                        matches!(op_hover, Some(RowOpHover::LinkEdit { .. })),
                        scale,
                        palette,
                        ui::snap_id!("overlay.table_link_op_edit"),
                    ));
                }
            }
            DatabaseHoverTargetKind::TableGroup {
                group_rect,
                op_hover,
                ..
            } => {
                if let Some(sr) =
                    self.database_clipped_local_rect_to_screen(block_id, *group_rect, false, window)
                    && visible(sr)
                {
                    out.push(
                        paint_hover_fill(sr, 0.0, palette.hover.opacity(0.65))
                            .snapshot(ui::snap_id!("overlay.table_group_hover"), None)
                            .into_any_element(),
                    );
                }
                if !readonly {
                    let (add_local, menu_local) =
                        blocksuite_editor::database::group_header_ops_rects(
                            *group_rect,
                            window.layout_direction().is_rtl(),
                        );
                    if let Some(sr) = self
                        .database_clipped_local_rect_to_screen(block_id, add_local, false, window)
                        && visible(sr)
                    {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::PLUS),
                            *op_hover == Some(KanbanLaneOpHover::AddStart),
                            scale,
                            palette,
                            ui::snap_id!("overlay.table_group_op_add"),
                        ));
                    }
                    if let Some(sr) = self
                        .database_clipped_local_rect_to_screen(block_id, menu_local, false, window)
                        && visible(sr)
                    {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::MORE_HORIZONTAL),
                            *op_hover == Some(KanbanLaneOpHover::Menu),
                            scale,
                            palette,
                            ui::snap_id!("overlay.table_group_op_menu"),
                        ));
                    }
                }
            }
            DatabaseHoverTargetKind::KanbanLane {
                lane_rect,
                footer_rect,
                op_hover,
                ..
            } => {
                if !readonly {
                    self.push_kanban_lane_hover_ops(
                        block_id,
                        *lane_rect,
                        *footer_rect,
                        *op_hover,
                        scale,
                        clip,
                        palette,
                        window,
                        &mut out,
                    );
                }
            }
            DatabaseHoverTargetKind::KanbanCard {
                row_id,
                card_rect,
                lane_rect,
                footer_rect,
                op_hover,
                ..
            } => {
                if !readonly {
                    self.push_kanban_lane_hover_ops(
                        block_id,
                        *lane_rect,
                        *footer_rect,
                        None,
                        scale,
                        clip,
                        palette,
                        window,
                        &mut out,
                    );
                }
                if let Some(sr) =
                    self.database_clipped_local_rect_to_screen(block_id, *card_rect, true, window)
                    && visible(sr)
                {
                    out.push(
                        paint_hover_fill(sr, 8.0 * scale, palette.hover.opacity(0.55))
                            .snapshot(ui::snap_id!("overlay.kanban_card_hover"), None)
                            .into_any_element(),
                    );
                }
                let (peek_local, menu_local) = kanban_card_ops_rects(*card_rect);
                if row_editing(row_id) {
                    return wrap_clipped(out);
                }
                let peek_sr = self
                    .database_clipped_local_rect_to_screen(block_id, peek_local, true, window)
                    .filter(|sr| visible(*sr));
                let menu_sr = (!readonly)
                    .then(|| {
                        self.database_clipped_local_rect_to_screen(
                            block_id, menu_local, true, window,
                        )
                        .filter(|sr| visible(*sr))
                    })
                    .flatten();
                if let Some(cluster) = hover_ops_cluster_rect(peek_sr, menu_sr, scale) {
                    let card_bg = match self.theme {
                        crate::PlaygroundTheme::Light => palette.background,
                        crate::PlaygroundTheme::Dark => palette.panel,
                    };
                    out.push(paint_hover_ops_backdrop(
                        cluster,
                        16.0 * scale,
                        card_bg,
                        window.layout_direction().is_rtl(),
                    ));
                }
                if let Some(sr) = peek_sr {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::CENTER_PEEK),
                        matches!(op_hover, Some(CardOpHover::Peek)),
                        scale,
                        palette,
                        ui::snap_id!("overlay.kanban_card_op_peek"),
                    ));
                }
                if let Some(sr) = menu_sr {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::MORE_HORIZONTAL),
                        matches!(op_hover, Some(CardOpHover::Menu)),
                        scale,
                        palette,
                        ui::snap_id!("overlay.kanban_card_op_menu"),
                    ));
                }
            }
            DatabaseHoverTargetKind::CalendarDay {
                day_index,
                day_rect,
                is_today,
                new_row_hovered,
            } => {
                if let Some(sr) =
                    self.database_local_rect_to_screen(block_id, *day_rect, false, window)
                    && visible(sr)
                {
                    let tint_alpha = if *is_today { 0.09 } else { 0.02 };
                    out.push(
                        paint_hover_fill(sr, 0.0, palette.brand.opacity(tint_alpha))
                            .snapshot(ui::snap_id!("overlay.calendar_day_hover"), None)
                            .into_any_element(),
                    );
                }
                if !readonly
                    && let Some(sr) = self.database_local_rect_to_screen(
                        block_id,
                        calendar_day_new_row_rect(*day_rect),
                        false,
                        window,
                    )
                    && visible(sr)
                {
                    let day = ui_kit::snapshot_meta(
                        &ui::snap_id!("overlay.calendar_day_new_row"),
                        || ui_kit::SnapshotMeta {
                            fit: None,
                            states: vec![(
                                "day",
                                ui_kit::SnapshotState::Text(
                                    blocksuite_editor::database::calendar_date_id(*day_index)
                                        .into(),
                                ),
                            )],
                        },
                    );
                    let (bg, ink) = if *is_today {
                        (palette.brand, palette.on_accent)
                    } else if *new_row_hovered {
                        (palette.hover, palette.text_primary)
                    } else {
                        (palette.background_secondary, palette.text_secondary)
                    };
                    out.push(
                        div()
                            .absolute()
                            .left(px(sr.x))
                            .top(px(sr.y))
                            .w(px(sr.w))
                            .h(px(sr.h))
                            .rounded(px(4.0 * scale))
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0 * scale))
                            .text_size(px(TYPOGRAPHY.font_xs_px * scale))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink)
                            .snapshot(ui::snap_id!("overlay.calendar_day_new_row"), None)
                            .child(Key::EditorDatabaseCalendarNewRow.t(self.locale))
                            .children(day)
                            .into_any_element(),
                    );
                }
            }
            DatabaseHoverTargetKind::CalendarEvent {
                event_rect,
                start_handle,
                end_handle,
                resize_edge,
                ..
            } => {
                if let Some(sr) =
                    self.database_local_rect_to_screen(block_id, *event_rect, false, window)
                    && visible(sr)
                {
                    out.push(
                        paint_hover_fill(sr, 4.0 * scale, palette.brand.opacity(0.18))
                            .snapshot(ui::snap_id!("overlay.calendar_event_hover"), None)
                            .into_any_element(),
                    );
                    if !readonly && sr.w >= 20.0 * scale {
                        let start_c = if *resize_edge == Some(false) {
                            palette.brand
                        } else {
                            palette.brand.opacity(0.55)
                        };
                        let end_c = if *resize_edge == Some(true) {
                            palette.brand
                        } else {
                            palette.brand.opacity(0.55)
                        };
                        for (enabled, left, color, edge) in [
                            (
                                *start_handle,
                                !window.layout_direction().is_rtl(),
                                start_c,
                                "start",
                            ),
                            (
                                *end_handle,
                                window.layout_direction().is_rtl(),
                                end_c,
                                "end",
                            ),
                        ] {
                            if enabled {
                                let x = if left {
                                    sr.x + 1.0 * scale
                                } else {
                                    sr.right() - 4.0 * scale
                                };
                                out.push(
                                    paint_hover_fill(
                                        FlowRect::new(
                                            x,
                                            sr.y + 3.0 * scale,
                                            3.0 * scale,
                                            (sr.h - 6.0 * scale).max(4.0 * scale),
                                        ),
                                        1.5 * scale,
                                        color,
                                    )
                                    .snapshot(
                                        ui::snap_id!("overlay.calendar_event_resize_{edge}"),
                                        None,
                                    )
                                    .into_any_element(),
                                );
                            }
                        }
                    }
                }
            }
        }

        self.paint_hovered_database_view_tools(block_id, content_bounds, palette, window, &mut out);
        wrap_clipped(out)
    }
}
