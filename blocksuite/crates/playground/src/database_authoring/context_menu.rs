//! Desktop right click on database Table rows, Kanban cards, and Calendar events.

use blocksuite_editor::{
    block_flow::{FlowKind, FlowRect},
    database::{self, DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit, RowMenuAnchor},
};
use ui::{Context, Window};

use crate::{PlaygroundView, overlays::InlineTargetEnd};

/// The database element under a right click.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DatabaseContextTarget {
    /// A Table column header (`database-header-column.ts` `onContextMenu`).
    TableColumnHeader {
        column_id: String,
    },
    /// A Table row, with the column of the cell under the pointer, or of the first cell of the
    /// row when the pointer is on the row checkbox.
    TableRow {
        row_id: String,
        column_id: String,
    },
    /// A Kanban card, with the column of the cell under the pointer.
    KanbanCard {
        row_id: String,
        bucket_key: String,
        column_id: Option<String>,
    },
    CalendarEvent,
}

impl PlaygroundView {
    /// Open the row or card menu for a right click on a Table row or a Kanban card at window
    /// point `(x, y)`, as `0.27.5` `row.ts` and `card.ts` `contextMenu` do. A right click on a
    /// Calendar event opens no menu, because `0.27.5` gives Calendar events no context menu.
    /// Returns `false` on a read-only database, under an open record peek, or when the point
    /// holds none of these, so the editor context menu opens instead.
    pub(crate) fn open_database_context_menu_at(
        &mut self,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A record peek covers the database, so a right click never reaches the rows under it.
        if self.is_database_write_readonly() || self.database_record_sheet.is_some() {
            return false;
        }
        let Some((block_id, target, local_y)) = self.database_context_target_at(x, y, window)
        else {
            return false;
        };
        if self.is_database_block_write_readonly(&block_id) {
            return false;
        }
        self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
        self.clear_body_selection(window, cx);
        self.dismiss_all_database_authoring(Some(&block_id), cx);
        match target {
            DatabaseContextTarget::CalendarEvent => {
                cx.notify();
                return true;
            }
            DatabaseContextTarget::TableColumnHeader { column_id } => {
                let Some(db) = self
                    .snapshot
                    .as_deref()
                    .and_then(|snap| super::snapshot_database(snap, &block_id))
                else {
                    return false;
                };
                let _ = self.flow.database_state.close_more_views(&block_id);
                database::open_column_menu_at(
                    &mut self.flow.database_state,
                    &block_id,
                    &db,
                    &column_id,
                );
            }
            DatabaseContextTarget::TableRow { row_id, column_id } => {
                let group = self.table_group_at(&block_id, local_y);
                let _ = self.flow.database_state.close_more_views(&block_id);
                database::open_row_menu_at(
                    &mut self.flow.database_state,
                    &block_id,
                    &row_id,
                    group.as_deref(),
                    None,
                    RowMenuAnchor::Cell(column_id),
                );
            }
            DatabaseContextTarget::KanbanCard {
                row_id,
                bucket_key,
                column_id,
            } => {
                let _ = self.flow.database_state.close_more_views(&block_id);
                database::open_row_menu_at(
                    &mut self.flow.database_state,
                    &block_id,
                    &row_id,
                    None,
                    Some(&bucket_key),
                    column_id.map_or(RowMenuAnchor::Card, RowMenuAnchor::Cell),
                );
            }
        }
        self.sync_database_authoring_input(Some(window), cx);
        self.overlays.hide_hover();
        self.clear_database_hover(cx);
        self.editor_focus.focus(window, cx);
        cx.notify();
        true
    }

    /// The database block, the element, and the block-local `y` under window point `(x, y)` in
    /// the Page or the Active Note.
    fn database_context_target_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<(String, DatabaseContextTarget, f32)> {
        let (layout, transform) = self.database_flow_transform(window)?;
        let (fx, fy) = transform.screen_to_local(x, y);
        let block = layout
            .blocks
            .iter()
            .find(|b| b.body.kind == FlowKind::Database && b.rect().contains(fx, fy))?;
        let (lx, ly) = (fx - block.x, fy - block.y);
        let code_scroll = block.body.code_scroll;
        let in_scroll_area = code_scroll.is_none_or(|cs| cs.area.contains(lx, ly));
        let sx = lx + self.database_block_scroll_x(&block.block_id, code_scroll);
        let hits = self.flow.database_authoring_hits(&block.block_id);
        let pointer = Pointer {
            lx,
            sx,
            ly,
            in_scroll_area,
        };
        let target = context_target(hits, pointer)?;
        Some((block.block_id.clone(), target, ly))
    }
}

/// A block-local pointer: `lx` before and `sx` after the sideways scroll of the Table.
#[derive(Clone, Copy)]
struct Pointer {
    lx: f32,
    sx: f32,
    ly: f32,
    in_scroll_area: bool,
}

impl Pointer {
    fn x(self, scrolls_x: bool) -> f32 {
        if scrolls_x { self.sx } else { self.lx }
    }

    fn on(self, h: &DatabaseAuthoringHit) -> bool {
        (!h.scrolls_x || self.in_scroll_area) && h.rect.contains(self.x(h.scrolls_x), self.ly)
    }
}

/// Classify the element under the pointer `p` of one database block from its hits.
fn context_target(hits: &[DatabaseAuthoringHit], p: Pointer) -> Option<DatabaseContextTarget> {
    let on = || hits.iter().rev().filter(move |h| p.on(h));
    if on().any(|h| matches!(h.kind, Hit::CalendarDragEventStart { .. })) {
        return Some(DatabaseContextTarget::CalendarEvent);
    }
    if let Some(column_id) = on().find_map(|h| match &h.kind {
        Hit::OpenColumnMenu { column_id } => Some(column_id),
        _ => None,
    }) {
        return Some(DatabaseContextTarget::TableColumnHeader {
            column_id: column_id.clone(),
        });
    }
    if let Some((row_id, bucket_key)) = on().find_map(|h| match &h.kind {
        Hit::KanbanCardDragRegion {
            row_id,
            origin_bucket_key,
            ..
        } => Some((row_id, origin_bucket_key)),
        _ => None,
    }) {
        let column_id = on().find_map(|h| match &h.kind {
            Hit::EditCell {
                row_id: cell_row,
                column_id,
                ..
            } if cell_row == row_id => Some(column_id.clone()),
            _ => None,
        });
        return Some(DatabaseContextTarget::KanbanCard {
            row_id: row_id.clone(),
            bucket_key: bucket_key.clone(),
            column_id,
        });
    }
    // A Table row spans the band of its checkbox, from the checkbox to the end of the last
    // column, whatever the type of the cell under the pointer (`row.ts` listens on the row).
    let (row_id, gutter) = hits.iter().find_map(|h| match &h.kind {
        Hit::View(database::DatabaseViewAction::ToggleRowSelected { row_id })
            if p.ly >= h.rect.y && p.ly < h.rect.bottom() =>
        {
            Some((row_id, h.rect))
        }
        _ => None,
    })?;
    if p.lx < gutter.x {
        return None;
    }
    let columns: Vec<(&String, FlowRect, bool)> = hits
        .iter()
        .filter_map(|h| match &h.kind {
            Hit::OpenColumnMenu { column_id } => Some((column_id, h.rect, h.scrolls_x)),
            _ => None,
        })
        .collect();
    fn leftmost<'a>(
        cols: impl Iterator<Item = &'a (&'a String, FlowRect, bool)>,
    ) -> Option<&'a String> {
        cols.min_by(|a, b| a.1.x.total_cmp(&b.1.x)).map(|c| c.0)
    }
    let column_id = if p.lx < gutter.right() {
        // On the checkbox, take the first column the row shows: a frozen one, else the first
        // scrolled column that the sideways scroll keeps in view.
        let scrolled_left = gutter.right() + (p.sx - p.lx);
        leftmost(columns.iter().filter(|c| !c.2))
            .or_else(|| leftmost(columns.iter().filter(|c| c.1.right() > scrolled_left)))
            .or_else(|| leftmost(columns.iter()))?
    } else {
        let shown: Vec<_> = columns
            .iter()
            .filter(|c| !c.2 || p.in_scroll_area)
            .collect();
        if shown
            .iter()
            .all(|(_, r, scrolls)| p.x(*scrolls) >= r.right() + 4.0)
        {
            return None;
        }
        shown
            .iter()
            .find(|(_, r, scrolls)| {
                let x = p.x(*scrolls);
                x >= r.x - 4.0 && x < r.right() + 4.0
            })
            .map(|c| c.0)
            .or_else(|| leftmost(shown.iter().copied()))?
    };
    Some(DatabaseContextTarget::TableRow {
        row_id: row_id.clone(),
        column_id: column_id.clone(),
    })
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::database::DatabaseViewAction;

    use super::*;

    fn hit(x: f32, y: f32, w: f32, h: f32, kind: Hit) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect: FlowRect::new(x, y, w, h),
            kind,
            scrolls_x: false,
        }
    }

    fn cell(row: &str, column: &str, x: f32, y: f32) -> DatabaseAuthoringHit {
        hit(
            x,
            y,
            100.0,
            30.0,
            Hit::EditCell {
                row_id: row.into(),
                column_id: column.into(),
                col_type: "rich-text".into(),
            },
        )
    }

    #[test]
    fn context_target_classifies_table_rows_kanban_cards_and_calendar_events() {
        let check = |row: &str, y: f32| {
            hit(
                0.0,
                y,
                18.0,
                30.0,
                Hit::View(DatabaseViewAction::ToggleRowSelected { row_id: row.into() }),
            )
        };
        let header = |column: &str, x: f32| {
            hit(
                x + 4.0,
                0.0,
                92.0,
                30.0,
                Hit::OpenColumnMenu {
                    column_id: column.into(),
                },
            )
        };
        // The checkbox column has no `EditCell` hit, as in a laid-out Table.
        let table = vec![
            header("title", 20.0),
            header("c-done", 120.0),
            check("r1", 40.0),
            cell("r1", "title", 20.0, 40.0),
            check("r2", 70.0),
            cell("r2", "title", 20.0, 70.0),
        ];
        let kanban = vec![
            hit(
                0.0,
                0.0,
                200.0,
                120.0,
                Hit::KanbanCardDragRegion {
                    row_id: "r2".into(),
                    column_id: "c-status".into(),
                    origin_bucket_key: "opt-a".into(),
                },
            ),
            cell("r2", "title", 10.0, 10.0),
        ];
        let calendar = vec![hit(
            0.0,
            0.0,
            100.0,
            20.0,
            Hit::CalendarDragEventStart {
                row_id: "r3".into(),
                day_index: 20_000,
            },
        )];
        let row = |row: &str, column: &str| {
            Some(DatabaseContextTarget::TableRow {
                row_id: row.into(),
                column_id: column.into(),
            })
        };
        let card = |column: Option<&str>| {
            Some(DatabaseContextTarget::KanbanCard {
                row_id: "r2".into(),
                bucket_key: "opt-a".into(),
                column_id: column.map(str::to_string),
            })
        };
        type Case<'a> = (
            &'a [DatabaseAuthoringHit],
            (f32, f32),
            Option<DatabaseContextTarget>,
        );
        let cases: [Case; 9] = [
            (&table, (150.0, 50.0), row("r1", "c-done")),
            (&table, (150.0, 80.0), row("r2", "c-done")),
            (&table, (30.0, 50.0), row("r1", "title")),
            (&table, (5.0, 80.0), row("r2", "title")),
            (
                &table,
                (150.0, 10.0),
                Some(DatabaseContextTarget::TableColumnHeader {
                    column_id: "c-done".into(),
                }),
            ),
            (&table, (250.0, 50.0), None),
            (&kanban, (20.0, 20.0), card(Some("title"))),
            (&kanban, (150.0, 100.0), card(None)),
            (
                &calendar,
                (50.0, 10.0),
                Some(DatabaseContextTarget::CalendarEvent),
            ),
        ];
        for (hits, (x, y), want) in cases {
            let p = Pointer {
                lx: x,
                sx: x,
                ly: y,
                in_scroll_area: true,
            };
            assert_eq!(context_target(hits, p), want, "({x}, {y})");
        }

        // Scrolled 300 px sideways: `title` is frozen (or scrolled too) and `c-status` is
        // scrolled; a pointer on the checkbox or in the blank part out of the scroll area.
        let scrolled = |frozen_title: bool| {
            let mut title = header("title", 20.0);
            title.scrolls_x = !frozen_title;
            let mut status = header("c-status", 320.0);
            status.scrolls_x = true;
            vec![title, status, check("r1", 40.0)]
        };
        let (frozen, all_scrolled) = (scrolled(true), scrolled(false));
        let scroll_cases: [(
            &[DatabaseAuthoringHit],
            (f32, bool),
            Option<DatabaseContextTarget>,
        ); 3] = [
            (&frozen, (5.0, false), row("r1", "title")),
            (&all_scrolled, (5.0, false), row("r1", "c-status")),
            (&frozen, (150.0, false), None),
        ];
        for (hits, (x, in_scroll_area), want) in scroll_cases {
            let p = Pointer {
                lx: x,
                sx: x + 300.0,
                ly: 50.0,
                in_scroll_area,
            };
            assert_eq!(
                context_target(hits, p),
                want,
                "scrolled ({x}, {in_scroll_area})"
            );
        }
    }
}
