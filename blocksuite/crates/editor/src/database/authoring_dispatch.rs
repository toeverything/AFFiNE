//! Pointer-hit dispatcher for `affine:database` authoring interactions.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use super::{
    DatabaseFlowState,
    authoring::{
        ActiveCellEditor, ActiveToolbarPanel, AuthoringActionResult, CalendarDragState,
        DatabaseAuthoringHit, DatabaseAuthoringHitKind, resolve_active_view,
    },
    authoring_id::fresh_database_id,
    calendar_edit::{create_calendar_row_on_day, reschedule_calendar_row_to_day},
    cell_editor::{is_editable_column_type, progress_from_bar_x},
    column_ops::{insert_column_relative, make_new_column_spec, resolve_visible_columns},
    filter_sort_bar::{
        build_group_by_for_column, default_operator_for_column_type, operators_for_column_type,
        remove_filter_condition_json, remove_sort_rule_json, toggle_sort_rule_dir_json,
        upsert_sort_rule_json,
    },
};

/// Dispatch a click on one [`DatabaseAuthoringHit`] and commit any resulting CRDT mutation.
#[allow(clippy::too_many_arguments)]
pub fn handle_authoring_hit(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    hit: &DatabaseAuthoringHit,
    click_x: f32,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    if flow_state.mobile_readonly {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    }
    if hit.kind == DatabaseAuthoringHitKind::EditDatabaseTitle {
        flow_state.clear_table_focus(block_id);
        let auth = flow_state.authoring_mut(block_id);
        auth.dismiss_popovers();
        auth.title_editing = true;
        return Ok(AuthoringActionResult {
            handled: true,
            doc_mutated: false,
        });
    }
    let Some(view) = resolve_active_view(data, flow_state, block_id).cloned() else {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    };

    match &hit.kind {
        DatabaseAuthoringHitKind::OpenViewMenu { view_id } => Ok(super::view_tabs::open_view_menu(
            flow_state, block_id, data, view_id,
        )),
        DatabaseAuthoringHitKind::ViewMenu(action) => {
            super::view_tabs::handle_view_menu(page, flow_state, block_id, data, action, now_ms)
        }
        DatabaseAuthoringHitKind::ColumnAction(action) => {
            super::column_actions::handle_column_action(
                page, flow_state, block_id, data, &view, action, now_ms,
            )
        }
        DatabaseAuthoringHitKind::AddColumn | DatabaseAuthoringHitKind::CreateProperty { .. } => {
            let column_type = match &hit.kind {
                DatabaseAuthoringHitKind::CreateProperty { column_type } => column_type.as_str(),
                _ => "rich-text",
            };
            let col_id = fresh_database_id(page, data, "col");
            let name = format!("Column {}", data.columns.len() + 1);
            let spec = make_new_column_spec(col_id, name, column_type);
            let commit = page.add_database_column(block_id, Some(&view.id), spec, None, now_ms)?;
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::OpenColumnMenu { column_id } => Ok(
            super::column_actions::open_column_menu(flow_state, block_id, data, column_id),
        ),
        DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu => {
            let auth = flow_state.authoring_mut(block_id);
            auth.number_format_open = false;
            if let Some(menu) = auth.column_menu.as_mut() {
                menu.type_submenu_open = !menu.type_submenu_open;
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuSelectType {
            column_id,
            target_type,
        } => {
            let commit =
                page.change_database_column_type(block_id, column_id, target_type, now_ms)?;
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuInsertLeft { column_id } => {
            let new_id = fresh_database_id(page, data, "col");
            let name = format!("Column {}", data.columns.len() + 1);
            let mutated = insert_column_relative(
                page,
                block_id,
                &view.id,
                &data.columns,
                column_id,
                false,
                new_id,
                name,
                "rich-text",
                now_ms,
            )?;
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: mutated,
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuInsertRight { column_id } => {
            let new_id = fresh_database_id(page, data, "col");
            let name = format!("Column {}", data.columns.len() + 1);
            let mutated = insert_column_relative(
                page,
                block_id,
                &view.id,
                &data.columns,
                column_id,
                true,
                new_id,
                name,
                "rich-text",
                now_ms,
            )?;
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: mutated,
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuMoveLeft { column_id }
        | DatabaseAuthoringHitKind::ColumnMenuMoveRight { column_id } => {
            let move_right = matches!(
                hit.kind,
                DatabaseAuthoringHitKind::ColumnMenuMoveRight { .. }
            );
            let visible = resolve_visible_columns(&view, data);
            let cur_idx = visible.iter().position(|c| c.id == *column_id);
            let mutated = if let Some(idx) = cur_idx {
                let target_idx = if move_right {
                    (idx + 1).min(visible.len().saturating_sub(1))
                } else {
                    let min_idx =
                        usize::from(visible.first().is_some_and(|c| c.col_type == "title"));
                    idx.saturating_sub(1).max(min_idx)
                };
                if target_idx != idx {
                    page.reorder_database_view_column(
                        block_id, &view.id, column_id, target_idx, now_ms,
                    )?
                    .is_some()
                } else {
                    false
                }
            } else {
                false
            };
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: mutated,
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuHide { column_id } => {
            let commit =
                page.set_database_view_column_hidden(block_id, &view.id, column_id, true, now_ms)?;
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::ColumnMenuDelete { column_id } => {
            let commit = page.delete_database_column(block_id, column_id, now_ms)?;
            flow_state.authoring_mut(block_id).column_menu = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::EditCell {
            row_id,
            column_id,
            col_type,
        } => {
            if !is_editable_column_type(col_type) {
                return Ok(AuthoringActionResult {
                    handled: false,
                    doc_mutated: false,
                });
            }
            if col_type == "checkbox" {
                let current = data
                    .cells
                    .get(&(row_id.clone(), column_id.clone()))
                    .and_then(DatabaseCellValue::as_bool)
                    .unwrap_or(false);
                let commit =
                    page.set_database_cell_bool(block_id, row_id, column_id, !current, now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: commit.is_some(),
                });
            }
            let draft = data
                .rows
                .iter()
                .find(|r| r.row_id == *row_id)
                .map(|row| {
                    super::resolve_initial_cell_draft(data, row, column_id, col_type, offset_at_ms)
                })
                .unwrap_or_default();
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.active_cell = Some(ActiveCellEditor {
                row_id: row_id.clone(),
                column_id: column_id.clone(),
                col_type: col_type.clone(),
                draft,
                error: None,
                select_filter: String::new(),
                calendar_day_index: None,
            });
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::SetProgress { row_id, column_id } => {
            let value = progress_from_bar_x(click_x, hit.rect.x, hit.rect.w);
            let commit = page.set_database_cell_value(
                block_id,
                row_id,
                column_id,
                DatabaseCellSpec::Integer(value),
                now_ms,
            )?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::SelectToggleOption {
            row_id,
            column_id,
            option_id,
        } => {
            let is_multi = data
                .columns
                .iter()
                .find(|c| c.id == *column_id)
                .is_some_and(|c| c.column_type == "multi-select");
            let commit = if is_multi {
                page.toggle_database_multi_select_option(
                    block_id, row_id, column_id, option_id, now_ms,
                )?
            } else {
                let current = data
                    .cells
                    .get(&(row_id.clone(), column_id.clone()))
                    .map(DatabaseCellValue::as_string_list)
                    .unwrap_or_default();
                let next_spec = if current.first().is_some_and(|id| id == option_id) {
                    DatabaseCellSpec::Null
                } else {
                    DatabaseCellSpec::Text(option_id.clone())
                };
                let commit =
                    page.set_database_cell_value(block_id, row_id, column_id, next_spec, now_ms)?;
                flow_state.authoring_mut(block_id).active_cell = None;
                commit
            };
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::SelectCreateOption {
            row_id,
            column_id,
            label,
            color,
        } => {
            let opt_id = fresh_database_id(page, data, "opt");
            let is_multi = data
                .columns
                .iter()
                .find(|c| c.id == *column_id)
                .is_some_and(|c| c.column_type == "multi-select");
            let commit = if is_multi {
                page.upsert_database_select_option_and_add_multi(
                    block_id, column_id, &opt_id, label, color, row_id, now_ms,
                )?
            } else {
                page.upsert_database_select_option_and_set_cell(
                    block_id,
                    column_id,
                    &opt_id,
                    label,
                    color,
                    row_id,
                    DatabaseCellSpec::Text(opt_id.clone()),
                    now_ms,
                )?
            };
            let auth = flow_state.authoring_mut(block_id);
            if is_multi {
                if let Some(ed) = auth.active_cell.as_mut() {
                    ed.select_filter.clear();
                    auth.select_scroll_y = 0.0;
                }
            } else {
                auth.active_cell = None;
                auth.select_scroll_y = 0.0;
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::SelectOptionMenu { option_id } => {
            let auth = flow_state.authoring_mut(block_id);
            if let Some(ed) = auth.active_cell.as_mut()
                && let Some(opt) = data
                    .columns
                    .iter()
                    .find(|c| c.id == ed.column_id)
                    .and_then(|c| c.select_options().into_iter().find(|o| o.id == *option_id))
            {
                ed.select_filter = opt.value.clone();
                auth.option_menu = Some(option_id.clone());
                auth.option_menu_name = opt.value;
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::SelectSaveOption { color } => super::select_popover::save_option(
            page,
            flow_state,
            block_id,
            data,
            color.as_deref(),
            now_ms,
        ),
        DatabaseAuthoringHitKind::SelectDeleteOption {
            column_id,
            option_id,
        } => {
            let commit =
                page.delete_database_select_option(block_id, column_id, option_id, now_ms)?;
            super::select_popover::close_option_menu(flow_state, block_id);
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::ToolbarToggleFilter => {
            let first_col = data.columns.first();
            let first_col_id = first_col
                .map(|c| c.id.clone())
                .unwrap_or_else(|| "title".to_string());
            let first_col_type = first_col.map_or("title", |c| c.column_type.as_str());
            let auth = flow_state.authoring_mut(block_id);
            if auth.toolbar_panel == Some(ActiveToolbarPanel::Filter) {
                auth.toolbar_panel = None;
                auth.pending_filter = None;
            } else {
                auth.dismiss_popovers();
                auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
                if auth.filter_draft.column_id.is_empty() {
                    auth.filter_draft.column_id = first_col_id;
                    auth.filter_draft.function =
                        default_operator_for_column_type(first_col_type).to_string();
                }
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::ToolbarToggleSort
        | DatabaseAuthoringHitKind::ToolbarToggleGroupBy
        | DatabaseAuthoringHitKind::ToolbarProperties
        | DatabaseAuthoringHitKind::AddView => {
            let panel = match hit.kind {
                DatabaseAuthoringHitKind::ToolbarToggleSort => ActiveToolbarPanel::Sort,
                DatabaseAuthoringHitKind::ToolbarToggleGroupBy => ActiveToolbarPanel::GroupBy,
                DatabaseAuthoringHitKind::ToolbarProperties => ActiveToolbarPanel::Properties,
                _ => ActiveToolbarPanel::NewView,
            };
            let auth = flow_state.authoring_mut(block_id);
            let open = auth.toolbar_panel != Some(panel);
            auth.dismiss_popovers();
            auth.toolbar_panel = open.then_some(panel);
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::SetColumnHidden { column_id, hidden } => {
            let commit = page
                .set_database_view_column_hidden(block_id, &view.id, column_id, *hidden, now_ms)?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::ReorderProperty {
            column_id,
            to_index,
        } => {
            let commit = page
                .reorder_database_view_column(block_id, &view.id, column_id, *to_index, now_ms)?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::FilterDraftCycleColumn => {
            if !data.columns.is_empty() {
                let auth = flow_state.authoring_mut(block_id);
                let cur = data
                    .columns
                    .iter()
                    .position(|c| c.id == auth.filter_draft.column_id)
                    .unwrap_or(0);
                let next = (cur + 1) % data.columns.len();
                let next_col = &data.columns[next];
                auth.filter_draft.column_id = next_col.id.clone();
                auth.filter_draft.function =
                    default_operator_for_column_type(&next_col.column_type).to_string();
                auth.filter_draft.value.clear();
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::FilterDraftCycleOp => {
            let auth = flow_state.authoring_mut(block_id);
            let col_type = data
                .columns
                .iter()
                .find(|c| c.id == auth.filter_draft.column_id)
                .map_or("title", |c| c.column_type.as_str());
            let ops = operators_for_column_type(col_type);
            let cur = ops
                .iter()
                .position(|(id, _)| *id == auth.filter_draft.function)
                .unwrap_or(0);
            let next = (cur + 1) % ops.len();
            auth.filter_draft.function = ops[next].0.to_string();
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::FilterDraftToggleOption { option_id } => {
            let auth = flow_state.authoring_mut(block_id);
            let mut selected: Vec<String> = auth
                .filter_draft
                .value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if let Some(pos) = selected.iter().position(|id| id == option_id) {
                selected.remove(pos);
            } else {
                selected.push(option_id.clone());
            }
            auth.filter_draft.value = selected.join(", ");
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::FilterDraftApply => super::filter_actions::apply_filter_draft(
            page,
            flow_state.authoring_mut(block_id),
            block_id,
            data,
            &view,
            offset_at_ms,
            now_ms,
        ),
        DatabaseAuthoringHitKind::ToolbarRemoveFilter { index } => {
            if let Some(json) = remove_filter_condition_json(view.filter.as_ref(), *index) {
                let commit =
                    page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: commit.is_some(),
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::ToolbarAddOrFlipSort { column_id } => {
            let json = upsert_sort_rule_json(view.sort.as_ref(), column_id);
            let commit = page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::ToolbarToggleSortDir { index } => {
            if let Some(json) = toggle_sort_rule_dir_json(view.sort.as_ref(), *index) {
                let commit = page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: commit.is_some(),
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::ToolbarRemoveSort { index } => {
            if let Some(json) = remove_sort_rule_json(view.sort.as_ref(), *index) {
                let commit = page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: commit.is_some(),
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id } => {
            let group_by = column_id.as_deref().and_then(|cid| {
                data.columns
                    .iter()
                    .find(|c| c.id == cid)
                    .map(build_group_by_for_column)
            });
            let commit = page.set_database_view_group_by(block_id, &view.id, group_by, now_ms)?;
            flow_state.authoring_mut(block_id).toolbar_panel = None;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::KanbanAddRowInGroup {
            column_id,
            seed_value,
        } => {
            let row_id = fresh_database_id(page, data, "row");
            let mut initial = Vec::new();
            if let Some(spec) = seed_value {
                initial.push((column_id.clone(), spec.clone()));
            }
            let title_col_id = data
                .columns
                .iter()
                .find(|c| c.column_type == "title")
                .map_or_else(|| "title".to_string(), |c| c.id.clone());
            let commit =
                page.add_database_row_capturing_with_cells(block_id, &row_id, "", initial, now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.active_cell = Some(ActiveCellEditor {
                row_id,
                column_id: title_col_id,
                col_type: "title".to_string(),
                draft: String::new(),
                error: None,
                select_filter: String::new(),
                calendar_day_index: None,
            });
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
        | DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. } => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
        DatabaseAuthoringHitKind::CalendarAddRowOnDay { day_index } => {
            let row_id = fresh_database_id(page, data, "row");
            let mutated = create_calendar_row_on_day(
                page,
                block_id,
                &view,
                data,
                &row_id,
                "",
                *day_index,
                offset_at_ms,
                now_ms,
            )?;
            if mutated {
                let title_col_id = data
                    .columns
                    .iter()
                    .find(|c| c.column_type == "title")
                    .map_or_else(|| "title".to_string(), |c| c.id.clone());
                let auth = flow_state.authoring_mut(block_id);
                auth.dismiss_popovers();
                auth.active_cell = Some(ActiveCellEditor {
                    row_id,
                    column_id: title_col_id,
                    col_type: "title".to_string(),
                    draft: String::new(),
                    error: None,
                    select_filter: String::new(),
                    calendar_day_index: Some(*day_index),
                });
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: mutated,
            })
        }
        DatabaseAuthoringHitKind::SwitchView { view_id } => {
            flow_state.set_active_view(block_id, view_id.clone());
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index } => {
            flow_state.authoring_mut(block_id).calendar_resize_end = None;
            flow_state.authoring_mut(block_id).calendar_drag = Some(CalendarDragState {
                row_id: row_id.clone(),
                origin_day: *day_index,
                target_day: *day_index,
            });
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::CalendarDayDropTarget { day_index } => {
            let drag = flow_state.authoring_mut(block_id).calendar_drag.take();
            if let Some(drag) = drag {
                let mutated = reschedule_calendar_row_to_day(
                    page,
                    block_id,
                    &view,
                    data,
                    &drag.row_id,
                    *day_index,
                    offset_at_ms,
                    now_ms,
                )?;
                return Ok(AuthoringActionResult {
                    handled: true,
                    doc_mutated: mutated,
                });
            }
            Ok(AuthoringActionResult {
                handled: false,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::KanbanAddRowAtStart {
            column_id,
            seed_value,
        } => super::row_ops::handle_kanban_add_at_start(
            page,
            flow_state,
            block_id,
            data,
            column_id,
            seed_value.as_ref(),
            now_ms,
        ),
        DatabaseAuthoringHitKind::CreateView { mode } => {
            super::row_ops::handle_add_view(page, flow_state, block_id, data, mode, now_ms)
        }
        DatabaseAuthoringHitKind::OpenRowMenu { .. }
        | DatabaseAuthoringHitKind::RowMenuInsertAbove { .. }
        | DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }
        | DatabaseAuthoringHitKind::RowMenuDuplicate { .. }
        | DatabaseAuthoringHitKind::RowMenuDelete { .. } => super::row_ops::handle_row_menu_action(
            page, flow_state, block_id, data, &hit.kind, now_ms,
        ),
        DatabaseAuthoringHitKind::KanbanLaneMenu { .. }
        | DatabaseAuthoringHitKind::KanbanLaneMenuAddCard { .. }
        | DatabaseAuthoringHitKind::KanbanLaneCards { .. } => {
            super::row_ops::handle_lane_menu_action(
                page, flow_state, block_id, data, &hit.kind, now_ms,
            )
        }
        DatabaseAuthoringHitKind::View(action) => super::view_action::handle_view_action(
            page,
            flow_state,
            block_id,
            data,
            &view,
            action,
            offset_at_ms,
            now_ms,
        ),
        DatabaseAuthoringHitKind::EditDatabaseTitle
        | DatabaseAuthoringHitKind::ColumnMenuRenameInput
        | DatabaseAuthoringHitKind::ResizeColumnHandle { .. }
        | DatabaseAuthoringHitKind::OpenRowPeek { .. }
        | DatabaseAuthoringHitKind::OpenLinkUrl { .. }
        | DatabaseAuthoringHitKind::CalendarResizeEvent { .. } => Ok(AuthoringActionResult {
            handled: true,
            doc_mutated: false,
        }),
    }
}
