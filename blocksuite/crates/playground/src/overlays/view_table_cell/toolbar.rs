//! Simple Table (`affine:table`) desktop hover affordances (16 px add-column/add-row bars and
//! corner drag-to-add, 28 × 16 / 16 × 28 three-dot axis pills that open the axis menu or drag
//! their row or column, 5 px `ew-resize` column dividers, and axis menu triggers).

use blocksuite_editor::i18n;
use ui::{
    AnyElement, CursorStyle, FontWeight, MouseButton, MouseDownEvent, SharedString, div,
    prelude::*, px,
};

use super::TablePaintFrame;
use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, FlowRect, PageViewport},
    overlays::{
        TOOLBAR_CHROME_BORDER, TableAddDrag, TableAddDragKind, TableAxisMenu, TableColResizeDrag,
        TableScreenBox, chrome_border_color, chrome_panel_bg, toolbar_tooltip_colors,
    },
    theme::{Palette, TYPOGRAPHY},
};

impl PlaygroundView {
    pub(super) fn page_touch_table_bar_visible(
        &self,
        layout: &FlowLayout,
        scroll_y: f32,
        height: f32,
    ) -> bool {
        if self.table_is_readonly() || self.database_record_sheet.is_some() {
            return false;
        }
        let Some(cell) = self.table_cell.as_ref() else {
            return false;
        };
        let Some((_, by, hit)) =
            Self::find_table_cell_hit(layout, &cell.block_id, &cell.row_id, &cell.column_id)
        else {
            return false;
        };
        let cell_top = by + hit.rect.y;
        cell_top + hit.rect.h >= scroll_y && cell_top <= scroll_y + height
    }

    /// Hover-revealed add bars, 28 × 16 / 16 × 28 three-dot axis pills, 5 px `ew-resize`
    /// column dividers, and axis action menu for `affine:table` in Page mode.
    pub(crate) fn render_table_toolbar(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        viewport_width: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> Option<AnyElement> {
        if self.uses_touch_table_bar(viewport_width) {
            return self
                .page_touch_table_bar_visible(layout, v.scroll_y, v.height)
                .then(|| self.build_touch_table_toolbar(v, viewport_width, palette, cx));
        }
        if self.table_is_readonly() || self.database_record_sheet.is_some() {
            return None;
        }

        let focused_cell = self.table_cell.as_ref();
        let hover = &self.overlays.table_hover;
        let pinned = focused_cell.filter(|c| c.axis_menu.is_some());
        let active_block_id = pinned
            .or_else(|| focused_cell.filter(|c| c.axis_drag.is_some()))
            .map(|c| c.block_id.as_str())
            .or_else(|| hover.add_drag.as_ref().map(|d| d.block_id.as_str()))
            .or(hover.block_id.as_deref())
            .or_else(|| focused_cell.map(|c| c.block_id.as_str()))?;
        if self.is_table_block_readonly(active_block_id) {
            return None;
        }
        let focused_cell = focused_cell.filter(|c| c.block_id == active_block_id);
        let block = layout.block(active_block_id)?;
        if block.body.table_cells.is_empty() {
            return None;
        }

        let scroll_x = self.overlays.code_scroll_x(active_block_id);
        let grid = TableScreenBox::new(
            block,
            scroll_x,
            v.column_x,
            v.scroll_y,
            (viewport_width, v.height),
        )?;
        let (table_screen_left, table_screen_right) = (grid.left, grid.right);
        let (vis_top, table_screen_bottom) = (grid.top, grid.bottom);
        let table_vis_h = (grid.bottom - grid.top).max(0.0);
        let table_vis_w = grid.right - grid.left;

        let now_ms = self.now_ms(cx);
        let fade = if focused_cell.is_some() {
            1.0_f32
        } else {
            ((now_ms - self.overlays.table_hover.hover_since_ms) / 200.0).clamp(0.15, 1.0) as f32
        };

        let mut layer = div().absolute().inset_0().children(self.table_axis_preview(
            block,
            v,
            viewport_width,
            palette,
        ));

        // 1. 5 px `ew-resize` column-width resize handles centered on each column's right border.
        if let Some(first_row_id) = block.body.table_cells.first().map(|c| c.row_id.as_str())
            && table_vis_h > 0.0
        {
            let active_blue = palette
                .theme
                .css_var("--affine-v2-table-indicator-activated")
                .unwrap_or(palette.brand);
            for c_hit in block.body.table_cells.row(first_row_id) {
                let base_edge_x = v.column_x + block.x + c_hit.rect.right() - scroll_x;
                let active_drag = focused_cell
                    .and_then(|c| c.col_resize_drag.as_ref())
                    .filter(|d| d.column_id == c_hit.column_id);
                let edge_x = match active_drag {
                    Some(d) => base_edge_x + (d.preview_width - d.start_width),
                    None => base_edge_x,
                };
                if edge_x < v.column_x + block.x || edge_x > v.column_x + block.x + block.body.width
                {
                    continue;
                }
                let bid = active_block_id.to_string();
                let rid = first_row_id.to_string();
                let col_id = c_hit.column_id.clone();
                let col_w = c_hit.rect.w;
                let is_dragging = active_drag.is_some();
                let guide_color = if is_dragging {
                    active_blue
                } else {
                    ui::transparent_black()
                };
                layer = layer.child(
                    div()
                        .id(SharedString::from(format!("tbl-col-resize-{col_id}")))
                        .absolute()
                        .left(px((edge_x - 2.5).round()))
                        .top(px(vis_top))
                        .w(px(5.0))
                        .h(px(table_vis_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(move |s| s.bg(active_blue.opacity(0.35)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                                cx.stop_propagation();
                                if this.table_cell.as_ref().is_none_or(|c| c.block_id != bid) {
                                    this.focus_table_cell(
                                        bid.clone(),
                                        rid.clone(),
                                        col_id.clone(),
                                        None,
                                        win,
                                        cx,
                                    );
                                }
                                if let Some(cell) = this.table_cell.as_mut() {
                                    cell.col_resize_drag = Some(TableColResizeDrag {
                                        column_id: col_id.clone(),
                                        start_screen_x: f32::from(ev.position.x),
                                        start_width: col_w,
                                        preview_width: col_w,
                                    });
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .w(px(5.0))
                                .h(px(table_vis_h))
                                .flex()
                                .items_center()
                                .justify_center()
                                .snapshot(
                                    ui::snap_id!("overlay.table_col_resize.{}", c_hit.column_id),
                                    Some(ui::snap_id!("root.canvas")),
                                )
                                .child(div().w(px(2.0)).h(px(table_vis_h)).bg(guide_color)),
                        ),
                );
            }
        }

        // 2. Hover-revealed 16 px add-column bar (right), add-row bar (bottom), and 16 × 16 corner
        //    (BlockSuite `add-button-css.ts`: `hoverOverlay` + `icon.secondary` at rest,
        //    `table.indicator.drag` + `icon.primary` while hovered or dragged).
        let token = |name: &str, fallback| palette.theme.css_var(name).unwrap_or(fallback);
        let bar_idle = token("--affine-v2-layer-background-hoverOverlay", palette.hover);
        let bar_hot = token("--affine-v2-table-indicator-drag", palette.border);
        let ink_idle = token("--affine-v2-icon-secondary", palette.icon);
        let ink_hot = token("--affine-v2-icon-primary", palette.text_secondary);
        let bid_owned = active_block_id.to_string();
        let pointer = hover
            .pointer
            .filter(|_| hover.block_id.as_deref() == Some(active_block_id));
        let drag_kind = hover.add_drag.as_ref().map(|d| d.kind);

        let make_add_bar = |id: &'static str,
                            snap_suffix: &'static str,
                            rect: FlowRect,
                            cursor: CursorStyle,
                            kind: TableAddDragKind,
                            cx: &mut ui::Context<Self>| {
            let hot = drag_kind == Some(kind)
                || pointer.and_then(|p| grid.add_bar_at(p)) == Some((kind, true));
            let (bg, ink) = if hot {
                (bar_hot, ink_hot)
            } else {
                (bar_idle, ink_idle)
            };
            let bid = bid_owned.clone();
            let (init_r, init_c) = match kind {
                TableAddDragKind::Row => (1, 0),
                TableAddDragKind::Column => (0, 1),
                TableAddDragKind::Both => (1, 1),
            };
            div()
                .id(id)
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.w))
                .h(px(rect.h))
                .rounded(px(2.0))
                .bg(bg)
                .opacity(fade)
                .flex()
                .items_center()
                .justify_center()
                .cursor(cursor)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if this.is_table_block_readonly(&bid) {
                            return;
                        }
                        if this
                            .table_cell
                            .as_ref()
                            .is_some_and(|c| c.input.preedit.is_some())
                        {
                            this.finish_inline_targets(
                                super::InlineTargetEnd::CommitPreedit,
                                None,
                                Some(cx),
                            );
                        }
                        this.overlays.table_hover.add_drag = Some(TableAddDrag {
                            block_id: bid.clone(),
                            kind,
                            start_screen: (f32::from(ev.position.x), f32::from(ev.position.y)),
                            preview_rows: init_r,
                            preview_cols: init_c,
                            moved: false,
                        });
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(rect.w))
                        .h(px(rect.h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .snapshot(
                            ui::snap_id!("overlay.table_hover.{snap_suffix}"),
                            Some(ui::snap_id!("root.canvas")),
                        )
                        .snapshot_text("+")
                        .child(
                            ui::canvas(
                                |_, _, _| (),
                                move |bounds, (), window, cx| {
                                    crate::theme::IconPaint::from_def(&crate::theme::icons::PLUS)
                                        .paint(bounds, ink, window, cx);
                                },
                            )
                            .w(px(16.0))
                            .h(px(16.0)),
                        ),
                )
        };

        // BlockSuite `add-button.ts` (`tdMouseEnter`): on the cell grid, a cell of the last
        // column, the last row, or both reveals that bar. Off the grid, only the bar under the
        // pointer shows, so the pills and the gaps beside the grid reveal none.
        let dragging_axis = self.table_axis_dragging(active_block_id);
        let last_column_id = block
            .body
            .table_cells
            .last_column_cell()
            .map(|c| c.column_id.as_str());
        let last_row_id = block
            .body
            .table_cells
            .last_row_cell()
            .map(|c| c.row_id.as_str());
        let shown = |kind: TableAddDragKind| -> bool {
            if let Some(drag) = drag_kind {
                return drag == kind;
            }
            if dragging_axis || pinned.is_some() || pointer.is_none() {
                return false;
            }
            if let Some(p) = pointer.filter(|&p| !grid.grid_contains(p)) {
                return grid.add_bar_at(p).map(|(bar, _)| bar) == Some(kind);
            }
            let last_col =
                hover.column_id.is_some() && hover.column_id.as_deref() == last_column_id;
            let last_row = hover.row_id.is_some() && hover.row_id.as_deref() == last_row_id;
            match kind {
                TableAddDragKind::Column => last_col,
                TableAddDragKind::Row => last_row,
                TableAddDragKind::Both => last_col && last_row,
            }
        };
        if shown(TableAddDragKind::Column) && table_vis_h > 0.0 && grid.right_fits {
            layer = layer.child(make_add_bar(
                "tbl-hover-add-col",
                "add_col",
                FlowRect::new(table_screen_right + 2.0, vis_top, 16.0, table_vis_h),
                CursorStyle::ResizeLeftRight,
                TableAddDragKind::Column,
                cx,
            ));
        }
        if shown(TableAddDragKind::Row) && grid.bottom_fits {
            layer = layer.child(make_add_bar(
                "tbl-hover-add-row",
                "add_row",
                FlowRect::new(
                    table_screen_left,
                    table_screen_bottom + 2.0,
                    table_vis_w,
                    16.0,
                ),
                CursorStyle::ResizeUpDown,
                TableAddDragKind::Row,
                cx,
            ));
        }
        if shown(TableAddDragKind::Both) && grid.right_fits && grid.bottom_fits {
            layer = layer.child(make_add_bar(
                "tbl-hover-add-corner",
                "add_corner",
                FlowRect::new(
                    table_screen_right + 2.0,
                    table_screen_bottom + 2.0,
                    16.0,
                    16.0,
                ),
                CursorStyle::ResizeUpLeftDownRight,
                TableAddDragKind::Both,
                cx,
            ));
        }

        // Live drag-to-add N×M count badge.
        if let Some(drag) = self.overlays.table_hover.add_drag.as_ref()
            && drag.block_id == active_block_id
            && drag.moved
            && (drag.preview_rows != 0 || drag.preview_cols != 0)
        {
            let tip = match drag.kind {
                TableAddDragKind::Row => {
                    let rows = format!("{:+}", drag.preview_rows);
                    i18n::editor_table_add_drag_rows(self.locale, &rows)
                }
                TableAddDragKind::Column => {
                    let cols = format!("{:+}", drag.preview_cols);
                    i18n::editor_table_add_drag_cols(self.locale, &cols)
                }
                TableAddDragKind::Both => format!("{}×{}", drag.preview_rows, drag.preview_cols),
            };
            let (tip_bg, tip_fg) = toolbar_tooltip_colors(palette);
            layer = layer.child(
                div()
                    .id("tbl-add-drag-tip")
                    .absolute()
                    .left(px((table_screen_right + 22.0).min(viewport_width - 72.0)))
                    .top(px((table_screen_bottom + 2.0).min(v.height - 28.0)))
                    .h(px(22.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .bg(tip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tip_fg)
                    .snapshot(
                        ui::snap_id!("overlay.table_hover.drag_tip"),
                        Some(ui::snap_id!("root.canvas")),
                    )
                    .snapshot_text(&tip)
                    .child(tip),
            );
        }

        // 3. Top 28 × 16 column pill & Left 16 × 28 row pill with three 3 px dots.
        let hovered = (pinned.is_none() && hover.block_id.as_deref() == Some(active_block_id))
            .then_some(hover);
        let target_row_id = hovered
            .and_then(|h| h.row_id.as_deref())
            .or_else(|| focused_cell.map(|c| c.row_id.as_str()));
        let target_col_id = hovered
            .and_then(|h| h.column_id.as_deref())
            .or_else(|| focused_cell.map(|c| c.column_id.as_str()));
        let dot_color = palette
            .theme
            .css_var("--affine-v2-table-indicator-pointerDefault")
            .unwrap_or(palette.icon);
        let dot = || div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(dot_color);
        let pill_bg = chrome_panel_bg(palette);
        let pill_border = chrome_border_color(palette);
        let pill_shadow = palette.theme.shadows("--affine-button-shadow");
        let mut col_pill_anchor = FlowRect::new(table_screen_left, vis_top, 28.0, 16.0);
        let mut row_pill_anchor = FlowRect::new(table_screen_left, vis_top, 16.0, 28.0);

        if !dragging_axis
            && let (Some(rid), Some(cid)) = (target_row_id, target_col_id)
            && let Some(cell_hit) = block.body.table_cells.find(rid, cid)
        {
            let col_cx = v.column_x + block.x + cell_hit.rect.x + cell_hit.rect.w * 0.5 - scroll_x;
            let col_x = (col_cx - 14.0)
                .clamp(4.0, (viewport_width - 32.0).max(4.0))
                .round();
            let col_y = (vis_top - 18.0).max(4.0).round();
            col_pill_anchor = FlowRect::new(col_x, col_y, 28.0, 16.0);

            let (bid_c, rid_c, cid_c) = (bid_owned.clone(), rid.to_string(), cid.to_string());
            layer = layer.child(
                div()
                    .id("tbl-col-pill")
                    .absolute()
                    .left(px(col_x))
                    .top(px(col_y))
                    .w(px(28.0))
                    .h(px(16.0))
                    .rounded(px(8.0))
                    .bg(pill_bg)
                    .border(px(TOOLBAR_CHROME_BORDER))
                    .border_color(pill_border)
                    .shadow(pill_shadow.clone().into())
                    .opacity(fade)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(2.5))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            cx.stop_propagation();
                            this.begin_table_axis_drag(
                                bid_c.clone(),
                                rid_c.clone(),
                                cid_c.clone(),
                                TableAxisMenu::Column,
                                (f32::from(ev.position.x), f32::from(ev.position.y)),
                                win,
                                cx,
                            );
                        }),
                    )
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.click_table_axis_pill(TableAxisMenu::Column, win, cx);
                    }))
                    .child(
                        div()
                            .w(px(28.0))
                            .h(px(16.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(2.5))
                            .snapshot(
                                ui::snap_id!("overlay.table_hover.col_pill"),
                                Some(ui::snap_id!("root.canvas")),
                            )
                            .children([dot(), dot(), dot()]),
                    ),
            );

            let row_cy = block.y + cell_hit.rect.y + cell_hit.rect.h * 0.5 - v.scroll_y;
            let row_x = (table_screen_left - 18.0).max(4.0).round();
            let row_y = (row_cy - 14.0)
                .clamp(4.0, (v.height - 32.0).max(4.0))
                .round();
            row_pill_anchor = FlowRect::new(row_x, row_y, 16.0, 28.0);

            let (bid_r, rid_r, cid_r) = (bid_owned, rid.to_string(), cid.to_string());
            layer = layer.child(
                div()
                    .id("tbl-row-pill")
                    .absolute()
                    .left(px(row_x))
                    .top(px(row_y))
                    .w(px(16.0))
                    .h(px(28.0))
                    .rounded(px(8.0))
                    .bg(pill_bg)
                    .border(px(TOOLBAR_CHROME_BORDER))
                    .border_color(pill_border)
                    .shadow(pill_shadow.clone().into())
                    .opacity(fade)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            cx.stop_propagation();
                            this.begin_table_axis_drag(
                                bid_r.clone(),
                                rid_r.clone(),
                                cid_r.clone(),
                                TableAxisMenu::Row,
                                (f32::from(ev.position.x), f32::from(ev.position.y)),
                                win,
                                cx,
                            );
                        }),
                    )
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.click_table_axis_pill(TableAxisMenu::Row, win, cx);
                    }))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(28.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(2.5))
                            .snapshot(
                                ui::snap_id!("overlay.table_hover.row_pill"),
                                Some(ui::snap_id!("root.canvas")),
                            )
                            .children([dot(), dot(), dot()]),
                    ),
            );
        }

        if let Some(axis_menu) = focused_cell.and_then(|c| c.axis_menu) {
            let anchor = match axis_menu {
                TableAxisMenu::Column => col_pill_anchor,
                TableAxisMenu::Row => row_pill_anchor,
            };
            layer = layer.child(self.build_table_axis_menu_anchored(
                axis_menu,
                anchor,
                8.0,
                v.height,
                viewport_width,
                palette,
                cx,
            ));
        }
        layer =
            layer.children(self.table_axis_drag_elements(block, TablePaintFrame::Page(v), palette));
        Some(layer.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    use crate::{
        HOME_PAGE_ID, HostAction, HostActions, PlaygroundOptions, PlaygroundTheme,
        editor_session::{DocPoint, DocumentSelection},
        overlays::{
            OverlayEvent,
            tests::{Session, element, open_with_options},
            toolbar_tooltip_colors,
        },
        room_client::DocState,
    };

    use super::super::controls_tests::{cell_point, open_table};

    fn srgb_luminance(rgb: [u8; 3]) -> f64 {
        let lin = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
    }

    fn wcag_contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let la = srgb_luminance(a);
        let lb = srgb_luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn hsla_rgb8(color: ui::Hsla) -> [u8; 3] {
        let rgb: ui::Rgba = color.into();
        [
            (rgb.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.b * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    }

    fn capture_rgba(session: &Session) -> image::RgbaImage {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window, _| {
                    window.render_to_image().expect("render headless image")
                })
                .expect("update window")
        })
    }

    fn assert_tooltip_pixels_readable(
        img: &image::RgbaImage,
        bounds: ui::SnapshotRect,
        theme: PlaygroundTheme,
        min_legible_pixels: usize,
        label: &str,
    ) {
        let (expected_bg, _) = toolbar_tooltip_colors(&theme.palette());
        let expected_bg_rgb = hsla_rgb8(expected_bg);
        let x0 = (bounds.x.floor().max(0.0) as u32).min(img.width());
        let y0 = (bounds.y.floor().max(0.0) as u32).min(img.height());
        let x1 = ((bounds.x + bounds.width).ceil().max(0.0) as u32).min(img.width());
        let y1 = ((bounds.y + bounds.height).ceil().max(0.0) as u32).min(img.height());
        let corner = img.get_pixel(x0 + 2, y0 + 2).0;
        let bg_rgb = [corner[0], corner[1], corner[2]];
        for c in 0..3 {
            assert!(
                bg_rgb[c].abs_diff(expected_bg_rgb[c]) <= 4,
                "{label} ({theme:?}): bg pixel {bg_rgb:?} != expected {expected_bg_rgb:?}"
            );
        }
        let mut max_contrast = 0.0_f64;
        let mut legible_pixels = 0usize;
        for y in (y0 + 2)..y1.saturating_sub(2) {
            for x in (x0 + 2)..x1.saturating_sub(2) {
                let p = img.get_pixel(x, y).0;
                let ratio = wcag_contrast([p[0], p[1], p[2]], bg_rgb);
                max_contrast = max_contrast.max(ratio);
                if ratio >= 4.5 {
                    legible_pixels += 1;
                }
            }
        }
        assert!(
            max_contrast >= 4.5 && legible_pixels >= min_legible_pixels,
            "{label} ({theme:?}): bg={bg_rgb:?}, max_contrast={max_contrast:.2}, legible_pixels={legible_pixels}"
        );
    }

    fn open_doc(options: PlaygroundOptions, build: impl FnOnce(&mut DocState)) -> Session {
        let session = open_with_options(1280, 800, options);
        let mut state = DocState::new("tooltip-tests", 71).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Page".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
                .unwrap();
        }
        build(&mut state);
        session.view(|view, cx| view.set_document(state, cx));
        let _ = session.settle();
        session
    }

    #[test]
    fn table_add_drag_tip_meets_wcag_contrast_in_light_and_dark_themes() {
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let session = open_table(
                1280,
                800,
                PlaygroundOptions {
                    theme,
                    ..PlaygroundOptions::default()
                },
            );
            let (hx, hy) = cell_point(&session, 3, 12.0, 12.0);
            session.pointer(hx, hy, false);
            let hovered = session.settle();
            let bar = element(&hovered, "overlay.table_hover.add_row").bounds;
            let (bx, by) = (bar.x + bar.width * 0.5, bar.y + bar.height * 0.5);
            session.press(bx, by, 1);
            session.pointer(bx, by + 80.0, true);
            let dragging = session.frame();
            let tip = element(&dragging, "overlay.table_hover.drag_tip");
            assert_eq!(tip.text.as_deref(), Some("+2 row"));
            let img = capture_rgba(&session);
            assert_tooltip_pixels_readable(&img, tip.bounds, theme, 12, "tbl-add-drag-tip");
            session.release(bx, by + 80.0);
        }
    }

    #[test]
    fn clicking_toolbar_buttons_and_hiding_toolbars_dismisses_ghost_tooltips() {
        let host_calls = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let host_calls_sink = host_calls.clone();
        let session = open_doc(
            PlaygroundOptions {
                theme: PlaygroundTheme::Dark,
                ..PlaygroundOptions::default()
            },
            |state| {
                let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Alpha Beta Gamma".into(),
                    },
                    Some("n"),
                    None,
                    3,
                )
                .unwrap();
                page.add_block(
                    "c1",
                    BlockSpec::Callout {
                        icon: "\u{1F4A1}".into(),
                        background_color: Some("grey".into()),
                    },
                    Some("n"),
                    None,
                    4,
                )
                .unwrap();
                page.add_block(
                    "b1",
                    BlockSpec::Bookmark {
                        url: "https://affine.pro".into(),
                        title: Some("AFFiNE".into()),
                        description: None,
                    },
                    Some("n"),
                    None,
                    5,
                )
                .unwrap();
            },
        );
        session.view(|view, cx| {
            view.set_host_actions(
                HostActions {
                    format_toolbar: vec![HostAction {
                        id: "contrib.summon",
                        label: "Summon",
                        description: "Summon panel",
                        group: "Host",
                        icon: "TextIcon",
                        keywords: &[],
                        ..HostAction::default()
                    }],
                    ..HostActions::default()
                },
                Some(Rc::new(move |ev, _| {
                    host_calls_sink.borrow_mut().push(ev.id);
                })),
            );
            cx.notify();
        });
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("p1", 0),
                            focus: DocPoint::new("p1", 5),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap()
        });
        let toolbar_frame = session.settle();
        assert!(
            toolbar_frame
                .elements
                .contains_key("overlay.format_toolbar")
        );

        // Clicking both host contrib buttons and built-in buttons clears the tooltip without
        // moving the pointer away, and dark-mode toolbar tooltips meet WCAG contrast.
        for (button_id, expected_label) in [
            ("overlay.format_toolbar.contrib.summon", "Summon"),
            ("overlay.format_toolbar.bold", "Bold"),
            ("overlay.format_toolbar.underline", "Underline"),
        ] {
            let b = element(&toolbar_frame, button_id).bounds;
            session.pointer(b.x + b.width * 0.5, b.y + b.height * 0.5, false);
            let hovered = session.frame();
            let tip = element(&hovered, "overlay.toolbar_tooltip");
            assert_eq!(tip.text.as_deref(), Some(expected_label), "{button_id}");
            if button_id == "overlay.format_toolbar.underline" {
                let img = capture_rgba(&session);
                assert_tooltip_pixels_readable(
                    &img,
                    tip.bounds,
                    PlaygroundTheme::Dark,
                    20,
                    "format_toolbar.underline",
                );
            }
            session.click(&hovered, button_id);
            let after_click = session.settle();
            assert!(
                !after_click.elements.contains_key("overlay.toolbar_tooltip"),
                "clicking {button_id} must immediately dismiss its tooltip"
            );
        }
        assert_eq!(*host_calls.borrow(), vec!["contrib.summon"]);

        // Closing the formatting toolbar while hovering a button drops the tooltip immediately,
        // even before the 150 ms fade finishes.
        let bold_bounds = element(&toolbar_frame, "overlay.format_toolbar.bold").bounds;
        session.pointer(
            bold_bounds.x + bold_bounds.width * 0.5,
            bold_bounds.y + bold_bounds.height * 0.5,
            false,
        );
        assert!(
            session
                .frame()
                .elements
                .contains_key("overlay.toolbar_tooltip")
        );
        session.overlay(OverlayEvent::SetSelection(None));
        assert!(
            !session
                .frame()
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "fading FormatToolbar must not leave a ghost tooltip"
        );
        assert!(
            !session
                .settle()
                .elements
                .contains_key("overlay.toolbar_tooltip")
        );

        // Deselecting block toolbars (Callout and Bookmark) without moving the pointer clears
        // any active tooltip immediately.
        for (block_id, button_id, expected_label) in [
            ("c1", "overlay.callout_toolbar.color", "Background Color"),
            ("c1", "overlay.callout_toolbar.icon", "Change Icon"),
            ("b1", "overlay.bookmark_toolbar.caption", "Caption"),
        ] {
            session.overlay(OverlayEvent::SelectBlock(block_id.into()));
            let selected = session.settle();
            let b = element(&selected, button_id).bounds;
            session.pointer(b.x + b.width * 0.5, b.y + b.height * 0.5, false);
            let hovered = session.frame();
            assert_eq!(
                element(&hovered, "overlay.toolbar_tooltip").text.as_deref(),
                Some(expected_label),
                "{block_id}:{button_id}"
            );
            session.overlay(OverlayEvent::SetSelection(None));
            assert!(
                !session
                    .frame()
                    .elements
                    .contains_key("overlay.toolbar_tooltip"),
                "hiding {block_id} toolbar must not leave a ghost tooltip"
            );
        }

        // Opening the Callout icon picker suppresses the hover tooltip without ghosting.
        session.overlay(OverlayEvent::SelectBlock("c1".into()));
        let selected = session.settle();
        let icon_b = element(&selected, "overlay.callout_toolbar.icon").bounds;
        session.pointer(
            icon_b.x + icon_b.width * 0.5,
            icon_b.y + icon_b.height * 0.5,
            false,
        );
        assert_eq!(
            element(&session.frame(), "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Change Icon")
        );
        session.click(&selected, "overlay.callout_toolbar.icon");
        let picker_open = session.settle();
        assert!(
            picker_open
                .elements
                .contains_key("overlay.callout_icon_picker")
        );
        assert!(
            !picker_open.elements.contains_key("overlay.toolbar_tooltip"),
            "opening callout icon picker must clear hover tooltip"
        );
        session.key("escape");
        let _ = session.settle();

        // EmbedIframe toolbar: non-empty URL exposes OpenInNew `Original` button with desktop
        // hover tooltip, suppressed while submenu open or on touch; empty URL omits it.
        let iframe_session = open_doc(PlaygroundOptions::default(), |state| {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "iframe-with-url",
                BlockSpec::ExternalEmbed {
                    kind: blocksuite_playground_doc::read::ExternalEmbedKind::Iframe,
                    url: "https://example.com/embed".into(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "iframe-empty",
                BlockSpec::ExternalEmbed {
                    kind: blocksuite_playground_doc::read::ExternalEmbedKind::Iframe,
                    url: String::new(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                Some("n"),
                None,
                4,
            )
            .unwrap();
        });
        iframe_session.overlay(OverlayEvent::SelectBlock("iframe-empty".into()));
        let empty_bar = iframe_session.settle();
        assert!(empty_bar.elements.contains_key("overlay.embed_toolbar"));
        assert!(
            !empty_bar
                .elements
                .contains_key("overlay.embed_toolbar.open"),
            "empty iframe URL must omit Original button"
        );

        iframe_session.overlay(OverlayEvent::SelectBlock("iframe-with-url".into()));
        let iframe_bar = iframe_session.settle();
        let open_b = element(&iframe_bar, "overlay.embed_toolbar.open").bounds;
        iframe_session.pointer(
            open_b.x + open_b.width * 0.5,
            open_b.y + open_b.height * 0.5,
            false,
        );
        let iframe_tip = iframe_session.frame();
        assert_eq!(
            element(&iframe_tip, "overlay.toolbar_tooltip")
                .text
                .as_deref(),
            Some("Original")
        );
        iframe_session.click(&iframe_bar, "overlay.embed_toolbar.more");
        let more_open = iframe_session.settle();
        assert!(
            !more_open.elements.contains_key("overlay.toolbar_tooltip"),
            "opening embed More menu must suppress Original tooltip"
        );
        iframe_session.key("escape");
        let _ = iframe_session.settle();
        iframe_session.view(|v, cx| {
            v.pointer_kind = crate::PointerKind::Touch;
            cx.notify();
        });
        iframe_session.pointer(
            open_b.x + open_b.width * 0.5,
            open_b.y + open_b.height * 0.5,
            false,
        );
        assert!(
            !iframe_session
                .frame()
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "touch modality must suppress embed Original tooltip"
        );
    }

    #[test]
    fn image_toolbar_click_and_touch_switch_dismiss_ghost_tooltips() {
        let host_calls = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let host_calls_sink = host_calls.clone();
        let session = open_doc(
            PlaygroundOptions {
                theme: PlaygroundTheme::Dark,
                ..PlaygroundOptions::default()
            },
            |state| {
                let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "img1",
                    BlockSpec::Image {
                        source_id: "blob-img".into(),
                        caption: "Diagram".into(),
                        width: 240.0,
                        height: 160.0,
                        xywh: None,
                    },
                    Some("n"),
                    None,
                    3,
                )
                .unwrap();
            },
        );
        session.view(|view, cx| {
            view.set_host_actions(
                HostActions {
                    image_block_toolbar: vec![HostAction {
                        id: "contrib.inspect",
                        label: "Inspect",
                        description: "Inspect image",
                        group: "Host",
                        icon: "TextIcon",
                        keywords: &[],
                        ..HostAction::default()
                    }],
                    ..HostActions::default()
                },
                Some(Rc::new(move |ev, _| {
                    host_calls_sink.borrow_mut().push(ev.id);
                })),
            );
            cx.notify();
        });
        session.overlay(OverlayEvent::SelectBlock("img1".into()));
        let selected = session.settle();
        assert!(selected.elements.contains_key("overlay.image_toolbar"));

        // Clicking both host contrib and built-in image toolbar chips dismisses the tooltip.
        for (button_id, expected_label) in [
            ("overlay.image_toolbar.contrib.inspect", "Inspect"),
            ("overlay.image_toolbar.align_center", "Align center"),
        ] {
            let b = element(&selected, button_id).bounds;
            session.pointer(b.x + b.width * 0.5, b.y + b.height * 0.5, false);
            let hovered = session.frame();
            assert_eq!(
                element(&hovered, "overlay.toolbar_tooltip").text.as_deref(),
                Some(expected_label),
                "{button_id}"
            );
            session.click(&hovered, button_id);
            let after_click = session.settle();
            assert!(
                !after_click.elements.contains_key("overlay.toolbar_tooltip"),
                "clicking {button_id} must immediately dismiss its tooltip"
            );
        }
        assert_eq!(*host_calls.borrow(), vec!["contrib.inspect"]);

        // Switching to a non-desktop touch form factor clears any hovered tooltip on render.
        let align_bounds = element(&selected, "overlay.image_toolbar.align_right").bounds;
        session.pointer(
            align_bounds.x + align_bounds.width * 0.5,
            align_bounds.y + align_bounds.height * 0.5,
            false,
        );
        assert!(
            session
                .frame()
                .elements
                .contains_key("overlay.toolbar_tooltip")
        );
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.set_form_factor(crate::FormFactor::Phone, window, cx);
                })
                .unwrap()
        });
        assert!(
            !session
                .frame()
                .elements
                .contains_key("overlay.toolbar_tooltip"),
            "switching to Phone form factor must clear any active desktop tooltip"
        );
    }
}
