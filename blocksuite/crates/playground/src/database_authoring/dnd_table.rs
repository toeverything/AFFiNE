//! Table row drag-to-reorder, column header drag-to-reorder, and row/resize hover tracking
//! for `affine:database` Table views.

use std::collections::HashMap;

use blocksuite_editor::{
    block_flow::FlowRect,
    database::{self, DatabaseAuthoringHitKind, DatabaseHitKind},
    i18n::Key,
};
use blocksuite_playground_doc::session::DatabaseRowGroupUpdate;
use ui::{Context, Window};

use crate::PlaygroundView;

use super::{DatabaseDragState, snapshot_database};

/// Collect Table row bounds in visual order. A row can have a separate band in each group.
pub(crate) fn collect_table_row_rects(
    hits: &[database::DatabaseAuthoringHit],
) -> Vec<(&str, FlowRect)> {
    if !hits
        .iter()
        .any(|h| matches!(h.kind, DatabaseAuthoringHitKind::OpenColumnMenu { .. }))
    {
        return Vec::new();
    }
    let mut rows: Vec<(&str, FlowRect)> = Vec::new();
    for (i, hit) in hits.iter().enumerate() {
        let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &hit.kind else {
            continue;
        };
        let rect = hit.rect;
        if let [earlier @ .., (last_id, last)] = rows.as_mut_slice() {
            let dy = rect.y - last.y;
            if *last_id == row_id && dy.abs() < 2.0 {
                if dy < 0.0 && earlier.last().is_some_and(|(_, band)| rect.y <= band.y) {
                    return collect_unordered_row_rects(rows, &hits[i..]);
                }
                merge_row_rect(last, rect);
                continue;
            }
            // No earlier band can match when this cell is below the last band by 2 px or more.
            if dy < 2.0 || dy.is_nan() {
                return collect_unordered_row_rects(rows, &hits[i..]);
            }
        }
        rows.push((row_id.as_str(), rect));
    }
    rows
}

fn merge_row_rect(band: &mut FlowRect, rect: FlowRect) {
    let left = band.x.min(rect.x);
    let top = band.y.min(rect.y);
    let right = band.right().max(rect.right());
    let bottom = band.bottom().max(rect.bottom());
    *band = FlowRect::new(left, top, right - left, bottom - top);
}

// A cell only needs to check its bucket and the two adjacent buckets.
fn band_bucket(y: f32) -> i64 {
    (y * 0.5).floor() as i64
}

#[derive(Default)]
struct RowBandIndex<'a> {
    heads: HashMap<(&'a str, i64), usize>,
    next: Vec<Option<usize>>,
}

impl<'a> RowBandIndex<'a> {
    fn insert(&mut self, key: (&'a str, i64), index: usize) {
        let next = self.heads.insert(key, index);
        if index == self.next.len() {
            self.next.push(next);
        } else {
            self.next[index] = next;
        }
    }

    fn relocate(&mut self, id: &'a str, old: i64, new: i64, index: usize) {
        let successor = self.next[index];
        let head = self.heads[&(id, old)];
        if head == index {
            if let Some(successor) = successor {
                self.heads.insert((id, old), successor);
            } else {
                self.heads.remove(&(id, old));
            }
        } else {
            let mut prev = head;
            while self.next[prev] != Some(index) {
                prev = self.next[prev].expect("the band belongs to its old bucket");
            }
            self.next[prev] = successor;
        }
        self.insert((id, new), index);
    }
}

fn collect_unordered_row_rects<'a>(
    mut rows: Vec<(&'a str, FlowRect)>,
    hits: &'a [database::DatabaseAuthoringHit],
) -> Vec<(&'a str, FlowRect)> {
    let mut index = RowBandIndex::default();
    for (i, &(id, band)) in rows.iter().enumerate() {
        index.insert((id, band_bucket(band.y)), i);
    }
    for hit in hits {
        let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &hit.kind else {
            continue;
        };
        let id = row_id.as_str();
        let rect = hit.rect;
        let bucket = band_bucket(rect.y);
        let mut band = None;
        if let Some((last_id, last)) = rows.last()
            && *last_id == id
            && (last.y - rect.y).abs() < 2.0
        {
            band = Some(rows.len() - 1);
        } else {
            for b in bucket.saturating_sub(1)..=bucket.saturating_add(1) {
                let mut candidate = index.heads.get(&(id, b)).copied();
                while let Some(i) = candidate {
                    if (rows[i].1.y - rect.y).abs() < 2.0 {
                        // The newest matching band wins, even if an older band moved.
                        band = band.max(Some(i));
                    }
                    candidate = index.next[i];
                }
            }
        }
        if let Some(i) = band {
            let band = &mut rows[i].1;
            let old = band_bucket(band.y);
            merge_row_rect(band, rect);
            let new = band_bucket(band.y);
            if new != old {
                index.relocate(id, old, new, i);
            }
        } else {
            index.insert((id, bucket), rows.len());
            rows.push((id, rect));
        }
    }
    rows.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    rows
}

pub(super) fn table_group_headers(hits: &[database::DatabaseHitTarget]) -> Vec<(String, FlowRect)> {
    let mut groups: Vec<(String, FlowRect)> = hits
        .iter()
        .filter_map(|h| match &h.kind {
            DatabaseHitKind::ToggleGroup { group_key } => Some((group_key.clone(), h.rect)),
            _ => None,
        })
        .collect();
    groups.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    groups
}

/// The key of the group header at or above block-local `y` (the first group above them all).
pub(super) fn table_group_at_y(groups: &[(String, FlowRect)], y: f32) -> Option<&String> {
    groups
        .iter()
        .rfind(|(_, r)| y >= r.y)
        .or_else(|| groups.first())
        .map(|(k, _)| k)
}

fn bucket_for_table_y(groups: &[(String, FlowRect)], y: f32) -> Option<String> {
    table_group_at_y(groups, y).cloned()
}

impl PlaygroundView {
    /// The group of the grouped Table `block_id` that shows block-local `y`.
    pub(super) fn table_group_at(&self, block_id: &str, y: f32) -> Option<String> {
        bucket_for_table_y(&table_group_headers(self.flow.database_hits(block_id)), y)
    }
}

/// Collect ordered Table column header boxes `(column_id, rect)` from `OpenColumnMenu` hits.
pub(crate) fn collect_table_column_rects(
    hits: &[database::DatabaseAuthoringHit],
) -> Vec<(String, FlowRect)> {
    let mut cols: Vec<(String, FlowRect)> = hits
        .iter()
        .filter_map(|h| match &h.kind {
            DatabaseAuthoringHitKind::OpenColumnMenu { column_id } => {
                Some((column_id.clone(), h.rect))
            }
            _ => None,
        })
        .collect();
    cols.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    cols
}

/// Block-local x coordinate of the Table's left gutter reference edge (`table_left`),
/// read once from the first `ToggleRowSelected` hit so row-drag hit detection, hover resolution,
/// and grip painting share one O(1)-amortized source (left of the logical-end `+` slot in RTL).
pub(super) fn table_gutter_x(
    hits: &[blocksuite_editor::database::DatabaseAuthoringHit],
) -> Option<f32> {
    hits.iter().find_map(|h| match &h.kind {
        blocksuite_editor::database::DatabaseAuthoringHitKind::View(
            blocksuite_editor::database::DatabaseViewAction::ToggleRowSelected { .. },
        ) => Some(h.rect.right()),
        _ => None,
    })
}

impl PlaygroundView {
    /// Start a row drag when `(local_x, local_y)` lands on a row's grip. The grip sits in the
    /// fixed left gutter of the grid, so `local_x` is unscrolled block-local x.
    pub(super) fn maybe_start_table_row_drag(
        &mut self,
        block_id: &str,
        local_x: f32,
        local_y: f32,
        pos_x: f32,
        pos_y: f32,
    ) -> bool {
        let hits = self.flow.database_authoring_hits(block_id);
        let rows = collect_table_row_rects(&hits);
        let gutter_opt = table_gutter_x(&hits);
        let Some((row_id, row_rect)) = rows.into_iter().find(|(_, r)| {
            let gutter_ref = gutter_opt.unwrap_or(r.x);
            local_y >= r.y
                && local_y <= r.bottom()
                && local_x >= gutter_ref - super::hover::GRIP_GUTTER_W
                && local_x < gutter_ref - blocksuite_editor::database::ROW_SELECT_GUTTER_W
        }) else {
            return false;
        };
        let row_id = row_id.to_string();
        let groups = table_group_headers(self.flow.database_hits(block_id));
        let origin_bucket_key = bucket_for_table_y(&groups, row_rect.y + 1.0);
        let row_title = self
            .database_data(block_id)
            .and_then(|db| {
                db.rows.iter().find(|r| r.row_id == row_id).map(|r| {
                    blocksuite_editor::database::resolve_rich_text_plain(
                        &r.title,
                        &self.page_titles,
                    )
                })
            })
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| Key::EditorDatabaseUntitledRow.t(self.locale).to_string());
        self.database_drag = Some(DatabaseDragState::TableRowReorder {
            block_id: block_id.to_string(),
            row_id,
            origin_bucket_key: origin_bucket_key.clone(),
            target_bucket_key: origin_bucket_key,
            target_before_row_id: None,
            drop_line_local: None,
            source_row_rect: row_rect,
            grab_offset_x: (local_x - row_rect.x).clamp(-20.0, row_rect.w),
            grab_offset_y: (local_y - row_rect.y).clamp(0.0, row_rect.h),
            pointer_screen: (pos_x, pos_y),
            row_title,
            start_y: local_y,
            promoted: false,
        });
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn maybe_arm_table_column_drag(
        &mut self,
        block_id: &str,
        column_id: &str,
        header_rect: FlowRect,
        click_x: f32,
        local_y: f32,
        pos_x: f32,
        pos_y: f32,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    ) {
        let hits = self.flow.database_authoring_hits(block_id);
        let cols = collect_table_column_rects(&hits);
        let Some(origin_idx) = cols.iter().position(|(id, _)| id == column_id) else {
            return;
        };
        self.database_drag = Some(DatabaseDragState::TableColumnReorder {
            block_id: block_id.to_string(),
            column_id: column_id.to_string(),
            origin_col_index: origin_idx,
            target_col_index: origin_idx,
            drop_line_local: None,
            source_header_rect: header_rect,
            grab_offset_x: (click_x - header_rect.x).clamp(0.0, header_rect.w),
            grab_offset_y: (local_y - header_rect.y).clamp(0.0, header_rect.h),
            pointer_screen: (pos_x, pos_y),
            start_x: pos_x,
            promoted: false,
            pending_click,
        });
    }

    pub(super) fn update_table_row_drag(
        &mut self,
        drag: DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key: prev_target_bucket,
            target_before_row_id: prev_before,
            drop_line_local: prev_line,
            source_row_rect,
            grab_offset_x,
            grab_offset_y,
            row_title,
            start_y,
            promoted,
            ..
        } = drag
        else {
            return false;
        };
        if promoted {
            // A row moves vertically only: a pointer in the left gutter must not scroll the
            // grid back to its start.
            self.auto_scroll_database_drag(&block_id, pos_x, pos_y, false, window);
        }
        let Some((_, local_y)) = self.database_block_local_coords(&block_id, pos_x, pos_y, window)
        else {
            self.database_drag = Some(DatabaseDragState::TableRowReorder {
                block_id,
                row_id,
                origin_bucket_key,
                target_bucket_key: prev_target_bucket,
                target_before_row_id: prev_before,
                drop_line_local: prev_line,
                source_row_rect,
                grab_offset_x,
                grab_offset_y,
                pointer_screen: (pos_x, pos_y),
                row_title,
                start_y,
                promoted,
            });
            return promoted;
        };
        if !promoted {
            if (local_y - start_y).abs() < 4.0 {
                self.database_drag = Some(DatabaseDragState::TableRowReorder {
                    block_id,
                    row_id,
                    origin_bucket_key,
                    target_bucket_key: prev_target_bucket,
                    target_before_row_id: prev_before,
                    drop_line_local: prev_line,
                    source_row_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    row_title,
                    start_y,
                    promoted: false,
                });
                return false;
            }
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(window),
                Some(cx),
            );
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
        }
        let hits = self.flow.database_authoring_hits(&block_id);
        let all_rows = collect_table_row_rects(&hits);
        let groups = table_group_headers(self.flow.database_hits(&block_id));
        let next_bucket = bucket_for_table_y(&groups, local_y);
        let same_group = next_bucket == origin_bucket_key;
        let rows: Vec<(&str, FlowRect)> = match &next_bucket {
            Some(bk) => all_rows
                .into_iter()
                .filter(|(_, r)| table_group_at_y(&groups, r.y + 1.0) == Some(bk))
                .collect(),
            None => all_rows,
        };
        let insert_pos = rows
            .iter()
            .position(|(_, r)| (r.y + r.bottom()) * 0.5 > local_y);
        let (target_before_row_id, drop_line_local) = match insert_pos {
            Some(idx) => {
                let (rid, rect) = rows[idx];
                let prev_is_self = idx > 0 && rows[idx - 1].0 == row_id;
                if rid == row_id || prev_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_group).then_some((rect.x, rect.y - 1.0, rect.w)),
                    )
                } else {
                    (Some(rid.to_string()), Some((rect.x, rect.y - 1.0, rect.w)))
                }
            }
            None => {
                let last_is_self = rows.last().is_some_and(|(id, _)| *id == row_id);
                if last_is_self {
                    (
                        Some(row_id.clone()),
                        (!same_group)
                            .then(|| rows.last().map(|(_, lr)| (lr.x, lr.bottom() - 1.0, lr.w)))
                            .flatten(),
                    )
                } else if let Some((_, last_r)) = rows.last() {
                    (None, Some((last_r.x, last_r.bottom() - 1.0, last_r.w)))
                } else if let Some((_, gr)) = next_bucket
                    .as_ref()
                    .and_then(|bk| groups.iter().find(|(k, _)| k == bk))
                {
                    (None, Some((gr.x, gr.bottom() - 1.0, gr.w)))
                } else {
                    (None, None)
                }
            }
        };
        self.database_drag = Some(DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key: next_bucket,
            target_before_row_id,
            drop_line_local,
            source_row_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen: (pos_x, pos_y),
            row_title,
            start_y,
            promoted: true,
        });
        cx.notify();
        true
    }

    pub(super) fn update_table_column_drag(
        &mut self,
        drag: DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index: prev_target_idx,
            drop_line_local: prev_line,
            source_header_rect,
            grab_offset_x,
            grab_offset_y,
            start_x,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if promoted {
            self.auto_scroll_database_drag(&block_id, pos_x, pos_y, true, window);
        }
        let Some((local_x, _)) = self.database_block_local_coords(&block_id, pos_x, pos_y, window)
        else {
            self.database_drag = Some(DatabaseDragState::TableColumnReorder {
                block_id,
                column_id,
                origin_col_index,
                target_col_index: prev_target_idx,
                drop_line_local: prev_line,
                source_header_rect,
                grab_offset_x,
                grab_offset_y,
                pointer_screen: (pos_x, pos_y),
                start_x,
                promoted,
                pending_click,
            });
            return promoted;
        };
        let code_scroll = self
            .active_overlay_target()
            .and_then(|(_, l, _)| l.block(&block_id).and_then(|b| b.body.code_scroll))
            .filter(|cs| local_x >= cs.area.x);
        let scroll_x = self.database_block_scroll_x(&block_id, code_scroll);
        let cur_x = local_x + scroll_x;
        if !promoted {
            if (pos_x - start_x).abs() < 6.0 {
                self.database_drag = Some(DatabaseDragState::TableColumnReorder {
                    block_id,
                    column_id,
                    origin_col_index,
                    target_col_index: prev_target_idx,
                    drop_line_local: prev_line,
                    source_header_rect,
                    grab_offset_x,
                    grab_offset_y,
                    pointer_screen: (pos_x, pos_y),
                    start_x,
                    promoted: false,
                    pending_click,
                });
                return false;
            }
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .dismiss_popovers();
            self.sync_database_authoring_input(Some(window), cx);
        }
        let hits = self.flow.database_authoring_hits(&block_id);
        let cols = collect_table_column_rects(&hits);
        let rows = collect_table_row_rects(&hits);
        let table_top = cols.first().map_or(source_header_rect.y, |(_, r)| r.y);
        let table_bottom = rows
            .last()
            .map_or(source_header_rect.bottom(), |(_, r)| r.bottom());
        let table_h = (table_bottom - table_top).max(source_header_rect.h);

        let mut target_idx = cols.len().saturating_sub(1);
        let mut line_x = cols
            .last()
            .map_or(source_header_rect.right(), |(_, r)| r.right());
        for (i, (_, r)) in cols.iter().enumerate() {
            if cur_x < r.x + r.w * 0.5 {
                target_idx = i;
                line_x = r.x;
                break;
            }
        }
        let effective_idx = if target_idx > origin_col_index
            && cur_x >= cols[target_idx].1.x + cols[target_idx].1.w * 0.5
        {
            target_idx
        } else if target_idx > origin_col_index {
            target_idx.saturating_sub(1)
        } else {
            target_idx
        };
        let drop_line_local = if effective_idx == origin_col_index {
            None
        } else {
            Some((line_x - 1.0, table_top, table_h))
        };

        self.database_drag = Some(DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index: effective_idx,
            drop_line_local,
            source_header_rect,
            grab_offset_x,
            grab_offset_y,
            pointer_screen: (pos_x, pos_y),
            start_x,
            promoted: true,
            pending_click: None,
        });
        cx.notify();
        true
    }

    pub(super) fn commit_table_row_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableRowReorder {
            block_id,
            row_id,
            origin_bucket_key,
            target_bucket_key,
            target_before_row_id,
            promoted,
            ..
        } = drag
        else {
            return false;
        };
        if !promoted {
            return false;
        }
        let (before_sv, mutated) = if let (Some(orig_bk), Some(tgt_bk)) =
            (origin_bucket_key.as_deref(), target_bucket_key.as_deref())
        {
            self.commit_grouped_database_row_move(
                &block_id,
                &row_id,
                orig_bk,
                tgt_bk,
                target_before_row_id.as_deref(),
                now_ms,
            )
        } else {
            if self.is_database_block_write_readonly(&block_id) {
                return false;
            }
            let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
            let ok = if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
                let res = page
                    .move_database_row(
                        &block_id,
                        &row_id,
                        target_before_row_id.as_deref(),
                        DatabaseRowGroupUpdate::None,
                        now_ms,
                    )
                    .ok()
                    .flatten()
                    .is_some();
                let _ = page.stop_capturing();
                res
            } else {
                false
            };
            (before_sv, ok)
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
            return true;
        }
        cx.notify();
        true
    }

    pub(super) fn commit_table_column_drag(
        &mut self,
        drag: DatabaseDragState,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let DatabaseDragState::TableColumnReorder {
            block_id,
            column_id,
            origin_col_index,
            target_col_index,
            promoted,
            pending_click,
            ..
        } = drag
        else {
            return false;
        };
        if !promoted {
            if let Some((hit, click_x)) = pending_click {
                return self.dispatch_database_authoring_hit(
                    &block_id,
                    &hit,
                    click_x,
                    Some(window),
                    cx,
                );
            }
            return false;
        }
        if target_col_index == origin_col_index {
            return false;
        }
        let snap = self.snapshot.clone();
        let Some(db_data) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &block_id))
        else {
            return true;
        };
        let ui_state = self.flow.database_state.state_for(&block_id);
        let view_id = ui_state
            .active_view_id
            .clone()
            .or_else(|| db_data.views.first().map(|v| v.id.clone()));
        let Some(view_id) = view_id else {
            return true;
        };
        let Some(view) = db_data.views.iter().find(|v| v.id == view_id) else {
            return true;
        };
        let hits = self.flow.database_authoring_hits(&block_id);
        let cols = collect_table_column_rects(&hits);
        let target_visible_id = cols.get(target_col_index).map(|(id, _)| id.clone());
        let ordered_ids = blocksuite_editor::database::stored_column_order(&db_data, view);
        let ordered_target_index = target_visible_id
            .as_deref()
            .and_then(|tid| ordered_ids.iter().position(|id| *id == tid))
            .unwrap_or(target_col_index);
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
            let ok = page
                .reorder_database_view_column(
                    &block_id,
                    &view_id,
                    &column_id,
                    ordered_target_index,
                    now_ms,
                )
                .ok()
                .flatten()
                .is_some();
            let _ = page.stop_capturing();
            ok
        } else {
            false
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
            return true;
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::{
        block_flow::FlowRect,
        database::{DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    };

    use super::collect_table_row_rects;

    fn hit(rect: FlowRect, kind: DatabaseAuthoringHitKind) -> DatabaseAuthoringHit {
        DatabaseAuthoringHit {
            rect,
            kind,
            scrolls_x: true,
        }
    }

    /// Hits of an 8-column Table whose rows show in `groups` groups: every row shows in each
    /// group, as a `multi-select` row tagged with every group does.
    fn table_hits(rows: usize, groups: usize) -> Vec<DatabaseAuthoringHit> {
        let mut hits: Vec<_> = (0..8)
            .map(|c| {
                hit(
                    FlowRect::new(24.0 + c as f32 * 120.0, 40.0, 120.0, 34.0),
                    DatabaseAuthoringHitKind::OpenColumnMenu {
                        column_id: format!("c{c}"),
                    },
                )
            })
            .collect();
        for g in 0..groups {
            for r in 0..rows {
                let y = 74.0 + ((g * (rows + 1)) + r) as f32 * 34.0;
                for c in 0..8 {
                    hits.push(hit(
                        FlowRect::new(24.0 + c as f32 * 120.0, y, 120.0, 34.0),
                        DatabaseAuthoringHitKind::EditCell {
                            row_id: format!("r{r}"),
                            column_id: format!("c{c}"),
                            col_type: "rich-text".into(),
                        },
                    ));
                }
            }
        }
        hits
    }

    #[test]
    fn row_rects_merge_cells_per_band_in_one_pass() {
        for (rows, groups) in [
            (10, 1),
            (100, 1),
            (1_000, 1),
            (100, 8),
            (1, 2_048),
            (4, 512),
        ] {
            let hits = table_hits(rows, groups);
            let bands = collect_table_row_rects(&hits);
            assert_eq!(bands.len(), rows * groups, "{rows} rows x {groups} groups");
            for (i, (id, rect)) in bands.iter().enumerate() {
                let (g, r) = (i / rows, i % rows);
                let y = 74.0 + ((g * (rows + 1)) + r) as f32 * 34.0;
                assert_eq!(
                    *id,
                    format!("r{r}"),
                    "{rows} rows x {groups} groups: band {i}"
                );
                assert_eq!(*rect, FlowRect::new(24.0, y, 960.0, 34.0), "band {i}");
            }
        }
        // Without column headers the hits are no Table grid.
        let mut hits = table_hits(3, 1);
        hits.drain(..8);
        assert!(collect_table_row_rects(&hits).is_empty());
    }

    /// Reference: walk every earlier band of the row, newest first.
    fn reference_row_rects(hits: &[DatabaseAuthoringHit]) -> Vec<(&str, FlowRect)> {
        let mut rows: Vec<(&str, FlowRect)> = Vec::new();
        for h in hits {
            let DatabaseAuthoringHitKind::EditCell { row_id, .. } = &h.kind else {
                continue;
            };
            let band = (0..rows.len())
                .rev()
                .find(|&i| rows[i].0 == row_id && (rows[i].1.y - h.rect.y).abs() < 2.0);
            match band {
                Some(i) => {
                    let e = rows[i].1;
                    let (left, top) = (e.x.min(h.rect.x), e.y.min(h.rect.y));
                    let right = e.right().max(h.rect.right());
                    let bottom = e.bottom().max(h.rect.bottom());
                    rows[i].1 = FlowRect::new(left, top, right - left, bottom - top);
                }
                None => rows.push((row_id.as_str(), h.rect)),
            }
        }
        rows.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
        rows
    }

    /// Hits with jittered cell tops: cells of one band step up to 1.9 px up or down, so bands
    /// drift across `y` buckets and bands of one row sit less than 4 px apart.
    fn jittered_hits(rows: usize, groups: usize, seed: u64) -> Vec<DatabaseAuthoringHit> {
        let mut state = seed;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % 39) as f32 * 0.1 - 1.9
        };
        let mut hits = table_hits(0, 0);
        for g in 0..groups {
            for r in 0..rows {
                let mut y = ((g * rows + r) % 7) as f32 * 3.1 + (g / 2) as f32 * 0.7;
                for c in 0..4 {
                    y += next();
                    hits.push(hit(
                        FlowRect::new(24.0 + c as f32 * 120.0, y, 120.0, 34.0),
                        DatabaseAuthoringHitKind::EditCell {
                            row_id: format!("r{r}"),
                            column_id: format!("c{c}"),
                            col_type: "rich-text".into(),
                        },
                    ));
                }
            }
        }
        hits
    }

    #[test]
    fn row_bands_match_reference_with_jitter_and_y_backtracking() {
        for (rows, groups) in [(3, 64), (1, 256), (5, 9)] {
            for seed in 0..128 {
                let hits = jittered_hits(rows, groups, seed);
                assert_eq!(
                    collect_table_row_rects(&hits),
                    reference_row_rects(&hits),
                    "{rows} rows x {groups} groups, seed {seed}"
                );
            }
        }
    }

    #[test]
    fn column_drag_preserves_implicit_title_when_omitted_from_view_columns() {
        use std::collections::BTreeMap;

        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        };
        use serde_json::json;

        use crate::{HOME_PAGE_ID, PlaygroundOptions, room_client::DocState};

        use super::super::{
            tests::{key_event, screen_pt_for_auth_hit, undo_modifiers},
            tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
            tests_inline_and_popovers::open_authoring_window,
        };

        let mut doc = DocState::new("dnd-implicit-title", 83).expect("doc");
        doc.workspace.initialize_meta().unwrap();
        doc.workspace
            .create_page(HOME_PAGE_ID, "Implicit Title DnD", 1_773_000_000_000)
            .unwrap();
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Implicit Title DnD".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let db_id = "db-dnd-implicit".to_string();
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Table".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "col-a".into(),
                        column_type: "multi-select".into(),
                        name: "A".into(),
                        data: json!({ "options": [] }),
                    },
                    DatabaseColumnSpec {
                        id: "col-b".into(),
                        column_type: "number".into(),
                        name: "B".into(),
                        data: json!({ "format": "number" }),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [],
                        "header": { "titleColumn": "title", "iconColumn": "type" }
                    }),
                }],
                cells: BTreeMap::new(),
            }),
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        page.stop_capturing().unwrap();

        let (platform, app, win, hw) =
            open_authoring_window(1280, 800, PlaygroundOptions::default(), doc);
        let frame = || {
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();
        };
        frame();

        let header_pt = |col_id: &str| {
            app.update(|cx| {
                win.update(cx, |v, w, _| {
                    screen_pt_for_auth_hit(v, w, &db_id, |k| {
                        matches!(k, DatabaseAuthoringHitKind::OpenColumnMenu { column_id } if column_id == col_id)
                    })
                })
                .unwrap()
            })
        };
        let from_pt = header_pt("col-b");
        let target_pt = header_pt("col-a");
        let drop_x = f32::from(target_pt.x) - 20.0;
        let y = f32::from(target_pt.y);
        mouse_down(&hw, f32::from(from_pt.x), f32::from(from_pt.y));
        mouse_move(&hw, drop_x, y, true);
        frame();
        mouse_up(&hw, drop_x, y);
        frame();

        let order = |cx: &mut ui::App| -> Vec<String> {
            let snap = win.read(cx).unwrap().snapshot.as_ref().expect("snapshot");
            let BlockContent::Database(db) = &snap.block(&db_id).expect("db").content else {
                panic!("expected database");
            };
            db.views[0].columns.iter().map(|c| c.id.clone()).collect()
        };
        assert_eq!(app.update(order), vec!["title", "col-b", "col-a"]);

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.editor_key_down(&key_event("z", None, undo_modifiers()), w, cx);
            })
            .unwrap();
        });
        frame();
        assert!(
            app.update(order).is_empty(),
            "single undo must restore empty stored columns"
        );
    }
}
