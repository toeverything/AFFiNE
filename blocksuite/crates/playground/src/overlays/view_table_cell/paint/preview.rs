//! Table axis highlights and clipped grow and trim previews.

use blocksuite_playground_doc::read::{BlockContent, TableData};
use ui::{div, prelude::*, px};

use super::TablePaintFrame;
use crate::{
    PlaygroundView,
    block_flow::{FlowBlock, FlowRect, TableCellHit},
    theme::Palette,
};

impl PlaygroundView {
    /// Axis highlight and add/trim preview of `block`, clipped to the `width` × `height` layer.
    pub(super) fn table_axis_preview_in(
        &self,
        block: &FlowBlock,
        frame: TablePaintFrame,
        width: f32,
        height: f32,
        palette: &Palette,
    ) -> Option<ui::AnyElement> {
        use blocksuite_editor::overlays::TableAxisMenu;

        let drag = self
            .overlays
            .table_hover
            .add_drag
            .as_ref()
            .filter(|d| d.moved && d.block_id == block.block_id);
        let axis = self
            .table_cell
            .as_ref()
            .filter(|c| c.block_id == block.block_id)
            .and_then(|c| c.axis_menu.map(|axis| (c, axis)));
        if drag.is_none() && axis.is_none() {
            return None;
        }
        let cells = &block.body.table_cells;
        let scroll_x = (!cells.is_empty()).then(|| self.overlays.code_scroll_x(&block.block_id))?;
        let dashed =
            axis.is_none() && drag.is_some_and(|d| d.preview_rows >= 0 && d.preview_cols >= 0);
        let body = frame.map(FlowRect::new(block.x, block.y, block.body.width, 0.0));
        let (left, right) = (
            body.x.max(0.0),
            if dashed {
                width
            } else {
                width.min(body.right())
            },
        );
        if left >= right || height <= 0.0 {
            return None;
        }
        let (origin, bounds) = ((block.x - scroll_x, block.y), (left, right, height));
        let mut rects = Vec::new();
        let mut preview_kind: u8 = 0;
        if let Some((cell, axis)) = axis {
            match axis {
                TableAxisMenu::Row => {
                    for hit in cells.row(&cell.row_id) {
                        rects.extend(clip_rect(frame, origin, bounds, hit.rect));
                    }
                }
                TableAxisMenu::Column => {
                    // In a Page, only the rows that can reach the layer can give a rect.
                    let rows = match frame {
                        TablePaintFrame::Page(v) => {
                            let roundoff = 2.0
                                * f32::EPSILON
                                * (block.y.abs() + v.scroll_y.abs() + height.abs());
                            let top = v.scroll_y - block.y;
                            cells.in_band(top - roundoff, top + height + roundoff)
                        }
                        TablePaintFrame::Note { .. } => 0..cells.len(),
                    };
                    for hit in cells[rows].iter().filter(|h| h.column_id == cell.column_id) {
                        rects.extend(clip_rect(frame, origin, bounds, hit.rect));
                    }
                }
            }
        } else if let Some(drag) = drag {
            let (rows, cols) = (drag.preview_rows, drag.preview_cols);
            let rtl = self.active_overlay_target()?.1.direction == ui::Direction::Rtl;
            let BlockContent::Table(table) =
                &self.snapshot.as_ref()?.block(&block.block_id)?.content
            else {
                return None;
            };
            if rows < 0 || cols < 0 {
                preview_kind = 1;
                rects = collect_trim_preview_rects(
                    cells,
                    table,
                    (rows.unsigned_abs(), cols.unsigned_abs()),
                    rtl,
                    frame,
                    origin,
                    bounds,
                );
            } else {
                preview_kind = 2;
                rects = collect_grow_preview_rects(
                    cells,
                    table,
                    (rows, cols),
                    rtl,
                    frame,
                    origin,
                    bounds,
                );
            }
        }
        let first = rects.first()?;
        let (x, y, r, b) = rects.iter().fold(
            (first.x, first.y, first.right(), first.bottom()),
            |(x, y, r, b), c| (x.min(c.x), y.min(c.y), r.max(c.right()), b.max(c.bottom())),
        );
        let (ink, ew, style) = (
            palette.brand,
            if dashed { 1.0 } else { 0.0 },
            if dashed {
                ui::BorderStyle::Dashed
            } else {
                ui::BorderStyle::Solid
            },
        );
        let box_el = div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(r - x))
            .h(px(b - y));
        let box_el = match preview_kind {
            0 => box_el.snapshot(
                ui::snap_id!("overlay.table_toolbar.axis_selection"),
                Some(ui::snap_id!("root.canvas")),
            ),
            1 => box_el.snapshot(
                ui::snap_id!("overlay.table_hover.trim_preview"),
                Some(ui::snap_id!("root.canvas")),
            ),
            _ => box_el.snapshot(
                ui::snap_id!("overlay.table_hover.grow_preview"),
                Some(ui::snap_id!("root.canvas")),
            ),
        };
        Some(
            box_el
                .child(
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            for cell in &rects {
                                window.paint_quad(ui::quad(
                                    cell.translated(-x, -y).bounds(bounds.origin),
                                    ui::Corners::all(px(0.0)),
                                    ink.opacity(0.12),
                                    ui::Edges::all(px(ew)),
                                    ink.opacity(0.6),
                                    style,
                                ));
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),
        )
    }
}

fn collect_trim_preview_rects(
    cells: &[TableCellHit],
    table: &TableData,
    (rows, cols): (usize, usize),
    rtl: bool,
    frame: TablePaintFrame,
    origin: (f32, f32),
    bounds: (f32, f32, f32),
) -> Vec<FlowRect> {
    let row_width = table.columns.len();
    if row_width == 0 || !cells.len().is_multiple_of(row_width) {
        return Vec::new();
    }
    // Each laid-out row has one cell per column. RTL reverses their visual order.
    let kept_rows = table.rows.len().saturating_sub(rows);
    let kept_cols = row_width.saturating_sub(cols);
    let trimmed_cols = row_width - kept_cols;
    let first_row = if trimmed_cols == 0 { kept_rows } else { 0 };
    cells
        .chunks_exact(row_width)
        .enumerate()
        .skip(first_row)
        .flat_map(|(index, row)| {
            if index >= kept_rows {
                row
            } else if rtl {
                &row[..trimmed_cols]
            } else {
                &row[kept_cols..]
            }
        })
        .filter_map(|cell| clip_rect(frame, origin, bounds, cell.rect))
        .collect()
}

fn clip_rect(
    frame: TablePaintFrame,
    origin: (f32, f32),
    bounds: (f32, f32, f32),
    rect: FlowRect,
) -> Option<FlowRect> {
    let m = frame.map(rect.translated(origin.0, origin.1));
    let (x, y) = (m.x.max(bounds.0), m.y.max(0.0));
    let (w, h) = (m.right().min(bounds.1) - x, m.bottom().min(bounds.2) - y);
    (w > 0.0 && h > 0.0).then(|| FlowRect::new(x, y, w, h))
}

fn collect_grow_preview_rects(
    cells: &[TableCellHit],
    table: &TableData,
    (rows, cols): (isize, isize),
    rtl: bool,
    frame: TablePaintFrame,
    origin: (f32, f32),
    bounds: (f32, f32, f32),
) -> Vec<FlowRect> {
    let col_count = table.columns.len().max(1);
    let grid = cells.chunks_exact(col_count);
    let (Some(first_row), Some(last_row)) = (grid.clone().next(), grid.clone().next_back()) else {
        return Vec::new();
    };
    let (first, last) = (&first_row[0], &last_row[col_count - 1]);
    let mut rects = Vec::new();
    let vis = |r: FlowRect| {
        let m = frame.map(r.translated(origin.0, origin.1));
        m.right() > bounds.0 && m.x < bounds.1 && m.bottom() > 0.0 && m.y < bounds.2
    };
    let added_w = cols as f32 * 120.0;
    let (offset, start) = (
        if rtl { added_w } else { 0.0 },
        if rtl { first.rect.x } else { last.rect.right() },
    );
    let existing_h = (last.rect.bottom() - first.rect.y).max(0.0);
    let vis_cols: Vec<f32> = (0..cols)
        .filter(|_| existing_h > 0.0)
        .map(|c| start + c as f32 * 120.0)
        .filter(|&x| vis(FlowRect::new(x, first.rect.y, 120.0, existing_h)))
        .collect();
    let clipped = |rect| clip_rect(frame, origin, bounds, rect);
    if !vis_cols.is_empty() {
        let vis_rows: Vec<(f32, f32)> = grid
            .map(|row| &row[0])
            .filter(|c| vis(FlowRect::new(start, c.rect.y, added_w, c.rect.h)))
            .map(|c| (c.rect.y, c.rect.h))
            .collect();
        rects.reserve(vis_cols.len() * vis_rows.len());
        for &x in &vis_cols {
            for &(y, h) in &vis_rows {
                rects.extend(clipped(FlowRect::new(x, y, 120.0, h)));
            }
        }
    }
    if rows <= 0 {
        return rects;
    }
    let (added_top, added_h) = (last.rect.bottom(), rows as f32 * 36.0);
    let cols_xy: Vec<(f32, f32)> = first_row
        .iter()
        .map(|c| (c.rect.x + offset, c.rect.w))
        .chain((0..cols).map(|c| (start + c as f32 * 120.0, 120.0)))
        .filter(|&(x, w)| vis(FlowRect::new(x, added_top, w, added_h)))
        .collect();
    if cols_xy.is_empty() {
        return rects;
    }
    let (min_x, max_r) = cols_xy
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(mn, mx), &(x, w)| {
            (mn.min(x), mx.max(x + w))
        });
    rects.reserve(cols_xy.len() * rows as usize);
    for row in 0..rows {
        let y = added_top + row as f32 * 36.0;
        if vis(FlowRect::new(min_x, y, (max_r - min_x).max(0.0), 36.0)) {
            for &(x, w) in &cols_xy {
                rects.extend(clipped(FlowRect::new(x, y, w, 36.0)));
            }
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_flow::PageViewport;
    use blocksuite_editor::{
        block_flow::{FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, layout_inline},
        overlays::OverlayScreenTransform,
        theme::FONT_SANS,
    };
    use std::rc::Rc;
    use ui::{AppContext, Application, HeadlessPlatform, WindowOptions};

    fn make_columns(count: usize) -> Vec<blocksuite_playground_doc::read::TableColumn> {
        (0..count)
            .map(|c| blocksuite_playground_doc::read::TableColumn {
                column_id: format!("c{c}"),
                order: String::new(),
                width: None,
                background_color: None,
            })
            .collect()
    }

    fn make_cells(rows: usize, cols: usize) -> Vec<TableCellHit> {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let empty_text = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 400.0, ui::black());
                FlowTextLayout::Plain(Rc::new(layout_inline(
                    "",
                    &style,
                    100.0,
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                )))
            })
            .expect("window")
        });
        let mut out = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                out.push(TableCellHit {
                    row_id: format!("r{r}"),
                    column_id: format!("c{c}"),
                    rect: FlowRect::new(c as f32 * 100.0, r as f32 * 36.0, 100.0, 36.0),
                    text_origin: (0.0, 0.0),
                    text: empty_text.clone(),
                });
            }
        }
        out
    }

    #[test]
    fn trim_preview_clipped_matches_reference_across_frames() {
        use blocksuite_playground_doc::read::TableRow;

        let (row_count, col_count) = (600, 8);
        let cells = make_cells(row_count, col_count);
        let table = TableData {
            rows: (0..row_count)
                .map(|r| TableRow {
                    row_id: format!("r{r}"),
                    order: String::new(),
                    background_color: None,
                })
                .collect(),
            columns: make_columns(col_count),
            ..TableData::default()
        };
        let origin = (-80.0, 12.0);
        let bounds = (50.0, 860.0, 560.0);
        for (rows, cols) in [(1, 0), (20, 0), (100, 0), (500, 0), (0, 3), (20, 3)] {
            let first_trimmed_row = row_count - rows.max(1);
            let scroll_y = first_trimmed_row as f32 * 36.0 + origin.1 - 50.0;
            let frames = [
                (
                    "page",
                    TablePaintFrame::Page(PageViewport {
                        column_x: 40.0,
                        scroll_y,
                        height: bounds.2,
                    }),
                ),
                (
                    "zoomed Active Note",
                    TablePaintFrame::Note {
                        transform: OverlayScreenTransform {
                            origin: (60.0, 15.0 - scroll_y * 1.25),
                            pivot: (0.0, 0.0),
                            scale: 1.25,
                            rotate_deg: 0.0,
                        },
                        vp_origin: (10.0, 15.0),
                        width: 880.0,
                        height: bounds.2,
                    },
                ),
            ];
            for (name, frame) in frames {
                let expected: Vec<_> = cells
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        index / col_count >= row_count - rows
                            || index % col_count >= col_count - cols
                    })
                    .filter_map(|(_, cell)| clip_rect(frame, origin, bounds, cell.rect))
                    .collect();

                assert!(!expected.is_empty(), "{name}, {rows} rows, {cols} columns");
                assert_eq!(
                    collect_trim_preview_rects(
                        &cells,
                        &table,
                        (rows, cols),
                        false,
                        frame,
                        origin,
                        bounds
                    ),
                    expected,
                    "{name}, {rows} rows, {cols} columns",
                );
            }
        }
    }

    #[test]
    fn trim_preview_uses_physical_axes_when_imported_ids_repeat() {
        use blocksuite_playground_doc::read::{TableColumn, TableRow};

        let mut cells = make_cells(2, 4);
        let mut table = TableData {
            rows: vec![
                TableRow {
                    row_id: String::new(),
                    order: String::new(),
                    background_color: None,
                };
                2
            ],
            columns: (0..4)
                .map(|c| TableColumn {
                    column_id: format!("c{c}"),
                    order: String::new(),
                    width: None,
                    background_color: None,
                })
                .collect(),
            ..TableData::default()
        };
        let frame = TablePaintFrame::Page(PageViewport {
            column_x: 0.0,
            scroll_y: 0.0,
            height: 72.0,
        });
        for id in ["", "duplicate"] {
            for cell in &mut cells {
                cell.row_id = id.into();
            }
            for row in &mut table.rows {
                row.row_id = id.into();
            }
            table.columns[0].column_id = id.into();
            table.columns[3].column_id = id.into();
            for (rtl, (rows, cols), indices) in [
                (false, (1, 0), &[4, 5, 6, 7][..]),
                (false, (0, 1), &[3, 7][..]),
                (false, (1, 1), &[3, 4, 5, 6, 7][..]),
                (true, (0, 1), &[0, 4][..]),
                (true, (1, 1), &[0, 4, 5, 6, 7][..]),
            ] {
                for row in cells.chunks_exact_mut(4) {
                    for (index, cell) in row.iter_mut().enumerate() {
                        let col = if rtl { 3 - index } else { index };
                        cell.column_id.clone_from(&table.columns[col].column_id);
                    }
                }
                let expected: Vec<_> = indices.iter().map(|&index| cells[index].rect).collect();
                assert_eq!(
                    collect_trim_preview_rects(
                        &cells,
                        &table,
                        (rows, cols),
                        rtl,
                        frame,
                        (0.0, 0.0),
                        (0.0, 400.0, 72.0)
                    ),
                    expected,
                    "axis ID {id:?}, rtl {rtl}, {rows} trimmed rows, {cols} trimmed columns",
                );
            }
        }
    }

    fn reference_grow_preview(
        cells: &[TableCellHit],
        first: &TableCellHit,
        last: &TableCellHit,
        rows: isize,
        cols: isize,
        rtl: bool,
        frame: TablePaintFrame,
        origin: (f32, f32),
        left: f32,
        right: f32,
        height: f32,
    ) -> Vec<FlowRect> {
        let mut out = Vec::new();
        let offset = if rtl { cols as f32 * 120.0 } else { 0.0 };
        let start = if rtl { first.rect.x } else { last.rect.right() };
        for col in 0..cols {
            let x = start + col as f32 * 120.0;
            for c in cells.iter().filter(|c| c.column_id == first.column_id) {
                out.push(FlowRect::new(x, c.rect.y, 120.0, c.rect.h));
            }
        }
        if rows > 0 {
            let mut columns: Vec<(f32, f32)> = cells
                .iter()
                .take_while(|c| c.row_id == first.row_id)
                .map(|c| (c.rect.x + offset, c.rect.w))
                .collect();
            for col in 0..cols {
                columns.push((start + col as f32 * 120.0, 120.0));
            }
            for row in 0..rows {
                let y = last.rect.bottom() + row as f32 * 36.0;
                for &(x, w) in &columns {
                    out.push(FlowRect::new(x, y, w, 36.0));
                }
            }
        }
        out.into_iter()
            .filter_map(|r| clip_rect(frame, origin, (left, right, height), r))
            .collect()
    }

    #[test]
    fn grow_preview_clipped_matches_reference_across_frames() {
        struct Case {
            name: &'static str,
            rows: isize,
            cols: isize,
            rtl: bool,
            origin: (f32, f32),
            left: f32,
            right: f32,
            height: f32,
            frame: TablePaintFrame,
        }
        let cells = make_cells(40, 4);
        let table = TableData {
            columns: make_columns(4),
            ..TableData::default()
        };
        let first = cells.first().expect("first");
        let last = cells.last().expect("last");
        let cases = [
            Case {
                name: "ltr_page_scrolled",
                rows: 3,
                cols: 5,
                rtl: false,
                origin: (-80.0, 20.0),
                left: 50.0,
                right: 760.0,
                height: 620.0,
                frame: TablePaintFrame::Page(PageViewport {
                    column_x: 40.0,
                    scroll_y: 420.0,
                    height: 620.0,
                }),
            },
            Case {
                name: "rtl_page_scrolled",
                rows: 2,
                cols: 4,
                rtl: true,
                origin: (-40.0, 10.0),
                left: 0.0,
                right: 900.0,
                height: 500.0,
                frame: TablePaintFrame::Page(PageViewport {
                    column_x: 20.0,
                    scroll_y: 300.0,
                    height: 500.0,
                }),
            },
            Case {
                name: "page_row_growth",
                rows: 3,
                cols: 0,
                rtl: false,
                origin: (-30.0, 12.0),
                left: 30.0,
                right: 460.0,
                height: 150.0,
                frame: TablePaintFrame::Page(PageViewport {
                    column_x: 40.0,
                    scroll_y: 1380.0,
                    height: 150.0,
                }),
            },
            Case {
                name: "zoomed_active_note_growth",
                rows: 3,
                cols: 2,
                rtl: false,
                origin: (-30.0, 12.0),
                left: 40.0,
                right: 600.0,
                height: 170.0,
                frame: TablePaintFrame::Note {
                    transform: OverlayScreenTransform {
                        origin: (60.0, -1700.0),
                        pivot: (0.0, 0.0),
                        scale: 1.25,
                        rotate_deg: 0.0,
                    },
                    vp_origin: (10.0, 15.0),
                    width: 600.0,
                    height: 170.0,
                },
            },
            Case {
                name: "rotated_active_note",
                rows: 4,
                cols: 3,
                rtl: false,
                origin: (10.0, 15.0),
                left: 20.0,
                right: 880.0,
                height: 700.0,
                frame: TablePaintFrame::Note {
                    transform: OverlayScreenTransform {
                        origin: (60.0, 80.0),
                        pivot: (300.0, 400.0),
                        scale: 1.25,
                        rotate_deg: 17.5,
                    },
                    vp_origin: (10.0, 15.0),
                    width: 880.0,
                    height: 700.0,
                },
            },
        ];
        for c in cases {
            let got = collect_grow_preview_rects(
                &cells,
                &table,
                (c.rows, c.cols),
                c.rtl,
                c.frame,
                c.origin,
                (c.left, c.right, c.height),
            );
            let want = reference_grow_preview(
                &cells, first, last, c.rows, c.cols, c.rtl, c.frame, c.origin, c.left, c.right,
                c.height,
            );
            assert!(!want.is_empty(), "case {} must show a preview", c.name);
            assert_eq!(got, want, "case {} mismatch", c.name);
        }
    }

    #[test]
    fn grow_preview_uses_physical_rows_and_columns_with_repeated_row_ids() {
        let mut cells = make_cells(2, 2);
        for cell in &mut cells {
            cell.row_id = "repeated".into();
        }
        let table = TableData {
            columns: make_columns(2),
            ..TableData::default()
        };
        let frame = TablePaintFrame::Page(PageViewport {
            column_x: 0.0,
            scroll_y: 0.0,
            height: 200.0,
        });
        let rects = collect_grow_preview_rects(
            &cells,
            &table,
            (1, 1),
            false,
            frame,
            (0.0, 0.0),
            (0.0, 400.0, 200.0),
        );
        assert_eq!(
            rects,
            [
                FlowRect::new(200.0, 0.0, 120.0, 36.0),
                FlowRect::new(200.0, 36.0, 120.0, 36.0),
                FlowRect::new(0.0, 72.0, 100.0, 36.0),
                FlowRect::new(100.0, 72.0, 100.0, 36.0),
                FlowRect::new(200.0, 72.0, 120.0, 36.0),
            ]
        );
    }
}
