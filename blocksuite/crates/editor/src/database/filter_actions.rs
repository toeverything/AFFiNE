use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseView},
    session::PageDocSession,
};

use super::{
    DatabaseFlowState,
    authoring::{
        ActiveToolbarPanel, AuthoringActionResult, DatabaseAuthoringHitKind, DatabaseAuthoringState,
    },
    filter_sort_bar::{
        FilterDraftState, FilterPanelStep, FilterRuleItem, SortPanelStep,
        append_filter_condition_to_group_json, append_filter_group_json, append_filter_rule_json,
        clear_sort_rules_json, default_operator_for_column_type, filter_op_takes_no_arg,
        normalize_operator_for_column_type, operators_for_column_type, parse_sort_rules,
        remove_filter_child_from_group_json, remove_filter_condition_json,
        remove_filter_group_json, remove_sort_rule_json, resolve_view_variables,
        rule_to_condition_json, set_sort_rule_column_json, set_sort_rule_dir_json,
        toggle_filter_group_op_json, upsert_sort_rule_json,
    },
};

pub(super) fn apply_filter_draft(
    page: &mut PageDocSession,
    auth: &mut DatabaseAuthoringState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let draft = &auth.filter_draft;
    let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
    let picked = if draft.column_id.is_empty() {
        vars.first()
    } else {
        vars.iter().find(|var| var.id == draft.column_id)
    };
    let column_id = if draft.column_id.is_empty() {
        picked.map_or("title", |var| var.id.as_str())
    } else {
        &draft.column_id
    };
    let col_type = picked.map_or("title", |var| var.col_type.as_str());
    let operator = normalize_operator_for_column_type(col_type, &draft.function, &draft.value);
    let pending = auth.pending_filter.take();
    auth.toolbar_panel = None;
    auth.toolbar_from_settings = false;
    let mut doc_mutated = false;
    if filter_op_takes_no_arg(&operator) || !draft.value.trim().is_empty() {
        let rule = FilterRuleItem {
            column_id: column_id.to_string(),
            function: draft.function.clone(),
            value: draft.value.clone(),
        };
        let mut filter = view.filter.clone();
        let first = filter
            .as_mut()
            .and_then(|filter| filter.get_mut("conditions"))
            .and_then(serde_json::Value::as_array_mut)
            .and_then(|conditions| conditions.first_mut());
        if let (Some(first), Some(pending)) = (first, pending)
            && *first == pending
        {
            *first = rule_to_condition_json(&rule, &data.columns, offset_at_ms);
        } else {
            filter = Some(append_filter_rule_json(
                view.filter.as_ref(),
                &rule,
                &data.columns,
                offset_at_ms,
            ));
        }
        if filter != view.filter {
            doc_mutated = page
                .set_database_view_filter(block_id, &view.id, filter, now_ms)?
                .is_some();
        }
        auth.filter_draft.value.clear();
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_filter_sort_hit(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    kind: &DatabaseAuthoringHitKind,
    offset_at_ms: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let ok = |doc_mutated| AuthoringActionResult {
        handled: true,
        doc_mutated,
    };
    match kind {
        DatabaseAuthoringHitKind::ToolbarSearchInput => {
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.search_open = true;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarToggleFilter => {
            let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
            let first_col = vars.first();
            let first_col_id = first_col.map_or_else(|| "title".to_string(), |c| c.id.clone());
            let first_col_type = first_col.map_or("title", |c| c.col_type.as_str());
            let renamed = super::view_settings::commit_name(page, flow_state, block_id, now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            let from_settings = auth.view_menu.as_ref().is_some_and(|menu| menu.settings);
            let close = auth.toolbar_panel == Some(ActiveToolbarPanel::Filter) && !from_settings;
            auth.dismiss_popovers();
            if !close {
                auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
                auth.toolbar_from_settings = from_settings;
                auth.filter_step = FilterPanelStep::NewFilter { target_group: None };
                if auth.filter_draft.column_id.is_empty() {
                    auth.filter_draft.column_id = first_col_id;
                    auth.filter_draft.function =
                        default_operator_for_column_type(first_col_type).to_string();
                }
            }
            Ok(ok(renamed))
        }
        DatabaseAuthoringHitKind::ToolbarAddFilter => {
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
            auth.filter_step = FilterPanelStep::NewFilter { target_group: None };
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarOpenFilterGroup { index } => {
            let auth = flow_state.authoring_mut(block_id);
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
            auth.filter_step = FilterPanelStep::GroupEditor { index: *index };
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarToggleSort => {
            let rules = parse_sort_rules(view.sort.as_ref());
            let renamed = super::view_settings::commit_name(page, flow_state, block_id, now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            let from_settings = auth.view_menu.as_ref().is_some_and(|menu| menu.settings);
            let open = auth.toolbar_panel != Some(ActiveToolbarPanel::Sort);
            auth.dismiss_popovers();
            if open {
                auth.toolbar_panel = Some(ActiveToolbarPanel::Sort);
                auth.toolbar_from_settings = from_settings;
                auth.sort_step = if rules.is_empty() && !from_settings {
                    SortPanelStep::AddSort
                } else {
                    SortPanelStep::Root
                };
            }
            Ok(ok(renamed))
        }
        DatabaseAuthoringHitKind::ToolbarOpenSortRoot => {
            let auth = flow_state.authoring_mut(block_id);
            let close = auth.toolbar_panel == Some(ActiveToolbarPanel::Sort)
                && auth.sort_step == SortPanelStep::Root;
            auth.dismiss_popovers();
            if !close {
                auth.toolbar_panel = Some(ActiveToolbarPanel::Sort);
                auth.sort_step = SortPanelStep::Root;
            }
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterPickColumn { column_id } => {
            let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
            let col_type = vars
                .iter()
                .find(|v| v.id == *column_id)
                .map_or("title", |v| v.col_type.as_str());
            let op = default_operator_for_column_type(col_type);
            if let FilterPanelStep::NewFilter {
                target_group: Some(group_idx),
            } = flow_state.state_for(block_id).authoring.filter_step
            {
                let cond = serde_json::json!({
                    "type": "filter",
                    "left": { "type": "ref", "name": column_id },
                    "function": op,
                    "args": [],
                });
                if let Some(json) =
                    append_filter_condition_to_group_json(view.filter.as_ref(), group_idx, cond)
                {
                    let commit =
                        page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?;
                    flow_state.authoring_mut(block_id).filter_step =
                        FilterPanelStep::GroupEditor { index: group_idx };
                    flow_state.authoring_mut(block_id).toolbar_scroll_y = 0.0;
                    return Ok(ok(commit.is_some()));
                }
                return Ok(ok(false));
            }
            let auth = flow_state.authoring_mut(block_id);
            auth.filter_draft = FilterDraftState {
                column_id: column_id.clone(),
                function: op.to_string(),
                value: String::new(),
            };
            auth.filter_step = FilterPanelStep::ConditionDraft;
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterPickGroup => {
            let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
            let first = vars.first();
            let col_id = first.map_or("title", |v| v.id.as_str());
            let col_type = first.map_or("title", |v| v.col_type.as_str());
            let cond = serde_json::json!({
                "type": "filter",
                "left": { "type": "ref", "name": col_id },
                "function": default_operator_for_column_type(col_type),
                "args": [],
            });
            let (json, group_idx) = append_filter_group_json(view.filter.as_ref(), cond);
            let commit = page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
            auth.filter_step = FilterPanelStep::GroupEditor { index: group_idx };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(commit.is_some()))
        }
        DatabaseAuthoringHitKind::FilterPanelBack => {
            let auth = flow_state.authoring_mut(block_id);
            auth.filter_step = match auth.filter_step {
                FilterPanelStep::NewFilter {
                    target_group: Some(index),
                } => FilterPanelStep::GroupEditor { index },
                _ => FilterPanelStep::NewFilter { target_group: None },
            };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterGroupToggleOp { index } => {
            let mutated =
                if let Some(json) = toggle_filter_group_op_json(view.filter.as_ref(), *index) {
                    page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?
                        .is_some()
                } else {
                    false
                };
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::FilterGroupRemoveChild { index, child_index } => {
            let mutated = if let Some(json) =
                remove_filter_child_from_group_json(view.filter.as_ref(), *index, *child_index)
            {
                page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?
                    .is_some()
            } else {
                false
            };
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::FilterGroupStartAddRule { index } => {
            let auth = flow_state.authoring_mut(block_id);
            auth.filter_step = FilterPanelStep::NewFilter {
                target_group: Some(*index),
            };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterGroupDelete { index } => {
            let mutated = if let Some(json) = remove_filter_group_json(view.filter.as_ref(), *index)
            {
                page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?
                    .is_some()
            } else {
                false
            };
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::FilterDraftCycleColumn => {
            let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
            if !vars.is_empty() {
                let auth = flow_state.authoring_mut(block_id);
                let cur = vars
                    .iter()
                    .position(|v| v.id == auth.filter_draft.column_id)
                    .unwrap_or(0);
                let next_col = &vars[(cur + 1) % vars.len()];
                auth.filter_draft.column_id = next_col.id.clone();
                auth.filter_draft.function =
                    default_operator_for_column_type(&next_col.col_type).to_string();
                auth.filter_draft.value.clear();
            }
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterDraftCycleOp => {
            let vars = resolve_view_variables(data, view, crate::i18n::Locale::En);
            let auth = flow_state.authoring_mut(block_id);
            let col_type = vars
                .iter()
                .find(|v| v.id == auth.filter_draft.column_id)
                .map_or("title", |v| v.col_type.as_str());
            let ops = operators_for_column_type(col_type);
            let cur = ops
                .iter()
                .position(|id| *id == auth.filter_draft.function)
                .unwrap_or(0);
            auth.filter_draft.function = ops[(cur + 1) % ops.len()].to_string();
            Ok(ok(false))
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
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::FilterDraftApply => apply_filter_draft(
            page,
            flow_state.authoring_mut(block_id),
            block_id,
            data,
            view,
            offset_at_ms,
            now_ms,
        ),
        DatabaseAuthoringHitKind::ToolbarRemoveFilter { index } => {
            let mutated =
                if let Some(json) = remove_filter_condition_json(view.filter.as_ref(), *index) {
                    page.set_database_view_filter(block_id, &view.id, Some(json), now_ms)?
                        .is_some()
                } else {
                    false
                };
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::ToolbarAddOrFlipSort { column_id } => {
            let json = upsert_sort_rule_json(view.sort.as_ref(), column_id);
            let commit = page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?;
            let auth = flow_state.authoring_mut(block_id);
            auth.sort_step = SortPanelStep::Root;
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(commit.is_some()))
        }
        DatabaseAuthoringHitKind::ToolbarSortOpenColumnMenu { index } => {
            let auth = flow_state.authoring_mut(block_id);
            let target = SortPanelStep::EditColumn { index: *index };
            auth.sort_step = if auth.sort_step == target {
                SortPanelStep::Root
            } else {
                target
            };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarSortOpenOrderMenu { index } => {
            let auth = flow_state.authoring_mut(block_id);
            let target = SortPanelStep::EditOrder { index: *index };
            auth.sort_step = if auth.sort_step == target {
                SortPanelStep::Root
            } else {
                target
            };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarSortSetColumn { index, column_id } => {
            let mutated = if let Some(json) =
                set_sort_rule_column_json(view.sort.as_ref(), *index, column_id)
            {
                page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?
                    .is_some()
            } else {
                false
            };
            let auth = flow_state.authoring_mut(block_id);
            auth.sort_step = SortPanelStep::Root;
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::ToolbarSortSetOrder { index, descending } => {
            let mutated = if let Some(json) =
                set_sort_rule_dir_json(view.sort.as_ref(), *index, *descending)
            {
                page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?
                    .is_some()
            } else {
                false
            };
            let auth = flow_state.authoring_mut(block_id);
            auth.sort_step = SortPanelStep::Root;
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(mutated))
        }
        DatabaseAuthoringHitKind::ToolbarSortStartAdd => {
            let auth = flow_state.authoring_mut(block_id);
            auth.sort_step = if auth.sort_step == SortPanelStep::AddSort {
                SortPanelStep::Root
            } else {
                SortPanelStep::AddSort
            };
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarClearAllSorts => {
            let json = clear_sort_rules_json(view.sort.as_ref());
            let commit = page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?;
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(ok(commit.is_some()))
        }
        DatabaseAuthoringHitKind::ToolbarClosePanel => {
            flow_state.authoring_mut(block_id).dismiss_popovers();
            Ok(ok(false))
        }
        DatabaseAuthoringHitKind::ToolbarRemoveSort { index } => {
            let mutated = if let Some(json) = remove_sort_rule_json(view.sort.as_ref(), *index) {
                page.set_database_view_sort(block_id, &view.id, Some(json), now_ms)?
                    .is_some()
            } else {
                false
            };
            let auth = flow_state.authoring_mut(block_id);
            auth.sort_step = SortPanelStep::Root;
            auth.toolbar_scroll_y = 0.0;
            Ok(ok(mutated))
        }
        _ => Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        }),
    }
}
