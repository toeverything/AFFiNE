use std::ops::Range;

use crate::block_flow::FlowRect;

use super::{DatabaseHitKind, DatabaseHitTarget};

/// Accessibility geometry of the database chrome and Table view.
pub struct DatabaseAccessibility {
    pub title: String,
    pub title_rect: FlowRect,
    pub tabs: Vec<DatabaseViewTab>,
    pub new_record: Option<DatabaseHitTarget>,
    pub(crate) table: TableAccessibility,
}

pub struct DatabaseViewTab {
    pub id: String,
    pub label: String,
    pub rect: FlowRect,
    pub selected: bool,
}

/// A visible cell and the range of its existing paint primitives.
pub struct DatabaseTableCell<'a> {
    pub row_id: Option<&'a str>,
    pub group: Option<&'a str>,
    pub column_id: &'a str,
    pub rect: FlowRect,
    pub header: &'a str,
    pub primitives: Range<usize>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TableAccessibility {
    pub(crate) primitive_offset: usize,
    columns: Vec<Column>,
    rows: Vec<Row>,
    groups: Vec<String>,
    primitive_ends: Vec<u32>,
}

#[derive(Clone, Debug)]
struct Column {
    id: String,
    label: String,
    rect: FlowRect,
}

#[derive(Clone, Debug)]
struct Row {
    id: String,
    group: Option<usize>,
    y: f32,
    height: f32,
    primitive_start: u32,
}

impl TableAccessibility {
    pub(super) fn add_column(&mut self, id: &str, label: &str, rect: FlowRect) {
        self.columns.push(Column {
            id: id.into(),
            label: label.into(),
            rect,
        });
    }

    pub(super) fn add_group(&mut self, key: &str) -> usize {
        let index = self.groups.len();
        self.groups.push(key.into());
        index
    }

    pub(super) fn add_row(
        &mut self,
        id: &str,
        group: Option<usize>,
        y: f32,
        height: f32,
        primitive_start: usize,
    ) {
        self.rows.push(Row {
            id: id.into(),
            group,
            y,
            height,
            primitive_start: primitive_start as u32,
        });
    }

    pub(super) fn end_cell(&mut self, primitive_end: usize) {
        self.primitive_ends.push(primitive_end as u32);
    }
}

impl DatabaseAccessibility {
    /// Name of the add-record button in the accessibility tree.
    pub fn new_record_name(kind: &DatabaseHitKind, locale: ui_i18n::Locale) -> &'static str {
        use crate::i18n::Key;
        let label = match kind {
            DatabaseHitKind::CalendarNewRow { .. }
            | DatabaseHitKind::CalendarEmptyHintNewRow { .. } => Key::EditorDatabaseCalendarNewRow,
            _ => Key::EditorDatabaseTableNewRecord,
        }
        .t(locale);
        label.strip_prefix("+ ").unwrap_or(label)
    }

    /// Visit the headers and cells that intersect the unscrolled block-local viewport.
    /// Layout sorts the columns by horizontal position and rows by vertical position.
    pub fn visit_table_cells(&self, viewport: FlowRect, visit: impl FnMut(DatabaseTableCell<'_>)) {
        self.table.visit_table_cells(viewport, visit);
    }
}

impl TableAccessibility {
    pub(super) fn visit_table_cells(
        &self,
        viewport: FlowRect,
        mut visit: impl FnMut(DatabaseTableCell<'_>),
    ) {
        let table = self;
        let first_column = table
            .columns
            .partition_point(|col| col.rect.right() <= viewport.x);
        let last_column = table
            .columns
            .partition_point(|col| col.rect.x < viewport.right());
        if first_column >= last_column {
            return;
        }
        let columns = &table.columns[first_column..last_column];
        for col in columns {
            if col.rect.y < viewport.bottom() && col.rect.bottom() > viewport.y {
                visit(DatabaseTableCell {
                    row_id: None,
                    group: None,
                    column_id: &col.id,
                    rect: col.rect,
                    header: &col.label,
                    primitives: 0..0,
                });
            }
        }
        let first_row = table
            .rows
            .partition_point(|row| row.y + row.height <= viewport.y);
        for (row_index, row) in table
            .rows
            .iter()
            .enumerate()
            .skip(first_row)
            .take_while(|(_, row)| row.y < viewport.bottom())
        {
            let row_start = row_index * table.columns.len();
            let group = row.group.map(|index| table.groups[index].as_str());
            for (index, col) in columns.iter().enumerate() {
                let index = index + first_column;
                let end = table.primitive_ends[row_start + index];
                let start = if index == 0 {
                    row.primitive_start
                } else {
                    table.primitive_ends[row_start + index - 1]
                };
                visit(DatabaseTableCell {
                    row_id: Some(&row.id),
                    group,
                    column_id: &col.id,
                    rect: FlowRect::new(col.rect.x, row.y, col.rect.w, row.height),
                    header: &col.label,
                    primitives: (table.primitive_offset + start as usize)
                        ..(table.primitive_offset + end as usize),
                });
            }
        }
    }
}
