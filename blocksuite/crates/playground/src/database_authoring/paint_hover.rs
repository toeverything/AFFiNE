//! Paint-only hover overlay for `affine:database` (`Table`, `Kanban`, `Calendar`, and popovers).
//!
//! Renders hover fills, the `4×12` JS Table row grip, Table/Kanban `OPEN` & `…` op buttons,
//! Kanban lane header `+` / `…` & footer `+ Add`, Calendar day hover tint & `+ New row`,
//! Calendar event hover tint & `6px` resize handles, and group-scoped column resize guides.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, ROW_SELECT_GUTTER_W,
    },
    i18n::Key,
    theme::{IconPaint, Palette, TYPOGRAPHY, icons},
};
use ui::{AnyElement, Div, FontWeight, Hsla, Window, canvas, div, prelude::*, px};

use crate::PlaygroundView;

use super::{
    dnd_table::{collect_table_column_rects, collect_table_row_rects},
    hover::{
        CardOpHover, DatabaseHoverTargetKind, GRIP_GUTTER_W, KanbanLaneOpHover, RowOpHover,
        calendar_day_new_row_rect, kanban_card_ops_rects, kanban_lane_header_ops_rects,
        link_cell_edit_rect, table_row_ops_rects,
    },
};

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

/// Shared floating 24×24 icon op button (mirrors JS `.row-op` / `.card-op` / `.group-header-op`).
fn paint_op_button(
    rect: FlowRect,
    icon: IconPaint,
    hovered: bool,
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
        .rounded(px(3.0))
        .flex()
        .items_center()
        .justify_center();
    if hovered {
        inner = inner.bg(palette.hover);
    }
    inner = inner.child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                icon.paint(bounds, color, window, cx);
            },
        )
        .w(px(16.0))
        .h(px(16.0)),
    );
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(px(4.0))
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
    palette: &Palette,
    snapshot_id: &'static str,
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
    let size = 14.0;
    div()
        .absolute()
        .left(px(rect.x + (rect.w - size) * 0.5))
        .top(px(rect.y + (rect.h.min(34.0) - size) * 0.5))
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
    fn database_row_checkbox_elements(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.is_database_write_readonly() {
            return out;
        }
        let hovered_block = self.database_hover.block_id.as_deref();
        let hovered_row = match &self.database_hover.target {
            Some(DatabaseHoverTargetKind::TableRow { row_id, .. }) => Some(row_id.as_str()),
            _ => None,
        };
        let hovering_table = matches!(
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
                        (checked, false, "overlay.table_row_checkbox")
                    }
                    DatabaseViewAction::ToggleAllRowsSelected { row_ids } => {
                        let count = row_ids.iter().filter(|id| selected.contains(*id)).count();
                        if count == 0 && !(hovered_here && hovering_table) {
                            continue;
                        }
                        (
                            count == row_ids.len(),
                            count > 0,
                            "overlay.table_select_all",
                        )
                    }
                    _ => continue,
                };
                if let Some(sr) =
                    self.database_local_rect_to_screen(&block_id, hit.rect, false, window)
                {
                    out.push(paint_row_checkbox(sr, checked, partial, palette, id));
                }
            }
        }
        out
    }

    /// Paint-only hover overlay elements for `self.database_hover` (zero layout invalidation).
    pub(crate) fn database_hover_overlay_elements(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        let mut out = self.database_row_checkbox_elements(palette, window);
        if self.database_drag.is_some()
            || self.database_hover_suppressed_by_modal_or_menu()
            || self.database_hover.doc_rev != self.doc_rev
            || self.database_hover.last_pointer.is_some_and(|(px, py)| {
                self.overlays.shields_point(px, py)
                    || self
                        .doc_panel_screen_rect(window)
                        .is_some_and(|r| r.contains(px, py))
            })
        {
            return out;
        }
        let Some(block_id) = self.database_hover.block_id.as_deref() else {
            return out;
        };
        let Some(target) = self.database_hover.target.as_ref() else {
            return out;
        };
        let readonly = self.is_database_write_readonly();
        // The row whose cell is being edited never shows its `OPEN` and `…` buttons.
        let editing_row = self
            .flow
            .database_state
            .ui_state(block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let row_editing = |row_id: &str| editing_row == Some(row_id);

        match target {
            DatabaseHoverTargetKind::PopoverItem { .. }
            | DatabaseHoverTargetKind::PopoverBackground => {}
            DatabaseHoverTargetKind::ControlRect {
                rect,
                scrolls_x,
                radius,
            } => {
                // An open popover takes the hover; a control under it can change size meanwhile.
                if !self.database_block_has_popover(block_id)
                    && let Some(sr) =
                        self.database_local_rect_to_screen(block_id, *rect, *scrolls_x, window)
                {
                    out.push(paint_hover_fill(sr, *radius, palette.hover).into_any_element());
                }
            }
            DatabaseHoverTargetKind::TableHeader { rect, .. } => {
                if let Some(sr) = self.database_clipped_local_rect_to_screen(
                    block_id,
                    *rect,
                    self.table_rect_scrolls(block_id, *rect),
                    window,
                ) {
                    out.push(
                        paint_hover_fill(sr, 0.0, palette.hover)
                            .snapshot("overlay.table_header_hover", None)
                            .into_any_element(),
                    );
                    // Right-edge `.control-r` 4 px × 32 % resize grip bar.
                    let grip_h = (sr.h * 0.45).clamp(10.0, 16.0);
                    let grip = FlowRect::new(
                        (sr.right() - 6.0).max(sr.x),
                        sr.y + (sr.h - grip_h) * 0.5,
                        3.0,
                        grip_h,
                    );
                    out.push(
                        paint_hover_fill(grip, 1.5, palette.placeholder.opacity(0.75))
                            .into_any_element(),
                    );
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
                if !readonly
                    && let Some(sr) =
                        self.database_local_rect_to_screen(block_id, *row_rect, false, window)
                {
                    let grip_hovered = matches!(op_hover, Some(RowOpHover::Grip));
                    let bar_w = if grip_hovered { 2.0 } else { 4.0 };
                    let bar_h = 12.0_f32;
                    let hx = sr.x - GRIP_GUTTER_W;
                    let hy = sr.y + ((sr.h - bar_h) * 0.5).max(2.0);
                    let bar_color = if grip_hovered {
                        palette.brand
                    } else {
                        palette.placeholder
                    };
                    out.push(
                        div()
                            .absolute()
                            .left(px(hx))
                            .top(px(hy - 4.0))
                            .w(px(GRIP_GUTTER_W - ROW_SELECT_GUTTER_W - 2.0))
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .snapshot("overlay.table_row_drag_handle", None)
                            .child(
                                div()
                                    .w(px(bar_w))
                                    .h(px(bar_h))
                                    .rounded(px(2.0))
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
                    if let Some(sr) = self.database_clipped_local_rect_to_screen(
                        block_id,
                        peek_local,
                        self.table_rect_scrolls(block_id, *tr),
                        window,
                    ) {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::CENTER_PEEK),
                            matches!(op_hover, Some(RowOpHover::Peek)),
                            palette,
                            "overlay.table_row_op_peek",
                        ));
                    }
                    if !readonly
                        && let Some(sr) = self.database_clipped_local_rect_to_screen(
                            block_id,
                            menu_local,
                            self.table_rect_scrolls(block_id, *tr),
                            window,
                        )
                    {
                        out.push(paint_op_button(
                            sr,
                            IconPaint::from_def(&icons::MORE_HORIZONTAL),
                            matches!(op_hover, Some(RowOpHover::Menu)),
                            palette,
                            "overlay.table_row_op_menu",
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
                {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::PEN),
                        matches!(op_hover, Some(RowOpHover::LinkEdit { .. })),
                        palette,
                        "overlay.table_link_op_edit",
                    ));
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
                        palette,
                        window,
                        &mut out,
                    );
                }
                if let Some(sr) =
                    self.database_clipped_local_rect_to_screen(block_id, *card_rect, true, window)
                {
                    out.push(
                        paint_hover_fill(sr, 8.0, palette.hover.opacity(0.55))
                            .snapshot("overlay.kanban_card_hover", None)
                            .into_any_element(),
                    );
                }
                let (peek_local, menu_local) = kanban_card_ops_rects(*card_rect);
                if row_editing(row_id) {
                    return out;
                }
                if let Some(sr) =
                    self.database_clipped_local_rect_to_screen(block_id, peek_local, true, window)
                {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::CENTER_PEEK),
                        matches!(op_hover, Some(CardOpHover::Peek)),
                        palette,
                        "overlay.kanban_card_op_peek",
                    ));
                }
                if !readonly
                    && let Some(sr) = self
                        .database_clipped_local_rect_to_screen(block_id, menu_local, true, window)
                {
                    out.push(paint_op_button(
                        sr,
                        IconPaint::from_def(&icons::MORE_HORIZONTAL),
                        matches!(op_hover, Some(CardOpHover::Menu)),
                        palette,
                        "overlay.kanban_card_op_menu",
                    ));
                }
            }
            DatabaseHoverTargetKind::CalendarDay {
                day_rect,
                is_today,
                new_row_hovered,
                ..
            } => {
                if let Some(sr) =
                    self.database_local_rect_to_screen(block_id, *day_rect, false, window)
                {
                    let tint_alpha = if *is_today { 0.09 } else { 0.02 };
                    out.push(
                        paint_hover_fill(sr, 0.0, palette.brand.opacity(tint_alpha))
                            .snapshot("overlay.calendar_day_hover", None)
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
                {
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
                            .rounded(px(4.0))
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink)
                            .snapshot("overlay.calendar_day_new_row", None)
                            .child(Key::EditorDatabaseCalendarNewRow.t(self.locale))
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
                {
                    out.push(
                        paint_hover_fill(sr, 4.0, palette.brand.opacity(0.18))
                            .snapshot("overlay.calendar_event_hover", None)
                            .into_any_element(),
                    );
                    if !readonly && sr.w >= 20.0 {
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
                                let x = if left { sr.x + 1.0 } else { sr.right() - 4.0 };
                                out.push(
                                    paint_hover_fill(
                                        FlowRect::new(x, sr.y + 3.0, 3.0, (sr.h - 6.0).max(4.0)),
                                        1.5,
                                        color,
                                    )
                                    .snapshot(
                                        format_args!("overlay.calendar_event_resize_{edge}"),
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

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn push_kanban_lane_hover_ops(
        &self,
        block_id: &str,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        op_hover: Option<KanbanLaneOpHover>,
        palette: &Palette,
        window: &Window,
        out: &mut Vec<AnyElement>,
    ) {
        let (add_local, menu_local) = kanban_lane_header_ops_rects(lane_rect);
        if let Some(sr) =
            self.database_clipped_local_rect_to_screen(block_id, add_local, true, window)
        {
            out.push(paint_op_button(
                sr,
                IconPaint::from_def(&icons::PLUS),
                op_hover == Some(KanbanLaneOpHover::AddStart),
                palette,
                "overlay.kanban_lane_op_add",
            ));
        }
        if let Some(sr) =
            self.database_clipped_local_rect_to_screen(block_id, menu_local, true, window)
        {
            out.push(paint_op_button(
                sr,
                IconPaint::from_def(&icons::MORE_HORIZONTAL),
                op_hover == Some(KanbanLaneOpHover::Menu),
                palette,
                "overlay.kanban_lane_op_menu",
            ));
        }
        if let Some(fr) = footer_rect
            && let Some(sr) = self.database_clipped_local_rect_to_screen(block_id, fr, true, window)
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
                .px(px(6.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(TYPOGRAPHY.font_xs_px + 1.0))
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
                    .w(px(2.0))
                    .h(px(sr.h))
                    .bg(palette.brand)
                    .snapshot("overlay.table_resize_guide", None)
                    .into_any_element(),
            );
        }
    }
}
