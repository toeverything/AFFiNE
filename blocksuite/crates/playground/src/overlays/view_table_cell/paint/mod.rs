//! Table cell preedit snapshot patching, focus/caret/selection painting and the
//! Active Note table controls.

use blocksuite_playground_doc::{
    read::{BlockContent, TableCell},
    session::split_delta,
};
use ui::{div, prelude::*, px};
use y_octo::{TextDeltaOp, TextInsert};

mod preview;

use super::TablePaintFrame;
use crate::{
    PlaygroundView,
    block_flow::{FlowBlock, FlowLayout, FlowRect, PAGE_SURFACE_ID, PageViewport},
    theme::{Palette, hsla},
};

const ACTIVE_NOTE_TABLE_ADD_ICON: &crate::theme::icons::IconDef = &crate::theme::icons::PLUS;

fn active_note_table_rect(block: &FlowBlock, frame: TablePaintFrame, scroll_x: f32) -> FlowRect {
    let (l, t, r, b) = block.body.table_cells.extent();
    frame.map(FlowRect::new(
        block.x + l - scroll_x,
        block.y + t,
        r - l,
        b - t,
    ))
}

fn active_note_axis_pill_rects(
    block: &FlowBlock,
    frame: TablePaintFrame,
    scroll_x: f32,
    row_id: &str,
    column_id: &str,
) -> Option<(FlowRect, FlowRect)> {
    let hit = block.body.table_cells.find(row_id, column_id)?;
    let table = active_note_table_rect(block, frame, scroll_x);
    let focus = frame.map(hit.rect.translated(block.x - scroll_x, block.y));
    let round_rect = |x: f32, y: f32, w: f32, h: f32| FlowRect::new(x.round(), y.round(), w, h);
    Some((
        round_rect(focus.x + focus.w * 0.5 - 14.0, table.y - 18.0, 28.0, 16.0),
        round_rect(table.x - 18.0, focus.y + focus.h * 0.5 - 14.0, 16.0, 28.0),
    ))
}

struct LazyInputDisplay<'a>(&'a blocksuite_editor::inline_input::Utf16ImeBuffer);

impl std::fmt::Display for LazyInputDisplay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.preedit.is_some() {
            true => f.write_str(&self.0.display_text()),
            false => f.write_str(&self.0.text),
        }
    }
}

impl PlaygroundView {
    pub(super) fn table_axis_preview(
        &self,
        block: &crate::block_flow::FlowBlock,
        viewport: PageViewport,
        width: f32,
        palette: &Palette,
    ) -> Option<ui::AnyElement> {
        let height = viewport.height;
        self.table_axis_preview_in(
            block,
            TablePaintFrame::Page(viewport),
            width,
            height,
            palette,
        )
    }

    /// Mount the axis menu when editing a table cell inside an Edgeless Note.
    pub(crate) fn render_edgeless_table_toolbar(
        &self,
        layout: &FlowLayout,
        transform: Option<blocksuite_editor::overlays::OverlayScreenTransform>,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> Vec<ui::AnyElement> {
        let blocked = self.table_is_readonly()
            || self.database_record_sheet.is_some()
            || self.active_note_touch_table_bar(self.window_size.0);
        let (Some(cell), Some(t)) = (
            (!blocked).then_some(self.table_cell.as_ref()).flatten(),
            transform,
        ) else {
            return Vec::new();
        };
        let Some(axis_menu) = cell.axis_menu else {
            return Vec::new();
        };
        let Some(block) = layout.block(&cell.block_id) else {
            return Vec::new();
        };
        let (dx, dy) = self.view_window_offset();
        let frame = TablePaintFrame::Note {
            transform: t,
            vp_origin: (dx, dy),
            width: self.window_size.0,
            height: self.window_size.1,
        };
        let scroll_x = self.overlays.code_scroll_x(&cell.block_id);
        let anchor =
            active_note_axis_pill_rects(block, frame, scroll_x, &cell.row_id, &cell.column_id)
                .map(|(col_pill, row_pill)| match axis_menu {
                    blocksuite_editor::overlays::TableAxisMenu::Column => col_pill,
                    blocksuite_editor::overlays::TableAxisMenu::Row => row_pill,
                })
                .unwrap_or_else(|| {
                    let screen =
                        t.rect_to_screen(&FlowRect::new(block.x, block.y, block.body.width, 40.0));
                    FlowRect::new(
                        screen.x - dx,
                        (screen.y - dy + 8.0).max(self.topbar_height() + 8.0),
                        28.0,
                        16.0,
                    )
                });
        let top_margin = self.topbar_height() + 8.0;
        vec![self.build_table_axis_menu_anchored(
            axis_menu,
            anchor,
            top_margin,
            self.window_size.1,
            self.window_size.0,
            palette,
            cx,
        )]
    }

    /// Whether the edited Note shows the touch table bar of the Page in place of the desktop
    /// table controls and the canvas toolbar when a writable table cell is focused.
    pub(crate) fn active_note_touch_table_bar(&self, viewport_width: f32) -> bool {
        self.uses_touch_table_bar(viewport_width)
            && !self.table_is_readonly()
            && self.database_record_sheet.is_none()
            && self.table_cell.as_ref().is_some_and(|cell| {
                self.active_note_table_target().is_some_and(|(layout, _)| {
                    Self::find_table_cell_hit(
                        &layout,
                        &cell.block_id,
                        &cell.row_id,
                        &cell.column_id,
                    )
                    .is_some()
                })
            })
    }

    /// Focus ring, selection, caret, axis preview, add bars with corner, column resize
    /// dividers, and axis pills of the table being edited inside an Edgeless Active Note, all
    /// mapped through `frame` (controls keep their screen size at every zoom).
    pub(crate) fn active_note_table_elements(
        &self,
        layout: &FlowLayout,
        frame: TablePaintFrame,
        palette: &Palette,
        caret_alpha: f32,
        cx: &mut ui::Context<Self>,
    ) -> Vec<ui::AnyElement> {
        use blocksuite_editor::overlays::{
            TableAddDrag, TableAddDragKind, TableAxisMenu, TableColResizeDrag,
        };
        use ui::{CursorStyle, MouseButton, MouseDownEvent, SharedString};

        let mut out = self.table_cell_paint(layout, frame, palette, caret_alpha);
        let Some((width, height)) = frame.extent() else {
            return out;
        };
        let cell = self.table_cell.as_ref();
        let block_id = self
            .overlays
            .table_hover
            .add_drag
            .as_ref()
            .map(|d| d.block_id.as_str())
            .or_else(|| cell.map(|c| c.block_id.as_str()));
        let Some(block) = block_id.and_then(|id| layout.block(id)) else {
            return out;
        };
        let block_id = block.block_id.as_str();
        out.extend(self.table_axis_preview_in(block, frame, width, height, palette));
        out.extend(self.table_axis_drag_elements(block, frame, palette));
        if self.table_is_readonly() || block.body.table_cells.is_empty() {
            return out;
        }
        if self.active_note_touch_table_bar(width) {
            let v = PageViewport {
                column_x: 0.0,
                height,
                scroll_y: 0.0,
            };
            out.push(self.build_touch_table_toolbar(v, width, palette, cx));
            return out;
        }
        let scroll_x = self.overlays.code_scroll_x(block_id);
        let cells = &block.body.table_cells;
        let at = |x: f32, y: f32, w: f32, h: f32| {
            div()
                .absolute()
                .left(px(x.round()))
                .top(px(y.round()))
                .w(px(w))
                .h(px(h))
        };
        let table = active_note_table_rect(block, frame, scroll_x);
        let scale = match frame {
            TablePaintFrame::Note { transform, .. } => transform.scale,
            TablePaintFrame::Page(_) => 1.0,
        };
        let blue = palette
            .theme
            .css_var("--affine-v2-table-indicator-activated")
            .unwrap_or(palette.brand);

        if self.table_axis_dragging(block_id) {
            return out;
        }

        // Column resize dividers on the first row's right borders.
        let first_row = cells[0].row_id.clone();
        for hit in cells.row(&first_row) {
            let drag = cell
                .and_then(|c| c.col_resize_drag.as_ref())
                .filter(|d| d.column_id == hit.column_id);
            let shift = drag.map_or(0.0, |d| (d.preview_width - d.start_width) * scale);
            let edge = frame
                .map(FlowRect::new(
                    block.x + hit.rect.right() - scroll_x,
                    block.y,
                    0.0,
                    0.0,
                ))
                .x
                + shift;
            let (bid, rid, col_id, col_w) = (
                block_id.to_string(),
                first_row.clone(),
                hit.column_id.clone(),
                hit.rect.w,
            );
            out.push(
                at(edge - 2.5, table.y, 5.0, table.h)
                    .id(SharedString::from(format!("an-tbl-col-resize-{col_id}")))
                    .flex()
                    .justify_center()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            cx.stop_propagation();
                            if this.table_cell.as_ref().is_none_or(|c| c.block_id != bid) {
                                let (b, r, c) = (bid.clone(), rid.clone(), col_id.clone());
                                this.focus_table_cell(b, r, c, None, win, cx);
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
                            .w(px(2.0))
                            .h(px(table.h))
                            .when(drag.is_some(), |d| d.bg(blue))
                            .snapshot(
                                ui::snap_id!("overlay.table_col_resize.{}", hit.column_id),
                                Some(ui::snap_id!("root.canvas")),
                            ),
                    )
                    .into_any_element(),
            );
        }

        // Add bars: right (columns), bottom (rows), and the corner (both).
        let bar_bg = palette
            .theme
            .css_var("--affine-v2-table-indicator-hover")
            .unwrap_or(palette.hover);
        for (kind, rect, dom_id, snap_suffix, cursor) in [
            (
                TableAddDragKind::Column,
                FlowRect::new(table.right() + 2.0, table.y, 16.0, table.h),
                "an-tbl-add-col",
                "add_col",
                CursorStyle::ResizeLeftRight,
            ),
            (
                TableAddDragKind::Row,
                FlowRect::new(table.x, table.bottom() + 2.0, table.w, 16.0),
                "an-tbl-add-row",
                "add_row",
                CursorStyle::ResizeUpDown,
            ),
            (
                TableAddDragKind::Both,
                FlowRect::new(table.right() + 2.0, table.bottom() + 2.0, 16.0, 16.0),
                "an-tbl-add-corner",
                "add_corner",
                CursorStyle::ResizeUpLeftDownRight,
            ),
        ] {
            if rect.right() > width || rect.bottom() > height {
                continue;
            }
            let bid = block_id.to_string();
            let (rows, cols) = match kind {
                TableAddDragKind::Row => (1, 0),
                TableAddDragKind::Column => (0, 1),
                TableAddDragKind::Both => (1, 1),
            };
            let ink = palette.text_secondary;
            out.push(
                at(rect.x, rect.y, rect.w, rect.h)
                    .id(dom_id)
                    .rounded(px(4.0))
                    .bg(bar_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.overlays.table_hover.add_drag = Some(TableAddDrag {
                                block_id: bid.clone(),
                                kind,
                                start_screen: (f32::from(ev.position.x), f32::from(ev.position.y)),
                                preview_rows: rows,
                                preview_cols: cols,
                                moved: false,
                            });
                            cx.notify();
                        }),
                    )
                    .snapshot(
                        ui::snap_id!("overlay.table_hover.{snap_suffix}"),
                        Some(ui::snap_id!("root.canvas")),
                    )
                    .snapshot_text("+")
                    .child(
                        ui::canvas(
                            |_, _, _| (),
                            move |bounds, (), window, cx| {
                                crate::theme::IconPaint::from_def(ACTIVE_NOTE_TABLE_ADD_ICON)
                                    .paint(bounds, ink, window, cx);
                            },
                        )
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_none(),
                    )
                    .into_any_element(),
            );
        }

        // Three-dot axis pills beside the focused cell's column and row.
        let Some(cell) = cell.filter(|c| c.block_id == block_id) else {
            return out;
        };
        let Some((col_pill, row_pill)) =
            active_note_axis_pill_rects(block, frame, scroll_x, &cell.row_id, &cell.column_id)
        else {
            return out;
        };
        for (axis, rect, dom_id, snap_suffix) in [
            (
                TableAxisMenu::Column,
                col_pill,
                "an-tbl-col-pill",
                "col_pill",
            ),
            (TableAxisMenu::Row, row_pill, "an-tbl-row-pill", "row_pill"),
        ] {
            let (bid, rid, cid) = (
                block_id.to_string(),
                cell.row_id.clone(),
                cell.column_id.clone(),
            );
            let dot = || {
                div()
                    .w(px(3.0))
                    .h(px(3.0))
                    .rounded(px(1.5))
                    .bg(palette.icon)
            };
            out.push(
                at(rect.x, rect.y, rect.w, rect.h)
                    .id(dom_id)
                    .rounded(px(8.0))
                    .bg(palette.panel)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .when(axis == TableAxisMenu::Row, |d| d.flex_col())
                    .items_center()
                    .justify_center()
                    .gap(px(2.5))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, win, cx| {
                            cx.stop_propagation();
                            let (b, r, c) = (bid.clone(), rid.clone(), cid.clone());
                            let at = (f32::from(ev.position.x), f32::from(ev.position.y));
                            this.begin_table_axis_drag(b, r, c, axis, at, win, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, win, cx| {
                        this.click_table_axis_pill(axis, win, cx);
                    }))
                    .snapshot(
                        ui::snap_id!("overlay.table_hover.{snap_suffix}"),
                        Some(ui::snap_id!("root.canvas")),
                    )
                    .child(dot())
                    .child(dot())
                    .child(dot())
                    .into_any_element(),
            );
        }
        out
    }

    /// Splice any active table cell IME preedit into a cloned snapshot using `split_delta` so
    /// all existing formatting marks (bold, code, link, chips) left and right of the preedit
    /// stay 100% intact.
    pub(crate) fn apply_table_cell_preedit_to_snapshot(
        &self,
        snapshot: &mut blocksuite_playground_doc::read::PageSnapshot,
    ) -> bool {
        let (Some(cell), Some(root)) = (self.table_cell.as_ref(), snapshot.root.as_mut()) else {
            return false;
        };
        let Some(pre) = cell.input.preedit.as_ref() else {
            return false;
        };
        let display = cell.input.display_text();
        let ids = (
            cell.block_id.as_str(),
            cell.row_id.as_str(),
            cell.column_id.as_str(),
        );
        let text_edit = (&pre.replacement, pre.text.as_str(), display.as_str());
        fn patch_node(
            node: &mut blocksuite_playground_doc::read::BlockNode,
            ids: (&str, &str, &str),
            edit: (&std::ops::Range<usize>, &str, &str),
        ) -> bool {
            if node.id != ids.0 {
                return node.children.iter_mut().any(|c| patch_node(c, ids, edit));
            }
            let BlockContent::Table(table) = &mut node.content else {
                return false;
            };
            let entry = table
                .cells
                .entry((ids.1.to_string(), ids.2.to_string()))
                .or_insert_with(|| TableCell {
                    text: blocksuite_playground_doc::read::RichText::default(),
                });
            let (rep, pre_text, display) = edit;
            let op = |s: &str| TextDeltaOp::Insert {
                insert: TextInsert::Text(s.to_string()),
                format: None,
            };
            let delta = if let Ok((mut before, rest)) =
                split_delta(&entry.text.delta, rep.start as u64)
                && let Ok((_, after)) =
                    split_delta(&rest, (rep.end.saturating_sub(rep.start)) as u64)
            {
                if !pre_text.is_empty() {
                    before.push(op(pre_text));
                }
                before.extend(after);
                before
            } else if display.is_empty() {
                Vec::new()
            } else {
                vec![op(display)]
            };
            entry.text = blocksuite_playground_doc::read::RichText {
                plain: display.to_string(),
                delta,
            };
            true
        }
        patch_node(root, ids, text_edit)
    }

    /// In-place visual elements for a focused table cell: 1.5px brand focus border,
    /// selection highlight band, IME preedit underline, and live caret (shifted by any
    /// horizontal table scroll and clipped to the table viewport width).
    pub(crate) fn table_cell_selection_elements(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<ui::AnyElement> {
        self.table_cell_paint(layout, TablePaintFrame::Page(v), palette, caret_alpha)
    }

    fn table_cell_paint(
        &self,
        layout: &FlowLayout,
        frame: TablePaintFrame,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<ui::AnyElement> {
        let mut out = Vec::new();
        let (Some(cell), Some(block)) = (
            self.table_cell.as_ref(),
            self.table_cell
                .as_ref()
                .and_then(|c| layout.block(&c.block_id)),
        ) else {
            return out;
        };
        let Some((bx, by, hit)) =
            Self::find_table_cell_hit(layout, &cell.block_id, &cell.row_id, &cell.column_id)
        else {
            return out;
        };
        let scroll_x = self.overlays.code_scroll_x(&cell.block_id);
        let vis_left = bx;
        let vis_right = bx + block.body.width;
        let clip_x = |r: FlowRect| -> Option<FlowRect> {
            let left = r.x.max(vis_left);
            let right = r.right().min(vis_right);
            (right > left).then(|| FlowRect::new(left, r.y, right - left, r.h))
        };
        let mk = |m: FlowRect| {
            div()
                .absolute()
                .left(px(m.x))
                .top(px(m.y))
                .w(px(m.w))
                .h(px(m.h))
        };
        let place = |r: FlowRect| mk(frame.map(r));
        let line = |r: FlowRect, h: f32| {
            let mut m = frame.map(r);
            m.y = m.bottom() - h;
            m.h = h;
            mk(m)
        };

        if cell.area.is_some() {
            let Some((rows, columns)) = self.table_area_bounds(cell) else {
                return out;
            };
            let Some(table) = self.focused_table(cell) else {
                return out;
            };
            let corner = |row: usize, column: usize| {
                Self::find_table_cell_hit(
                    layout,
                    &cell.block_id,
                    &table.rows[row].row_id,
                    &table.columns[column].column_id,
                )
                .map(|(_, _, hit)| hit.rect.translated(bx - scroll_x, by))
            };
            let (Some(a), Some(b)) = (
                corner(*rows.start(), *columns.start()),
                corner(*rows.end(), *columns.end()),
            ) else {
                return out;
            };
            let left = a.x.min(b.x);
            let right = a.right().max(b.right());
            let rect = FlowRect::new(left, a.y, right - left, b.bottom() - a.y);
            if let Some(clipped) = clip_x(rect)
                && frame.intersects(&clipped)
            {
                let scale = match frame {
                    TablePaintFrame::Page(_) => 1.0,
                    TablePaintFrame::Note { transform, .. } => transform.scale,
                };
                let primary = hsla(palette.theme.tokens().primary);
                let border = px(2.0 * scale);
                let mut highlight = place(clipped)
                    .border_color(primary)
                    .border_t(border)
                    .border_b(border);
                if left >= vis_left {
                    highlight = highlight.border_l(border);
                }
                if right <= vis_right {
                    highlight = highlight.border_r(border);
                }
                if left >= vis_left && right <= vis_right {
                    highlight = highlight.rounded(border);
                }
                if frame.fully_visible(&clipped) {
                    highlight = highlight.snapshot(
                        ui::snap_id!("page.table_area_selection"),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                out.push(highlight.into_any_element());
            }
            return out;
        }

        let cell_world = hit.rect.translated(bx - scroll_x, by);
        if !frame.intersects(&cell_world) {
            return out;
        }
        if let Some(clipped) = clip_x(cell_world) {
            let mut ring = place(clipped).border(px(1.5)).border_color(palette.brand);
            if frame.fully_visible(&clipped) {
                ring = ring
                    .snapshot(
                        ui::snap_id!("page.table_cell_focus"),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    )
                    .snapshot_focused(true)
                    .snapshot_text(format_args!("{}", LazyInputDisplay(&cell.input)));
            }
            out.push(ring.into_any_element());
        }

        let lh = hit.text.line_height();
        let ox = bx + hit.text_origin.0 - scroll_x;
        let oy = by + hit.text_origin.1;
        let (sel, reversed) = cell.input.shown_selection();
        let marked = cell.input.marked_range();

        if let Some(marked) = &marked {
            for (line_idx, a, b) in hit.text.selection_spans(marked.start, marked.end) {
                if let Some(clipped) = clip_x(FlowRect::new(
                    ox + a,
                    oy + line_idx as f32 * lh,
                    (b - a).max(1.0),
                    lh,
                )) {
                    out.push(
                        line(clipped, 1.0)
                            .bg(palette.text_secondary)
                            .into_any_element(),
                    );
                }
            }
        }
        if !sel.is_empty() {
            let mut first = marked.is_none();
            for (line_idx, a, b) in hit.text.selection_spans(sel.start, sel.end) {
                let Some(c) = clip_x(FlowRect::new(
                    ox + a,
                    oy + line_idx as f32 * lh,
                    (b - a).max(1.0),
                    lh,
                )) else {
                    continue;
                };
                if marked.is_some() {
                    out.push(place(c).bg(palette.brand.opacity(0.18)).into_any_element());
                    out.push(line(c, 2.0).bg(palette.brand).into_any_element());
                } else {
                    let mut d = place(c).bg(palette.brand.opacity(0.22));
                    if frame.fully_visible(&c) && std::mem::take(&mut first) {
                        d = d.snapshot(
                            ui::snap_id!("page.selection"),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        );
                    }
                    out.push(d.into_any_element());
                }
            }
        }

        let caret_u16 = if reversed { sel.start } else { sel.end };
        let (cx_local, line_idx) = hit.text.caret(caret_u16);
        let caret_rect = FlowRect::new(ox + cx_local, oy + line_idx as f32 * lh, 1.5, lh);
        if frame.intersects(&caret_rect)
            && caret_rect.right() > vis_left
            && caret_rect.x < vis_right
        {
            let mut caret_el = place(caret_rect)
                .w(px(1.5))
                .bg(palette.brand.opacity(caret_alpha));
            if frame.fully_visible(&caret_rect) {
                caret_el = caret_el.snapshot(
                    ui::snap_id!("page.table_cell_caret"),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            out.push(caret_el.into_any_element());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::ACTIVE_NOTE_TABLE_ADD_ICON;

    #[test]
    fn active_note_table_add_controls_use_official_plus_icon() {
        assert_eq!(ACTIVE_NOTE_TABLE_ADD_ICON, &crate::theme::icons::PLUS);
        assert_eq!(ACTIVE_NOTE_TABLE_ADD_ICON.name, "PlusIcon");
    }
}
