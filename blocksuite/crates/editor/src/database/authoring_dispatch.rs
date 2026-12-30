//! Pointer-hit dispatcher for `affine:database` authoring interactions.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseViewMode},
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
    calendar_edit::reschedule_calendar_row_to_day,
    cell_editor::is_editable_column_type,
    filter_sort_bar::{build_group_by_for_column, group_by_candidates},
};

/// Dispatch a click on one [`DatabaseAuthoringHit`] and commit any resulting CRDT mutation.
#[allow(clippy::too_many_arguments)]
pub fn handle_authoring_hit(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    hit: &DatabaseAuthoringHit,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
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
        DatabaseAuthoringHitKind::SetViewLayout { mode } => {
            super::view_layout::set_layout(page, flow_state, block_id, data, &view, mode, now_ms)
        }
        DatabaseAuthoringHitKind::ViewMenu(action) => {
            super::view_tabs::handle_view_menu(page, flow_state, block_id, data, action, now_ms)
        }
        DatabaseAuthoringHitKind::ColumnAction(action) => {
            super::column_actions::handle_column_action(
                page, flow_state, block_id, data, &view, action, now_ms,
            )
        }
        DatabaseAuthoringHitKind::AddColumn => super::column_actions::handle_add_or_create_column(
            page, flow_state, block_id, data, &view, None, true, now_ms,
        ),
        DatabaseAuthoringHitKind::CreateProperty { column_type } => {
            super::column_actions::handle_add_or_create_column(
                page,
                flow_state,
                block_id,
                data,
                &view,
                Some(column_type.as_str()),
                false,
                now_ms,
            )
        }
        DatabaseAuthoringHitKind::OpenColumnMenu { column_id } => Ok(
            super::column_actions::open_column_menu(flow_state, block_id, data, column_id),
        ),
        DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu => {
            let auth = flow_state.authoring_mut(block_id);
            auth.number_format_open = false;
            auth.column_submenu_scroll_y = 0.0;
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
        DatabaseAuthoringHitKind::ColumnMenuInsertLeft { column_id }
        | DatabaseAuthoringHitKind::ColumnMenuInsertRight { column_id } => {
            let right = matches!(
                hit.kind,
                DatabaseAuthoringHitKind::ColumnMenuInsertRight { .. }
            );
            super::column_actions::handle_insert_column_relative(
                page, flow_state, block_id, data, &view, column_id, right, now_ms,
            )
        }
        DatabaseAuthoringHitKind::ColumnMenuMoveLeft { column_id }
        | DatabaseAuthoringHitKind::ColumnMenuMoveRight { column_id } => {
            let move_right = matches!(
                hit.kind,
                DatabaseAuthoringHitKind::ColumnMenuMoveRight { .. }
            );
            super::column_actions::handle_move_column_relative(
                page, flow_state, block_id, data, &view, column_id, move_right, now_ms,
            )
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
            let current = data
                .cells
                .get(&(row_id.clone(), column_id.clone()))
                .map(DatabaseCellValue::as_string_list)
                .unwrap_or_default();
            let commit = if is_multi {
                // Align with JS `TagManager.selectTag`: selecting an already-selected tag in
                // multi-select is a no-op (zero CRDT writes; deselection goes through chip `x`
                // or empty-input Backspace).
                if current.iter().any(|id| id == option_id) {
                    return Ok(AuthoringActionResult {
                        handled: true,
                        doc_mutated: false,
                    });
                }
                let commit = page.toggle_database_multi_select_option(
                    block_id, row_id, column_id, option_id, now_ms,
                )?;
                let auth = flow_state.authoring_mut(block_id);
                if let Some(ed) = auth.active_cell.as_mut() {
                    ed.select_filter.clear();
                }
                auth.select_scroll_y = 0.0;
                auth.select_active_index = 0;
                commit
            } else {
                // Align with JS `TagManager.selectTag`: single-select picking the already-selected
                // value writes nothing and closes the popover.
                let commit = if current.first().is_some_and(|id| id == option_id) {
                    None
                } else {
                    page.set_database_cell_value(
                        block_id,
                        row_id,
                        column_id,
                        DatabaseCellSpec::Text(option_id.clone()),
                        now_ms,
                    )?
                };
                flow_state.authoring_mut(block_id).clear_active_cell();
                commit
            };
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: commit.is_some(),
            })
        }
        DatabaseAuthoringHitKind::SelectRemoveTag {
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
                let is_present = data
                    .cells
                    .get(&(row_id.clone(), column_id.clone()))
                    .is_some_and(|v| v.as_string_list().iter().any(|id| id == option_id));
                if is_present {
                    page.toggle_database_multi_select_option(
                        block_id, row_id, column_id, option_id, now_ms,
                    )?
                } else {
                    None
                }
            } else {
                let is_present = data
                    .cells
                    .get(&(row_id.clone(), column_id.clone()))
                    .is_some_and(|v| v.as_string_list().first().is_some_and(|id| id == option_id));
                if is_present {
                    page.set_database_cell_value(
                        block_id,
                        row_id,
                        column_id,
                        DatabaseCellSpec::Null,
                        now_ms,
                    )?
                } else {
                    None
                }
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
                    auth.select_active_index = 0;
                }
            } else {
                auth.clear_active_cell();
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
                auth.option_menu_active_index = None;
                auth.select_scroll_y = 0.0;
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
        } => super::select_popover::delete_option(
            page, flow_state, block_id, column_id, option_id, now_ms,
        ),
        DatabaseAuthoringHitKind::ToolbarToggleGroupBy
        | DatabaseAuthoringHitKind::ToolbarProperties
        | DatabaseAuthoringHitKind::AddView => {
            let panel = match hit.kind {
                DatabaseAuthoringHitKind::ToolbarToggleGroupBy => {
                    if super::resolve_effective_group_by(&view, data).is_some() {
                        ActiveToolbarPanel::GroupSettings
                    } else {
                        ActiveToolbarPanel::GroupBy
                    }
                }
                DatabaseAuthoringHitKind::ToolbarProperties => ActiveToolbarPanel::Properties,
                _ => ActiveToolbarPanel::NewView,
            };
            let renamed = super::view_settings::commit_name(page, flow_state, block_id, now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            let open = auth.toolbar_panel != Some(panel);
            let from_settings = auth.view_menu.as_ref().is_some_and(|menu| menu.settings);
            auth.dismiss_popovers();
            auth.toolbar_panel = open.then_some(panel);
            auth.toolbar_from_settings = open && from_settings;
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: renamed,
            })
        }
        DatabaseAuthoringHitKind::SetAllPropertiesHidden { .. }
        | DatabaseAuthoringHitKind::SetColumnHidden { .. }
        | DatabaseAuthoringHitKind::ReorderProperty { .. } => {
            super::view_settings::handle_properties(page, block_id, data, &view, &hit.kind, now_ms)
        }
        DatabaseAuthoringHitKind::ToolbarSearchInput
        | DatabaseAuthoringHitKind::ToolbarToggleFilter
        | DatabaseAuthoringHitKind::ToolbarAddFilter
        | DatabaseAuthoringHitKind::ToolbarOpenFilterGroup { .. }
        | DatabaseAuthoringHitKind::ToolbarToggleSort
        | DatabaseAuthoringHitKind::ToolbarOpenSortRoot
        | DatabaseAuthoringHitKind::FilterPickColumn { .. }
        | DatabaseAuthoringHitKind::FilterPickGroup
        | DatabaseAuthoringHitKind::FilterPanelBack
        | DatabaseAuthoringHitKind::FilterGroupToggleOp { .. }
        | DatabaseAuthoringHitKind::FilterGroupRemoveChild { .. }
        | DatabaseAuthoringHitKind::FilterGroupStartAddRule { .. }
        | DatabaseAuthoringHitKind::FilterGroupDelete { .. }
        | DatabaseAuthoringHitKind::FilterDraftCycleColumn
        | DatabaseAuthoringHitKind::FilterDraftCycleOp
        | DatabaseAuthoringHitKind::FilterDraftToggleOption { .. }
        | DatabaseAuthoringHitKind::FilterDraftApply
        | DatabaseAuthoringHitKind::ToolbarRemoveFilter { .. }
        | DatabaseAuthoringHitKind::ToolbarAddOrFlipSort { .. }
        | DatabaseAuthoringHitKind::ToolbarSortOpenColumnMenu { .. }
        | DatabaseAuthoringHitKind::ToolbarSortOpenOrderMenu { .. }
        | DatabaseAuthoringHitKind::ToolbarSortSetColumn { .. }
        | DatabaseAuthoringHitKind::ToolbarSortSetOrder { .. }
        | DatabaseAuthoringHitKind::ToolbarSortStartAdd
        | DatabaseAuthoringHitKind::ToolbarClearAllSorts
        | DatabaseAuthoringHitKind::ToolbarClosePanel
        | DatabaseAuthoringHitKind::ToolbarRemoveSort { .. } => {
            super::filter_actions::handle_filter_sort_hit(
                page,
                flow_state,
                block_id,
                data,
                &view,
                &hit.kind,
                offset_at_ms,
                now_ms,
            )
        }
        DatabaseAuthoringHitKind::ToolbarSetGroupBy { column_id } => {
            let current = super::resolve_effective_group_by(&view, data);
            let same_column = column_id
                .as_deref()
                .is_some_and(|cid| current.as_ref().is_some_and(|g| g.column_id == cid));
            let commit = if same_column {
                None
            } else {
                let group_by = match column_id.as_deref() {
                    None => {
                        // `0.27.5` `group-by/setting.ts`: Kanban requires a grouping column and hides Remove Grouping.
                        if view.mode == DatabaseViewMode::Kanban {
                            flow_state.authoring_mut(block_id).dismiss_popovers();
                            return Ok(AuthoringActionResult {
                                handled: true,
                                doc_mutated: false,
                            });
                        }
                        None
                    }
                    Some(cid) => {
                        let Some(col) = group_by_candidates(data, &view).find(|c| c.id == cid)
                        else {
                            flow_state.authoring_mut(block_id).dismiss_popovers();
                            return Ok(AuthoringActionResult {
                                handled: true,
                                doc_mutated: false,
                            });
                        };
                        let mut next = build_group_by_for_column(col);
                        if let Some(prev) = current.as_ref() {
                            next.sort = prev.sort.clone();
                            next.hide_empty = data
                                .columns
                                .iter()
                                .find(|c| c.id == prev.column_id)
                                .map(|prev_col| {
                                    super::filter_sort_bar::effective_hide_empty(prev, prev_col)
                                })
                                .or(prev.hide_empty);
                        }
                        Some(next)
                    }
                };
                page.set_database_view_group_by(block_id, &view.id, group_by, now_ms)?
            };
            let auth = flow_state.authoring_mut(block_id);
            let stay_in_settings = auth.toolbar_from_settings || auth.group_by_from_settings_page;
            let from_settings = auth.toolbar_from_settings;
            auth.dismiss_popovers();
            if stay_in_settings {
                if column_id.is_some() {
                    auth.toolbar_panel = Some(ActiveToolbarPanel::GroupSettings);
                    auth.toolbar_from_settings = from_settings;
                } else if from_settings {
                    super::view_tabs::open_view_settings(flow_state, block_id, &view);
                }
            }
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
        // The host creates the row and opens it in the record peek (`createRowOnDate`).
        DatabaseAuthoringHitKind::KanbanCardDragRegion { .. }
        | DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
        | DatabaseAuthoringHitKind::CalendarAddRowOnDay { .. } => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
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
            &view,
            data,
            column_id,
            seed_value.as_ref(),
            offset_at_ms,
            now_ms,
        ),
        DatabaseAuthoringHitKind::CreateView { mode } => {
            super::view_layout::add_view(page, flow_state, block_id, data, mode, now_ms)
        }
        DatabaseAuthoringHitKind::RowMenuBackFromMoveTo => {
            if let Some(menu) = &mut flow_state.authoring_mut(block_id).row_menu {
                menu.move_to_open = false;
                menu.move_to_scroll_y = 0;
            }
            Ok(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            })
        }
        DatabaseAuthoringHitKind::RowMenuMoveToGroup { .. } => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
        DatabaseAuthoringHitKind::OpenRowMenu { .. }
        | DatabaseAuthoringHitKind::RowMenuOpenMoveTo
        | DatabaseAuthoringHitKind::RowMenuInsertAbove { .. }
        | DatabaseAuthoringHitKind::RowMenuInsertBelow { .. }
        | DatabaseAuthoringHitKind::RowMenuDelete { .. } => super::row_ops::handle_row_menu_action(
            page, flow_state, block_id, data, &hit.kind, now_ms,
        ),
        DatabaseAuthoringHitKind::KanbanLaneMenu { .. }
        | DatabaseAuthoringHitKind::KanbanLaneMenuAddCard { .. }
        | DatabaseAuthoringHitKind::KanbanLaneCards { .. } => {
            super::row_ops::handle_lane_menu_action(
                page,
                flow_state,
                block_id,
                &view,
                data,
                &hit.kind,
                offset_at_ms,
                page_titles,
                now_ms,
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
            page_titles,
            now_ms,
        ),
        DatabaseAuthoringHitKind::EditDatabaseTitle
        | DatabaseAuthoringHitKind::ColumnMenuRenameInput
        | DatabaseAuthoringHitKind::ResizeColumnHandle { .. }
        | DatabaseAuthoringHitKind::TableFillHandle
        | DatabaseAuthoringHitKind::SetProgress { .. }
        | DatabaseAuthoringHitKind::OpenRowPeek { .. }
        | DatabaseAuthoringHitKind::ToolbarNewRecord
        | DatabaseAuthoringHitKind::RowMenuCopyRows
        | DatabaseAuthoringHitKind::RowMenuDeleteRows
        | DatabaseAuthoringHitKind::OpenLinkUrl { .. }
        | DatabaseAuthoringHitKind::CalendarResizeEvent { .. } => Ok(AuthoringActionResult {
            handled: true,
            doc_mutated: false,
        }),
    }
}
