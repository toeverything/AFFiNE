//! Simple Table row and column reorder by dragging a three-dot axis pill, after BlockSuite
//! `rowDrag` / `columnDrag`: a release within 10 px opens the axis menu, a longer drag shows a
//! preview of the axis under the pointer and an indicator on the target gap, and the release
//! moves the axis there in one undo step.

use blocksuite_editor::overlays::{InlineTableCell, TableAxisDrag, TableAxisMenu};
use blocksuite_playground_doc::read::TableData;
use ui::{
    AnyElement, BoxShadow, ContentMask, Context, ScaledPixels, TransformationMatrix, Window, div,
    hsla, point, prelude::*, px, size,
};

use super::TablePaintFrame;
use crate::{
    PlaygroundView,
    block_flow::{FlowBlock, FlowRect, FlowTextLayout},
    theme::Palette,
};

/// Screen distance along the axis that turns a pill press into a drag.
const DRAG_THRESHOLD: f32 = 10.0;

fn axis_source(table: &TableData, cell: &InlineTableCell, axis: TableAxisMenu) -> Option<usize> {
    match axis {
        TableAxisMenu::Row => table.rows.iter().position(|r| r.row_id == cell.row_id),
        TableAxisMenu::Column => table
            .columns
            .iter()
            .position(|c| c.column_id == cell.column_id),
    }
}

impl PlaygroundView {
    /// Start a press on the axis pill of `axis` through the cell at `row_id` × `column_id`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_table_axis_drag(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        axis: TableAxisMenu,
        position: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_cell = self.table_cell.as_ref().is_some_and(|c| {
            c.block_id == block_id && c.row_id == row_id && c.column_id == column_id
        });
        if !same_cell {
            self.focus_table_cell(block_id, row_id, column_id, None, window, cx);
        }
        let source = self
            .table_cell
            .as_ref()
            .and_then(|cell| axis_source(self.focused_table(cell)?, cell, axis));
        if source.is_none() {
            return;
        }
        if let Some(cell) = self.table_cell.as_mut() {
            cell.axis_drag = Some(TableAxisDrag::new(axis, position));
        }
        cx.notify();
    }

    /// Follow the pointer of a pill press: past the threshold, close the axis menu and track the
    /// gap the dragged axis would move into. Writes nothing.
    pub(super) fn table_axis_drag_move(&mut self, position: (f32, f32), cx: &mut Context<Self>) {
        let Some(cell) = self.table_cell.as_mut() else {
            return;
        };
        let Some(drag) = cell.axis_drag.as_mut() else {
            return;
        };
        drag.pointer_screen = position;
        if !drag.active {
            if drag.along_screen().abs() <= DRAG_THRESHOLD {
                return;
            }
            drag.active = true;
            cell.close_axis_menu();
            cell.area = None;
        }

        let Some(cell) = self.table_cell.as_ref() else {
            return;
        };
        let Some(drag) = cell.axis_drag.as_ref() else {
            return;
        };
        let Some((table, source)) = self
            .focused_table(cell)
            .and_then(|table| axis_source(table, cell, drag.axis).map(|source| (table, source)))
        else {
            self.cancel_table_axis_drag(cx);
            return;
        };
        self.table_axis_drop_gap(cell, drag, table, source);
        cx.notify();
    }

    fn table_axis_drop_gap(
        &self,
        cell: &InlineTableCell,
        drag: &TableAxisDrag,
        table: &TableData,
        source: usize,
    ) -> Option<usize> {
        let (layout, scale) = match self.active_note_table_target() {
            Some((layout, transform)) => (layout, transform.scale.max(0.05)),
            None => (self.flow_layout()?, 1.0),
        };
        let block = layout.block(&cell.block_id)?;
        drag.resolve_drop_gap(
            block,
            table,
            source,
            (&cell.row_id, &cell.column_id),
            (self.doc_rev, layout.width, layout.direction.is_rtl(), scale),
            drag.along_screen(),
        )
    }

    /// Toggle the axis menu on a click of the pill of `axis`, like the BlockSuite pill `click`:
    /// only a press and release on the same pill that never passed the drag threshold opens it.
    /// The pill's click runs before the window's release ends the press.
    pub(super) fn click_table_axis_pill(
        &mut self,
        axis: TableAxisMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((block_id, row_id, column_id)) = self.table_cell.as_ref().and_then(|c| {
            c.axis_drag
                .as_ref()
                .filter(|d| d.axis == axis && !d.active)
                .map(|_| (c.block_id.clone(), c.row_id.clone(), c.column_id.clone()))
        }) else {
            return;
        };
        self.overlays.table_axis_scroll.set(0.0);
        self.open_table_axis_menu_for(block_id, row_id, column_id, axis, window, cx);
    }

    /// End a pill press. A drag moves its axis into the tracked gap in one undo step; a press
    /// that never passed the threshold only ends.
    pub(crate) fn finish_table_axis_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.table_cell.as_mut().and_then(|c| c.axis_drag.take()) else {
            return;
        };
        if !drag.active {
            return;
        }
        cx.notify();
        if self.table_is_readonly() {
            return;
        }
        let Some(cell) = self.table_cell.as_ref() else {
            return;
        };
        let Some(gap) = self.focused_table(cell).and_then(|table| {
            let source = axis_source(table, cell, drag.axis)?;
            self.table_axis_drop_gap(cell, &drag, table, source)
        }) else {
            return;
        };
        let is_row = drag.axis == TableAxisMenu::Row;
        let block_id = cell.block_id.clone();
        let axis_id = if is_row {
            &cell.row_id
        } else {
            &cell.column_id
        }
        .clone();
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.stop_capturing()?;
            let commit = page.move_table_axis_to(&block_id, is_row, &axis_id, gap, now_ms)?;
            page.stop_capturing()?;
            Ok(commit)
        });
        match res {
            Ok(Some(commit)) => {
                self.did_table_cell_commit(&block_id, commit);
                window.notify_text_input_changed(&self.editor_focus);
            }
            Ok(None) => {}
            Err(err) => eprintln!("table move axis: {err}"),
        }
    }

    /// Drop a pill press without writing anything. Returns whether one was active.
    pub(super) fn cancel_table_axis_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let cancelled = self
            .table_cell
            .as_mut()
            .is_some_and(|c| c.axis_drag.take().is_some());
        if cancelled {
            cx.notify();
        }
        cancelled
    }

    /// Whether a pill drag of `block_id` is past the threshold (the pills and add bars hide).
    pub(super) fn table_axis_dragging(&self, block_id: &str) -> bool {
        self.table_cell.as_ref().is_some_and(|c| {
            c.block_id == block_id && c.axis_drag.as_ref().is_some_and(|d| d.active)
        })
    }

    /// Source highlight, pointer-following preview, and target gap indicator of an active pill
    /// drag on `block`, mapped through `frame`.
    pub(super) fn table_axis_drag_elements(
        &self,
        block: &FlowBlock,
        frame: TablePaintFrame,
        palette: &Palette,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some((cell, drag)) = self.table_cell.as_ref().and_then(|c| {
            let drag = c.axis_drag.as_ref().filter(|d| d.active)?;
            (c.block_id == block.block_id).then_some((c, drag))
        }) else {
            return out;
        };
        let Some(table) = self.focused_table(cell) else {
            return out;
        };
        let Some(source) = axis_source(table, cell, drag.axis) else {
            return out;
        };
        let (layout, scale) = match frame {
            TablePaintFrame::Page(_) => (self.flow_layout(), 1.0),
            TablePaintFrame::Note { transform, .. } => (
                self.active_note_table_target().map(|(l, _)| l),
                transform.scale.max(0.05),
            ),
        };
        let layout_width = layout.as_ref().map_or(block.body.width, |l| l.width);
        let direction_rtl = layout.as_ref().is_some_and(|l| l.direction.is_rtl());

        drag.with_cached_preview(
            block,
            table,
            source,
            (&cell.row_id, &cell.column_id),
            (self.doc_rev, layout_width, direction_rtl, scale),
            |source_rects, indicator_edge, table_box, band_pieces| {
                let row = drag.axis == TableAxisMenu::Row;
                let scroll_x = self.overlays.code_scroll_x(&block.block_id);
                let (dx, dy) = (block.x - scroll_x, block.y);
                let (vis_left, vis_right) = (block.x, block.x + block.body.width);
                let clip = |r: FlowRect| {
                    let r = r.translated(dx, dy);
                    let (l, rt) = (r.x.max(vis_left), r.right().min(vis_right));
                    (rt > l).then(|| frame.map(FlowRect::new(l, r.y, rt - l, r.h)))
                };
                let at = |m: FlowRect| {
                    div()
                        .absolute()
                        .left(px(m.x))
                        .top(px(m.y))
                        .w(px(m.w))
                        .h(px(m.h))
                };

                let tint = palette.brand.opacity(0.12);
                for &rect in source_rects {
                    if let Some(m) = clip(rect) {
                        out.push(at(m).bg(tint).into_any_element());
                    }
                }

                // The indicator goes over the preview so the target gap stays visible under it.
                let indicator = indicator_edge.and_then(|b| {
                    let (l, t, r, bottom) = table_box;
                    let line = match row {
                        true => FlowRect::new(l - 1.0, b - 2.0, r - l + 2.0, 5.0),
                        false => FlowRect::new(b - 2.0, t - 1.0, 5.0, bottom - t + 2.0),
                    };
                    let color = palette
                        .theme
                        .css_var("--affine-v2-table-indicator-activated")
                        .unwrap_or(palette.brand);
                    Some(
                        at(clip(line)?)
                            .bg(color)
                            .snapshot(
                                ui::snap_id!("overlay.table_hover.drag_indicator"),
                                Some(ui::snap_id!("root.canvas")),
                            )
                            .into_any_element(),
                    )
                });

                let along = drag.along_screen() / scale;
                let Some((band, pieces)) = band_pieces else {
                    return;
                };
                let separator = palette
                    .theme
                    .css_var("--affine-v2-layer-insideBorder-border")
                    .unwrap_or(palette.border);
                let moved = match row {
                    true => band.translated(0.0, along),
                    false => band.translated(along, 0.0),
                };
                let screen = frame.map(moved.translated(dx, dy));
                out.push(
                    at(screen)
                        .opacity(0.8)
                        .bg(palette
                            .theme
                            .css_var("--affine-v2-layer-background-primary")
                            .unwrap_or(palette.panel))
                        .shadow(
                            vec![BoxShadow {
                                color: hsla(0.0, 0.0, 0.0, 0.1),
                                offset: point(px(0.0), px(0.0)),
                                blur_radius: px(10.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }]
                            .into(),
                        )
                        .snapshot(
                            ui::snap_id!("overlay.table_hover.drag_preview"),
                            Some(ui::snap_id!("root.canvas")),
                        )
                        .child(
                            ui::canvas(
                                |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    let paint = |window: &mut Window, cx: &mut ui::App| {
                                        for (index, (rect, text, layout)) in
                                            pieces.iter().enumerate()
                                        {
                                            let cell_bounds = rect.bounds(point(px(0.0), px(0.0)));
                                            if index > 0 {
                                                let edge = match row {
                                                    true => {
                                                        FlowRect::new(rect.x, rect.y, 1.0, rect.h)
                                                    }
                                                    false => {
                                                        FlowRect::new(rect.x, rect.y, rect.w, 1.0)
                                                    }
                                                };
                                                window.paint_quad(ui::fill(
                                                    edge.bounds(point(px(0.0), px(0.0))),
                                                    separator,
                                                ));
                                            }
                                            let origin =
                                                point(px(rect.x + text.0), px(rect.y + text.1));
                                            window.with_local_paint_mask(
                                                ContentMask {
                                                    bounds: cell_bounds,
                                                },
                                                |window| match layout {
                                                    FlowTextLayout::Rich(rich) => rich.paint_at(
                                                        origin,
                                                        &[],
                                                        &[],
                                                        None,
                                                        window,
                                                        cx,
                                                    ),
                                                    FlowTextLayout::Plain(plain) => {
                                                        plain.paint(origin, window, cx)
                                                    }
                                                },
                                            );
                                        }
                                    };
                                    let sf = window.scale_factor();
                                    let transform = TransformationMatrix::unit()
                                        .translate(point(
                                            ScaledPixels(f32::from(bounds.origin.x) * sf),
                                            ScaledPixels(f32::from(bounds.origin.y) * sf),
                                        ))
                                        .scale(size(scale, scale));
                                    window.with_paint_transformation(transform, |w| paint(w, cx));
                                },
                            )
                            .size_full(),
                        )
                        .into_any_element(),
                );
                out.extend(indicator);
            },
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::overlays::TableAxisDrag;
    use blocksuite_playground_doc::{read::TableData, schema::BlockSpec};

    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
        overlays::tests::{Session, element, open_with_options},
        room_client::DocState,
    };

    const MENU: &str = "overlay.table_toolbar.axis_menu";
    const PREVIEW: &str = "overlay.table_hover.drag_preview";
    const INDICATOR: &str = "overlay.table_hover.drag_indicator";
    const CASES: [(PlaygroundMode, PlaygroundTheme); 3] = [
        (PlaygroundMode::Page, PlaygroundTheme::Light),
        (PlaygroundMode::Page, PlaygroundTheme::Dark),
        (PlaygroundMode::Edgeless, PlaygroundTheme::Light),
    ];

    #[test]
    fn drop_gap_follows_block_suite_band_centers() {
        // Four 40-unit rows; the dragged band must pass a neighbour's center to take its place.
        let offsets = [0.0, 40.0, 80.0, 120.0, 160.0];
        for (source, band_start, gap) in [
            (0, 0.0, None),
            (0, 19.0, None),
            (0, 21.0, Some(2)),
            (0, 61.0, Some(3)),
            (0, 200.0, Some(4)),
            (3, 120.0, None),
            (3, 101.0, None),
            (3, 99.0, Some(2)),
            (3, -50.0, Some(0)),
            (1, 30.0, None),
            (1, 10.0, Some(0)),
        ] {
            assert_eq!(
                TableAxisDrag::axis_drop_gap(&offsets, source, band_start),
                gap,
                "{source} at {band_start}"
            );
        }
    }

    /// A 4 × 3 table `t` (cell text `r<row>c<col>`) in the note `n`; in Edgeless the note is
    /// edited at zoom 0.75.
    fn open_table(mode: PlaygroundMode, theme: PlaygroundTheme) -> Session {
        let session = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                mode,
                theme,
                ..Default::default()
            },
        );
        let mut state = DocState::new("table-axis-drag", 61).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Axis drag", 1)
            .unwrap();
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        let rows = (0..4)
            .map(|r| (0..3).map(|c| format!("r{r}c{c}")).collect())
            .collect();
        for (id, spec, parent) in [
            (
                "root",
                BlockSpec::Page {
                    title: "Axis drag".into(),
                },
                None,
            ),
            (
                "n",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("root"),
            ),
            ("t", BlockSpec::Table { rows }, Some("n")),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        page.set_table_column_width("t", "col-0", 200.0, 3).unwrap();
        session.view(|v, cx| v.set_document(state, cx));
        session.settle();
        if mode == PlaygroundMode::Edgeless {
            session.app.update(|cx| {
                assert!(
                    session
                        .window
                        .update(cx, |v, w, cx| v.edgeless_begin_inline_edit("n", w, cx))
                        .unwrap()
                );
            });
            session.view(|v, cx| v.set_edgeless_zoom(0.75, cx));
            session.settle();
        }
        session
    }

    /// Screen center of the cell at `row` × `col` and the screen size of one flow unit.
    fn cell_center(session: &Session, row: usize, col: usize) -> ((f32, f32), f32) {
        session.view(|v, _| {
            let index = row * 3 + col;
            if let Some((layout, t)) = v.active_note_table_target() {
                let block = layout.block("t").unwrap();
                let cell = &block.body.table_cells[index];
                let r = t.rect_to_screen(&cell.rect.translated(block.x, block.y));
                return ((r.x + r.w * 0.5, r.y + r.h * 0.5), t.scale);
            }
            let layout = v.flow_layout().unwrap();
            let block = layout.block("t").unwrap();
            let rect = block.body.table_cells[index].rect;
            let geometry = v.current_page_geometry(v.window_size.0);
            let x = geometry.column_x + block.x + rect.x + rect.w * 0.5;
            let y = v.topbar_height() + block.y + rect.y + rect.h * 0.5 - v.scroll_y;
            ((x, y), 1.0)
        })
    }

    fn table(session: &Session) -> TableData {
        session.view(|v, _| v.page().unwrap().read_table_block("t").unwrap().unwrap())
    }

    /// Cell text in visible order, one string per row.
    fn grid(table: &TableData) -> Vec<String> {
        table
            .rows
            .iter()
            .map(|r| {
                table
                    .columns
                    .iter()
                    .map(|c| {
                        table.cells[&(r.row_id.clone(), c.column_id.clone())]
                            .text
                            .plain
                            .as_str()
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// Focus the cell at `row` × `col` and return the screen center of the pill `pill`.
    fn pill(session: &Session, row: usize, col: usize, pill: &str) -> (f32, f32) {
        let ((x, y), _) = cell_center(session, row, col);
        session.press(x, y, 1);
        session.release(x, y);
        session.pointer(x, y, false);
        let b = element(&session.settle(), &format!("overlay.table_hover.{pill}")).bounds;
        (b.x + b.width * 0.5, b.y + b.height * 0.5)
    }

    fn save_evidence(session: &Session, filename: &str) {
        let Some(dir) = std::env::var_os("TABLE_EVIDENCE_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, window, _| {
                    let image = window.render_to_image().unwrap();
                    image.save(dir.join(filename)).unwrap();
                })
                .unwrap();
        });
    }

    #[test]
    fn row_pill_click_opens_the_menu_and_drag_reorders_rows_in_one_undo_step() {
        for (mode, theme) in CASES {
            let session = open_table(mode, theme);
            let shot = |name: &str| {
                let file = format!("{name}-{mode:?}-{theme:?}.png").to_lowercase();
                save_evidence(&session, &file);
            };
            let before = table(&session);
            let (px, py) = pill(&session, 0, 1, "row_pill");
            shot("row-before");
            let written = session.written();
            session.press(px, py, 1);
            session.pointer(px, py + 6.0, true);
            session.release(px, py + 6.0);
            let frame = session.settle();
            assert!(
                frame.elements.contains_key(MENU),
                "{mode:?}: a click opens the menu"
            );
            assert_eq!(
                session.written(),
                written,
                "{mode:?}: a click writes nothing"
            );

            // Two rows down: the band passes the centers of rows 1 and 2.
            let ((_, top), unit) = cell_center(&session, 0, 1);
            let ((_, third), _) = cell_center(&session, 2, 1);
            let target = py + (third - top) + 4.0 * unit;
            session.press(px, py, 1);
            session.pointer(px, py + 12.0, true);
            session.pointer(px, target, true);
            let frame = session.frame();
            shot("row-dragging");
            for id in [PREVIEW, INDICATOR] {
                assert!(frame.elements.contains_key(id), "{mode:?}: {id}");
            }
            assert!(
                !frame.elements.contains_key(MENU),
                "{mode:?}: the drag closes the menu"
            );
            assert!(!frame.elements.contains_key("overlay.table_hover.row_pill"));
            let ((_, gap_y), _) = cell_center(&session, 3, 1);
            let line = element(&frame, INDICATOR).bounds;
            let row_h = gap_y - third;
            let boundary = gap_y - row_h * 0.5;
            assert!(
                (line.y + line.height * 0.5 - boundary).abs() <= 3.0 * unit,
                "{mode:?}: the indicator sits on the gap below row 2"
            );
            assert_eq!(
                session.written(),
                written,
                "{mode:?}: 0 writes before release"
            );
            session.release(px, target);
            session.settle();
            shot("row-after");
            let after = table(&session);
            assert_eq!(
                grid(&after),
                [
                    "r1c0 r1c1 r1c2",
                    "r2c0 r2c1 r2c2",
                    "r0c0 r0c1 r0c2",
                    "r3c0 r3c1 r3c2"
                ],
                "{mode:?}"
            );
            assert_eq!(
                after.cells, before.cells,
                "{mode:?}: cells follow their rows"
            );
            session.undo();
            assert_eq!(table(&session), before, "{mode:?}: one undo step");
        }
    }

    #[test]
    fn column_pill_drag_moves_width_and_cells_and_cancels_without_writes() {
        for (mode, theme) in CASES {
            let session = open_table(mode, theme);
            let shot = |name: &str| {
                let file = format!("{name}-{mode:?}-{theme:?}.png").to_lowercase();
                save_evidence(&session, &file);
            };
            let before = table(&session);
            let (px, py) = pill(&session, 1, 0, "col_pill");
            shot("column-before");
            let written = session.written();

            // Out past the threshold and back: the release keeps the column in place.
            session.press(px, py, 1);
            session.pointer(px + 30.0, py, true);
            session.pointer(px, py, true);
            assert!(!session.frame().elements.contains_key(INDICATOR));
            session.release(px, py);
            session.settle();
            assert_eq!(
                session.written(),
                written,
                "{mode:?}: in place writes nothing"
            );
            assert!(!session.frame().elements.contains_key(MENU));

            // Escape in the middle of a drag drops it.
            session.press(px, py, 1);
            session.pointer(px + 200.0, py, true);
            assert!(session.frame().elements.contains_key(INDICATOR));
            session.key("escape");
            assert!(
                session.view(|v, _| v.active_table_cell().is_some_and(|c| c.axis_drag.is_none()))
            );
            assert!(!session.frame().elements.contains_key(PREVIEW));
            session.release(px + 200.0, py);
            session.settle();
            assert_eq!(
                session.written(),
                written,
                "{mode:?}: Escape writes nothing"
            );

            // Past the center of the next column: column 0 moves after column 1. The pill
            // follows the hovered cell, so hover the first column again.
            let (px, py) = pill(&session, 1, 0, "col_pill");
            let ((x0, _), _) = cell_center(&session, 1, 0);
            let ((x1, _), _) = cell_center(&session, 1, 1);
            let target = px + (x1 - x0);
            session.press(px, py, 1);
            session.pointer(target, py, true);
            session.frame();
            shot("column-dragging");
            session.release(target, py);
            session.settle();
            shot("column-after");
            let after = table(&session);
            let ids: Vec<&str> = after.columns.iter().map(|c| c.column_id.as_str()).collect();
            assert_eq!(ids, ["col-1", "col-0", "col-2"], "{mode:?}");
            assert_eq!(
                after.columns[1].width,
                Some(200.0),
                "{mode:?}: the width follows"
            );
            assert_eq!(grid(&after)[0], "r0c1 r0c0 r0c2", "{mode:?}");
            session.undo();
            assert_eq!(table(&session), before, "{mode:?}: one undo step");
        }
    }

    #[test]
    fn pill_menu_opens_only_on_a_release_over_the_pressed_pill() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            for (id, dx, dy, opens) in [
                ("row_pill", 0.0, 0.0, true),
                ("col_pill", 0.0, 0.0, true),
                ("row_pill", 100.0, 0.0, false),
                ("col_pill", 0.0, 100.0, false),
            ] {
                let session = open_table(mode, PlaygroundTheme::Light);
                let (px, py) = pill(&session, 1, 1, id);
                let written = session.written();
                session.press(px, py, 1);
                session.pointer(px + dx, py + dy, true);
                session.release(px + dx, py + dy);
                let frame = session.settle();
                let case = format!("{mode:?} {id} moved by ({dx}, {dy})");
                assert_eq!(frame.elements.contains_key(MENU), opens, "{case}");
                assert_eq!(session.written(), written, "{case}: zero writes");
                assert!(
                    session
                        .view(|v, _| v.active_table_cell().is_some_and(|c| c.axis_drag.is_none())),
                    "{case}: the release ends the press"
                );
            }
        }
    }

    fn cache_build_count(session: &Session) -> u64 {
        session.view(|v, _| {
            v.active_table_cell()
                .and_then(|c| c.axis_drag.as_ref())
                .map_or(0, |d| d.cache_build_count())
        })
    }

    fn cache_is_populated(session: &Session) -> bool {
        session.view(|v, _| {
            v.active_table_cell()
                .and_then(|c| c.axis_drag.as_ref())
                .is_some_and(|d| d.cache_is_populated())
        })
    }

    #[test]
    fn axis_drag_cache_builds_lazily_past_threshold_reuses_and_invalidates_on_layout_change() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            let session = open_table(mode, PlaygroundTheme::Light);
            let (px, py) = pill(&session, 0, 1, "row_pill");

            // 1. Pressing and moving within DRAG_THRESHOLD builds 0 times.
            session.press(px, py, 1);
            assert_eq!(cache_build_count(&session), 0);
            assert!(!cache_is_populated(&session));
            for dy in [3.0, 6.0, 9.5] {
                session.pointer(px, py + dy, true);
                let frame = session.frame();
                assert!(!frame.elements.contains_key(PREVIEW), "{mode:?} dy={dy}");
                assert_eq!(
                    cache_build_count(&session),
                    0,
                    "{mode:?}: sub-threshold dy={dy}"
                );
                assert!(!cache_is_populated(&session));
            }

            // 2. Crossing DRAG_THRESHOLD triggers exactly 1 build shared between move and paint.
            let ((_, top), unit) = cell_center(&session, 0, 1);
            let ((_, second), _) = cell_center(&session, 1, 1);
            let ((_, third), _) = cell_center(&session, 2, 1);
            session.pointer(px, py + 12.0, true);
            assert_eq!(
                cache_build_count(&session),
                1,
                "{mode:?}: first active move builds once"
            );
            assert!(cache_is_populated(&session));
            let frame = session.frame();
            assert!(frame.elements.contains_key(PREVIEW));
            assert_eq!(
                cache_build_count(&session),
                1,
                "{mode:?}: render shares cached edges/pieces with zero rebuild"
            );

            // 3. Multiple subsequent moves and frames on unchanged layout stay at 1 build.
            for (step, y) in [
                py + (second - top) * 0.6,
                py + (second - top) + 2.0 * unit,
                py + (third - top) + 4.0 * unit,
            ]
            .into_iter()
            .enumerate()
            {
                session.pointer(px, y, true);
                let frame = session.frame();
                assert!(frame.elements.contains_key(PREVIEW));
                if step >= 1 {
                    assert!(frame.elements.contains_key(INDICATOR));
                }
                assert_eq!(
                    cache_build_count(&session),
                    1,
                    "{mode:?}: same-layout reuse"
                );
            }

            // 4. Mid-drag layout change invalidates and rebuilds once, then reuses again.
            if mode == PlaygroundMode::Page {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, cx| {
                            window.set_root_layout_direction(ui::Direction::Rtl);
                            cx.notify();
                        })
                        .unwrap();
                });
            } else {
                session.view(|v, cx| v.set_edgeless_zoom(0.5, cx));
            }
            let _ = session.frame();
            assert_eq!(
                cache_build_count(&session),
                2,
                "{mode:?}: mid-drag layout/zoom change rebuilds cache once"
            );
            session.pointer(px, py + (third - top) + 6.0 * unit, true);
            let _ = session.frame();
            assert_eq!(
                cache_build_count(&session),
                2,
                "{mode:?}: rebuilt cache is reused across subsequent moves/frames"
            );

            // 5. Release drops `axis_drag` (and its RAII cache) immediately.
            session.release(px, py + (third - top) + 6.0 * unit);
            session.settle();
            assert!(
                session.view(|v, _| v.active_table_cell().is_some_and(|c| c.axis_drag.is_none())),
                "{mode:?}: drag state and RAII cache released on finish"
            );
        }
    }

    #[test]
    fn axis_drag_uses_current_layout_for_indicator_and_release() {
        use LayoutChange::{ColumnWidth, Direction, Zoom};

        #[derive(Clone, Copy, Debug)]
        enum LayoutChange {
            ColumnWidth,
            Direction,
            Zoom,
        }

        let columns = &["col-0", "col-1", "col-2"][..];
        let rows = &["row-1", "row-2", "row-3", "row-0"][..];
        for (change, expected) in [(ColumnWidth, columns), (Direction, columns), (Zoom, rows)] {
            let row = matches!(change, Zoom);
            let (mode, pill_id) = if row {
                (PlaygroundMode::Edgeless, "row_pill")
            } else {
                (PlaygroundMode::Page, "col_pill")
            };
            let [direct, same_position_move] = [false, true].map(|repeat| {
                let session = open_table(mode, PlaygroundTheme::Light);
                let (x, y) = pill(&session, 0, 0, pill_id);
                let ((x0, y0), _) = cell_center(&session, 0, 0);
                let ((x1, y1), _) = cell_center(&session, usize::from(row), usize::from(!row));
                let (end_x, end_y) = (x + (x1 - x0), y + (y1 - y0));

                session.press(x, y, 1);
                session.pointer(end_x, end_y, true);
                assert!(
                    session.frame().elements.contains_key(INDICATOR),
                    "{change:?}"
                );
                let builds = cache_build_count(&session);
                assert_eq!(builds, 1, "{change:?}");

                match change {
                    ColumnWidth => session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                assert!(v.table_resize_column("t", "col-1", 800.0, w, cx));
                            })
                            .unwrap();
                    }),
                    Direction => session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |_, w, cx| {
                                w.set_root_layout_direction(ui::Direction::Rtl);
                                cx.notify();
                            })
                            .unwrap();
                    }),
                    Zoom => session.view(|v, cx| v.set_edgeless_zoom(0.25, cx)),
                }

                let frame = session.frame();
                assert_eq!(cache_build_count(&session), builds + 1, "{change:?}");
                if row {
                    let ((_, last_center), scale) = cell_center(&session, 3, 0);
                    let ((_, third_center), _) = cell_center(&session, 2, 0);
                    let last_edge = last_center + (last_center - third_center) * 0.5;
                    let indicator = element(&frame, INDICATOR).bounds;
                    assert!(
                        (indicator.y - (last_edge - 2.0 * scale)).abs() <= 1.0,
                        "{change:?}: the indicator is at the end of the last row"
                    );
                } else {
                    assert!(!frame.elements.contains_key(INDICATOR), "{change:?}");
                }

                if repeat {
                    session.pointer(end_x, end_y, true);
                    session.frame();
                    assert_eq!(cache_build_count(&session), builds + 1, "{change:?}");
                }
                save_evidence(
                    &session,
                    &format!("{change:?}-before-up-repeat-{repeat}.png"),
                );
                session.release(end_x, end_y);
                session.settle();
                save_evidence(
                    &session,
                    &format!("{change:?}-after-up-repeat-{repeat}.png"),
                );

                let data = table(&session);
                if row {
                    data.rows.into_iter().map(|r| r.row_id).collect::<Vec<_>>()
                } else {
                    data.columns
                        .into_iter()
                        .map(|c| c.column_id)
                        .collect::<Vec<_>>()
                }
            });
            assert_eq!(direct, expected, "{change:?}: release");
            assert_eq!(direct, same_position_move, "{change:?}: same position move");
        }
    }

    #[test]
    fn axis_edges_and_drag_match_ltr_and_rtl_insertion_positions() {
        use blocksuite_editor::overlays::TableAxisMenu;

        // Verify single-pass AxisEdges parity across LTR, RTL, and shuffled cell order.
        for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
            let session = open_table(PlaygroundMode::Page, PlaygroundTheme::Light);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |_, window, cx| {
                        window.set_root_layout_direction(direction);
                        cx.notify();
                    })
                    .unwrap();
            });
            let _ = session.settle();
            let table_data = table(&session);
            let cells = session.view(|v, _| {
                v.flow_layout()
                    .unwrap()
                    .block("t")
                    .unwrap()
                    .body
                    .table_cells
                    .to_vec()
            });
            let mut reversed_cells = cells.clone();
            reversed_cells.reverse();

            for axis in [TableAxisMenu::Row, TableAxisMenu::Column] {
                let (fast_offsets, fast_sign) =
                    TableAxisDrag::axis_edges_of(&cells, &table_data, axis).unwrap();
                let (fallback_offsets, fallback_sign) =
                    TableAxisDrag::axis_edges_of(&reversed_cells, &table_data, axis).unwrap();
                let expected_sign = if axis == TableAxisMenu::Column && direction.is_rtl() {
                    -1.0
                } else {
                    1.0
                };
                assert_eq!(fast_sign, expected_sign, "{direction:?} {axis:?}");
                assert_eq!(fast_sign, fallback_sign);
                assert_eq!(fast_offsets, fallback_offsets);
                for gap in 0..fast_offsets.len() {
                    let target = fast_offsets[gap]
                        + if gap == 0 {
                            -20.0
                        } else {
                            (fast_offsets[gap] - fast_offsets[gap - 1]) * 0.6
                        };
                    assert_eq!(
                        TableAxisDrag::axis_drop_gap(&fast_offsets, 0, target),
                        TableAxisDrag::axis_drop_gap(&fallback_offsets, 0, target)
                    );
                }
            }

            // End-to-end RTL column pill drag reorders to exact logical gap and undoes.
            if direction == ui::Direction::Rtl {
                let cell_center_by_id = |row_id: &str, col_id: &str| -> (f32, f32) {
                    session.view(|v, _| {
                        let layout = v.flow_layout().unwrap();
                        let block = layout.block("t").unwrap();
                        let rect = block
                            .body
                            .table_cells
                            .iter()
                            .find(|c| c.row_id == row_id && c.column_id == col_id)
                            .unwrap()
                            .rect;
                        let geometry = v.current_page_geometry(v.window_size.0);
                        (
                            geometry.column_x + block.x + rect.x + rect.w * 0.5,
                            v.topbar_height() + block.y + rect.y + rect.h * 0.5 - v.scroll_y,
                        )
                    })
                };
                let before = table(&session);
                let (x0, y0) = cell_center_by_id("row-1", "col-0");
                let (x1, _) = cell_center_by_id("row-1", "col-1");
                assert!(
                    x1 < x0,
                    "RTL col-1 ({x1}) must sit to the left of col-0 ({x0})"
                );
                session.press(x0, y0, 1);
                session.release(x0, y0);
                session.pointer(x0, y0, false);
                let b = element(&session.settle(), "overlay.table_hover.col_pill").bounds;
                let (px, py) = (b.x + b.width * 0.5, b.y + b.height * 0.5);
                let target = px + (x1 - x0);
                session.press(px, py, 1);
                session.pointer(target, py, true);
                assert!(session.frame().elements.contains_key(INDICATOR));
                session.release(target, py);
                session.settle();
                let after = table(&session);
                let ids: Vec<&str> = after.columns.iter().map(|c| c.column_id.as_str()).collect();
                assert_eq!(ids, ["col-1", "col-0", "col-2"], "RTL column drag");
                assert_eq!(grid(&after)[0], "r0c1 r0c0 r0c2");
                session.undo();
                assert_eq!(table(&session), before);
            }
        }
    }

    #[test]
    fn same_cell_ime_preedit_survives_row_drag_reorder_and_commits_once_to_moved_row() {
        use ui::EntityInputHandler;

        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            let session = open_table(mode, PlaygroundTheme::Light);
            let ((cx_cell, cy_cell), _) = cell_center(&session, 0, 1);
            session.press(cx_cell, cy_cell, 1);
            session.release(cx_cell, cy_cell);
            let _ = session.settle();

            // Start an active IME preedit in (row-0, col-1).
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.replace_and_mark_text_in_range(None, "編", None, w, cx);
                    })
                    .unwrap();
            });
            let _ = session.settle();
            let written_before_drag = session.written();

            // Press the same cell's row_pill and drag row-0 down past row-2.
            let b = element(&session.settle(), "overlay.table_hover.row_pill").bounds;
            let (px, py) = (b.x + b.width * 0.5, b.y + b.height * 0.5);
            let ((_, top), unit) = cell_center(&session, 0, 1);
            let ((_, third), _) = cell_center(&session, 2, 1);
            let target = py + (third - top) + 4.0 * unit;

            session.press(px, py, 1);
            assert!(
                session.view(|v, _| v.active_table_cell().is_some_and(|c| c.input.composing())),
                "{mode:?}: pressing same_cell pill must keep active IME preedit"
            );
            assert_eq!(
                session.written(),
                written_before_drag,
                "{mode:?}: pressing pill writes nothing"
            );
            session.pointer(px, py + 12.0, true);
            session.pointer(px, target, true);
            let _ = session.frame();
            assert!(
                session.view(|v, _| v.active_table_cell().is_some_and(|c| c.input.composing())),
                "{mode:?}: dragging row keeps active IME preedit"
            );
            session.release(px, target);
            session.settle();

            // Row moved to index 2, and preedit is still active with 0 preedit text writes yet.
            let moved = table(&session);
            assert_eq!(moved.rows[2].row_id, "row-0", "{mode:?}");
            assert_eq!(
                moved.cells[&("row-0".into(), "col-1".into())].text.plain,
                "r0c1",
                "{mode:?}: preedit not committed until unmark"
            );
            assert!(
                session.view(|v, _| v.active_table_cell().is_some_and(|c| c.input.composing())),
                "{mode:?}: preedit remains active after drop"
            );

            // Platform unmark commits "編" cleanly once into the moved row's cell.
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| v.unmark_text(w, cx))
                    .unwrap();
            });
            session.settle();
            let committed = table(&session);
            assert_eq!(
                grid(&committed),
                [
                    "r1c0 r1c1 r1c2",
                    "r2c0 r2c1 r2c2",
                    "r0c0 r0c1編 r0c2",
                    "r3c0 r3c1 r3c2",
                ],
                "{mode:?}: unmark must commit once into the moved target row without corrupting other cells"
            );
        }
    }
}
