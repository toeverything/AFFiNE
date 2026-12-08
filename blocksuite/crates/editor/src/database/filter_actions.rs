use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseView},
    session::PageDocSession,
};

use super::{
    authoring::{AuthoringActionResult, DatabaseAuthoringState},
    filter_sort_bar::{
        FilterRuleItem, append_filter_rule_json, filter_op_takes_no_arg,
        normalize_operator_for_column_type, rule_to_condition_json,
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
    let column_id = if draft.column_id.is_empty() {
        data.columns
            .first()
            .map_or("title", |column| column.id.as_str())
    } else {
        &draft.column_id
    };
    let col_type = data
        .columns
        .iter()
        .find(|column| column.id == column_id)
        .map_or("title", |column| column.column_type.as_str());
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
