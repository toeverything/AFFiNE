//! Screen-space drag-and-drop overlay painter for `affine:database`:
//! Kanban `-3deg` floating ghost card + `0.5` source dim + `3px` glowing blue slot line + 160 ms
//! ease-out settle; Calendar floating event capsule + multi-day highlight + settle; Table row
//! 6-dot hover grip, row/column drag ghost & insertion lines, and full-height column resize guide.

use blocksuite_editor::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineStyle, layout_inline},
    database::DatabaseAuthoringHitKind,
    theme::{FONT_SANS, TYPOGRAPHY},
};
use ui::{
    AnyElement, BorderStyle, Bounds, Context, Hsla, TransformationMatrix, Window, canvas, div,
    fill, point, prelude::*, px, quad, size,
};

use crate::PlaygroundView;

use super::{DatabaseDragState, dnd::DatabaseSettleKind};

fn rotation_matrix_around(cx: f32, cy: f32, angle_deg: f32) -> TransformationMatrix {
    if angle_deg.abs() <= 1e-4 {
        return TransformationMatrix::unit();
    }
    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    TransformationMatrix {
        rotation_scale: [[cos_a, -sin_a], [sin_a, cos_a]],
        translation: [cx - cx * cos_a + cy * sin_a, cy - cx * sin_a - cy * cos_a],
    }
}

fn paint_floating_capsule(
    rect: FlowRect,
    label: &str,
    bg: Hsla,
    border: Hsla,
    ink: Hsla,
    opacity: f32,
    window: &Window,
) -> AnyElement {
    let style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_xs_px,
        500.0,
        ink.opacity(opacity),
    );
    let laid = std::rc::Rc::new(layout_inline(
        label,
        &style,
        (rect.w - 16.0).max(16.0),
        rect.h.max(18.0),
        InlineBaseline::Of(&style),
        InlineAlign::Left,
        window,
    ));
    let shadow = Hsla::black().opacity(0.14 * opacity);
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let origin = point(px(0.0), px(0.0));
            let sr = FlowRect::new(rect.x, rect.y + 3.0, rect.w, rect.h);
            window.paint_quad(fill(sr.bounds(origin), shadow).corner_radii(px(6.0)));
            window.paint_quad(quad(
                rect.bounds(origin),
                px(5.0),
                bg.opacity(opacity),
                px(1.0),
                border.opacity(opacity),
                BorderStyle::Solid,
            ));
            let clip = FlowRect::new(rect.x + 8.0, rect.y, (rect.w - 16.0).max(1.0), rect.h);
            window.with_local_paint_mask(
                ui::ContentMask {
                    bounds: clip.bounds(origin),
                },
                |window| {
                    laid.paint(point(px(rect.x + 8.0), px(rect.y)), window, cx);
                },
            );
        },
    )
    .absolute()
    .left(px(0.0))
    .top(px(0.0))
    .w(px(1.0))
    .h(px(1.0))
    .into_any_element()
}

fn paint_glowing_drop_line(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    brand: Hsla,
    snapshot_id: Option<ui::SnapshotId>,
) -> AnyElement {
    let glow = brand.opacity(89.0 / 255.0); // rgba(30, 150, 235, 0x59)
    let mut el = div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .rounded(px((h.min(w) * 0.5).max(1.0)))
        .bg(brand)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let halo = Bounds::new(
                        point(bounds.origin.x - px(2.0), bounds.origin.y - px(2.5)),
                        size(bounds.size.width + px(4.0), bounds.size.height + px(5.0)),
                    );
                    window.paint_quad(fill(halo, glow).corner_radii(px(4.0)));
                    window.paint_quad(fill(bounds, brand).corner_radii(px(2.0)));
                },
            )
            .size_full(),
        );
    if let Some(id) = snapshot_id {
        el = el.snapshot(id, None);
    }
    el.into_any_element()
}

fn kanban_lane_header_mask(rect: FlowRect, color: Hsla) -> AnyElement {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .bg(color)
        .into_any_element()
}

impl PlaygroundView {
    fn floating_database_region(
        &self,
        block_id: &str,
        source: FlowRect,
        rect: FlowRect,
        angle: f32,
    ) -> Option<AnyElement> {
        let body = self.flow_layout()?.block(block_id)?.body.clone();
        Some(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    let matrix =
                        rotation_matrix_around(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5, angle);
                    window.with_paint_transformation(matrix, |window| {
                        window.with_local_paint_mask(
                            ui::ContentMask {
                                bounds: rect.bounds(point(px(0.0), px(0.0))),
                            },
                            |window| {
                                body.paint_content(
                                    point(px(rect.x - source.x), px(rect.y - source.y)),
                                    Default::default(),
                                    window,
                                    cx,
                                );
                            },
                        );
                    });
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }

    fn paint_kanban_lane_ghost(
        &self,
        block_id: &str,
        header: FlowRect,
        rect: FlowRect,
        id: ui::SnapshotId,
    ) -> AnyElement {
        let palette = self.theme.palette();
        div()
            .absolute()
            .size_full()
            .opacity(0.82)
            .child(
                div()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .rounded(px(6.0))
                    .bg(palette.background_secondary)
                    .border_1()
                    .border_color(palette.border)
                    .snapshot(id, None),
            )
            .children(self.floating_database_region(block_id, header, rect, 0.0))
            .into_any_element()
    }

    fn paint_calendar_range_outline(
        &self,
        block_id: &str,
        row_id: &str,
        window: &Window,
        out: &mut Vec<AnyElement>,
    ) {
        let color = self.theme.palette().border;
        for hit in self.flow.database_authoring_hits(block_id) {
            if matches!(&hit.kind, DatabaseAuthoringHitKind::CalendarDragEventStart { row_id: id, .. } if id == row_id)
                && let Some(rect) =
                    self.database_local_rect_to_screen(block_id, hit.rect, false, window)
            {
                out.push(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            window.paint_quad(quad(
                                rect.bounds(point(px(0.0), px(0.0))),
                                px(5.0),
                                ui::transparent_black(),
                                px(1.5),
                                color,
                                BorderStyle::Dashed,
                            ));
                        },
                    )
                    .absolute()
                    .size_full()
                    .into_any_element(),
                );
            }
        }
    }

    /// Mount database hover and drag elements, which use window coordinates.
    pub(crate) fn database_dnd_overlay_elements(
        &mut self,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let mut out = Vec::new();
        let palette = self.theme.palette();
        let now_ms = self.now_ms(cx);

        // 1. Paint-only hover overlay for Table / Kanban / Calendar (zero relayout).
        out.extend(self.paint_database_picker_date(&palette, window));
        out.extend(self.database_hover_overlay_elements(&palette, window));

        // 2. Active drag visuals.
        if let Some(drag) = &self.database_drag {
            match *drag {
                DatabaseDragState::KanbanLane(ref drag) if drag.promoted => {
                    if let Some(line) = self.kanban_lane_drop_line(drag, window) {
                        out.push(paint_glowing_drop_line(
                            line.x,
                            line.y,
                            line.w,
                            line.h,
                            palette.brand,
                            Some(ui::snap_id!("overlay.kanban_lane_drop_indicator")),
                        ));
                    }
                    if let Some(source) = self.kanban_lane_header(&drag.block_id, &drag.key) {
                        if let Some(rect) = self.database_clipped_local_rect_to_screen(
                            &drag.block_id,
                            source,
                            true,
                            window,
                        ) {
                            out.push(kanban_lane_header_mask(
                                rect,
                                palette.background.opacity(0.55),
                            ));
                        }
                        out.push(self.paint_kanban_lane_ghost(
                            &drag.block_id,
                            source,
                            drag.ghost,
                            ui::snap_id!("overlay.kanban_lane_drag_ghost"),
                        ));
                    }
                }
                DatabaseDragState::ColumnResize {
                    ref block_id,
                    ref column_id,
                    ..
                } => {
                    self.push_group_scoped_table_resize_guide(
                        block_id, column_id, &palette, window, &mut out,
                    );
                }
                DatabaseDragState::KanbanMoveCard {
                    ref block_id,
                    drop_line_local,
                    source_card_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen,
                    promoted,
                    ..
                } if promoted => {
                    // Source card in-place 0.5 opacity placeholder wash.
                    if let Some(src_screen) =
                        self.database_local_rect_to_screen(block_id, source_card_rect, true, window)
                    {
                        out.push(
                            div()
                                .absolute()
                                .left(px(src_screen.x))
                                .top(px(src_screen.y))
                                .w(px(src_screen.w))
                                .h(px(src_screen.h))
                                .rounded(px(6.0))
                                .bg(palette.background_secondary.opacity(0.52))
                                .snapshot(ui::snap_id!("overlay.kanban_drag_placeholder"), None)
                                .into_any_element(),
                        );
                    }
                    // 3px glowing brand blue horizontal insertion indicator.
                    if let Some((lx, ly, lw)) = drop_line_local
                        && let Some(line_screen) = self.database_local_rect_to_screen(
                            block_id,
                            FlowRect::new(lx, ly, lw, 3.0),
                            true,
                            window,
                        )
                    {
                        out.push(paint_glowing_drop_line(
                            line_screen.x,
                            line_screen.y,
                            line_screen.w,
                            3.0,
                            palette.brand,
                            Some(ui::snap_id!("overlay.kanban_drop_indicator")),
                        ));
                    }
                    // Floating -3deg rotated ghost card tracking the pointer.
                    let ghost_rect = FlowRect::new(
                        (pointer_screen.0 - grab_offset_x).round(),
                        (pointer_screen.1 - grab_offset_y).round(),
                        source_card_rect.w,
                        source_card_rect.h,
                    );
                    out.push(
                        div()
                            .absolute()
                            .left(px(ghost_rect.x))
                            .top(px(ghost_rect.y))
                            .w(px(ghost_rect.w))
                            .h(px(ghost_rect.h))
                            .snapshot(ui::snap_id!("overlay.kanban_drag_ghost"), None)
                            .into_any_element(),
                    );
                    out.extend(self.floating_database_region(
                        block_id,
                        source_card_rect,
                        ghost_rect,
                        -3.0,
                    ));
                }
                DatabaseDragState::CalendarReschedule {
                    ref block_id,
                    ref row_id,
                    source_chip_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen,
                    ref event_title,
                    promoted,
                    ..
                } if promoted => {
                    self.paint_calendar_range_outline(block_id, row_id, window, &mut out);
                    // Floating event capsule tracking pointer.
                    let ghost_rect = FlowRect::new(
                        (pointer_screen.0 - grab_offset_x).round(),
                        (pointer_screen.1 - grab_offset_y).round(),
                        source_chip_rect.w.max(88.0),
                        source_chip_rect.h.max(20.0),
                    );
                    out.push(
                        div()
                            .absolute()
                            .left(px(ghost_rect.x))
                            .top(px(ghost_rect.y))
                            .w(px(ghost_rect.w))
                            .h(px(ghost_rect.h))
                            .snapshot(ui::snap_id!("overlay.calendar_drag_ghost"), None)
                            .into_any_element(),
                    );
                    out.push(paint_floating_capsule(
                        ghost_rect,
                        event_title,
                        palette.background,
                        palette.brand,
                        palette.text_primary,
                        0.95,
                        window,
                    ));
                }
                DatabaseDragState::CalendarResize {
                    ref block_id,
                    ref row_id,
                    ..
                } => {
                    self.paint_calendar_range_outline(block_id, row_id, window, &mut out);
                }
                DatabaseDragState::TableRowReorder {
                    ref block_id,
                    drop_line_local,
                    source_row_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen,
                    ref row_title,
                    promoted,
                    ..
                } if promoted => {
                    if let Some(src_screen) = self.database_clipped_local_rect_to_screen(
                        block_id,
                        source_row_rect,
                        true,
                        window,
                    ) {
                        out.push(
                            div()
                                .absolute()
                                .left(px(src_screen.x))
                                .top(px(src_screen.y))
                                .w(px(src_screen.w))
                                .h(px(src_screen.h))
                                .bg(palette.background.opacity(0.52))
                                .into_any_element(),
                        );
                    }
                    if let Some((lx, ly, lw)) = drop_line_local
                        && let Some(line_screen) = self.database_clipped_local_rect_to_screen(
                            block_id,
                            FlowRect::new(lx, ly, lw, 3.0),
                            true,
                            window,
                        )
                    {
                        out.push(paint_glowing_drop_line(
                            line_screen.x,
                            line_screen.y,
                            line_screen.w,
                            3.0,
                            palette.brand,
                            Some(ui::snap_id!("overlay.table_row_drop_indicator")),
                        ));
                    }
                    let ghost_rect = FlowRect::new(
                        (pointer_screen.0 - grab_offset_x).round(),
                        (pointer_screen.1 - grab_offset_y).round(),
                        source_row_rect.w.min(420.0),
                        source_row_rect.h.max(28.0),
                    );
                    out.push(
                        div()
                            .absolute()
                            .left(px(ghost_rect.x))
                            .top(px(ghost_rect.y))
                            .w(px(ghost_rect.w))
                            .h(px(ghost_rect.h))
                            .snapshot(ui::snap_id!("overlay.table_row_drag_ghost"), None)
                            .into_any_element(),
                    );
                    out.push(paint_floating_capsule(
                        ghost_rect,
                        row_title,
                        palette.background,
                        palette.brand,
                        palette.text_primary,
                        0.97,
                        window,
                    ));
                }
                DatabaseDragState::TableColumnReorder {
                    ref block_id,
                    drop_line_local,
                    source_header_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen,
                    promoted,
                    ..
                } if promoted => {
                    if let Some(src_screen) = self.database_clipped_local_rect_to_screen(
                        block_id,
                        source_header_rect,
                        self.table_rect_scrolls(block_id, source_header_rect),
                        window,
                    ) {
                        out.push(
                            div()
                                .absolute()
                                .left(px(src_screen.x))
                                .top(px(src_screen.y))
                                .w(px(src_screen.w))
                                .h(px(src_screen.h))
                                .bg(palette.background_secondary.opacity(0.55))
                                .into_any_element(),
                        );
                    }
                    if let Some((lx, ly, lh)) = drop_line_local
                        && let Some(line_screen) = self.database_clipped_local_rect_to_screen(
                            block_id,
                            FlowRect::new(lx, ly, 2.0, lh),
                            true,
                            window,
                        )
                    {
                        out.push(paint_glowing_drop_line(
                            line_screen.x,
                            line_screen.y,
                            2.0,
                            line_screen.h,
                            palette.brand,
                            Some(ui::snap_id!("overlay.table_column_drop_indicator")),
                        ));
                    }
                    let ghost_rect = FlowRect::new(
                        (pointer_screen.0 - grab_offset_x).round(),
                        (pointer_screen.1 - grab_offset_y).round(),
                        source_header_rect.w,
                        source_header_rect.h,
                    );
                    out.push(
                        div()
                            .absolute()
                            .left(px(ghost_rect.x))
                            .top(px(ghost_rect.y))
                            .w(px(ghost_rect.w))
                            .h(px(ghost_rect.h))
                            .rounded(px(4.0))
                            .bg(palette.background)
                            .border_1()
                            .border_color(palette.border)
                            .shadow(palette.theme.shadows("--affine-popover-shadow").into())
                            .snapshot(ui::snap_id!("overlay.table_column_drag_ghost"), None)
                            .into_any_element(),
                    );
                    if let Some(header) =
                        self.floating_database_region(block_id, source_header_rect, ghost_rect, 0.0)
                    {
                        out.push(header);
                    }
                }
                _ => {}
            }
        }

        // 3. Post-drop 160 ms ease-out settle animation.
        if let Some(settle) = self.database_settle.clone() {
            if settle.is_finished(now_ms) {
                self.database_settle = None;
            } else {
                window.request_animation_frame();
                match &settle.kind {
                    DatabaseSettleKind::KanbanCard {
                        block_id,
                        row_id,
                        source,
                        to_rect,
                        ..
                    } => {
                        let landed_source = self
                            .flow
                            .database_authoring_hits(block_id)
                            .iter()
                            .find_map(|h| match &h.kind {
                                DatabaseAuthoringHitKind::KanbanCardDragRegion {
                                    row_id: rid,
                                    ..
                                } if rid == row_id => Some(h.rect),
                                _ => None,
                            })
                            .unwrap_or(*source);
                        let landed_to = self
                            .database_local_rect_to_screen(block_id, landed_source, true, window)
                            .unwrap_or(*to_rect);
                        out.push(
                            div()
                                .absolute()
                                .left(px(landed_to.x - 2.0))
                                .top(px(landed_to.y - 2.0))
                                .w(px(landed_to.w + 4.0))
                                .h(px(landed_to.h + 6.0))
                                .bg(palette.background)
                                .into_any_element(),
                        );
                        let (rect, angle_deg) =
                            settle.current_rect_and_angle_to(now_ms, Some(landed_to));
                        out.push(
                            div()
                                .absolute()
                                .left(px(rect.x))
                                .top(px(rect.y))
                                .w(px(rect.w))
                                .h(px(rect.h))
                                .snapshot(ui::snap_id!("overlay.kanban_drop_settle"), None)
                                .into_any_element(),
                        );
                        out.extend(self.floating_database_region(
                            block_id,
                            landed_source,
                            rect,
                            angle_deg,
                        ));
                    }
                    DatabaseSettleKind::KanbanLane { block_id, key, .. } => {
                        if let Some(header) = self.kanban_lane_header(block_id, key)
                            && let Some(dst) =
                                self.database_local_rect_to_screen(block_id, header, true, window)
                        {
                            if let Some(visible) = self.database_clipped_local_rect_to_screen(
                                block_id, header, true, window,
                            ) {
                                out.push(kanban_lane_header_mask(visible, palette.background));
                            }
                            let (rect, _) = settle.current_rect_and_angle_to(now_ms, Some(dst));
                            out.push(self.paint_kanban_lane_ghost(
                                block_id,
                                header,
                                rect,
                                ui::snap_id!("overlay.kanban_lane_drop_settle"),
                            ));
                        }
                    }
                    DatabaseSettleKind::CalendarEvent { title, .. } => {
                        let (rect, _) = settle.current_rect_and_angle_to(now_ms, None);
                        out.push(
                            div()
                                .absolute()
                                .left(px(rect.x))
                                .top(px(rect.y))
                                .w(px(rect.w))
                                .h(px(rect.h))
                                .snapshot(ui::snap_id!("overlay.calendar_drop_settle"), None)
                                .into_any_element(),
                        );
                        out.push(paint_floating_capsule(
                            rect,
                            title,
                            palette.background,
                            palette.brand,
                            palette.text_primary,
                            0.95,
                            window,
                        ));
                    }
                }
            }
        }

        (!out.is_empty()).then(|| {
            let (dx, dy) = self.view_window_offset();
            div()
                .absolute()
                .left(px(-dx))
                .top(px(-dy))
                .size_full()
                .children(out)
                .into_any_element()
        })
    }
}
