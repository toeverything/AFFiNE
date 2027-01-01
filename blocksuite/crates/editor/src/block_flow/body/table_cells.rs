use std::cell::OnceCell;

use ui::{point, px};

use crate::rich_text::{CaretPosition, WrapAffinity};

use super::{FlowRect, FlowTextLayout};

/// Interactive hit target and laid-out rich text geometry of one `affine:table` cell,
/// relative to the table block.
#[derive(Clone)]
pub struct TableCellHit {
    pub row_id: String,
    pub column_id: String,
    pub rect: FlowRect,
    pub text_origin: (f32, f32),
    pub text: FlowTextLayout,
}

/// Cell hit boxes of an `affine:table` block in row order, with how far the paint of a
/// row can reach past the top and bottom of its row box. A table without cells keeps
/// no allocation, because almost every block body holds one.
#[derive(Clone, Default)]
pub struct TableCells(Option<Box<TableCellsStorage>>);

#[derive(Clone)]
enum TableCellsStorage {
    Cells(TableCellsInner),
    StickyPrims(Vec<std::ops::Range<usize>>),
}

#[derive(Clone)]
struct TableCellsInner {
    cells: Vec<TableCellHit>,
    /// `None` when the rows cannot be bisected: then every row paints.
    ink_reach: Option<f32>,
    /// Smallest left and top and largest right and bottom of the cell boxes.
    extent: (f32, f32, f32, f32),
    /// The last cell with the largest right edge, and the last one with the largest bottom.
    last_column: usize,
    last_row: usize,
    /// Starts of the runs of cells that share a row ID, sorted by that ID and then by
    /// position. The first lookup by ID builds it.
    row_runs: OnceCell<Box<[usize]>>,
}

impl TableCells {
    /// `ink_reach` is the largest distance above or below its row box at which any row
    /// can draw into a content mask. The cells must come row by row with finite boxes
    /// whose tops and bottoms never decrease. Otherwise every row paints.
    pub(crate) fn new(cells: Vec<TableCellHit>, ink_reach: f32) -> Self {
        if cells.is_empty() {
            return Self(None);
        }
        let ordered = cells.windows(2).all(|pair| {
            pair[0].rect.y <= pair[1].rect.y && pair[0].rect.bottom() <= pair[1].rect.bottom()
        }) && cells
            .iter()
            .all(|cell| cell.rect.y.is_finite() && cell.rect.bottom().is_finite());
        let extent = cells.iter().fold(
            (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ),
            |(l, t, r, b), c| {
                (
                    l.min(c.rect.x),
                    t.min(c.rect.y),
                    r.max(c.rect.right()),
                    b.max(c.rect.bottom()),
                )
            },
        );
        let last_by = |edge: fn(&FlowRect) -> f32| {
            (0..cells.len())
                .max_by(|&a, &b| edge(&cells[a].rect).total_cmp(&edge(&cells[b].rect)))
                .unwrap_or_default()
        };
        Self(Some(Box::new(TableCellsStorage::Cells(TableCellsInner {
            ink_reach: (ordered && ink_reach.is_finite() && ink_reach >= 0.0).then_some(ink_reach),
            extent,
            last_column: last_by(FlowRect::right),
            last_row: last_by(FlowRect::bottom),
            row_runs: OnceCell::new(),
            cells,
        }))))
    }

    pub(crate) fn sticky_prim_ranges(ranges: Vec<std::ops::Range<usize>>) -> Self {
        if ranges.is_empty() {
            Self(None)
        } else {
            Self(Some(Box::new(TableCellsStorage::StickyPrims(ranges))))
        }
    }

    pub(crate) fn sticky_ranges(&self) -> &[std::ops::Range<usize>] {
        match self.0.as_deref() {
            Some(TableCellsStorage::StickyPrims(ranges)) => ranges.as_slice(),
            _ => &[],
        }
    }

    fn inner(&self) -> Option<&TableCellsInner> {
        match self.0.as_deref() {
            Some(TableCellsStorage::Cells(inner)) => Some(inner),
            _ => None,
        }
    }

    /// Smallest left and top and largest right and bottom of the cell boxes: infinite
    /// when there are no cells.
    pub fn extent(&self) -> (f32, f32, f32, f32) {
        self.inner().map_or(
            (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ),
            |inner| inner.extent,
        )
    }

    /// The last cell with the largest right edge.
    pub fn last_column_cell(&self) -> Option<&TableCellHit> {
        self.inner().map(|inner| &inner.cells[inner.last_column])
    }

    /// The last cell with the largest bottom edge.
    pub fn last_row_cell(&self) -> Option<&TableCellHit> {
        self.inner().map(|inner| &inner.cells[inner.last_row])
    }

    /// The cells of the row `row_id`, in table order.
    pub fn row<'a>(&'a self, row_id: &str) -> impl Iterator<Item = &'a TableCellHit> {
        self.inner()
            .into_iter()
            .flat_map(move |inner| inner.row(row_id))
    }

    /// The first cell of row `row_id` and column `column_id` in table order.
    pub fn find(&self, row_id: &str, column_id: &str) -> Option<&TableCellHit> {
        self.row(row_id).find(|cell| cell.column_id == column_id)
    }

    #[cfg(test)]
    pub(crate) fn ink_reach(&self) -> Option<f32> {
        self.inner().and_then(|inner| inner.ink_reach)
    }

    #[cfg(test)]
    pub(crate) fn has_row_index(&self) -> bool {
        self.inner()
            .is_some_and(|inner| inner.row_runs.get().is_some())
    }

    #[cfg(test)]
    pub(crate) fn row_index_ptr(&self) -> Option<*const usize> {
        self.inner()
            .and_then(|inner| inner.row_runs.get().map(|runs| runs.as_ptr()))
    }

    /// Cells whose rows can draw into the block-local band `top..bottom`: every cell
    /// when the band is empty or not finite, or when the rows cannot be bisected.
    pub fn in_band(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let Some(inner) = self.inner() else {
            return 0..0;
        };
        let Some(reach) = inner.ink_reach else {
            return 0..inner.cells.len();
        };
        if !(top.is_finite() && bottom.is_finite() && top < bottom) {
            return 0..inner.cells.len();
        }
        let start = inner
            .cells
            .partition_point(|cell| cell.rect.bottom() + reach <= top);
        let end = inner
            .cells
            .partition_point(|cell| cell.rect.y - reach < bottom);
        start..end.max(start)
    }
}

impl TableCellsInner {
    fn row<'a>(&'a self, row_id: &str) -> impl Iterator<Item = &'a TableCellHit> {
        let runs = self.row_runs.get_or_init(|| {
            let mut runs: Vec<usize> = (0..self.cells.len())
                .filter(|&i| i == 0 || self.cells[i - 1].row_id != self.cells[i].row_id)
                .collect();
            // A stable sort keeps runs of one ID in table order.
            runs.sort_by(|&a, &b| self.cells[a].row_id.cmp(&self.cells[b].row_id));
            runs.into()
        });
        let id_at = |start: usize| self.cells[start].row_id.as_str();
        let first = runs.partition_point(|&start| id_at(start) < row_id);
        let count = runs[first..].partition_point(|&start| id_at(start) == row_id);
        runs[first..first + count].iter().flat_map(move |&start| {
            self.cells[start..]
                .iter()
                .take_while(move |cell| cell.row_id == row_id)
        })
    }
}

impl std::ops::Deref for TableCells {
    type Target = [TableCellHit];

    fn deref(&self) -> &[TableCellHit] {
        self.inner().map_or(&[], |inner| &inner.cells)
    }
}

#[cfg(test)]
impl From<Vec<TableCellHit>> for TableCells {
    /// Cells without a known reach: every row paints.
    fn from(cells: Vec<TableCellHit>) -> Self {
        Self::new(cells, f32::NAN)
    }
}

impl TableCellHit {
    /// Hit-test table-block-local `(x, y)` against the laid-out text of this cell.
    pub fn hit_text(&self, local_x: f32, local_y: f32, plain: &str) -> CaretPosition {
        let x = local_x - self.text_origin.0;
        let y = local_y - self.text_origin.1;
        match &self.text {
            FlowTextLayout::Rich(rich) => rich.hit_test(point(px(x), px(y))),
            FlowTextLayout::Plain(p) => {
                let line = ((y / p.line_height).floor().max(0.0) as usize)
                    .min(p.line_count.saturating_sub(1));
                let index = crate::rich_text::TextBiIndex::new(plain);
                let mut offset = 0;
                let mut best = (usize::MAX, f32::MAX, 0);
                loop {
                    let (at, row) = p.caret(offset as usize);
                    let distance = (line.abs_diff(row), (at - x).abs(), offset);
                    if distance < best {
                        best = distance;
                    }
                    if offset == index.utf16_len() {
                        break;
                    }
                    offset = index.next_grapheme_utf16(offset);
                }
                CaretPosition {
                    utf16_offset: best.2,
                    affinity: WrapAffinity::Downstream,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TableCells;

    #[test]
    fn table_cells_without_cells_answer_every_lookup_empty() {
        let unbounded = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for (label, cells) in [
            ("default", TableCells::default()),
            ("finite reach", TableCells::new(Vec::new(), 4.0)),
            ("no reach", TableCells::new(Vec::new(), f32::NAN)),
        ] {
            assert!(cells.0.is_none(), "{label}: no allocation");
            assert!(cells.is_empty(), "{label}");
            assert_eq!(cells.extent(), unbounded, "{label}");
            assert!(cells.last_column_cell().is_none(), "{label}");
            assert!(cells.last_row_cell().is_none(), "{label}");
            assert_eq!(cells.row("row").count(), 0, "{label}");
            assert!(cells.find("row", "column").is_none(), "{label}");
            assert_eq!(cells.ink_reach(), None, "{label}");
            assert!(!cells.has_row_index(), "{label}");
            let cloned = cells.clone();
            assert!(!cloned.has_row_index(), "{label}: warm/empty clone");
            for (top, bottom) in [(0.0, 10.0), (10.0, 0.0), (f32::NAN, 10.0)] {
                assert_eq!(cells.in_band(top, bottom), 0..0, "{label}: {top}..{bottom}");
            }
        }
    }
}
