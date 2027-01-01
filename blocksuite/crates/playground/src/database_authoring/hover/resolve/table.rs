//! Table row hover resolution and row-band hit detection for `affine:database` blocks.

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{
        DatabaseAuthoringHit, DatabaseAuthoringHitKind, ROW_SELECT_GUTTER_W,
        database_authoring_hit_cursor, database_hit_cursor,
    },
};
use ui::{Context, CursorStyle};

use crate::PlaygroundView;

use super::{
    GRIP_GUTTER_W, HoverBlockCtx, HoverTargetRef, RowOpHover, collect_table_row_rects,
    link_cell_edit_rect, table_row_ops_rects,
};

impl PlaygroundView {
    pub(super) fn resolve_table_row_hover(
        &mut self,
        ctx: HoverBlockCtx<'_>,
        cx: &mut Context<Self>,
    ) -> bool {
        let HoverBlockCtx {
            block_id,
            lx,
            sx,
            ly,
            in_scroll_area,
            readonly,
            hover_revs,
            camera_key,
        } = ctx;
        let editing_row_id = self
            .flow
            .database_state
            .ui_state(block_id)
            .and_then(|st| st.authoring.active_cell.as_ref())
            .map(|e| e.row_id.as_str());
        let auth_hits = self.flow.database_authoring_hits(block_id);
        let base_hits = self.flow.database_hits(block_id);

        let Some((row_id, row_rect)) = table_row_at(auth_hits, lx, sx, ly) else {
            return false;
        };

        let (mut title_rect, mut link_cell) = (None, None);
        for h in auth_hits {
            let DatabaseAuthoringHitKind::EditCell {
                row_id: rid,
                column_id,
                col_type,
            } = &h.kind
            else {
                continue;
            };
            let in_band = rid == row_id && (h.rect.y - row_rect.y).abs() < 2.0;
            if !in_band {
                continue;
            }
            if title_rect.is_none() && col_type == "title" {
                title_rect = Some(h.rect);
            } else if link_cell.is_none()
                && in_scroll_area
                && col_type == "link"
                && h.rect.contains(sx, ly)
            {
                link_cell = Some((column_id.as_str(), h.rect));
            }
            if title_rect.is_some() && link_cell.is_some() {
                break;
            }
        }

        let row_editing = editing_row_id == Some(row_id);
        let gutter_x = super::table_gutter_x(auth_hits).unwrap_or(row_rect.x);
        let mut op_hover = None;
        let mut cursor = CursorStyle::Arrow;
        if !row_editing {
            if !readonly && lx >= gutter_x - GRIP_GUTTER_W && lx < gutter_x - ROW_SELECT_GUTTER_W {
                op_hover = Some(RowOpHover::Grip);
                cursor = CursorStyle::OpenHand;
            } else if let Some(tr) = title_rect {
                let (peek_r, menu_r) = table_row_ops_rects(tr);
                let tx = if self.table_rect_scrolls(block_id, tr) {
                    sx
                } else {
                    lx
                };
                if peek_r.contains(tx, ly) {
                    op_hover = Some(RowOpHover::Peek);
                    cursor = CursorStyle::PointingHand;
                } else if !readonly && menu_r.contains(tx, ly) {
                    op_hover = Some(RowOpHover::Menu);
                    cursor = CursorStyle::PointingHand;
                }
            }
            if op_hover.is_none()
                && !readonly
                && let Some((col_id, lr)) = link_cell
                && link_cell_edit_rect(lr).contains(sx, ly)
            {
                op_hover = Some(RowOpHover::LinkEdit {
                    column_id: col_id,
                    cell_rect: lr,
                });
                cursor = CursorStyle::PointingHand;
            }
        }
        if op_hover.is_none() {
            if let Some(hit) = base_hits.iter().rev().find(|h| {
                (!h.scrolls_x || in_scroll_area)
                    && h.rect.contains(if h.scrolls_x { sx } else { lx }, ly)
            }) {
                cursor = database_hit_cursor(&hit.kind, readonly);
            } else if let Some(hit) = auth_hits.iter().rev().find(|h| {
                (!h.scrolls_x || in_scroll_area)
                    && h.rect.contains(if h.scrolls_x { sx } else { lx }, ly)
            }) {
                cursor = database_authoring_hit_cursor(&hit.kind, readonly);
            }
        }
        let target = (!row_editing).then_some(HoverTargetRef::TableRow {
            row_id,
            row_rect,
            title_rect,
            link_cell,
            op_hover,
        });
        if self
            .database_hover
            .store(Some(block_id), target, Some(cursor), hover_revs, camera_key)
        {
            cx.notify();
        }
        true
    }
}

/// The first Table row band in visual order whose box holds block-local `ly` and spans `lx`
/// (with the left grip gutter) and the scrolled `sx`. The bands are the ones that
/// [`collect_table_row_rects`] builds: one pass merges the cells of each band in place and
/// allocates nothing. Cells out of visual order take the allocating path of that function.
fn table_row_at(
    hits: &[DatabaseAuthoringHit],
    lx: f32,
    sx: f32,
    ly: f32,
) -> Option<(&str, FlowRect)> {
    let gutter_opt = super::table_gutter_x(hits);
    let holds = |band: &FlowRect| {
        let gutter_x = gutter_opt.unwrap_or(band.x);
        ly >= band.y && ly <= band.bottom() && lx >= gutter_x - GRIP_GUTTER_W && sx <= band.right()
    };
    let unordered = || {
        collect_table_row_rects(hits)
            .into_iter()
            .find(|(_, band)| holds(band))
    };
    let mut has_columns = false;
    let mut found = None;
    let mut earlier_y: Option<f32> = None;
    let mut current: Option<(&str, FlowRect)> = None;
    for hit in hits {
        let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &hit.kind else {
            has_columns |= matches!(hit.kind, DatabaseAuthoringHitKind::OpenColumnMenu { .. });
            continue;
        };
        let rect = hit.rect;
        if let Some((last_id, last)) = &mut current {
            let dy = rect.y - last.y;
            if *last_id == row_id && dy.abs() < 2.0 {
                if dy < 0.0 && earlier_y.is_some_and(|y| rect.y <= y) {
                    return unordered();
                }
                let (left, top) = (last.x.min(rect.x), last.y.min(rect.y));
                let right = last.right().max(rect.right());
                let bottom = last.bottom().max(rect.bottom());
                *last = FlowRect::new(left, top, right - left, bottom - top);
                continue;
            }
            // A band never changes again once a band 2 px or more below it starts.
            if dy < 2.0 || dy.is_nan() {
                return unordered();
            }
            if found.is_none() && holds(last) {
                found = Some((*last_id, *last));
            }
            earlier_y = Some(last.y);
        }
        current = Some((row_id.as_str(), rect));
    }
    if !has_columns {
        return None;
    }
    found.or(current.filter(|(_, band)| holds(band)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(x: f32) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect: FlowRect::new(x, 0.0, 200.0, 40.0),
            kind: DatabaseAuthoringHitKind::OpenColumnMenu {
                column_id: format!("c{x}"),
            },
            scrolls_x: true,
        }
    }

    fn cell(row: &str, x: f32, y: f32, h: f32) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect: FlowRect::new(x, y, 200.0, h),
            kind: DatabaseAuthoringHitKind::EditCell {
                row_id: row.into(),
                column_id: format!("c{x}"),
                col_type: if x == 0.0 { "title" } else { "text" }.into(),
            },
            scrolls_x: true,
        }
    }

    /// Three 200 px columns. Row `r1` wraps its title to 80 px beside two 40 px cells.
    fn table() -> Vec<DatabaseAuthoringHit> {
        let mut hits: Vec<_> = [0.0, 200.0, 400.0].into_iter().map(header).collect();
        for (row, y, title_h) in [("r0", 40.0, 40.0), ("r1", 80.0, 80.0), ("r2", 160.0, 40.0)] {
            hits.push(cell(row, 0.0, y, title_h));
            hits.push(cell(row, 200.0, y, 40.0));
            hits.push(cell(row, 400.0, y + 0.5, 40.0));
        }
        hits
    }

    #[test]
    fn table_row_at_matches_collected_row_bands_with_horizontal_scroll() {
        let ordered = table();
        let mut reversed = ordered.clone();
        reversed[3..].reverse();
        let mut grouped = ordered.clone();
        grouped.push(cell("r0", 0.0, 220.0, 40.0));
        grouped.push(cell("r0", 200.0, 219.0, 40.0));
        let mut crossed = ordered.clone();
        crossed.push(cell("r2", 200.0, 120.0, 40.0));
        let mut no_columns = ordered.clone();
        no_columns.drain(..3);
        let sets = [ordered, reversed, grouped, crossed, no_columns];
        for (set, hits) in sets.iter().enumerate() {
            for scroll_x in [0.0, 150.0] {
                for lx in (-60..660).step_by(7).map(|x| x as f32) {
                    for ly in (0..280).step_by(3).map(|y| y as f32 + 0.5) {
                        let sx = lx + scroll_x;
                        let want = collect_table_row_rects(hits).into_iter().find(|(_, r)| {
                            ly >= r.y
                                && ly <= r.bottom()
                                && lx >= r.x - GRIP_GUTTER_W
                                && sx <= r.right()
                        });
                        assert_eq!(
                            table_row_at(hits, lx, sx, ly),
                            want,
                            "set {set} scroll {scroll_x} at ({lx}, {ly})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn table_row_at_spans_grip_gutter_scrolled_columns_and_short_cells_of_wrapped_rows() {
        let hits = table();
        let r0 = Some(("r0", FlowRect::new(0.0, 40.0, 600.0, 40.5)));
        let r1 = Some(("r1", FlowRect::new(0.0, 80.0, 600.0, 80.0)));
        // (lx, scroll_x, ly, row): the grip gutter left of the first cell while the grid scrolls,
        // the last column while the grid scrolls, and below the short cells of a wrapped row.
        let cases = [
            (2.0 - GRIP_GUTTER_W, 150.0, 60.0, r0),
            (430.0, 150.0, 60.0, r0),
            (300.0, 0.0, 140.0, r1),
            (500.0, 0.0, 150.0, r1),
            (500.0, 150.0, 150.0, None),
        ];
        for (lx, scroll_x, ly, want) in cases {
            assert_eq!(
                table_row_at(&hits, lx, lx + scroll_x, ly),
                want,
                "({lx}, {ly}) scroll {scroll_x}"
            );
        }
    }
}
