//! Single-transaction atomic row mutations for the row / card and Kanban lane `…` context
//! menus, the right click and `/` entries of the row / card menu, and Calendar event duration
//! resize helpers.

use std::{borrow::Cow, collections::BTreeSet};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseView, DatabaseViewMode},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use super::{
    AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseFlowState,
    DatabasePopoverAnchor, DatabasePrim, InlineAxis,
    authoring::resolve_active_view,
    authoring_id::fresh_database_id,
    calendar_edit::{resolve_calendar_date_columns, timestamp_on_day},
    group::UNGROUPS_KEY,
    group_view_rows_with_titles,
    render::DbRenderCtx,
    resolve_effective_group_by,
};

mod menus;

pub(super) use menus::{
    NARROW_TITLE_ROW_OPS_THRESHOLD, ROW_MENU_ITEM_H, ROW_MENU_PAD, maybe_set_row_menu_anchor,
    measure_lane_menu_size, measure_row_menu_size, push_add_view_button, push_menu_item,
    push_touch_row_ops, push_trailing_touch_row_menu, render_lane_menu_at, render_row_menu_at,
    row_menu_hit_anchor,
};

/// Active row or Kanban card context menu popover state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RowMenuState {
    pub row_id: String,
    pub origin_bucket_key: Option<String>,
    pub move_to_open: bool,
    pub move_to_scroll_y: u32,
    pub anchor: RowMenuAnchor,
    /// Group of the Table row in a grouped Table, where a multi-select row shows in each group
    /// of its tags. Kanban cards use `origin_bucket_key`.
    pub table_group_key: Option<String>,
    /// Whether the Table row selection held more than one row when the menu opened. The menu
    /// then shows `Copy` and `Delete Rows`, which act on the shown rows of the live row
    /// selection (`0.27.5` `table/pc/menu.ts` `popRowMenu`).
    pub multi_row: bool,
}

/// Element that the row or card menu opens at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum RowMenuAnchor {
    /// The `…` button of the row or card.
    #[default]
    More,
    /// The cell of this column in the row or card.
    Cell(String),
    /// The whole Kanban card.
    Card,
}

/// Open the row or card menu as a right click (`0.27.5` `row.ts` and `card.ts` `contextMenu`)
/// or `/` on a focused cell (`hotkeys.ts`) does. A Table row becomes the row selection unless
/// the row selection holds it already, and a row selection of more rows gives the multi-row
/// menu. `group` is the group of the Table row in a grouped Table.
pub fn open_row_menu_at(
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    row_id: &str,
    group: Option<&str>,
    origin_bucket_key: Option<&str>,
    anchor: RowMenuAnchor,
) {
    let mut multi_row = false;
    if origin_bucket_key.is_none() {
        let entry = flow_state
            .ui_states
            .entry(block_id.to_string())
            .or_default();
        let order = flow_state
            .row_selection_order
            .entry(block_id.to_string())
            .or_default();
        if !entry.selected_rows.contains(row_id) {
            entry.selected_rows = BTreeSet::from([row_id.to_string()]);
            *order = vec![(group.map(str::to_string), row_id.to_string())];
        }
        entry.focused_cell = None;
        entry.cell_range = None;
        entry.focused_group = None;
        multi_row = entry.selected_rows.len() > 1;
        flow_state.mark_dirty(block_id);
    }
    let auth = flow_state.authoring_mut(block_id);
    auth.dismiss_popovers();
    auth.row_menu = Some(RowMenuState {
        row_id: row_id.to_string(),
        origin_bucket_key: origin_bucket_key.map(str::to_string),
        anchor,
        table_group_key: group.map(str::to_string),
        multi_row,
        ..RowMenuState::default()
    });
}

/// `0.27.5` `hotkeys.ts` `/`: select the row of the focused Table cell and open the row menu at
/// the cell. Returns `false` for a row selection, an open cell editor, or no focused cell.
pub fn open_focused_row_menu(flow_state: &mut DatabaseFlowState, block_id: &str) -> bool {
    let ui = flow_state.state_for(block_id);
    if !ui.selected_rows.is_empty() || ui.authoring.active_cell.is_some() {
        return false;
    }
    let Some((row_id, column_id)) = ui.focused_cell.clone() else {
        return false;
    };
    open_row_menu_at(
        flow_state,
        block_id,
        &row_id,
        ui.focused_group.as_deref(),
        None,
        RowMenuAnchor::Cell(column_id),
    );
    true
}

/// Active Kanban lane header `…` context menu popover state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LaneMenuState {
    pub column_id: String,
    pub bucket_key: String,
}

pub(super) fn cell_value_to_spec(val: &DatabaseCellValue) -> Option<DatabaseCellSpec> {
    match val {
        DatabaseCellValue::Null => None,
        DatabaseCellValue::Bool(b) => Some(DatabaseCellSpec::Bool(*b)),
        DatabaseCellValue::Integer(n) => Some(DatabaseCellSpec::Integer(*n)),
        DatabaseCellValue::Number(n) => Some(DatabaseCellSpec::Number(*n)),
        DatabaseCellValue::Text(s) => Some(DatabaseCellSpec::Text(s.clone())),
        DatabaseCellValue::RichText(rt) => Some(DatabaseCellSpec::RichText(rt.plain.clone())),
        DatabaseCellValue::MultiSelect(v) => Some(DatabaseCellSpec::MultiSelect(v.clone())),
        DatabaseCellValue::Json(v) => Some(DatabaseCellSpec::Json(v.clone())),
    }
}

/// Inherit the active view's grouping column value from `source_row_id` when inserting a new row
/// above/below in Kanban or grouped Table views so the new row stays in the same lane/group.
fn inherited_group_cells(
    data: &DatabaseData,
    flow_state: &DatabaseFlowState,
    block_id: &str,
    source_row_id: &str,
) -> Vec<(String, DatabaseCellSpec)> {
    let Some(view) = resolve_active_view(data, flow_state, block_id) else {
        return Vec::new();
    };
    let group_col_id: Option<Cow<'_, str>> = match view.mode {
        DatabaseViewMode::Kanban => {
            resolve_effective_group_by(view, data).map(|g| Cow::Owned(g.column_id))
        }
        DatabaseViewMode::Table => view
            .group_by
            .as_ref()
            .map(|g| Cow::Borrowed(g.column_id.as_str())),
        _ => None,
    };
    let Some(col_id) = group_col_id else {
        return Vec::new();
    };
    data.cell(source_row_id, &col_id)
        .and_then(cell_value_to_spec)
        .map_or_else(Vec::new, |spec| vec![(col_id.into_owned(), spec)])
}

/// Execute `Insert Before`, `Insert After`, or `Delete Row` for a database row or card in a
/// single atomic tracked undo transaction.
pub(super) fn handle_row_menu_action(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    kind: &DatabaseAuthoringHitKind,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    match kind {
        DatabaseAuthoringHitKind::OpenRowMenu {
            row_id,
            origin_bucket_key,
        } => {
            let auth = flow_state.authoring_mut(block_id);
            let same = auth
                .row_menu
                .as_ref()
                .is_some_and(|m| m.row_id == *row_id && m.origin_bucket_key == *origin_bucket_key);
            auth.dismiss_popovers();
            if !same {
                auth.row_menu = Some(RowMenuState {
                    row_id: row_id.clone(),
                    origin_bucket_key: origin_bucket_key.clone(),
                    ..RowMenuState::default()
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::RowMenuOpenMoveTo => {
            if let Some(menu) = &mut flow_state.authoring_mut(block_id).row_menu {
                menu.move_to_open = true;
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::RowMenuInsertAbove { row_id } => {
            let new_id = fresh_database_id(page, data, "row");
            let initial_cells = inherited_group_cells(data, flow_state, block_id, row_id);
            let commit = page.insert_database_row_at_with_cells(
                block_id,
                &new_id,
                Some(row_id),
                "",
                initial_cells,
                false,
                now_ms,
            )?;
            if commit.is_some() {
                focus_new_row_title(flow_state, block_id, data, new_id, String::new());
            } else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::RowMenuInsertBelow { row_id } => {
            let new_id = fresh_database_id(page, data, "row");
            let next_row_id = data
                .rows
                .iter()
                .position(|r| r.row_id == *row_id)
                .and_then(|idx| data.rows.get(idx + 1))
                .map(|r| r.row_id.as_str());
            let initial_cells = inherited_group_cells(data, flow_state, block_id, row_id);
            let commit = page.insert_database_row_at_with_cells(
                block_id,
                &new_id,
                next_row_id,
                "",
                initial_cells,
                false,
                now_ms,
            )?;
            if commit.is_some() {
                focus_new_row_title(flow_state, block_id, data, new_id, String::new());
            } else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::RowMenuDelete { row_id } => {
            let commit = page.delete_database_row(block_id, row_id, now_ms)?;
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        _ => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
    }
}

/// Handle Kanban lane / Table group header `…` menu open and actions.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_lane_menu_action(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    kind: &DatabaseAuthoringHitKind,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    match kind {
        DatabaseAuthoringHitKind::KanbanLaneMenu {
            column_id,
            bucket_key,
        } => {
            let auth = flow_state.authoring_mut(block_id);
            let same = auth
                .lane_menu
                .as_ref()
                .is_some_and(|m| m.column_id == *column_id && m.bucket_key == *bucket_key);
            auth.dismiss_popovers();
            if !same {
                auth.lane_menu = Some(LaneMenuState {
                    column_id: column_id.clone(),
                    bucket_key: bucket_key.clone(),
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::KanbanLaneMenuAddCard {
            column_id,
            bucket_key,
        } => {
            let Some(gb) = super::view_pipeline::resolve_effective_group_by(view, data)
                .filter(|gb| gb.column_id == *column_id)
            else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            };
            let clock_ms = if flow_state.clock_ms != 0 {
                flow_state.clock_ms
            } else {
                now_ms as i64
            };
            let buckets = super::view_pipeline::group_view_rows_with_titles(
                &data.rows,
                view,
                &gb,
                data,
                clock_ms,
                offset_at_ms,
                page_titles,
            );
            let Some(bucket) = buckets.iter().find(|b| b.key == *bucket_key) else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: false,
                });
            };
            let (title, mut initial) = super::calendar_edit::filter_default_cells(
                data,
                view.filter.as_ref(),
                offset_at_ms,
            );
            initial.retain(|(id, _)| id != column_id);
            if *bucket_key != UNGROUPS_KEY
                && let Some(spec) = bucket.seed_value.as_ref()
            {
                initial.push((column_id.clone(), spec.clone()));
            }
            let row_id = fresh_database_id(page, data, "row");
            let first_row = data.rows.first().map(|r| r.row_id.as_str());
            let commit = page.insert_database_row_at_with_cells(
                block_id,
                &row_id,
                first_row,
                title.as_deref().unwrap_or_default(),
                initial,
                false,
                now_ms,
            )?;
            if commit.is_some() {
                flow_state.expand_group(block_id, bucket_key);
                focus_new_row_title(
                    flow_state,
                    block_id,
                    data,
                    row_id,
                    title.unwrap_or_default(),
                );
            } else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::KanbanLaneCards {
            column_id,
            bucket_key,
            rows,
            delete,
        } => {
            // `0.27.5` `removeFromGroup`: a multi-select lane drops only its own tag.
            let multi = data
                .columns
                .iter()
                .any(|c| c.id == *column_id && c.column_type == "multi-select");
            let commit = if *delete {
                page.delete_database_rows(block_id, rows, now_ms)?
            } else {
                page.structural_edit(now_ms, |page| {
                    for row in rows {
                        if multi {
                            page.move_database_multi_select_group(
                                block_id,
                                row,
                                column_id,
                                Some(bucket_key.as_str()),
                                None,
                                now_ms,
                            )?;
                        } else {
                            page.set_database_cell_value(
                                block_id,
                                row,
                                column_id,
                                DatabaseCellSpec::Null,
                                now_ms,
                            )?;
                        }
                    }
                    Ok(())
                })?
            };
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        _ => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
    }
}

/// Resize the start or end date of a dual-date-column Calendar event to `target_day` in one
/// tracked undo step. The edge that stays keeps its exact timestamp, and the dragged edge keeps
/// its local time of day on the new date. When the dragged edge crosses the other edge, the two
/// timestamps swap so that the start never comes after the end. Single-date-column Calendar views
/// return `Ok(false)` with zero CRDT writes.
#[allow(clippy::too_many_arguments)]
pub fn resize_calendar_event_day(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    row_id: &str,
    target_day: i64,
    is_end: bool,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let (Some(start_col), Some(end_col)) = resolve_calendar_date_columns(view, data) else {
        return Ok(false);
    };
    if start_col == end_col {
        return Ok(false);
    }
    let cell_ms = |col: &str| data.cell(row_id, col).and_then(DatabaseCellValue::as_i64);
    let Some(cur_start_ms) = cell_ms(start_col) else {
        return Ok(false);
    };
    let cur_end_ms = cell_ms(end_col).unwrap_or(cur_start_ms);
    let (moved_ms, kept_ms) = if is_end {
        (cur_end_ms, cur_start_ms)
    } else {
        (cur_start_ms, cur_end_ms)
    };
    let new_moved_ms = timestamp_on_day(moved_ms, target_day, offset_at_ms);
    if new_moved_ms == moved_ms {
        return Ok(false);
    }
    let (new_start_ms, new_end_ms) = if is_end {
        (kept_ms, new_moved_ms)
    } else {
        (new_moved_ms, kept_ms)
    };
    let commit = page.reschedule_database_calendar_row(
        block_id,
        row_id,
        start_col,
        Some(end_col),
        new_start_ms.min(new_end_ms),
        Some(new_start_ms.max(new_end_ms)),
        now_ms,
    )?;
    Ok(commit.is_some())
}

/// Insert a new Kanban card at the top of a lane in one atomic transaction and focus its title
/// cell within the same undo capture window.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_kanban_add_at_start(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    view: &DatabaseView,
    data: &DatabaseData,
    column_id: &str,
    seed_value: Option<&DatabaseCellSpec>,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let (title, mut initial) =
        super::calendar_edit::filter_default_cells(data, view.filter.as_ref(), offset_at_ms);
    initial.retain(|(id, _)| id != column_id);
    if let Some(spec) = seed_value {
        initial.push((column_id.to_string(), spec.clone()));
    }
    let row_id = fresh_database_id(page, data, "row");
    let first_row = data.rows.first().map(|r| r.row_id.as_str());
    let commit = page.insert_database_row_at_with_cells(
        block_id,
        &row_id,
        first_row,
        title.as_deref().unwrap_or_default(),
        initial,
        false,
        now_ms,
    )?;
    if commit.is_some() {
        focus_new_row_title(
            flow_state,
            block_id,
            data,
            row_id,
            title.unwrap_or_default(),
        );
    } else {
        flow_state.authoring_mut(block_id).dismiss_popovers();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

/// Close the popovers of `block_id` and open in-place editing of the title of the row
/// `row_id` that was just inserted.
fn focus_new_row_title(
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    row_id: String,
    draft: String,
) {
    let title_col_id = data
        .columns
        .iter()
        .find(|c| c.column_type == "title")
        .map_or_else(|| "title".to_string(), |c| c.id.clone());
    let auth = flow_state.authoring_mut(block_id);
    auth.dismiss_popovers();
    auth.active_cell = Some(super::ActiveCellEditor {
        row_id,
        column_id: title_col_id,
        col_type: "title".to_string(),
        draft,
        error: None,
        select_filter: String::new(),
        calendar_day_index: None,
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
    };
    use serde_json::json;

    use super::*;

    /// Local wall-clock time `hh:mm` on epoch day `day` at UTC offset `offset_min` as a UTC
    /// timestamp.
    fn local_ms(offset_min: i64, day: i64, hh: i64, mm: i64) -> i64 {
        day * 86_400_000 - offset_min * 60_000 + (hh * 60 + mm) * 60_000
    }

    /// America/New_York 2026: EDT (-240) from 2026-03-08T07:00Z until 2026-11-01T06:00Z.
    fn new_york_offset(utc_ms: i64) -> i32 {
        if (1_772_953_200_000..1_793_512_800_000).contains(&utc_ms) {
            -240
        } else {
            -300
        }
    }

    fn snap_db(page: &PageDocSession) -> DatabaseData {
        let snap = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db)) = snap.block("db").map(|b| b.content.clone()) else {
            panic!("expected database");
        };
        db
    }

    fn calendar_page(start: i64, end: i64) -> PageDocSession {
        let mut page = PageDocSession::new("page-cal-resize", 7).unwrap();
        page.add_block(
            "p",
            BlockSpec::Page {
                title: "Cal".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("p"), None, 2)
            .unwrap();
        let date_col = |id: &str, name: &str| DatabaseColumnSpec {
            id: id.into(),
            column_type: "date".into(),
            name: name.into(),
            data: json!({}),
        };
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Cal".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    date_col("c-start", "Start"),
                    date_col("c-end", "End"),
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-cal".into(),
                    name: "Calendar".into(),
                    mode: "calendar".into(),
                    raw: json!({ "date": { "startColumnId": "c-start", "endColumnId": "c-end" } }),
                }],
                cells: BTreeMap::from([(
                    "r1".into(),
                    BTreeMap::from([
                        ("c-start".into(), DatabaseCellSpec::Integer(start)),
                        ("c-end".into(), DatabaseCellSpec::Integer(end)),
                    ]),
                )]),
            }),
            Some("n"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "r1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Launch".into(),
            },
            Some("db"),
            None,
            4,
        )
        .unwrap();
        let _ = page.stop_capturing();
        page
    }

    #[test]
    fn calendar_resize_keeps_time_of_day_and_orders_crossed_edges_with_single_undo() {
        let utc8 = |_: i64| 480_i32;
        // 2026-03-10 09:30 -> 2026-03-12 17:45 (UTC+8).
        let (s8, e8) = (local_ms(480, 20_522, 9, 30), local_ms(480, 20_524, 17, 45));
        // New York 2026-03-08 09:30 EDT -> 2026-03-10 18:00 EDT, and 2026-11-01 09:30 EST ->
        // 2026-11-03 18:00 EST: each start sits on a 23 h or 25 h DST day.
        let (s_spring, e_spring) = (local_ms(-240, 20_520, 9, 30), local_ms(-240, 20_522, 18, 0));
        let (s_fall, e_fall) = (local_ms(-300, 20_758, 9, 30), local_ms(-300, 20_760, 18, 0));
        type Offset<'a> = &'a dyn Fn(i64) -> i32;
        // (offset, start, end, dragged edge is the end, target day, expected start, expected end)
        let cases: [(Offset, i64, i64, bool, i64, i64, i64); 6] = [
            (
                &utc8,
                s8,
                e8,
                true,
                20_526,
                s8,
                local_ms(480, 20_526, 17, 45),
            ),
            (
                &utc8,
                s8,
                e8,
                false,
                20_520,
                local_ms(480, 20_520, 9, 30),
                e8,
            ),
            (
                &utc8,
                s8,
                e8,
                false,
                20_526,
                e8,
                local_ms(480, 20_526, 9, 30),
            ),
            (
                &utc8,
                s8,
                e8,
                true,
                20_520,
                local_ms(480, 20_520, 17, 45),
                s8,
            ),
            (
                &new_york_offset,
                s_spring,
                e_spring,
                false,
                20_521,
                local_ms(-240, 20_521, 9, 30),
                e_spring,
            ),
            (
                &new_york_offset,
                s_fall,
                e_fall,
                false,
                20_759,
                local_ms(-300, 20_759, 9, 30),
                e_fall,
            ),
        ];
        for (offset, start, end, is_end, target_day, want_start, want_end) in cases {
            let mut page = calendar_page(start, end);
            let read = |page: &PageDocSession| {
                let db = snap_db(page);
                let ms = |col: &str| {
                    db.cells
                        .get(&("r1".to_string(), col.to_string()))
                        .and_then(DatabaseCellValue::as_i64)
                };
                (ms("c-start"), ms("c-end"))
            };
            let data = snap_db(&page);
            let view = data.views[0].clone();
            assert!(
                resize_calendar_event_day(
                    &mut page, "db", &view, &data, "r1", target_day, is_end, offset, 1_000,
                )
                .unwrap(),
                "start={start} is_end={is_end} target={target_day} must write"
            );
            let _ = page.stop_capturing();
            assert_eq!(
                read(&page),
                (Some(want_start), Some(want_end)),
                "start={start} is_end={is_end} target={target_day}"
            );
            assert!(page.undo().unwrap().is_some());
            assert_eq!(
                read(&page),
                (Some(start), Some(end)),
                "start={start} is_end={is_end} target={target_day}: one undo restores both timestamps"
            );
        }
    }

    #[test]
    fn multi_select_lane_ungroup_removes_only_the_lane_tag_in_one_undo_step() {
        let mut page = crate::database::tests::tagged_database_page(3);
        let mut flow_state = DatabaseFlowState::default();
        let tags = |page: &PageDocSession, row: &str| {
            snap_db(page)
                .cells
                .get(&(row.to_string(), "c-tags".to_string()))
                .map(DatabaseCellValue::as_string_list)
                .unwrap_or_default()
        };
        let all = ["opt-a", "opt-b", "opt-c"];
        let data = snap_db(&page);
        let ungroup = DatabaseAuthoringHitKind::KanbanLaneCards {
            column_id: "c-tags".into(),
            bucket_key: "opt-b".into(),
            rows: vec!["r0".into(), "r2".into()],
            delete: false,
        };
        let result = handle_lane_menu_action(
            &mut page,
            &mut flow_state,
            "db",
            &data.views[0],
            &data,
            &ungroup,
            &|_| 0,
            &std::collections::BTreeMap::new(),
            1_000,
        )
        .unwrap();
        assert!(result.doc_mutated);
        let _ = page.stop_capturing();
        for (row, want) in [
            ("r0", vec!["opt-a", "opt-c"]),
            ("r1", all.to_vec()),
            ("r2", vec!["opt-a", "opt-c"]),
        ] {
            assert_eq!(tags(&page, row), want, "{row}");
        }
        assert!(page.undo().unwrap().is_some());
        for row in ["r0", "r1", "r2"] {
            assert_eq!(tags(&page, row), all, "{row} after one undo");
        }
    }
}
