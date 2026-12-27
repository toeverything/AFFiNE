//! Calendar date mappings in database view settings.

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseData, DatabaseView, DatabaseViewMode},
    schema::json_to_session_value,
    session::PageDocSession,
};
use serde_json::json;
use y_octo::{Any, SessionValue};

use super::{
    DatabaseViewAction,
    authoring_id::fresh_database_id,
    wire_entries::{database_field, set_view_nested_field},
};

pub(super) fn set_column(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    end: bool,
    action: &DatabaseViewAction,
    now_ms: u64,
) -> DocResult<bool> {
    if view.mode != DatabaseViewMode::Calendar {
        return Ok(false);
    }
    let create = matches!(action, DatabaseViewAction::CreateCalendarDateColumn { .. });
    let column_id = match action {
        DatabaseViewAction::SetCalendarDateColumn { column_id, .. } => column_id.clone(),
        DatabaseViewAction::CreateCalendarDateColumn { .. } => {
            Some(fresh_database_id(page, data, "col"))
        }
        _ => return Ok(false),
    };
    if !create
        && match column_id.as_deref() {
            Some(id) => !data
                .columns
                .iter()
                .any(|col| col.id == id && col.column_type == "date"),
            None => !end,
        }
    {
        return Ok(false);
    }
    let current = view.date.as_ref().and_then(|date| {
        if end {
            date.end_column_id.as_deref()
        } else {
            date.start_column_id.as_deref()
        }
    });
    if current == column_id.as_deref() {
        return Ok(false);
    }
    let key = if end { "endColumnId" } else { "startColumnId" };
    let commit = page.structural_edit(now_ms, |page| {
        if create && let Some(id) = &column_id {
            let name = if end { "End date" } else { "Date" };
            // Calendar uses the date mapping and has no per-view column order.
            let column = json_to_session_value(&json!({
                "id": id,
                "type": "date",
                "name": name,
                "data": {},
            }));
            page.inner_mut()
                .array_push(&database_field(block_id, "prop:columns"), vec![column])?;
        }
        let value = SessionValue::Any(column_id.map_or(Any::Null, Any::String));
        set_view_nested_field(page, block_id, &view.id, "date", key, value)
    })?;
    Ok(commit.is_some())
}
