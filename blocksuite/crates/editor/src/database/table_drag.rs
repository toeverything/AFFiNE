//! Table cell area drags from BlockSuite `0.27.5` (`selection.ts` and `drag-to-fill.ts`).
//! Dragging across cells selects the area between the start cell and the pointer.
//! Dragging the fill handle selects rows in the focused column and fills them on release.

use std::collections::{BTreeMap, BTreeSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData},
    schema::DatabaseCellSpec,
    session::{DatabaseFillValue, PageDocSession},
};
use y_octo::{TextDeltaOp, TextInsert};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseFlowState, DatabasePrim,
    is_editable_column_type,
    render_types::DbRenderCtx,
    row_ops::cell_value_to_spec,
    table_selection::{CellRange, table_grid},
};
use crate::block_flow::FlowRect;

/// Diameter of the fill handle (`.drag-to-fill`: `width: 10px; height: 10px`).
pub const FILL_HANDLE_SIZE: f32 = 10.0;
/// Hit target size of the fill handle (desktop minimum 24 × 24 px).
pub const FILL_HANDLE_HIT_SIZE: f32 = 24.0;
/// Width of the fill handle ring (`border: 2px solid var(--affine-primary-color)`).
const FILL_HANDLE_RING: f32 = 2.0;
/// Scale of the fill handle while a fill drag runs (`.drag-to-fill.dragging { scale: 1.1 }`).
const FILL_HANDLE_DRAG_SCALE: f32 = 1.1;

/// One Table cell of an area drag: its group (`None` when the view is not grouped), row,
/// and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableCellRef<'a> {
    pub group: Option<&'a str>,
    pub row_id: &'a str,
    pub column_id: &'a str,
}

impl DatabaseFlowState {
    /// Select the cell area between `start` and `end` of the active Table of `block_id`, as
    /// BlockSuite `startDrag` does on each pointer move. The focus stays on `start`, the area
    /// takes only rows of the group of `start`, and a `fill` drag keeps the column of `start`.
    /// The area replaces any row selection. Returns whether the selection changed.
    #[allow(clippy::too_many_arguments)]
    pub fn select_table_area(
        &mut self,
        block_id: &str,
        data: &DatabaseData,
        page_titles: &BTreeMap<String, String>,
        offset_at_ms: &dyn Fn(i64) -> i32,
        start: TableCellRef<'_>,
        end: TableCellRef<'_>,
        fill: bool,
    ) -> bool {
        let Some((rows, cols)) = table_grid(self, block_id, data, page_titles, offset_at_ms) else {
            return false;
        };
        let group_rows: Vec<&str> = rows
            .iter()
            .filter(|(group, _)| group.as_deref() == start.group)
            .map(|(_, row)| row.as_str())
            .collect();
        let row_index = |row: &str| group_rows.iter().position(|id| *id == row);
        let col_index = |col: &str| cols.iter().position(|(id, _)| id == col);
        let (Some(sr), Some(sc)) = (row_index(start.row_id), col_index(start.column_id)) else {
            return false;
        };
        let er = row_index(end.row_id).unwrap_or(sr);
        let ec = if fill {
            sc
        } else {
            col_index(end.column_id).unwrap_or(sc)
        };
        let group = start.group.map(str::to_string);
        let range = (fill || er != sr || ec != sc).then(|| CellRange {
            anchor: (
                (group.clone(), start.row_id.to_string()),
                start.column_id.to_string(),
            ),
            rows: group_rows[sr.min(er)..=sr.max(er)]
                .iter()
                .map(|row| (row.to_string(), BTreeSet::from([group.clone()])))
                .collect(),
            columns: cols[sc.min(ec)..=sc.max(ec)]
                .iter()
                .map(|(id, _)| id.clone())
                .collect(),
            filling: fill,
        });
        let focus = (start.row_id.to_string(), start.column_id.to_string());
        let entry = self.ui_states.entry(block_id.to_string()).or_default();
        if entry.cell_range == range
            && entry.focused_cell.as_ref() == Some(&focus)
            && entry.focused_group == group
            && entry.selected_rows.is_empty()
        {
            return false;
        }
        entry.cell_range = range;
        entry.focused_cell = Some(focus);
        entry.focused_group = group;
        entry.selected_rows.clear();
        entry.selected_kanban_cards.clear();
        if let Some(order) = self.row_selection_order.get_mut(block_id) {
            order.clear();
        }
        self.mark_dirty(block_id);
        true
    }

    /// Clear an active fill preview on `block_id` (for example on `Escape`) while keeping the
    /// starting focused cell intact.
    pub fn cancel_table_area_fill(&mut self, block_id: &str) {
        let Some(entry) = self.ui_states.get_mut(block_id) else {
            return;
        };
        if entry.cell_range.as_ref().is_some_and(|range| range.filling) {
            entry.cell_range = None;
            self.mark_dirty(block_id);
        }
    }
}

/// End the fill drag on `block_id` (`fillSelectionWithFocusCellData`).
/// Write the focused cell value into the other rows of the area in one undo step.
/// `title` and `rich-text` values keep their marks. Read-only columns take no write.
/// Return whether the document changed.
pub fn fill_table_area(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let Some(entry) = flow_state.ui_states.get_mut(block_id) else {
        return Ok(false);
    };
    let Some(range) = entry.cell_range.as_mut().filter(|range| range.filling) else {
        return Ok(false);
    };
    range.filling = false;
    let range = range.clone();
    let focus = entry.focused_cell.clone();
    let focused_group = entry.focused_group.clone();
    if range.rows.len() == 1 {
        entry.cell_range = None;
    }
    flow_state.mark_dirty(block_id);
    let (Some((source_row, column_id)), Some((rows, cols))) = (
        focus,
        table_grid(flow_state, block_id, data, page_titles, offset_at_ms),
    ) else {
        return Ok(false);
    };
    // Guard against a collaborator moving the source row to another group mid-drag.
    let ((anchor_group, anchor_row), anchor_col) = &range.anchor;
    if anchor_row != &source_row
        || anchor_col != &column_id
        || *anchor_group != focused_group
        || !rows
            .iter()
            .any(|(group, row)| group == anchor_group && row == &source_row)
    {
        if let Some(entry) = flow_state.ui_states.get_mut(block_id) {
            entry.cell_range = None;
        }
        flow_state.mark_dirty(block_id);
        return Ok(false);
    }
    let Some((_, col_type)) = cols.iter().find(|(id, _)| *id == column_id) else {
        return Ok(false);
    };
    if !is_editable_column_type(col_type) || range.columns.len() != 1 {
        return Ok(false);
    }
    let Some(value) = fill_value_for_cell(data, &source_row, &column_id, col_type) else {
        return Ok(false);
    };
    let mut seen = BTreeSet::new();
    let targets: Vec<String> = rows
        .iter()
        .filter(|(group, row)| {
            *row != source_row
                && range.contains_row(group.as_deref(), row)
                && seen.insert(row.as_str())
        })
        .filter(|(_, row)| !fill_matches(data, row, &column_id, col_type, &value))
        .map(|(_, row)| row.clone())
        .collect();
    if targets.is_empty() {
        return Ok(false);
    }
    let column = (col_type != "title").then_some(column_id.as_str());
    Ok(page
        .fill_database_cells(block_id, column, &targets, &value, now_ms)?
        .is_some())
}

fn normalize_delta(delta: &[TextDeltaOp]) -> Vec<TextDeltaOp> {
    if delta.iter().all(|op| {
        matches!(
            op,
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                ..
            } if s.is_empty()
        )
    }) {
        Vec::new()
    } else {
        delta.to_vec()
    }
}

/// Normalize cell `(row, column)` to its column-typed `DatabaseFillValue` so source extraction
/// and target equality share one representation.
fn fill_value_for_cell(
    data: &DatabaseData,
    row_id: &str,
    column_id: &str,
    col_type: &str,
) -> Option<DatabaseFillValue> {
    if col_type == "title" {
        let row = data.rows.iter().find(|row| row.row_id == row_id)?;
        return Some(DatabaseFillValue::Text(normalize_delta(&row.title.delta)));
    }
    if col_type == "rich-text" {
        let delta = match data.cell(row_id, column_id) {
            Some(DatabaseCellValue::RichText(text)) => normalize_delta(&text.delta),
            Some(DatabaseCellValue::Text(text)) if !text.is_empty() => vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.clone()),
                format: None,
            }],
            _ => Vec::new(),
        };
        return Some(DatabaseFillValue::Text(delta));
    }
    let spec = data
        .cell(row_id, column_id)
        .and_then(cell_value_to_spec)
        .unwrap_or(DatabaseCellSpec::Null);
    Some(DatabaseFillValue::Cell(spec))
}

/// Whether the cell `(row, column)` already holds the fill `value`, so the fill skips it.
fn fill_matches(
    data: &DatabaseData,
    row: &str,
    column: &str,
    col_type: &str,
    value: &DatabaseFillValue,
) -> bool {
    fill_value_for_cell(data, row, column, col_type).as_ref() == Some(value)
}

/// Paint the 10 px fill handle at the end corner of `focus` and register its 24 × 24 px target.
/// Matches `SelectionElement.updateFocusSelectionStyle` for `.drag-to-fill`.
/// Show the handle on a writable desktop Table with one focused cell or during a fill drag.
pub(super) fn push_fill_handle(
    ctx: &DbRenderCtx<'_>,
    writable: bool,
    focus: Option<FlowRect>,
    frozen_width: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let ui = ctx.ui_state;
    let Some(cell) = focus else {
        return;
    };
    let filling = ui.cell_range.as_ref().is_some_and(|range| range.filling);
    let single = ui.cell_range.as_ref().is_none_or(|range| {
        range.columns.len() == 1
            && (range.filling || range.rows.values().map(BTreeSet::len).sum::<usize>() == 1)
    });
    if !writable
        || ctx.mobile_readonly
        || ctx.form_factor.is_touch_form_factor()
        || ui.authoring.active_cell.is_some()
        || !single
    {
        return;
    }
    let size = if filling {
        FILL_HANDLE_SIZE * FILL_HANDLE_DRAG_SCALE
    } else {
        FILL_HANDLE_SIZE
    };
    let is_frozen = frozen_width > 0.0
        && cell.x < 8.0 + frozen_width
        && cell.right() <= 8.0 + frozen_width + 1.0;
    // Keep the full ring inside the frozen clip when the focused cell sits in the frozen column.
    let cx = if ctx.direction.is_rtl() {
        cell.x
    } else if is_frozen {
        (cell.right() - size * 0.5).max(cell.x + size * 0.5)
    } else {
        cell.right()
    };
    let cy = cell.bottom();
    let outer = FlowRect::new(cx - size * 0.5, cy - size * 0.5, size, size);
    let ring = FILL_HANDLE_RING * size / FILL_HANDLE_SIZE;
    let inner = FlowRect::new(
        outer.x + ring,
        outer.y + ring,
        size - 2.0 * ring,
        size - 2.0 * ring,
    );
    prims.push(DatabasePrim::Quad {
        rect: outer,
        fill: Some(ctx.palette.brand),
        border: None,
        radius: size * 0.5,
        dashed: false,
    });
    prims.push(DatabasePrim::Quad {
        rect: inner,
        fill: Some(ctx.palette.background),
        border: None,
        radius: inner.w * 0.5,
        dashed: false,
    });
    let hit_rect = FlowRect::new(
        cx - FILL_HANDLE_HIT_SIZE * 0.5,
        cy - FILL_HANDLE_HIT_SIZE * 0.5,
        FILL_HANDLE_HIT_SIZE,
        FILL_HANDLE_HIT_SIZE,
    );
    authoring_hits.push(DatabaseAuthoringHit {
        rect: hit_rect,
        kind: DatabaseAuthoringHitKind::TableFillHandle,
        scrolls_x: !is_frozen,
    });
}

impl CellRange {
    /// The rows of the area, each once, in row ID order.
    pub fn row_ids(&self) -> impl Iterator<Item = &str> {
        self.rows.keys().map(String::as_str)
    }

    /// The columns of the area in column ID order.
    pub fn column_ids(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().map(String::as_str)
    }

    /// Whether this range is an active fill-handle preview.
    pub fn is_filling(&self) -> bool {
        self.filling
    }
}
