//! Kanban view two-level keyboard navigation (`0.27.5` `kanban/pc/controller/hotkeys.ts` &
//! `selection.ts`): `Escape` focus-out (editing -> cell -> card, keeping/collapsing to first card),
//! `Enter` focus-in (card -> first cell -> editing), `ArrowUp`/`ArrowDown`/`Tab`/`ArrowLeft`/
//! `ArrowRight` navigation using rendered hit rects, and `Backspace` card deletion.

use std::collections::{BTreeMap, BTreeSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseView, DatabaseViewMode},
    session::PageDocSession,
};

use crate::block_flow::FlowRect;

use super::{
    AuthoringActionResult, DatabaseFlowState, DatabaseGroupBucket, DatabaseNavKey,
    authoring::resolve_active_view,
    authoring_hits::edit_cell_hit,
    filter_search_and_sort_view_rows, group_view_rows_with_titles, handle_authoring_hit,
    render_kanban::{kanban_title_column_id, kanban_visible_columns},
    resolve_effective_group_by,
    table_selection::delete_rows,
};

/// Real rendered hit geometry for a Kanban block, extracted from `database_authoring_hits`
/// and `database_hits`.
#[derive(Clone, Debug, Default)]
pub struct KanbanHitGeometry {
    /// `(bucket_key, row_id) -> card FlowRect` from `KanbanCardDragRegion`.
    pub cards: BTreeMap<(String, String), FlowRect>,
    /// `(bucket_key, row_id, column_id) -> cell FlowRect`.
    pub cells: BTreeMap<(String, String, String), FlowRect>,
}

pub(super) fn kanban_buckets<'a>(
    flow_state: &DatabaseFlowState,
    block_id: &str,
    data: &'a DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<(&'a DatabaseView, Vec<DatabaseGroupBucket>)> {
    let view = resolve_active_view(data, flow_state, block_id)?;
    if view.mode != DatabaseViewMode::Kanban {
        return None;
    }
    let group_by = resolve_effective_group_by(view, data)?;
    let ui = flow_state.state_for(block_id);
    let rows = filter_search_and_sort_view_rows(view, data, page_titles, &ui.search_query);
    let buckets = group_view_rows_with_titles(
        &rows,
        view,
        &group_by,
        data,
        flow_state.clock_ms,
        offset_at_ms,
        page_titles,
    );
    Some((view, buckets))
}

pub(super) fn kanban_card_cells(view: &DatabaseView, data: &DatabaseData) -> Vec<(String, String)> {
    let mut cells = Vec::with_capacity(1 + data.columns.len());
    cells.push((
        kanban_title_column_id(data).to_string(),
        "title".to_string(),
    ));
    for col in kanban_visible_columns(view, data) {
        cells.push((col.id.clone(), col.column_type.clone()));
    }
    cells
}

/// Shown `(bucket_key, row_id)` card slots and valid cell column IDs for an active Kanban view.
pub(super) fn shown_kanban_cards(
    flow_state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Option<(BTreeSet<(String, String)>, BTreeSet<String>)> {
    let (view, buckets) = kanban_buckets(flow_state, block_id, data, page_titles, offset_at_ms)?;
    let mut cards = BTreeSet::new();
    for b in &buckets {
        for r in &b.rows {
            cards.insert((b.key.clone(), r.row_id.clone()));
        }
    }
    let cols = kanban_card_cells(view, data)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    Some((cards, cols))
}

pub(super) fn prune_kanban_selection(
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> bool {
    let Some((shown_cards, valid_cols)) =
        shown_kanban_cards(flow_state, block_id, data, page_titles, offset_at_ms)
    else {
        return false;
    };
    let entry = flow_state
        .ui_states
        .entry(block_id.to_string())
        .or_default();
    let before = (
        entry.selected_kanban_cards.len(),
        entry.focused_cell.is_some(),
    );
    entry
        .selected_kanban_cards
        .retain(|pair| shown_cards.contains(pair));
    if let Some((row, col)) = &entry.focused_cell {
        let row_ok = match &entry.focused_group {
            Some(g) => shown_cards.contains(&(g.clone(), row.clone())),
            None => shown_cards.iter().any(|(_, r)| r == row),
        };
        if !row_ok || !valid_cols.contains(col) {
            entry.focused_cell = None;
            entry.focused_group = None;
        }
    }
    if before
        != (
            entry.selected_kanban_cards.len(),
            entry.focused_cell.is_some(),
        )
    {
        flow_state.mark_dirty(block_id);
    }
    true
}

impl DatabaseFlowState {
    /// Active view mode for `block_id`, if resolved.
    pub fn active_view_mode(
        &self,
        block_id: &str,
        data: &DatabaseData,
    ) -> Option<DatabaseViewMode> {
        resolve_active_view(data, self, block_id).map(|v| v.mode.clone())
    }

    /// Drop Kanban card/cell selection of `block_id` when its active view is Kanban.
    pub fn clear_kanban_focus(&mut self, block_id: &str, data: &DatabaseData) -> bool {
        if resolve_active_view(data, self, block_id)
            .is_none_or(|v| v.mode != DatabaseViewMode::Kanban)
        {
            return false;
        }
        self.clear_table_focus(block_id)
    }
}

fn rect_y_center(rect: FlowRect) -> f32 {
    rect.y + rect.h * 0.5
}

/// Step circularly across Kanban lanes from `current_idx` in `right` (or left) direction,
/// skipping any empty lanes until the first non-empty lane is found (`0.27.5` `selection.ts`).
fn next_non_empty_bucket(
    buckets: &[DatabaseGroupBucket],
    current_idx: usize,
    right: bool,
) -> Option<usize> {
    let n = buckets.len();
    if n == 0 {
        return None;
    }
    let mut idx = current_idx;
    for _ in 0..n {
        idx = if right {
            if idx + 1 >= n { 0 } else { idx + 1 }
        } else if idx == 0 {
            n - 1
        } else {
            idx - 1
        };
        if !buckets[idx].rows.is_empty() {
            return Some(idx);
        }
    }
    None
}

/// Pick the card in `bucket` whose rendered `FlowRect` vertical center is closest to `src_y`,
/// falling back to `fallback_idx` clamped to the lane length when hit geometry is absent.
fn closest_card_index(
    bucket: &DatabaseGroupBucket,
    src_y: Option<f32>,
    fallback_idx: usize,
    hits: Option<&KanbanHitGeometry>,
) -> Option<usize> {
    if bucket.rows.is_empty() {
        return None;
    }
    if let (Some(sy), Some(h)) = (src_y, hits)
        && let Some(best) = bucket
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                h.cards
                    .get(&(bucket.key.clone(), r.row_id.clone()))
                    .map(|rect| (i, (rect_y_center(*rect) - sy).abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    {
        return Some(best);
    }
    Some(fallback_idx.min(bucket.rows.len() - 1))
}

/// Pick the cell on `(bucket_key, row_id)` whose rendered `FlowRect` vertical center is closest
/// to `src_y`, falling back to `fallback_idx` when hit geometry is absent (e.g. read-only cells).
fn closest_cell_index(
    bucket_key: &str,
    row_id: &str,
    cells: &[(String, String)],
    src_y: Option<f32>,
    fallback_idx: usize,
    hits: Option<&KanbanHitGeometry>,
) -> Option<usize> {
    if cells.is_empty() {
        return None;
    }
    if let (Some(sy), Some(h)) = (src_y, hits)
        && let Some(best) = cells
            .iter()
            .enumerate()
            .filter_map(|(i, (col_id, _))| {
                h.cells
                    .get(&(bucket_key.to_string(), row_id.to_string(), col_id.clone()))
                    .map(|rect| (i, (rect_y_center(*rect) - sy).abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    {
        return Some(best);
    }
    Some(fallback_idx.min(cells.len() - 1))
}

fn find_card_location(
    buckets: &[DatabaseGroupBucket],
    group_key: Option<&str>,
    row_id: &str,
) -> Option<(usize, usize)> {
    if let Some(gk) = group_key
        && let Some(bi) = buckets.iter().position(|b| b.key == gk)
        && let Some(ci) = buckets[bi].rows.iter().position(|r| r.row_id == row_id)
    {
        return Some((bi, ci));
    }
    for (bi, b) in buckets.iter().enumerate() {
        if let Some(ci) = b.rows.iter().position(|r| r.row_id == row_id) {
            return Some((bi, ci));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_kanban_navigation_key(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
    key: DatabaseNavKey,
    kanban_hits: Option<&KanbanHitGeometry>,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let handled = |doc_mutated| AuthoringActionResult {
        handled: true,
        doc_mutated,
    };
    let unhandled = AuthoringActionResult {
        handled: false,
        doc_mutated: false,
    };

    let Some((view, buckets)) =
        kanban_buckets(flow_state, block_id, data, page_titles, offset_at_ms)
    else {
        if key == DatabaseNavKey::Escape {
            flow_state.clear_table_focus(block_id);
            return Ok(handled(false));
        }
        return Ok(unhandled);
    };
    let cells = kanban_card_cells(view, data);
    let ui = flow_state.state_for(block_id);

    // 1. Card selection (`selectionType === 'card'`).
    if !ui.selected_kanban_cards.is_empty() {
        let mut ordered_selected: Vec<(String, String)> = Vec::new();
        for b in &buckets {
            for r in &b.rows {
                let pair = (b.key.clone(), r.row_id.clone());
                if ui.selected_kanban_cards.contains(&pair) {
                    ordered_selected.push(pair);
                }
            }
        }
        match key {
            DatabaseNavKey::Escape => {
                // `0.27.5` `selection.ts:272-287`: card-level `Escape` collapses to the first card.
                let first = ordered_selected.into_iter().next();
                let entry = flow_state
                    .ui_states
                    .entry(block_id.to_string())
                    .or_default();
                entry.selected_kanban_cards.clear();
                if let Some(pair) = first {
                    entry.selected_kanban_cards.insert(pair);
                }
                flow_state.mark_dirty(block_id);
                return Ok(handled(false));
            }
            DatabaseNavKey::Backspace => {
                let mut seen = BTreeSet::new();
                let row_ids: Vec<String> = ordered_selected
                    .into_iter()
                    .filter_map(|(_, row_id)| seen.insert(row_id.clone()).then_some(row_id))
                    .collect();
                return delete_rows(page, flow_state, block_id, data, &row_ids, now_ms)
                    .map(handled);
            }
            DatabaseNavKey::Enter => {
                let Some((bucket_key, row_id)) = ordered_selected.into_iter().next() else {
                    flow_state.clear_table_focus(block_id);
                    return Ok(handled(false));
                };
                let Some((first_col, _)) = cells.first() else {
                    return Ok(unhandled);
                };
                let entry = flow_state
                    .ui_states
                    .entry(block_id.to_string())
                    .or_default();
                entry.selected_kanban_cards.clear();
                entry.focused_cell = Some((row_id, first_col.clone()));
                entry.focused_group = Some(bucket_key);
                flow_state.mark_dirty(block_id);
                return Ok(handled(false));
            }
            DatabaseNavKey::Up | DatabaseNavKey::Down | DatabaseNavKey::Tab => {
                let Some((bucket_key, row_id)) = ordered_selected.into_iter().next() else {
                    return Ok(unhandled);
                };
                let Some((bi, ci)) = find_card_location(&buckets, Some(&bucket_key), &row_id)
                else {
                    return Ok(unhandled);
                };
                let len = buckets[bi].rows.len();
                let up = key == DatabaseNavKey::Up;
                let next_ci = if up {
                    if ci == 0 { len - 1 } else { ci - 1 }
                } else if ci + 1 >= len {
                    0
                } else {
                    ci + 1
                };
                let next_row_id = buckets[bi].rows[next_ci].row_id.clone();
                let entry = flow_state
                    .ui_states
                    .entry(block_id.to_string())
                    .or_default();
                entry.selected_kanban_cards.clear();
                entry
                    .selected_kanban_cards
                    .insert((buckets[bi].key.clone(), next_row_id));
                flow_state.mark_dirty(block_id);
                return Ok(handled(false));
            }
            DatabaseNavKey::Left | DatabaseNavKey::Right => {
                let Some((bucket_key, row_id)) = ordered_selected.into_iter().next() else {
                    return Ok(unhandled);
                };
                let Some((bi, ci)) = find_card_location(&buckets, Some(&bucket_key), &row_id)
                else {
                    return Ok(unhandled);
                };
                let right = key == DatabaseNavKey::Right;
                let Some(next_bi) = next_non_empty_bucket(&buckets, bi, right) else {
                    return Ok(handled(false));
                };
                let src_y = kanban_hits
                    .and_then(|h| h.cards.get(&(bucket_key.clone(), row_id.clone())))
                    .map(|r| rect_y_center(*r));
                let Some(next_ci) = closest_card_index(&buckets[next_bi], src_y, ci, kanban_hits)
                else {
                    return Ok(handled(false));
                };
                let next_row_id = buckets[next_bi].rows[next_ci].row_id.clone();
                let entry = flow_state
                    .ui_states
                    .entry(block_id.to_string())
                    .or_default();
                entry.selected_kanban_cards.clear();
                entry
                    .selected_kanban_cards
                    .insert((buckets[next_bi].key.clone(), next_row_id));
                flow_state.mark_dirty(block_id);
                return Ok(handled(false));
            }
            _ => return Ok(unhandled),
        }
    }

    // 2. Cell selection (`selectionType === 'cell'`, `!isEditing`).
    let Some((row_id, col_id)) = ui.focused_cell.clone() else {
        return Ok(unhandled);
    };
    let Some((bi, ci)) = find_card_location(&buckets, ui.focused_group.as_deref(), &row_id) else {
        if key == DatabaseNavKey::Escape {
            flow_state.clear_table_focus(block_id);
            return Ok(handled(false));
        }
        return Ok(unhandled);
    };
    let bucket_key = buckets[bi].key.clone();

    match key {
        DatabaseNavKey::Escape => {
            let entry = flow_state
                .ui_states
                .entry(block_id.to_string())
                .or_default();
            entry.focused_cell = None;
            entry.focused_group = None;
            entry.selected_kanban_cards.clear();
            entry.selected_kanban_cards.insert((bucket_key, row_id));
            flow_state.mark_dirty(block_id);
            Ok(handled(false))
        }
        DatabaseNavKey::Backspace | DatabaseNavKey::Delete => {
            // `0.27.5` `selection.ts:125`: `deleteCard` is a no-op when `selectionType === 'cell'`.
            Ok(handled(false))
        }
        DatabaseNavKey::Enter => {
            let Some((_, col_type)) = cells.iter().find(|(id, _)| id == &col_id) else {
                return Ok(unhandled);
            };
            let hit = edit_cell_hit(row_id, col_id, col_type.clone());
            let res = handle_authoring_hit(
                page,
                flow_state,
                block_id,
                data,
                &hit,
                offset_at_ms,
                &std::collections::BTreeMap::new(),
                now_ms,
            )?;
            if res.handled && col_type != "checkbox" {
                flow_state.authoring_mut(block_id).kanban_cell_origin = Some(bucket_key);
            }
            Ok(res)
        }
        DatabaseNavKey::Up | DatabaseNavKey::Down | DatabaseNavKey::Tab => {
            if cells.is_empty() {
                return Ok(unhandled);
            }
            let cell_idx = cells.iter().position(|(id, _)| id == &col_id).unwrap_or(0);
            let up = key == DatabaseNavKey::Up;
            let cards_len = buckets[bi].rows.len();
            let (next_ci, next_cell_idx) = if up {
                if cell_idx > 0 {
                    (ci, cell_idx - 1)
                } else if cards_len > 1 {
                    let prev_ci = if ci == 0 { cards_len - 1 } else { ci - 1 };
                    (prev_ci, cells.len() - 1)
                } else {
                    (ci, cells.len() - 1)
                }
            } else if cell_idx + 1 < cells.len() {
                (ci, cell_idx + 1)
            } else if cards_len > 1 {
                let next_ci = if ci + 1 >= cards_len { 0 } else { ci + 1 };
                (next_ci, 0)
            } else {
                (ci, 0)
            };
            let next_row_id = buckets[bi].rows[next_ci].row_id.clone();
            let next_col_id = cells[next_cell_idx].0.clone();
            let entry = flow_state
                .ui_states
                .entry(block_id.to_string())
                .or_default();
            entry.focused_cell = Some((next_row_id, next_col_id));
            entry.focused_group = Some(bucket_key);
            flow_state.mark_dirty(block_id);
            Ok(handled(false))
        }
        DatabaseNavKey::Left | DatabaseNavKey::Right => {
            if cells.is_empty() {
                return Ok(unhandled);
            }
            let cell_idx = cells.iter().position(|(id, _)| id == &col_id).unwrap_or(0);
            let right = key == DatabaseNavKey::Right;
            let Some(next_bi) = next_non_empty_bucket(&buckets, bi, right) else {
                return Ok(handled(false));
            };
            let src_y = kanban_hits
                .and_then(|h| {
                    h.cells
                        .get(&(bucket_key.clone(), row_id.clone(), col_id.clone()))
                        .or_else(|| h.cards.get(&(bucket_key.clone(), row_id.clone())))
                })
                .map(|r| rect_y_center(*r));
            let Some(next_ci) = closest_card_index(&buckets[next_bi], src_y, ci, kanban_hits)
            else {
                return Ok(handled(false));
            };
            let next_row_id = buckets[next_bi].rows[next_ci].row_id.clone();
            let Some(next_cell_idx) = closest_cell_index(
                &buckets[next_bi].key,
                &next_row_id,
                &cells,
                src_y,
                cell_idx,
                kanban_hits,
            ) else {
                return Ok(handled(false));
            };
            let next_col_id = cells[next_cell_idx].0.clone();
            let entry = flow_state
                .ui_states
                .entry(block_id.to_string())
                .or_default();
            entry.focused_cell = Some((next_row_id, next_col_id));
            entry.focused_group = Some(buckets[next_bi].key.clone());
            flow_state.mark_dirty(block_id);
            Ok(handled(false))
        }
        _ => Ok(unhandled),
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    use super::*;

    fn setup_kanban_page() -> (PageDocSession, DatabaseFlowState, DatabaseData) {
        let mut page = PageDocSession::new("p1", 1).unwrap();
        let db = DatabaseSpec {
            title: "Kanban".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "todo", "value": "Todo", "color": "var(--affine-tag-blue)"},
                            {"id": "empty", "value": "Empty", "color": "var(--affine-tag-gray)"},
                            {"id": "done", "value": "Done", "color": "var(--affine-tag-green)"}
                        ]
                    }),
                },
                DatabaseColumnSpec {
                    id: "notes".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                },
            ],
            views: vec![DatabaseViewSpec {
                id: "vk".into(),
                name: "Kanban".into(),
                mode: "kanban".into(),
                raw: json!({
                    "groupBy": {"type": "groupBy", "columnId": "status", "name": "select"},
                    "columns": [
                        {"id": "title", "width": 200},
                        {"id": "status", "width": 140},
                        {"id": "notes", "width": 140}
                    ]
                }),
            }],
            ..Default::default()
        };
        page.add_block("db", BlockSpec::Database(db), None, None, 1)
            .unwrap();
        page.add_database_row_with_cells(
            "db",
            "r1",
            "Card 1",
            vec![("status".into(), DatabaseCellSpec::Text("todo".into()))],
            6,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db",
            "r2",
            "Card 2",
            vec![("status".into(), DatabaseCellSpec::Text("todo".into()))],
            7,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db",
            "r3",
            "Card 3",
            vec![("status".into(), DatabaseCellSpec::Text("done".into()))],
            8,
        )
        .unwrap();
        page.stop_capturing().unwrap();

        let snap = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = snap.block("db").unwrap().content.clone() else {
            panic!("expected database");
        };
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", "vk");
        (page, flow, data)
    }

    #[test]
    fn kanban_unit_state_machine_covers_escape_arrows_enter_and_delete() {
        let (mut page, mut flow, data) = setup_kanban_page();
        let titles = BTreeMap::new();
        let tz = |_: i64| 0;

        // Start in Cell Selection on (r1, title) in lane `todo`.
        flow.focus_table_cell("db", &data, ("r1".into(), "title".into()), Some("todo"));
        assert_eq!(
            flow.state_for("db").focused_cell,
            Some(("r1".into(), "title".into()))
        );

        // Cell Selection Backspace/Delete is a no-op.
        let res = handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Backspace,
            None,
            &tz,
            10,
        )
        .unwrap();
        assert!(res.handled);
        assert!(!res.doc_mutated);

        // Shift+Tab is not bound in Kanban `hotkeys.ts`.
        let shift_tab = handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::ShiftTab,
            None,
            &tz,
            10,
        )
        .unwrap();
        assert!(!shift_tab.handled);

        // Cell Selection -> ArrowDown steps to next cell (`status`), then wraps to r2 `title`.
        for expected in [("r1", "status"), ("r1", "notes"), ("r2", "title")] {
            handle_kanban_navigation_key(
                &mut page,
                &mut flow,
                "db",
                &data,
                &titles,
                DatabaseNavKey::Down,
                None,
                &tz,
                11,
            )
            .unwrap();
            assert_eq!(
                flow.state_for("db").focused_cell,
                Some((expected.0.into(), expected.1.into()))
            );
        }

        // Escape -> Card Selection (`todo`, `r2`), and another Escape keeps Card Selection.
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Escape,
            None,
            &tz,
            12,
        )
        .unwrap();
        assert_eq!(flow.state_for("db").focused_cell, None);
        assert!(
            flow.state_for("db")
                .selected_kanban_cards
                .contains(&("todo".into(), "r2".into()))
        );
        let esc_card = handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Escape,
            None,
            &tz,
            12,
        )
        .unwrap();
        assert!(esc_card.handled);
        assert!(
            flow.state_for("db")
                .selected_kanban_cards
                .contains(&("todo".into(), "r2".into()))
        );

        // Delete does not delete card (`0.27.5` only binds `Backspace`).
        let del_card = handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Delete,
            None,
            &tz,
            12,
        )
        .unwrap();
        assert!(!del_card.handled);
        assert!(!del_card.doc_mutated);

        // ArrowRight skips empty `empty` lane and uses rendered hits to pick `done` (`r3`).
        let mut hits = KanbanHitGeometry::default();
        hits.cards.insert(
            ("todo".into(), "r2".into()),
            FlowRect::new(0.0, 200.0, 200.0, 80.0),
        );
        hits.cards.insert(
            ("done".into(), "r3".into()),
            FlowRect::new(220.0, 210.0, 200.0, 80.0),
        );
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Right,
            Some(&hits),
            &tz,
            13,
        )
        .unwrap();
        assert!(
            flow.state_for("db")
                .selected_kanban_cards
                .contains(&("done".into(), "r3".into()))
        );

        // Enter on Card Selection -> Cell Selection on first cell (`r3`, `title`).
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Enter,
            None,
            &tz,
            14,
        )
        .unwrap();
        assert_eq!(
            flow.state_for("db").focused_cell,
            Some(("r3".into(), "title".into()))
        );

        // Enter on Cell Selection -> opens `active_cell` for editing.
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Enter,
            None,
            &tz,
            15,
        )
        .unwrap();
        assert!(flow.state_for("db").authoring.active_cell.is_some());
    }

    #[test]
    fn kanban_geometric_nearest_differs_from_same_index_and_handles_multi_lane_row_id() {
        let mut page = PageDocSession::new("kanban-geom", 7).unwrap();
        let db = DatabaseSpec {
            title: "Board".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({"options": [
                        {"id": "todo", "value": "Todo", "color": "blue"},
                        {"id": "done", "value": "Done", "color": "green"},
                    ]}),
                },
                DatabaseColumnSpec {
                    id: "notes".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                },
            ],
            views: vec![DatabaseViewSpec {
                id: "v-k".into(),
                name: "Kanban".into(),
                mode: "kanban".into(),
                raw: json!({
                    "columns": [{"id": "title"}, {"id": "notes"}],
                    "groupBy": {"type": "groupBy", "columnId": "tags", "name": "multi-select", "hideEmpty": false},
                    "groupProperties": []
                }),
            }],
            ..Default::default()
        };
        page.add_block("db", BlockSpec::Database(db), None, None, 2)
            .unwrap();
        // `r1` is in both `todo` and `done` (multi-select); `r2` and `r3` are in `done`.
        page.add_database_row_with_cells(
            "db",
            "r1",
            "Shared",
            vec![(
                "tags".into(),
                DatabaseCellSpec::MultiSelect(vec!["todo".into(), "done".into()]),
            )],
            3,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db",
            "r2",
            "Done Top",
            vec![(
                "tags".into(),
                DatabaseCellSpec::MultiSelect(vec!["done".into()]),
            )],
            4,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db",
            "r3",
            "Done Bottom",
            vec![(
                "tags".into(),
                DatabaseCellSpec::MultiSelect(vec!["done".into()]),
            )],
            5,
        )
        .unwrap();

        let snap = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = snap.block("db").unwrap().content.clone() else {
            panic!("expected db");
        };
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db", "v-k");
        let titles = BTreeMap::new();
        let tz = |_: i64| 0i32;

        // `todo` has [r1 (idx 0)] at y=220..300; `done` has [r1 (y=20..80), r2 (y=100..160), r3 (y=210..290)].
        // Card-level ArrowRight from `(todo, r1)` (idx 0) must pick `(done, r3)` (idx 2, y_center=250)
        // rather than same-index `(done, r1)` (idx 0, y_center=50).
        let mut hits = KanbanHitGeometry::default();
        hits.cards.insert(
            ("todo".into(), "r1".into()),
            FlowRect::new(0.0, 220.0, 200.0, 80.0),
        );
        hits.cards.insert(
            ("done".into(), "r1".into()),
            FlowRect::new(220.0, 20.0, 200.0, 60.0),
        );
        hits.cards.insert(
            ("done".into(), "r2".into()),
            FlowRect::new(220.0, 100.0, 200.0, 60.0),
        );
        hits.cards.insert(
            ("done".into(), "r3".into()),
            FlowRect::new(220.0, 210.0, 200.0, 80.0),
        );
        // Cell hits keyed by `(bucket_key, row_id, col_id)`: same `r1` has distinct y in `todo` vs `done`.
        hits.cells.insert(
            ("todo".into(), "r1".into(), "title".into()),
            FlowRect::new(8.0, 270.0, 180.0, 24.0),
        );
        hits.cells.insert(
            ("done".into(), "r1".into(), "title".into()),
            FlowRect::new(228.0, 25.0, 180.0, 24.0),
        );
        hits.cells.insert(
            ("done".into(), "r3".into(), "title".into()),
            FlowRect::new(228.0, 215.0, 180.0, 24.0),
        );
        hits.cells.insert(
            ("done".into(), "r3".into(), "notes".into()),
            FlowRect::new(228.0, 272.0, 180.0, 24.0),
        );

        flow.ui_states
            .entry("db".into())
            .or_default()
            .selected_kanban_cards
            .insert(("todo".into(), "r1".into()));
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Right,
            Some(&hits),
            &tz,
            10,
        )
        .unwrap();
        assert_eq!(
            flow.state_for("db")
                .selected_kanban_cards
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            vec![("done".into(), "r3".into())]
        );

        // Cell-level ArrowRight from `(todo, r1, title)` (cell_idx 0, y_center=282) must pick
        // `(done, r3, notes)` (cell_idx 1, y_center=284) instead of same-index `title` (y_center=227),
        // and must NOT confuse `(todo, r1, title)` with `(done, r1, title)` at y=37!
        flow.focus_table_cell("db", &data, ("r1".into(), "title".into()), Some("todo"));
        handle_kanban_navigation_key(
            &mut page,
            &mut flow,
            "db",
            &data,
            &titles,
            DatabaseNavKey::Right,
            Some(&hits),
            &tz,
            11,
        )
        .unwrap();
        assert_eq!(
            flow.state_for("db").focused_cell,
            Some(("r3".into(), "notes".into()))
        );
        assert_eq!(flow.state_for("db").focused_group.as_deref(), Some("done"));
    }
}
