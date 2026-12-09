//! Row / card and Kanban lane `…` context menu popovers, single-transaction atomic row mutations,
//! and Calendar event duration resize helpers.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseView, DatabaseViewMode},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use crate::{
    block_flow::{FlowRect, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseFlowState,
    DatabasePrim,
    authoring::resolve_active_view,
    authoring_id::fresh_database_id,
    calendar_edit::{resolve_calendar_date_columns, timestamp_on_day},
    group::UNGROUPS_KEY,
    render::DbRenderCtx,
    resolve_effective_group_by,
};

/// Active row or Kanban card `…` context menu popover state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RowMenuState {
    pub row_id: String,
    pub origin_bucket_key: Option<String>,
    pub move_to_open: bool,
    pub move_to_scroll_y: u32,
}

/// Active Kanban lane header `…` context menu popover state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LaneMenuState {
    pub column_id: String,
    pub bucket_key: String,
}

pub(super) const ROW_MENU_W: f32 = 176.0;
pub(super) const ROW_MENU_ITEM_H: f32 = 30.0;
pub(super) const ROW_MENU_PAD: f32 = 4.0;

pub(super) fn push_menu_item(
    ctx: &DbRenderCtx<'_>,
    menu_rect: FlowRect,
    y: f32,
    label: &str,
    icon: Option<IconPaint>,
    kind: DatabaseAuthoringHitKind,
    is_destructive: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let item_rect = FlowRect::new(
        menu_rect.x + ROW_MENU_PAD,
        y,
        (menu_rect.w - ROW_MENU_PAD * 2.0).max(1.0),
        ROW_MENU_ITEM_H,
    );
    let pointer = ctx.window.mouse_position();
    let danger = is_destructive
        && !ctx.form_factor.is_touch_form_factor()
        && item_rect.contains(pointer.x.into(), pointer.y.into());
    let ink = if danger {
        ctx.theme
            .css_var("--affine-v2-status-error")
            .unwrap_or(ctx.palette.text_primary)
    } else {
        ctx.palette.text_primary
    };
    let inset = if icon.is_some() { 28.0 } else { 8.0 };
    if let Some(icon) = icon {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(item_rect.x + 8.0, item_rect.y + 8.0, 14.0, 14.0),
            icon,
            color: if danger { ink } else { ctx.palette.icon },
        });
    }
    let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
    let (_, layout) = ctx.truncate_text(
        label,
        style,
        (item_rect.w - inset - 8.0).max(1.0),
        ROW_MENU_ITEM_H,
    );
    prims.push(DatabasePrim::Text {
        x: item_rect.x + inset,
        y: item_rect.y,
        layout,
        clip: Some(item_rect),
    });
    hits.push(DatabaseAuthoringHit {
        rect: item_rect,
        kind,
        scrolls_x: false,
    });
}

pub(super) fn render_row_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &RowMenuState,
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    use DatabaseAuthoringHitKind as Hit;
    use ui_tokens::icons;

    let is_kanban = menu.origin_bucket_key.is_some();
    let row_id = || menu.row_id.clone();
    let expand = if is_kanban {
        "Expand Card"
    } else {
        "Expand Row"
    };
    let delete = if is_kanban {
        "Delete Card"
    } else {
        "Delete Row"
    };
    let before = (
        "Insert Before",
        &icons::INSERT_ABOVE,
        Hit::RowMenuInsertAbove { row_id: row_id() },
    );
    let after = (
        "Insert After",
        &icons::INSERT_BELOW,
        Hit::RowMenuInsertBelow { row_id: row_id() },
    );
    let expand = (
        expand,
        &icons::EXPAND_FULL,
        Hit::OpenRowPeek { row_id: row_id() },
    );
    let delete = (
        delete,
        &icons::DELETE,
        Hit::RowMenuDelete { row_id: row_id() },
    );
    let items = if is_kanban {
        [
            expand,
            ("Move To", &icons::ARROW_RIGHT_BIG, Hit::RowMenuOpenMoveTo),
            before,
            after,
            delete,
        ]
    } else {
        [
            expand,
            before,
            after,
            (
                "Duplicate",
                &icons::DUPLICATE,
                Hit::RowMenuDuplicate { row_id: row_id() },
            ),
            delete,
        ]
    };
    let mut y = menu_rect.y + ROW_MENU_PAD;
    for (idx, (label, icon, kind)) in items.into_iter().enumerate() {
        if idx == 4 || (is_kanban && idx == 2) {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(menu_rect.x + 6.0, y + 2.0, menu_rect.w - 12.0, 1.0),
                ctx.palette.border,
            ));
            y += 5.0;
        }
        if matches!(kind, Hit::RowMenuOpenMoveTo) {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(menu_rect.right() - 22.0, y + 8.0, 14.0, 14.0),
                icon: IconPaint::from_def(&icons::ARROW_RIGHT_SMALL),
                color: ctx.palette.icon,
            });
        }
        push_menu_item(
            ctx,
            menu_rect,
            y,
            label,
            Some(IconPaint::from_def(icon)),
            kind,
            idx == 4,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
}

fn resolve_lane_seed_value(
    data: &DatabaseData,
    column_id: &str,
    bucket_key: &str,
) -> Option<DatabaseCellSpec> {
    if bucket_key == UNGROUPS_KEY {
        return None;
    }
    let col = data.columns.iter().find(|c| c.id == column_id)?;
    match col.column_type.as_str() {
        "select" => Some(DatabaseCellSpec::Text(bucket_key.to_string())),
        "multi-select" => Some(DatabaseCellSpec::MultiSelect(vec![bucket_key.to_string()])),
        "checkbox" => Some(DatabaseCellSpec::Bool(bucket_key == "true")),
        _ => None,
    }
}

pub(super) fn measure_lane_menu_size(menu: &LaneMenuState, touch: bool) -> (f32, f32) {
    let rows =
        1.0 + f32::from(u8::from(menu.bucket_key != UNGROUPS_KEY)) + f32::from(u8::from(touch));
    (ROW_MENU_W, ROW_MENU_PAD * 2.0 + rows * ROW_MENU_ITEM_H)
}

pub(super) fn render_lane_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &LaneMenuState,
    menu_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let mut y = menu_rect.y + ROW_MENU_PAD;
    if ctx.form_factor.is_touch_form_factor() {
        push_menu_item(
            ctx,
            menu_rect,
            y,
            "Insert Card",
            Some(IconPaint::from_def(&ui_tokens::icons::PLUS)),
            DatabaseAuthoringHitKind::KanbanLaneMenuAddCard {
                column_id: menu.column_id.clone(),
                bucket_key: menu.bucket_key.clone(),
            },
            false,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
    let Some(group) = resolve_effective_group_by(ctx.view, ctx.data) else {
        return;
    };
    let buckets = super::group_view_rows_with_titles(
        ctx.rows,
        ctx.view,
        &group,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    );
    let rows: Vec<String> = buckets
        .into_iter()
        .find(|b| b.key == menu.bucket_key)
        .into_iter()
        .flat_map(|b| b.rows)
        .map(|r| r.row_id)
        .collect();
    for (label, delete) in [("Ungroup", false), ("Delete Cards", true)] {
        if !delete && menu.bucket_key == UNGROUPS_KEY {
            continue;
        }
        push_menu_item(
            ctx,
            menu_rect,
            y,
            label,
            Some(IconPaint::from_def(if delete {
                &ui_tokens::icons::DELETE
            } else {
                &ui_tokens::icons::GROUPING
            })),
            DatabaseAuthoringHitKind::KanbanLaneCards {
                column_id: menu.column_id.clone(),
                bucket_key: menu.bucket_key.clone(),
                rows: rows.clone(),
                delete,
            },
            delete,
            prims,
            hits,
        );
        y += ROW_MENU_ITEM_H;
    }
}

fn cell_value_to_spec(val: &DatabaseCellValue) -> Option<DatabaseCellSpec> {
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
    let group_col_id = match view.mode {
        DatabaseViewMode::Kanban => resolve_effective_group_by(view, data).map(|g| g.column_id),
        DatabaseViewMode::Table => view.group_by.as_ref().map(|g| g.column_id.clone()),
        _ => None,
    };
    let Some(col_id) = group_col_id else {
        return Vec::new();
    };
    data.cells
        .get(&(source_row_id.to_string(), col_id.clone()))
        .and_then(cell_value_to_spec)
        .map_or_else(Vec::new, |spec| vec![(col_id, spec)])
}

/// Execute `Insert Before`, `Insert After`, `Duplicate`, or `Delete Row` for a database row/card
/// in a single atomic tracked undo transaction.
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
                    move_to_open: false,
                    move_to_scroll_y: 0,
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
                focus_new_row_title(flow_state, block_id, data, new_id);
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
                focus_new_row_title(flow_state, block_id, data, new_id);
            } else {
                flow_state.authoring_mut(block_id).dismiss_popovers();
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::RowMenuDuplicate { row_id } => {
            let new_id = fresh_database_id(page, data, "row");
            let commit = page.duplicate_database_row(block_id, row_id, &new_id, now_ms)?;
            flow_state.authoring_mut(block_id).dismiss_popovers();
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

/// Handle Kanban lane header `…` menu open and actions.
pub(super) fn handle_lane_menu_action(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    kind: &DatabaseAuthoringHitKind,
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
            let seed = resolve_lane_seed_value(data, column_id, bucket_key);
            handle_kanban_add_at_start(
                page,
                flow_state,
                block_id,
                data,
                column_id,
                seed.as_ref(),
                now_ms,
            )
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
    let cell_ms = |col: &str| {
        data.cells
            .get(&(row_id.to_string(), col.to_string()))
            .and_then(DatabaseCellValue::as_i64)
    };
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

/// Append a new Table view to `block_id` in one tracked undo step and activate it, matching
/// `0.27.5` `table/define.ts:44-46` (`columns: []`, real `title` column ID).
pub(super) fn handle_add_view(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    mode: &blocksuite_playground_doc::read::DatabaseViewMode,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let idx = data.views.len() + 1;
    let view_id = fresh_database_id(page, data, "view");
    let title_col_id = data
        .columns
        .iter()
        .find(|c| c.column_type == "title")
        .map_or("title", |c| c.id.as_str());
    use blocksuite_playground_doc::read::DatabaseViewMode;
    let label = match mode {
        DatabaseViewMode::Table => "Table",
        DatabaseViewMode::Kanban => "Kanban",
        DatabaseViewMode::Calendar => "Calendar",
        DatabaseViewMode::Unknown(_) => {
            return Ok(AuthoringActionResult {
                handled: false,
                doc_mutated: false,
            });
        }
    };
    let mut view_json = serde_json::json!({
        "id": view_id,
        "name": format!("{label} {idx}"),
        "mode": mode.as_str(),
        "columns": [],
        "filter": { "type": "group", "op": "and", "conditions": [] },
        "header": { "titleColumn": title_col_id, "iconColumn": "type" },
    });
    if mode.as_str() == "calendar" {
        let dates: Vec<_> = data
            .columns
            .iter()
            .filter(|c| c.column_type == "date")
            .take(2)
            .collect();
        view_json["date"] = serde_json::json!({"startColumnId": dates.first().map(|c| &c.id), "endColumnId": dates.get(1).map(|c| &c.id)});
    } else if mode.as_str() == "kanban" {
        view_json["groupProperties"] = serde_json::json!([]);
        if let Some(col) = data
            .columns
            .iter()
            .find(|c| matches!(c.column_type.as_str(), "select" | "multi-select"))
            .or_else(|| data.columns.first())
        {
            view_json["groupBy"] =
                serde_json::json!({"type":"groupBy", "columnId":col.id,"name":col.column_type});
        }
    }
    let commit = page.add_database_view(block_id, view_json, now_ms)?;
    if commit.is_some() {
        flow_state.set_active_view(block_id, view_id);
        flow_state.authoring_mut(block_id).dismiss_popovers();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

/// Insert a new Kanban card at the top of a lane in one atomic transaction and focus its title
/// cell within the same undo capture window.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_kanban_add_at_start(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    column_id: &str,
    seed_value: Option<&DatabaseCellSpec>,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let row_id = fresh_database_id(page, data, "row");
    let mut initial = Vec::new();
    if let Some(spec) = seed_value {
        initial.push((column_id.to_string(), spec.clone()));
    }
    let first_row = data.rows.first().map(|r| r.row_id.as_str());
    let commit = page.insert_database_row_at_with_cells(
        block_id, &row_id, first_row, "", initial, false, now_ms,
    )?;
    if commit.is_some() {
        focus_new_row_title(flow_state, block_id, data, row_id);
    } else {
        flow_state.authoring_mut(block_id).dismiss_popovers();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

/// Close the popovers of `block_id` and open in-place editing of the empty title of the row
/// `row_id` that was just inserted.
fn focus_new_row_title(
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    row_id: String,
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
        draft: String::new(),
        error: None,
        select_filter: String::new(),
        calendar_day_index: None,
    });
}

/// Record `popover_anchor` when `row_menu` is open for `row_id`.
pub(super) fn maybe_set_row_menu_anchor(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    is_kanban: bool,
    host_rect: FlowRect,
    popover_anchor: &mut Option<super::DatabasePopoverAnchor>,
) {
    if !ctx.mobile_readonly
        && ctx
            .ui_state
            .authoring
            .row_menu
            .as_ref()
            .is_some_and(|m| m.origin_bucket_key.is_some() == is_kanban && m.row_id == row_id)
    {
        *popover_anchor = Some(super::DatabasePopoverAnchor {
            rect: FlowRect::new(
                (host_rect.right() - 28.0).max(host_rect.x),
                host_rect.y + if is_kanban { 4.0 } else { 0.0 },
                24.0,
                if is_kanban { 24.0 } else { host_rect.h },
            ),
            scrolls_x: true,
        });
    }
}

/// Append the desktop `+` add-view trigger right after the view tab strip.
pub(super) fn push_add_view_button(
    axis: super::InlineAxis,
    cursor: f32,
    y: f32,
    tab_h: f32,
    tabs_right: f32,
    icon_color: ui::Hsla,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if cursor + 26.0 > tabs_right {
        return;
    }
    let rect = axis.map_rect(FlowRect::new(cursor, y, 26.0, tab_h));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(rect.x + 6.0, rect.y + (tab_h - 14.0) * 0.5, 14.0, 14.0),
        icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
        color: icon_color,
    });
    authoring_hits.push(DatabaseAuthoringHit {
        rect,
        kind: DatabaseAuthoringHitKind::AddView,
        scrolls_x: false,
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
        let result =
            handle_lane_menu_action(&mut page, &mut flow_state, "db", &data, &ungroup, 1_000)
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
