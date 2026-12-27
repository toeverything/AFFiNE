//! In-place live `Y.Text` editing state for a focused `affine:table` cell.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    ops::{Deref, DerefMut},
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::read::TableData;

use crate::{
    block_flow::{BlockBody, FlowBlock, FlowRect, FlowTextLayout, TableCellHit},
    inline_input::AnchoredInlineInput,
};

/// Granularity of an active pointer drag inside a focused table cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableCellDragMode {
    #[default]
    Character,
    Word(usize, usize),
    All,
}

/// Which axis `⋯` action menu is currently open on the focused table toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAxisMenu {
    Row,
    Column,
}

/// Active horizontal drag resizing a table column's width.
#[derive(Clone, Debug, PartialEq)]
pub struct TableColResizeDrag {
    pub column_id: String,
    pub start_screen_x: f32,
    pub start_width: f32,
    pub preview_width: f32,
}

/// Edges of the rows or columns of a laid-out table along one axis, in block-local flow units.
#[derive(Clone, Debug, PartialEq)]
struct AxisEdges {
    /// Start edge of every row or column in visible order, then the end edge of the last.
    /// Columns of a right-to-left table run leftward, so their edges are negated `x` values.
    offsets: Vec<f32>,
    /// `-1.0` when the logical order runs against the physical axis.
    sign: f32,
}

impl AxisEdges {
    /// Single-pass `O(R * C)` construction of row or column boundaries (with `O(R)`/`O(C)` index
    /// fast-paths when `cells` follows row-major visual order).
    fn of(cells: &[TableCellHit], table: &TableData, axis: TableAxisMenu) -> Option<Self> {
        match axis {
            TableAxisMenu::Row => {
                let n_rows = table.rows.len();
                let n_cols = table.columns.len();
                let first_col = &table.columns.first()?.column_id;
                if n_rows == 0 {
                    return None;
                }
                if cells.len() == n_rows * n_cols
                    && let Some(col_pos) = cells[..n_cols]
                        .iter()
                        .position(|c| c.column_id == *first_col)
                    && table.rows.iter().enumerate().all(|(r, row)| {
                        let c = &cells[r * n_cols + col_pos];
                        c.row_id == row.row_id && c.column_id == *first_col
                    })
                {
                    let mut offsets = Vec::with_capacity(n_rows + 1);
                    for r in 0..n_rows {
                        offsets.push(cells[r * n_cols + col_pos].rect.y);
                    }
                    offsets.push(cells[(n_rows - 1) * n_cols + col_pos].rect.bottom());
                    return Some(Self { offsets, sign: 1.0 });
                }
                let mut row_index = HashMap::with_capacity(n_rows);
                for (idx, row) in table.rows.iter().enumerate() {
                    row_index.insert(row.row_id.as_str(), idx);
                }
                let mut rects = vec![None; n_rows];
                let mut remaining = n_rows;
                for cell in cells {
                    if cell.column_id == *first_col
                        && let Some(&idx) = row_index.get(cell.row_id.as_str())
                        && rects[idx].is_none()
                    {
                        rects[idx] = Some(cell.rect);
                        remaining -= 1;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
                if remaining != 0 {
                    return None;
                }
                let last = rects.last().copied().flatten()?;
                let mut offsets = Vec::with_capacity(n_rows + 1);
                for rect in rects.into_iter().flatten() {
                    offsets.push(rect.y);
                }
                offsets.push(last.bottom());
                Some(Self { offsets, sign: 1.0 })
            }
            TableAxisMenu::Column => {
                let n_cols = table.columns.len();
                let first_row = &table.rows.first()?.row_id;
                if n_cols == 0 {
                    return None;
                }
                let rects: Vec<FlowRect> = if cells.len() >= n_cols
                    && table.columns.iter().enumerate().all(|(c, col)| {
                        cells[c].row_id == *first_row && cells[c].column_id == col.column_id
                    }) {
                    cells[..n_cols].iter().map(|c| c.rect).collect()
                } else if cells.len() >= n_cols
                    && table.columns.iter().enumerate().all(|(c, col)| {
                        let cell = &cells[n_cols - 1 - c];
                        cell.row_id == *first_row && cell.column_id == col.column_id
                    })
                {
                    (0..n_cols).map(|c| cells[n_cols - 1 - c].rect).collect()
                } else {
                    let mut col_index = HashMap::with_capacity(n_cols);
                    for (idx, col) in table.columns.iter().enumerate() {
                        col_index.insert(col.column_id.as_str(), idx);
                    }
                    let mut found = vec![None; n_cols];
                    let mut remaining = n_cols;
                    for cell in cells {
                        if cell.row_id == *first_row
                            && let Some(&idx) = col_index.get(cell.column_id.as_str())
                            && found[idx].is_none()
                        {
                            found[idx] = Some(cell.rect);
                            remaining -= 1;
                            if remaining == 0 {
                                break;
                            }
                        }
                    }
                    if remaining != 0 {
                        return None;
                    }
                    found.into_iter().flatten().collect()
                };
                let last = *rects.last()?;
                let sign = if rects.len() > 1 && rects[1].x < rects[0].x {
                    -1.0
                } else {
                    1.0
                };
                let start = |r: &FlowRect| if sign > 0.0 { r.x } else { -r.right() };
                let mut offsets: Vec<f32> = rects.iter().map(start).collect();
                offsets.push(if sign > 0.0 { last.right() } else { -last.x });
                Some(Self { offsets, sign })
            }
        }
    }

    /// Gap (`0..=len`) the axis at `source` moves into when its band starts at `band_start`,
    /// like BlockSuite `getTargetIndexByDraggingOffset`: the band must pass the center of a
    /// row or column to take its place. `None` keeps the axis in place.
    fn drop_gap(&self, source: usize, band_start: f32) -> Option<usize> {
        TableAxisDrag::axis_drop_gap(&self.offsets, source, band_start)
    }
}

type TableDragPreviewPiece = (FlowRect, (f32, f32), FlowTextLayout);

#[derive(Clone, Copy, PartialEq)]
struct TableAxisDragCacheGeometry {
    doc_rev: u64,
    row_count: usize,
    column_count: usize,
    layout_width_bits: u32,
    direction_rtl: bool,
    scale_bits: u32,
    axis: TableAxisMenu,
    source: usize,
}

struct TableAxisDragCacheKey {
    body: Weak<BlockBody>,
    geometry: TableAxisDragCacheGeometry,
    row_id: String,
    column_id: String,
}

struct TableAxisDragCacheKeyRef<'a> {
    body: &'a Rc<BlockBody>,
    geometry: TableAxisDragCacheGeometry,
    row_id: &'a str,
    column_id: &'a str,
}

impl TableAxisDragCacheKey {
    fn matches(&self, other: &TableAxisDragCacheKeyRef<'_>) -> bool {
        self.body.strong_count() > 0
            && std::ptr::eq(self.body.as_ptr(), Rc::as_ptr(other.body))
            && self.geometry == other.geometry
            && self.row_id == other.row_id
            && self.column_id == other.column_id
    }
}

impl TableAxisDragCacheKeyRef<'_> {
    fn into_owned(self) -> TableAxisDragCacheKey {
        TableAxisDragCacheKey {
            body: Rc::downgrade(self.body),
            geometry: self.geometry,
            row_id: self.row_id.to_owned(),
            column_id: self.column_id.to_owned(),
        }
    }
}

/// Cached axis boundaries and source-band geometry for an active [`TableAxisDrag`].
struct CachedTableAxisDrag {
    key: TableAxisDragCacheKey,
    edges: AxisEdges,
    table_box: (f32, f32, f32, f32),
    source_rects: Vec<FlowRect>,
    source_indices: Vec<usize>,
    band: Option<FlowRect>,
    pieces: Option<Rc<Vec<TableDragPreviewPiece>>>,
}

impl CachedTableAxisDrag {
    fn build(key: TableAxisDragCacheKeyRef<'_>, table: &TableData) -> Option<Self> {
        let cells = &key.body.table_cells;
        let first = cells.first()?.rect;
        let edges = AxisEdges::of(cells, table, key.geometry.axis)?;
        let row_axis = key.geometry.axis == TableAxisMenu::Row;
        let mut table_box = (first.x, first.y, first.right(), first.bottom());
        let mut source_rects = Vec::new();
        let mut source_indices = Vec::new();
        let mut band: Option<FlowRect> = None;
        for (idx, hit) in cells.iter().enumerate() {
            let r = hit.rect;
            table_box = (
                table_box.0.min(r.x),
                table_box.1.min(r.y),
                table_box.2.max(r.right()),
                table_box.3.max(r.bottom()),
            );
            let matches = if row_axis {
                hit.row_id == key.row_id
            } else {
                hit.column_id == key.column_id
            };
            if matches {
                source_rects.push(r);
                source_indices.push(idx);
                band = Some(match band {
                    Some(a) => {
                        let (l, t) = (a.x.min(r.x), a.y.min(r.y));
                        FlowRect::new(
                            l,
                            t,
                            a.right().max(r.right()) - l,
                            a.bottom().max(r.bottom()) - t,
                        )
                    }
                    None => r,
                });
            }
        }
        Some(Self {
            key: key.into_owned(),
            edges,
            table_box,
            source_rects,
            source_indices,
            band,
            pieces: None,
        })
    }

    fn drop_gap(&self, source: usize, along: f32, scale: f32) -> Option<usize> {
        let start = *self.edges.offsets.get(source)?;
        self.edges
            .drop_gap(source, start + self.edges.sign * along / scale)
    }

    fn ensure_pieces(
        &mut self,
        cells: &[TableCellHit],
        band: FlowRect,
    ) -> Rc<Vec<TableDragPreviewPiece>> {
        if let Some(pieces) = &self.pieces {
            return Rc::clone(pieces);
        }
        let built: Vec<TableDragPreviewPiece> = self
            .source_indices
            .iter()
            .filter_map(|&idx| cells.get(idx))
            .map(|hit| {
                (
                    hit.rect.translated(-band.x, -band.y),
                    (
                        hit.text_origin.0 - hit.rect.x,
                        hit.text_origin.1 - hit.rect.y,
                    ),
                    hit.text.clone(),
                )
            })
            .collect();
        let rc = Rc::new(built);
        self.pieces = Some(Rc::clone(&rc));
        rc
    }
}

#[derive(Default)]
struct TableAxisDragCacheInner {
    entry: Option<CachedTableAxisDrag>,
    build_count: u64,
}

/// Per-gesture RAII cache stored on [`TableAxisDrag`].
/// Cloning yields an empty cache, and equality ignores cached geometry.
#[derive(Default)]
struct TableAxisDragCache {
    inner: RefCell<TableAxisDragCacheInner>,
}

impl Clone for TableAxisDragCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for TableAxisDragCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl fmt::Debug for TableAxisDragCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("TableAxisDragCache")
            .field("populated", &inner.entry.is_some())
            .field("build_count", &inner.build_count)
            .finish()
    }
}

impl TableAxisDragCache {
    fn get_or_build<R>(
        &self,
        key: TableAxisDragCacheKeyRef<'_>,
        table: &TableData,
        f: impl FnOnce(&mut CachedTableAxisDrag) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.borrow_mut();
        if let Some(entry) = inner.entry.as_mut() {
            if entry.key.matches(&key) {
                return Some(f(entry));
            }
            inner.entry = None;
        }
        let mut built = CachedTableAxisDrag::build(key, table)?;
        inner.build_count += 1;
        let out = f(&mut built);
        inner.entry = Some(built);
        Some(out)
    }
}

/// Press on a Simple Table three-dot axis pill. A release within 10 px opens the axis menu;
/// further movement drags the row or column to the gap under the pointer (BlockSuite
/// `rowDrag` / `columnDrag`).
#[derive(Clone, Debug, PartialEq)]
pub struct TableAxisDrag {
    pub axis: TableAxisMenu,
    pub start_screen: (f32, f32),
    pub pointer_screen: (f32, f32),
    /// Whether the pointer has moved more than 10 px along the axis.
    pub active: bool,
    /// Per-gesture cached boundaries and preview band geometry.
    cache: TableAxisDragCache,
}

impl TableAxisDrag {
    pub fn new(axis: TableAxisMenu, start_screen: (f32, f32)) -> Self {
        Self {
            axis,
            start_screen,
            pointer_screen: start_screen,
            active: false,
            cache: TableAxisDragCache::default(),
        }
    }

    pub fn along_screen(&self) -> f32 {
        match self.axis {
            TableAxisMenu::Row => self.pointer_screen.1 - self.start_screen.1,
            TableAxisMenu::Column => self.pointer_screen.0 - self.start_screen.0,
        }
    }

    pub fn axis_edges_of(
        cells: &[TableCellHit],
        table: &TableData,
        axis: TableAxisMenu,
    ) -> Option<(Vec<f32>, f32)> {
        AxisEdges::of(cells, table, axis).map(|e| (e.offsets, e.sign))
    }

    pub fn axis_drop_gap(offsets: &[f32], source: usize, band_start: f32) -> Option<usize> {
        let start = *offsets.get(source)?;
        let band_end = band_start + (offsets.get(source + 1)? - start);
        let center = |i: usize| (offsets[i] + offsets[i + 1]) * 0.5;
        if band_start > start {
            (source + 1..offsets.len() - 1)
                .rev()
                .find(|&i| band_end > center(i))
                .map(|i| i + 1)
        } else {
            (0..source).find(|&i| band_start < center(i))
        }
    }

    fn cache_key<'a>(
        &self,
        block: &'a FlowBlock,
        table: &TableData,
        source: usize,
        cell_ids: (&'a str, &'a str),
        (doc_rev, layout_width, direction_rtl, scale): (u64, f32, bool, f32),
    ) -> TableAxisDragCacheKeyRef<'a> {
        TableAxisDragCacheKeyRef {
            body: &block.body,
            geometry: TableAxisDragCacheGeometry {
                doc_rev,
                row_count: table.rows.len(),
                column_count: table.columns.len(),
                layout_width_bits: layout_width.to_bits(),
                direction_rtl,
                scale_bits: scale.to_bits(),
                axis: self.axis,
                source,
            },
            row_id: cell_ids.0,
            column_id: cell_ids.1,
        }
    }

    pub fn resolve_drop_gap(
        &self,
        block: &FlowBlock,
        table: &TableData,
        source: usize,
        cell_ids: (&str, &str),
        layout_meta: (u64, f32, bool, f32),
        along: f32,
    ) -> Option<usize> {
        let scale = layout_meta.3;
        let key = self.cache_key(block, table, source, cell_ids, layout_meta);
        self.cache
            .get_or_build(key, table, |cached| cached.drop_gap(source, along, scale))
            .flatten()
    }

    pub fn with_cached_preview<R>(
        &self,
        block: &FlowBlock,
        table: &TableData,
        source: usize,
        cell_ids: (&str, &str),
        layout_meta: (u64, f32, bool, f32),
        f: impl FnOnce(
            &[FlowRect],
            Option<f32>,
            (f32, f32, f32, f32),
            Option<(FlowRect, Rc<Vec<TableDragPreviewPiece>>)>,
        ) -> R,
    ) -> Option<R> {
        let scale = layout_meta.3;
        let key = self.cache_key(block, table, source, cell_ids, layout_meta);
        self.cache.get_or_build(key, table, |cached| {
            let gap = cached.drop_gap(source, self.along_screen(), scale);
            let indicator_edge = gap.and_then(|gap| {
                cached
                    .edges
                    .offsets
                    .get(gap)
                    .map(|&off| cached.edges.sign * off)
            });
            let band_pieces = cached
                .band
                .map(|band| (band, cached.ensure_pieces(&block.body.table_cells, band)));
            f(
                &cached.source_rects,
                indicator_edge,
                cached.table_box,
                band_pieces,
            )
        })
    }

    pub fn cache_is_populated(&self) -> bool {
        self.cache.inner.borrow().entry.is_some()
    }

    pub fn cache_build_count(&self) -> u64 {
        self.cache.inner.borrow().build_count
    }
}

/// Kind of Simple Table hover add-bar drag (right bar = columns, bottom bar = rows, corner = both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAddDragKind {
    Row,
    Column,
    Both,
}

/// Active drag on a Simple Table hover add bar or bottom-right corner button.
#[derive(Clone, Debug, PartialEq)]
pub struct TableAddDrag {
    pub block_id: String,
    pub kind: TableAddDragKind,
    pub start_screen: (f32, f32),
    pub preview_rows: isize,
    pub preview_cols: isize,
    pub moved: bool,
}

/// Paint-only hover state for Simple Table (`affine:table`) desktop affordances.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableHoverState {
    pub block_id: Option<String>,
    pub row_id: Option<String>,
    pub column_id: Option<String>,
    pub pointer: Option<(f32, f32)>,
    pub hover_since_ms: f64,
    pub add_drag: Option<TableAddDrag>,
}

/// A directional rectangle in the table's visible row and column order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableAreaSelection {
    pub anchor: (usize, usize),
    pub focus: (usize, usize),
}

impl TableAreaSelection {
    pub fn bounds(
        self,
        rows: usize,
        columns: usize,
    ) -> Option<(
        std::ops::RangeInclusive<usize>,
        std::ops::RangeInclusive<usize>,
    )> {
        let (ar, ac) = self.anchor;
        let (fr, fc) = self.focus;
        let first_row = ar.min(fr);
        let first_column = ac.min(fc);
        (first_row < rows && first_column < columns).then(|| {
            (
                first_row..=ar.max(fr).min(rows - 1),
                first_column..=ac.max(fc).min(columns - 1),
            )
        })
    }
}

/// Focused `affine:table` cell edited directly in place against its live `Y.Text`.
#[derive(Clone, Debug)]
pub struct InlineTableCell {
    pub block_id: String,
    pub row_id: String,
    pub column_id: String,
    pub anchored: AnchoredInlineInput,
    pub area: Option<TableAreaSelection>,
    pub goal_x: Option<f32>,
    pub dragging: bool,
    pub drag_mode: TableCellDragMode,
    pub axis_menu: Option<TableAxisMenu>,
    pub axis_menu_bg_open: bool,
    pub col_resize_drag: Option<TableColResizeDrag>,
    pub axis_drag: Option<TableAxisDrag>,
}

impl Deref for InlineTableCell {
    type Target = AnchoredInlineInput;

    fn deref(&self) -> &Self::Target {
        &self.anchored
    }
}

impl DerefMut for InlineTableCell {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.anchored
    }
}

impl InlineTableCell {
    pub fn close_axis_menu(&mut self) -> bool {
        self.axis_menu_bg_open = false;
        self.axis_menu.take().is_some()
    }

    pub fn select_area(&mut self, anchor: (usize, usize), focus: (usize, usize)) {
        self.area = Some(TableAreaSelection { anchor, focus });
        self.close_axis_menu();
        self.goal_x = None;
    }

    pub fn new(block_id: String, row_id: String, column_id: String, initial: String) -> Self {
        Self {
            block_id,
            row_id,
            column_id,
            anchored: AnchoredInlineInput::new(initial, true),
            area: None,
            goal_x: None,
            dragging: false,
            drag_mode: TableCellDragMode::Character,
            axis_menu: None,
            axis_menu_bg_open: false,
            col_resize_drag: None,
            axis_drag: None,
        }
    }
}
