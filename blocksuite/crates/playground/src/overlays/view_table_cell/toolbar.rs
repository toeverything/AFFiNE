//! Simple Table (`affine:table`) desktop hover affordances (16 px add-column/add-row bars and
//! corner drag-to-add, 28 × 16 / 16 × 28 three-dot axis pills that open the axis menu or drag
//! their row or column, 5 px `ew-resize` column dividers, and axis menu triggers).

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
        TableScreenBox, chrome_border_color, chrome_panel_bg,
    },
    theme::{Palette, TYPOGRAPHY},
};

impl PlaygroundView {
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
        if self.table_is_readonly() || self.database_record_sheet.is_some() {
            return None;
        }
        if self.uses_touch_table_bar(viewport_width) {
            let cell = self.table_cell.as_ref()?;
            let (_, by, hit) =
                Self::find_table_cell_hit(layout, &cell.block_id, &cell.row_id, &cell.column_id)?;
            let cell_top = by + hit.rect.y;
            let cell_bottom = cell_top + hit.rect.h;
            if cell_bottom < v.scroll_y || cell_top > v.scroll_y + v.height {
                return None;
            }
            return Some(self.build_touch_table_toolbar(v, viewport_width, palette, cx));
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
            for c_hit in block
                .body
                .table_cells
                .iter()
                .filter(|c| c.row_id == first_row_id)
            {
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
                                    format_args!("overlay.table_col_resize.{}", c_hit.column_id),
                                    Some("root.canvas"),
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
                            format_args!("overlay.table_hover.{snap_suffix}"),
                            Some("root.canvas"),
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
            .iter()
            .max_by(|a, b| a.rect.right().total_cmp(&b.rect.right()))
            .map(|c| c.column_id.as_str());
        let last_row_id = block
            .body
            .table_cells
            .iter()
            .max_by(|a, b| a.rect.bottom().total_cmp(&b.rect.bottom()))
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
                TableAddDragKind::Row => format!("{:+} row", drag.preview_rows),
                TableAddDragKind::Column => format!("{:+} col", drag.preview_cols),
                TableAddDragKind::Both => format!("{}×{}", drag.preview_rows, drag.preview_cols),
            };
            let tip_bg = palette
                .theme
                .css_var("--affine-tooltip")
                .unwrap_or(palette.text_primary);
            let tip_fg = palette
                .theme
                .css_var("--affine-pure-white")
                .unwrap_or(palette.panel);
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
                    .snapshot("overlay.table_hover.drag_tip", Some("root.canvas"))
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
            && let Some(cell_hit) = block
                .body
                .table_cells
                .iter()
                .find(|c| c.row_id == rid && c.column_id == cid)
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
                            .snapshot("overlay.table_hover.col_pill", Some("root.canvas"))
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
                            .snapshot("overlay.table_hover.row_pill", Some("root.canvas"))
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
