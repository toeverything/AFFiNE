//! Grouped-view (`Kanban` & grouped `Table`) `manuallyCardSort` card/row commit and scalar drag
//! commit helpers (`ColumnResize`, `ProgressScrub`) for [`PlaygroundView`].

use blocksuite_editor::{block_flow::FlowRect, database};
use blocksuite_playground_doc::{
    read::{DatabaseData, DatabaseGroupBy},
    schema::DatabaseCellSpec,
    session::DatabaseRowGroupUpdate,
};
use ui::{Context, CursorStyle};

use crate::PlaygroundView;

use super::snapshot_database;

/// Active pointer drag inside a writable desktop `affine:database` block.
#[derive(Clone, Debug)]
pub(crate) enum DatabaseDragState {
    ColumnResize {
        block_id: String,
        column_id: String,
        start_x: f32,
        start_scroll_x: Option<f32>,
        start_width: f32,
        min_width: f32,
    },
    /// A press on a progress bar. The value follows the pointer only once it moves 4 px from
    /// `press_x`, so a click selects the cell and writes nothing.
    ProgressScrub {
        block_id: String,
        row_id: String,
        column_id: String,
        bar_x: f32,
        bar_w: f32,
        press_x: f32,
        scrolls_x: bool,
    },
    CalendarReschedule {
        block_id: String,
        row_id: String,
        origin_day: i64,
        target_day: i64,
        grab_day_offset: i64,
        source_chip_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        start_screen: (f32, f32),
        event_title: String,
        promoted: bool,
    },
    CalendarResize {
        block_id: String,
        row_id: String,
        origin_day: i64,
        target_day: i64,
        is_end: bool,
    },
    KanbanMoveCard {
        block_id: String,
        row_id: String,
        column_id: String,
        origin_bucket_key: String,
        target_bucket_key: String,
        target_seed: Option<DatabaseCellSpec>,
        target_before_row_id: Option<String>,
        drop_line_local: Option<(f32, f32, f32)>,
        source_card_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        start_x: f32,
        start_y: f32,
        promoted: bool,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    },
    KanbanLane(super::kanban_lane_drag::KanbanLaneDrag),
    GroupSettingReorder {
        block_id: String,
        group_key: String,
        from_index: usize,
        target_index: usize,
        partition_start: usize,
        partition_end: usize,
        start_y: f32,
        promoted: bool,
        row_rects: Vec<(usize, FlowRect)>,
    },
    TableArea(super::table_drag::TableAreaDrag),
    TableRowReorder {
        block_id: String,
        row_id: String,
        origin_bucket_key: Option<String>,
        target_bucket_key: Option<String>,
        target_before_row_id: Option<String>,
        drop_line_local: Option<(f32, f32, f32)>,
        source_row_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        row_title: String,
        start_y: f32,
        promoted: bool,
    },
    TableColumnReorder {
        block_id: String,
        column_id: String,
        origin_col_index: usize,
        target_col_index: usize,
        drop_line_local: Option<(f32, f32, f32)>,
        source_header_rect: FlowRect,
        grab_offset_x: f32,
        grab_offset_y: f32,
        pointer_screen: (f32, f32),
        start_x: f32,
        promoted: bool,
        pending_click: Option<(database::DatabaseAuthoringHit, f32)>,
    },
}

impl DatabaseDragState {
    pub(crate) fn block_id(&self) -> &str {
        match self {
            Self::ColumnResize { block_id, .. }
            | Self::ProgressScrub { block_id, .. }
            | Self::CalendarReschedule { block_id, .. }
            | Self::CalendarResize { block_id, .. }
            | Self::KanbanMoveCard { block_id, .. }
            | Self::GroupSettingReorder { block_id, .. }
            | Self::TableRowReorder { block_id, .. }
            | Self::TableColumnReorder { block_id, .. } => block_id,
            Self::KanbanLane(drag) => &drag.block_id,
            Self::TableArea(drag) => &drag.block_id,
        }
    }
}

impl DatabaseDragState {
    pub(super) fn cursor(&self) -> CursorStyle {
        match self {
            Self::ColumnResize { .. }
            | Self::ProgressScrub { .. }
            | Self::CalendarResize { .. } => CursorStyle::ResizeLeftRight,
            Self::CalendarReschedule { .. }
            | Self::KanbanMoveCard { .. }
            | Self::KanbanLane(_)
            | Self::GroupSettingReorder { .. }
            | Self::TableRowReorder { .. }
            | Self::TableColumnReorder { .. } => CursorStyle::ClosedHand,
            Self::TableArea(drag) if drag.fill => CursorStyle::ResizeUpDown,
            Self::TableArea(_) => CursorStyle::Arrow,
        }
    }
}

fn manual_group_keys(
    data: &DatabaseData,
    group_by: &DatabaseGroupBy,
    buckets: &[database::DatabaseGroupBucket],
) -> Vec<String> {
    let mut keys: Vec<_> = buckets.iter().map(|bucket| bucket.key.clone()).collect();
    let is_date = group_by.name.starts_with("date")
        || data.columns.iter().any(|column| {
            column.id == group_by.column_id
                && matches!(column.column_type.as_str(), "date" | "created-time")
        });
    if !is_date && group_by.sort.as_deref() == Some("desc") {
        keys.reverse();
    }
    keys
}

impl PlaygroundView {
    pub(super) fn commit_grouped_database_row_move(
        &mut self,
        block_id: &str,
        row_id: &str,
        origin_bucket_key: &str,
        target_bucket_key: &str,
        target_before_row_id: Option<&str>,
        now_ms: u64,
    ) -> (Option<Vec<u8>>, bool) {
        let snap = self.snapshot.clone();
        let Some(db_data) = snap.as_deref().and_then(|s| snapshot_database(s, block_id)) else {
            return (None, false);
        };
        let Some((view_id, group_by, visible_buckets, full_buckets)) =
            self.resolve_grouped_buckets(block_id, &db_data)
        else {
            return (None, false);
        };
        let ordered_group_keys = manual_group_keys(db_data, &group_by, &full_buckets);
        let current_target_row_ids: Vec<String> = full_buckets
            .iter()
            .find(|b| b.key == target_bucket_key)
            .map(|b| b.rows.iter().map(|r| r.row_id.clone()).collect())
            .unwrap_or_default();
        let last_visible_other: Option<String> = visible_buckets
            .iter()
            .find(|b| b.key == target_bucket_key)
            .and_then(|b| {
                b.rows
                    .iter()
                    .rev()
                    .find(|r| r.row_id != row_id)
                    .map(|r| r.row_id.clone())
            });
        let next_target_row_ids: Vec<String> = if target_before_row_id == Some(row_id)
            && current_target_row_ids.iter().any(|id| id == row_id)
        {
            current_target_row_ids.clone()
        } else {
            let mut rem: Vec<String> = current_target_row_ids
                .iter()
                .filter(|id| id.as_str() != row_id)
                .cloned()
                .collect();
            match target_before_row_id {
                Some(tid) => {
                    if let Some(pos) = rem.iter().position(|id| id == tid) {
                        rem.insert(pos, row_id.to_string());
                    } else {
                        return (None, false);
                    }
                }
                None => match last_visible_other
                    .as_deref()
                    .and_then(|lv| rem.iter().position(|id| id == lv))
                {
                    Some(pos) => rem.insert(pos + 1, row_id.to_string()),
                    None => rem.push(row_id.to_string()),
                },
            }
            rem
        };
        let group_update = if target_bucket_key != origin_bucket_key {
            let is_multi_select = db_data
                .columns
                .iter()
                .find(|c| c.id == group_by.column_id)
                .is_some_and(|c| c.column_type == "multi-select");
            if is_multi_select {
                DatabaseRowGroupUpdate::MoveMultiSelect {
                    column_id: group_by.column_id.clone(),
                    remove: (origin_bucket_key != "Ungroups")
                        .then(|| origin_bucket_key.to_string()),
                    add: (target_bucket_key != "Ungroups").then(|| target_bucket_key.to_string()),
                }
            } else {
                let seed = if target_bucket_key == "Ungroups" {
                    Some(DatabaseCellSpec::Null)
                } else {
                    full_buckets
                        .iter()
                        .find(|b| b.key == target_bucket_key)
                        .and_then(|b| b.seed_value.clone())
                };
                match seed {
                    Some(value) => DatabaseRowGroupUpdate::SetCell {
                        column_id: group_by.column_id.clone(),
                        value,
                    },
                    None => DatabaseRowGroupUpdate::None,
                }
            }
        } else {
            DatabaseRowGroupUpdate::None
        };
        if self.is_database_block_write_readonly(block_id) {
            return (None, false);
        }
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
            let ok = page
                .move_database_grouped_card(
                    block_id,
                    &view_id,
                    row_id,
                    &ordered_group_keys,
                    Some(origin_bucket_key),
                    target_bucket_key,
                    &current_target_row_ids,
                    &next_target_row_ids,
                    group_update,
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
        (before_sv, mutated)
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn resolve_grouped_buckets(
        &self,
        block_id: &str,
        db_data: &DatabaseData,
    ) -> Option<(
        String,
        DatabaseGroupBy,
        Vec<database::DatabaseGroupBucket>,
        Vec<database::DatabaseGroupBucket>,
    )> {
        let ui_state = self.flow.database_state.state_for(block_id);
        let view = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| db_data.views.iter().find(|v| v.id == id))
            .or_else(|| db_data.views.first())?;
        let offset_at = self.utc_offset_resolver();
        let (group_by, visible_buckets, full_buckets) = database::resolve_grouped_view_buckets(
            view,
            db_data,
            self.flow.database_state.clock_ms,
            &offset_at,
            &self.page_titles,
        )?;
        Some((view.id.clone(), group_by, visible_buckets, full_buckets))
    }

    pub(super) fn commit_column_resize_drag(
        &mut self,
        block_id: String,
        column_id: String,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let preview = self
            .flow
            .database_state
            .state_for(&block_id)
            .authoring
            .column_resize
            .map(|r| r.preview_width_px as f32);
        let Some(width_px) = preview else {
            return true;
        };
        let snap = self.snapshot.clone();
        let Some(db_data) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &block_id))
        else {
            return true;
        };
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = {
            let Some(page) = self
                .page_id
                .as_deref()
                .and_then(|id| self.state.workspace.page_mut(id))
            else {
                return true;
            };
            let _ = page.stop_capturing();
            let res = database::commit_column_resize(
                page,
                &mut self.flow.database_state,
                &block_id,
                &db_data,
                &column_id,
                width_px,
                now_ms,
            )
            .unwrap_or(false);
            let _ = page.stop_capturing();
            res
        };
        if mutated {
            self.sync_after_database_mutation(before_sv, cx);
        } else {
            cx.notify();
        }
        true
    }

    pub(super) fn commit_progress_scrub_drag(
        &mut self,
        block_id: String,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let preview = self
            .flow
            .database_state
            .authoring_mut(&block_id)
            .progress_preview
            .take();
        if let Some(p) = preview {
            let before_sv = self.page().and_then(|pg| pg.encode_state_vector_v1().ok());
            let mutated = if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
                let ok = page
                    .set_database_cell_value(
                        &block_id,
                        &p.row_id,
                        &p.column_id,
                        DatabaseCellSpec::Integer(p.value),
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
            } else {
                cx.notify();
            }
        }
        true
    }

    pub(super) fn update_calendar_resize_drag(
        &mut self,
        drag: super::DatabaseDragState,
        pos_x: f32,
        pos_y: f32,
        window: &ui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let super::DatabaseDragState::CalendarResize {
            block_id,
            row_id,
            origin_day,
            target_day,
            is_end,
        } = drag
        else {
            return false;
        };
        let next_day = self
            .database_block_local_coords(&block_id, pos_x, pos_y, window)
            .and_then(|(lx, ly)| {
                self.flow
                    .database_authoring_hits(&block_id)
                    .iter()
                    .find_map(|h| match h.kind {
                        blocksuite_editor::database::DatabaseAuthoringHitKind::CalendarDayDropTarget {
                            day_index,
                        } if h.rect.contains(lx, ly) => Some(day_index),
                        _ => None,
                    })
            })
            .unwrap_or(target_day);
        self.database_drag = Some(super::DatabaseDragState::CalendarResize {
            block_id: block_id.clone(),
            row_id: row_id.clone(),
            origin_day,
            target_day: next_day,
            is_end,
        });
        if next_day != target_day {
            self.flow
                .database_state
                .authoring_mut(&block_id)
                .calendar_drag = Some(blocksuite_editor::database::CalendarDragState {
                row_id,
                origin_day,
                target_day: next_day,
            });
            cx.notify();
        }
        true
    }

    pub(super) fn commit_calendar_resize_drag(
        &mut self,
        drag: super::DatabaseDragState,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let super::DatabaseDragState::CalendarResize {
            block_id,
            row_id,
            origin_day,
            target_day,
            is_end,
        } = drag
        else {
            return false;
        };
        self.flow
            .database_state
            .authoring_mut(&block_id)
            .calendar_drag = None;
        if target_day == origin_day {
            cx.notify();
            return true;
        }
        let snap = self.snapshot.clone();
        let Some(db_data) = snap
            .as_deref()
            .and_then(|s| snapshot_database(s, &block_id))
        else {
            return false;
        };
        let ui_state = self.flow.database_state.state_for(&block_id);
        let Some(view) = ui_state
            .active_view_id
            .as_deref()
            .and_then(|id| db_data.views.iter().find(|v| v.id == id))
            .or_else(|| db_data.views.first())
            .cloned()
        else {
            return false;
        };
        let offset_at = self.utc_offset_resolver();
        let before_sv = self.page().and_then(|p| p.encode_state_vector_v1().ok());
        let mutated = self.page_mut().ok().is_some_and(|page| {
            let _ = page.stop_capturing();
            let ok = blocksuite_editor::database::resize_calendar_event_day(
                page, &block_id, &view, &db_data, &row_id, target_day, is_end, &offset_at, now_ms,
            )
            .ok()
            .unwrap_or(false);
            let _ = page.stop_capturing();
            ok
        });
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
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };
    use serde_json::json;

    use super::*;

    #[test]
    fn card_drag_keeps_all_partially_stored_lane_positions_in_both_directions() {
        for descending in [false, true] {
            let mut page = PageDocSession::new("lanes", 5).unwrap();
            page.add_block(
                "p",
                BlockSpec::Page {
                    title: "Lanes".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("n", BlockSpec::Note { xywh: None }, Some("p"), None, 2)
                .unwrap();
            let options =
                ["todo", "doing", "done"].map(|id| json!({"id": id, "value": id, "color": "gray"}));
            page.add_block(
                "db",
                BlockSpec::Database(DatabaseSpec {
                    columns: vec![DatabaseColumnSpec {
                        id: "status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({"options": options}),
                    }],
                    views: vec![DatabaseViewSpec {
                        id: "board".into(),
                        name: "Board".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "groupBy": {"type": "groupBy", "columnId": "status",
                                        "name": "select", "sort": if descending { "desc" } else { "asc" }},
                            "groupProperties": [{"key": "todo", "hide": false, "manuallyCardSort": []}],
                        }),
                    }],
                    ..Default::default()
                }),
                Some("n"),
                None,
                3,
            ).unwrap();
            for (tick, row) in ["a", "b"].into_iter().enumerate() {
                page.add_database_row_with_cells(
                    "db",
                    row,
                    "Card",
                    vec![("status".into(), DatabaseCellSpec::Text("doing".into()))],
                    4 + tick as u64,
                )
                .unwrap();
            }
            let read = |page: &PageDocSession| {
                let snapshot = page.read_page_snapshot().unwrap();
                let BlockContent::Database(db) = &snapshot.block("db").unwrap().content else {
                    panic!("expected a database");
                };
                let (group_by, visible, full) = database::resolve_grouped_view_buckets(
                    &db.views[0],
                    db,
                    0,
                    &|_| 0,
                    &Default::default(),
                )
                .unwrap();
                (manual_group_keys(db, &group_by, &full), visible)
            };
            let display_keys = |buckets: &[database::DatabaseGroupBucket]| {
                buckets
                    .iter()
                    .map(|bucket| bucket.key.clone())
                    .collect::<Vec<_>>()
            };
            let row_ids = |buckets: &[database::DatabaseGroupBucket]| {
                buckets
                    .iter()
                    .find(|lane| lane.key == "doing")
                    .unwrap()
                    .rows
                    .iter()
                    .map(|row| row.row_id.clone())
                    .collect::<Vec<_>>()
            };

            let (manual_keys, before) = read(&page);
            let ascending = ["todo", "Ungroups", "doing", "done"];
            let mut expected = ascending;
            if descending {
                expected.reverse();
            }
            assert_eq!(display_keys(&before), expected);
            assert_eq!(manual_keys, ascending);
            let current = row_ids(&before);
            assert_eq!(current, ["a", "b"]);
            let next = [current[1].clone(), current[0].clone()];
            page.move_database_grouped_card(
                "db",
                "board",
                "a",
                &manual_keys,
                Some("doing"),
                "doing",
                &current,
                &next,
                DatabaseRowGroupUpdate::None,
                6,
            )
            .unwrap()
            .unwrap();
            let (_, after) = read(&page);
            assert_eq!(display_keys(&after), expected);
            assert_eq!(row_ids(&after), next);
        }
    }
}
