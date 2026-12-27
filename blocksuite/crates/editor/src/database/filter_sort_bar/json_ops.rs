//! Lossless JSON read/patch helpers for `affine:database` `view.filter` and `view.sort`
//! (`0.27.5` wire format), preserving Web-authored `or` groups, nested sub-groups,
//! multi-select arrays, numeric date timestamps, and `manuallySort` arrays intact.

use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseGroupBy};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::i18n::{self, Key, Locale};

use super::{format_database_date, parse_date_input_ms};

/// One flat filter rule specification (used by tests and draft creation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterRuleItem {
    pub column_id: String,
    pub function: String,
    pub value: String,
}

/// Top-level filter condition chip displayed in the view toolbar, bound to its exact
/// `condition_index` inside `view.filter.conditions` so removing one chip never drops
/// sibling nested groups or alters `view.filter.op`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FilterChipItem {
    pub condition_index: usize,
    pub label: String,
}

/// One parsed sort rule from `view.sort.sortBy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortRuleItem {
    pub column_id: String,
    pub desc: bool,
}

/// Per-column-type `0.27.5` wire filter operators (function names), aligned 1:1 with
/// `blocksuite/affine/data-view/src/core/filter/filter-fn/*.ts`. [`filter_op_label`] gives the
/// label of each.
pub fn operators_for_column_type(col_type: &str) -> &'static [&'static str] {
    match col_type {
        "number" | "progress" => &[
            "equal",
            "notEqual",
            "greatThan",
            "lessThan",
            "greatThanOrEqual",
            "lessThanOrEqual",
            "isEmpty",
            "isNotEmpty",
        ],
        "checkbox" => &["isChecked", "isUnchecked"],
        "date" | "created-time" => &["before", "after", "isEmpty", "isNotEmpty"],
        "select" => &["isOneOf", "isNotOneOf", "isEmpty", "isNotEmpty"],
        "multi-select" => &[
            "containsOneOf",
            "doesNotContainOneOf",
            "containsAll",
            "doesNotContainAll",
            "isEmpty",
            "isNotEmpty",
        ],
        _ => &[
            "is",
            "isNot",
            "contains",
            "doesNoContains",
            "startsWith",
            "endsWith",
            "isEmpty",
            "isNotEmpty",
        ],
    }
}

/// Default operator for a column type in the Filter panel.
pub fn default_operator_for_column_type(col_type: &str) -> &'static str {
    operators_for_column_type(col_type)
        .first()
        .copied()
        .unwrap_or("is")
}

/// Whether `func` takes no value argument (`args: []`).
pub fn filter_op_takes_no_arg(func: &str) -> bool {
    matches!(
        func,
        "isEmpty" | "isNotEmpty" | "isChecked" | "isNotChecked" | "isUnchecked" | "true" | "false"
    )
}

pub fn filter_op_label(func: &str, locale: Locale) -> &'static str {
    let key = match func {
        "equal" => return "=",
        "notEqual" => return "≠",
        "greatThan" | "greaterThan" => return ">",
        "lessThan" => return "<",
        "greatThanOrEqual" | "greaterThanOrEqual" => return "≥",
        "lessThanOrEqual" => return "≤",
        "isNot" => Key::EditorDatabaseFilterOpIsNot,
        "contains" => Key::EditorDatabaseFilterOpContains,
        "doesNotContain" | "doesNoContains" => Key::EditorDatabaseFilterOpDoesNotContain,
        "doesNotContainOneOf" => Key::EditorDatabaseFilterOpDoesNotContainOneOf,
        "startsWith" => Key::EditorDatabaseFilterOpStartsWith,
        "endsWith" => Key::EditorDatabaseFilterOpEndsWith,
        "before" => Key::EditorDatabaseFilterOpBefore,
        "after" => Key::EditorDatabaseFilterOpAfter,
        "isOneOf" => Key::EditorDatabaseFilterOpIsOneOf,
        "isNotOneOf" => Key::EditorDatabaseFilterOpIsNotOneOf,
        "containsOneOf" => Key::EditorDatabaseFilterOpContainsOneOf,
        "containsAll" => Key::EditorDatabaseFilterOpContainsAll,
        "doesNotContainAll" => Key::EditorDatabaseFilterOpDoesNotContainAll,
        "isChecked" | "true" => Key::EditorDatabaseFilterOpIsChecked,
        "isNotChecked" | "isUnchecked" | "false" => Key::EditorDatabaseFilterOpIsUnchecked,
        "isEmpty" => Key::EditorDatabaseFilterOpIsEmpty,
        "isNotEmpty" => Key::EditorDatabaseFilterOpIsNotEmpty,
        _ => Key::EditorDatabaseFilterOpIs,
    };
    key.t(locale)
}

/// Normalize a draft operator to the canonical Web `0.27.5` wire function name for `col_type`.
pub fn normalize_operator_for_column_type(col_type: &str, func: &str, raw_value: &str) -> String {
    let valid = operators_for_column_type(col_type);
    if valid.contains(&func) {
        return func.to_string();
    }
    match col_type {
        "number" | "progress" => match func {
            "is" => "equal",
            "isNot" => "notEqual",
            "greaterThan" => "greatThan",
            "greaterThanOrEqual" => "greatThanOrEqual",
            _ => default_operator_for_column_type(col_type),
        },
        "checkbox" => match func {
            "isUnchecked" | "isNotChecked" | "false" => "isUnchecked",
            "true" => "isChecked",
            _ => {
                let low = raw_value.trim().to_ascii_lowercase();
                if matches!(low.as_str(), "false" | "0" | "no" | "unchecked") {
                    "isUnchecked"
                } else {
                    "isChecked"
                }
            }
        },
        "date" | "created-time" => match func {
            "lessThan" | "lessThanOrEqual" => "before",
            "greatThan" | "greaterThan" | "greatThanOrEqual" | "greaterThanOrEqual" => "after",
            _ => default_operator_for_column_type(col_type),
        },
        "select" => match func {
            "is" | "contains" | "containsOneOf" | "containsAll" => "isOneOf",
            "isNot"
            | "doesNotContain"
            | "doesNoContains"
            | "doesNotContainOneOf"
            | "doesNotContainAll" => "isNotOneOf",
            _ => default_operator_for_column_type(col_type),
        },
        "multi-select" => match func {
            "is" | "contains" | "isOneOf" => "containsOneOf",
            "isNot" | "doesNotContain" | "doesNoContains" | "isNotOneOf" => "doesNotContainOneOf",
            _ => default_operator_for_column_type(col_type),
        },
        _ => match func {
            "equal" => "is",
            "notEqual" => "isNot",
            "doesNotContain" => "doesNoContains",
            _ => default_operator_for_column_type(col_type),
        },
    }
    .to_string()
}

fn format_condition_arg(
    val: &JsonValue,
    col: Option<&DatabaseColumn>,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> String {
    match val {
        JsonValue::String(s) => col
            .filter(|c| matches!(c.column_type.as_str(), "select" | "multi-select"))
            .and_then(|c| {
                c.select_options()
                    .into_iter()
                    .find(|o| o.id == *s || o.value == *s)
                    .map(|o| o.value)
            })
            .unwrap_or_else(|| s.clone()),
        JsonValue::Number(n) => {
            if col.is_some_and(|c| matches!(c.column_type.as_str(), "date" | "created-time"))
                && let Some(ts) = n.as_i64()
            {
                return format_database_date(ts, offset_at_ms(ts))
                    .trim_matches(['\u{2066}', '\u{2069}'])
                    .replace('/', "-");
            }
            n.to_string()
        }
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| format_condition_arg(item, col, offset_at_ms))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

/// Extract display chips for every top-level entry in `view.filter.conditions` (including nested
/// groups) with its exact array index.
pub(super) fn parse_filter_chips(
    filter: Option<&JsonValue>,
    columns: &[DatabaseColumn],
    offset_at_ms: &dyn Fn(i64) -> i32,
    locale: Locale,
) -> Vec<FilterChipItem> {
    filter_conditions(filter)
        .iter()
        .enumerate()
        .map(|(idx, cond)| {
            if cond.get("type").and_then(JsonValue::as_str) == Some("group") {
                let op = cond
                    .get("op")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("and")
                    .to_ascii_uppercase();
                let sub_len = cond
                    .get("conditions")
                    .and_then(JsonValue::as_array)
                    .map_or(0, Vec::len);
                return FilterChipItem {
                    condition_index: idx,
                    label: format!("({op} · {sub_len})"),
                };
            }
            let col_id = cond
                .get("left")
                .and_then(|l| l.get("name"))
                .and_then(JsonValue::as_str)
                .unwrap_or("title");
            let col = columns
                .iter()
                .find(|c| c.id == col_id || (col_id == "title" && c.column_type == "title"));
            let col_name = col.map_or(col_id, |c| c.name.as_str());
            let func = cond
                .get("function")
                .and_then(JsonValue::as_str)
                .unwrap_or("is");
            let op_lbl = filter_op_label(func, locale);
            let arg_text = cond
                .get("args")
                .and_then(JsonValue::as_array)
                .and_then(|a| a.first())
                .and_then(|v| v.get("value"))
                .map(|v| format_condition_arg(v, col, offset_at_ms))
                .unwrap_or_default();
            let label = if filter_op_takes_no_arg(func) {
                i18n::editor_database_filter_chip(locale, &col_name, &op_lbl)
            } else if arg_text.is_empty() {
                i18n::editor_database_filter_chip_empty(locale, &col_name, &op_lbl)
            } else {
                i18n::editor_database_filter_chip_value(locale, &col_name, &op_lbl, &arg_text)
            };
            FilterChipItem {
                condition_index: idx,
                label,
            }
        })
        .collect()
}

pub(super) fn filter_conditions(filter: Option<&JsonValue>) -> &[JsonValue] {
    filter
        .and_then(|value| value.get("conditions"))
        .and_then(JsonValue::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Serialize one `FilterRuleItem` into a Web `0.27.5` `SingleFilter` JSON node with
/// column-typed literal args (`"type": "literal"`).
pub fn rule_to_condition_json(
    rule: &FilterRuleItem,
    columns: &[DatabaseColumn],
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> JsonValue {
    let col = columns.iter().find(|c| c.id == rule.column_id);
    let col_type = col.map_or("rich-text", |c| c.column_type.as_str());
    let func = normalize_operator_for_column_type(col_type, &rule.function, &rule.value);
    let args = if filter_op_takes_no_arg(&func) {
        Vec::new()
    } else {
        let val_json = match col_type {
            "number" | "progress" => rule
                .value
                .trim()
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or_else(|| json!(rule.value), JsonValue::Number),
            "date" | "created-time" => parse_date_input_ms(&rule.value, offset_at_ms)
                .or_else(|| rule.value.trim().parse::<i64>().ok())
                .map_or_else(|| json!(rule.value), |ms| json!(ms)),
            "select" | "multi-select" => {
                let opts = col.map(|c| c.select_options()).unwrap_or_default();
                let ids: Vec<JsonValue> = rule
                    .value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|token| {
                        let id = opts
                            .iter()
                            .find(|o| o.id == token || o.value == token)
                            .map_or_else(|| token.to_string(), |o| o.id.clone());
                        JsonValue::String(id)
                    })
                    .collect();
                JsonValue::Array(ids)
            }
            _ => json!(rule.value),
        };
        vec![json!({ "type": "literal", "value": val_json })]
    };
    json!({
        "type": "filter",
        "left": { "type": "ref", "name": rule.column_id },
        "function": func,
        "args": args,
    })
}

/// Losslessly append a new filter condition to `existing` `view.filter`:
/// - If `existing` is empty or an `"and"` group, appends directly to its `conditions` while
///   preserving every existing condition (nested groups, multi-select arrays, numeric dates) intact.
/// - If `existing` is a non-empty `"or"` group (`A OR B`), wraps `[existing, new_cond]` inside a
///   top-level `"and"` group so Web's `OR` semantics (`(A OR B) AND new_cond`) are preserved
///   without flattening or rewriting `op`.
pub fn append_filter_rule_json(
    existing: Option<&JsonValue>,
    rule: &FilterRuleItem,
    columns: &[DatabaseColumn],
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> JsonValue {
    insert_filter_condition(
        existing,
        rule_to_condition_json(rule, columns, offset_at_ms),
        false,
    )
}

pub(in crate::database) fn insert_filter_condition(
    existing: Option<&JsonValue>,
    new_cond: JsonValue,
    prepend: bool,
) -> JsonValue {
    if let Some(JsonValue::Object(map)) = existing {
        let op = map.get("op").and_then(JsonValue::as_str).unwrap_or("and");
        let existing_conds = map
            .get("conditions")
            .and_then(JsonValue::as_array)
            .cloned()
            .unwrap_or_default();
        if existing_conds.is_empty() {
            let mut next = map.clone();
            next.insert("type".to_string(), json!("group"));
            if !next.contains_key("op") {
                next.insert("op".to_string(), json!("and"));
            }
            next.insert("conditions".to_string(), JsonValue::Array(vec![new_cond]));
            return JsonValue::Object(next);
        }
        if op == "or" {
            let group = JsonValue::Object(map.clone());
            let conditions = if prepend {
                [new_cond, group]
            } else {
                [group, new_cond]
            };
            return json!({
                "type": "group",
                "op": "and",
                "conditions": conditions,
            });
        }
        let mut next = map.clone();
        let mut conds = existing_conds;
        let index = if prepend { 0 } else { conds.len() };
        conds.insert(index, new_cond);
        next.insert("conditions".to_string(), JsonValue::Array(conds));
        return JsonValue::Object(next);
    }
    json!({
        "type": "group",
        "op": "and",
        "conditions": [new_cond],
    })
}

/// Losslessly remove `conditions[condition_index]` from `existing` `view.filter`, preserving
/// `op` (`"and"` / `"or"`), nested sub-groups, and all other fields intact. When removing from a
/// pure `"and"` wrapper leaves a single nested `"group"`, unwraps that inner group so `OR` + add
/// + remove roundtrips byte-for-byte identically.
pub fn remove_filter_condition_json(
    existing: Option<&JsonValue>,
    condition_index: usize,
) -> Option<JsonValue> {
    let JsonValue::Object(map) = existing? else {
        return None;
    };
    let mut conds = map.get("conditions")?.as_array()?.clone();
    if condition_index >= conds.len() {
        return None;
    }
    conds.remove(condition_index);
    if conds.len() == 1
        && map.get("op").and_then(JsonValue::as_str).unwrap_or("and") == "and"
        && map
            .keys()
            .all(|k| matches!(k.as_str(), "type" | "op" | "conditions"))
        && conds[0].get("type").and_then(JsonValue::as_str) == Some("group")
    {
        return conds.into_iter().next();
    }
    let mut next = map.clone();
    next.insert("conditions".to_string(), JsonValue::Array(conds));
    Some(JsonValue::Object(next))
}

/// Remove `conditions[condition_index]` only if it still targets a nested filter `"group"`,
/// guarding concurrent peer updates that may have replaced or removed that index.
pub fn remove_filter_group_json(
    existing: Option<&JsonValue>,
    condition_index: usize,
) -> Option<JsonValue> {
    let target = existing
        .and_then(|v| v.get("conditions"))
        .and_then(JsonValue::as_array)?
        .get(condition_index)?;
    if target.get("type").and_then(JsonValue::as_str) != Some("group") {
        return None;
    }
    remove_filter_condition_json(existing, condition_index)
}

/// Parse sort rules from `view.sort` (`{ sortBy: [{ ref: { name }, desc }] }`).
pub fn parse_sort_rules(sort: Option<&JsonValue>) -> Vec<SortRuleItem> {
    sort_rule_entries(sort)
        .map(|(column_id, desc)| SortRuleItem {
            column_id: column_id.into(),
            desc,
        })
        .collect()
}

pub(super) fn sort_rule_entries(sort: Option<&JsonValue>) -> impl Iterator<Item = (&str, bool)> {
    sort.and_then(|s| s.get("sortBy"))
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let col_id = r.get("ref")?.get("name")?.as_str()?;
            let desc = r.get("desc").and_then(JsonValue::as_bool).unwrap_or(false);
            Some((col_id, desc))
        })
}

fn clone_sort_map_and_array(
    existing: Option<&JsonValue>,
) -> (JsonMap<String, JsonValue>, Vec<JsonValue>) {
    let map = existing
        .and_then(JsonValue::as_object)
        .cloned()
        .unwrap_or_default();
    let arr = map
        .get("sortBy")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    (map, arr)
}

/// Add a column to `view.sort.sortBy` or flip its `desc` flag in place while preserving
/// `manuallySort` and any extra properties on `view.sort` and untouched `sortBy` items.
pub fn upsert_sort_rule_json(existing: Option<&JsonValue>, column_id: &str) -> JsonValue {
    let (mut map, mut arr) = clone_sort_map_and_array(existing);
    if let Some(entry) = arr.iter_mut().find(|item| {
        item.get("ref")
            .and_then(|r| r.get("name"))
            .and_then(JsonValue::as_str)
            == Some(column_id)
    }) {
        if let Some(obj) = entry.as_object_mut() {
            let cur = obj
                .get("desc")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            obj.insert("desc".to_string(), JsonValue::Bool(!cur));
        }
    } else {
        arr.push(json!({
            "ref": { "type": "ref", "name": column_id },
            "desc": false,
        }));
    }
    map.insert("sortBy".to_string(), JsonValue::Array(arr));
    JsonValue::Object(map)
}

/// Replace `sortBy[index].ref.name` with `column_id` while preserving `desc` and other fields.
pub fn set_sort_rule_column_json(
    existing: Option<&JsonValue>,
    index: usize,
    column_id: &str,
) -> Option<JsonValue> {
    let (mut map, mut arr) = clone_sort_map_and_array(existing);
    let obj = arr.get_mut(index)?.as_object_mut()?;
    obj.insert(
        "ref".to_string(),
        json!({ "type": "ref", "name": column_id }),
    );
    map.insert("sortBy".to_string(), JsonValue::Array(arr));
    Some(JsonValue::Object(map))
}

/// Set `sortBy[index].desc` explicitly while preserving `manuallySort` and all other fields.
pub fn set_sort_rule_dir_json(
    existing: Option<&JsonValue>,
    index: usize,
    desc: bool,
) -> Option<JsonValue> {
    let (mut map, mut arr) = clone_sort_map_and_array(existing);
    let obj = arr.get_mut(index)?.as_object_mut()?;
    obj.insert("desc".to_string(), JsonValue::Bool(desc));
    map.insert("sortBy".to_string(), JsonValue::Array(arr));
    Some(JsonValue::Object(map))
}

/// Clear all `sortBy` entries while preserving extra properties such as `manuallySort`.
pub fn clear_sort_rules_json(existing: Option<&JsonValue>) -> JsonValue {
    let (mut map, _) = clone_sort_map_and_array(existing);
    map.insert("sortBy".to_string(), JsonValue::Array(Vec::new()));
    JsonValue::Object(map)
}

/// Append a nested `"and"` filter group seeded with `default_cond`, returning `(filter, index)`.
pub(in crate::database) fn append_filter_group_json(
    existing: Option<&JsonValue>,
    default_cond: JsonValue,
) -> (JsonValue, usize) {
    let new_group = json!({
        "type": "group",
        "op": "and",
        "conditions": [default_cond],
    });
    let next = insert_filter_condition(existing, new_group, false);
    let index = next
        .get("conditions")
        .and_then(JsonValue::as_array)
        .map_or(0, |arr| arr.len().saturating_sub(1));
    (next, index)
}

/// Flip root `conditions[index].op` between `"and"` and `"or"` when that entry is a group.
pub fn toggle_filter_group_op_json(
    existing: Option<&JsonValue>,
    index: usize,
) -> Option<JsonValue> {
    let mut map = existing?.as_object()?.clone();
    let mut conds = map.get("conditions")?.as_array()?.clone();
    let obj = conds.get_mut(index)?.as_object_mut()?;
    if obj.get("type").and_then(JsonValue::as_str) != Some("group") {
        return None;
    }
    let next_op = match obj.get("op").and_then(JsonValue::as_str) {
        Some("or") => "and",
        _ => "or",
    };
    obj.insert("op".to_string(), JsonValue::String(next_op.to_string()));
    map.insert("conditions".to_string(), JsonValue::Array(conds));
    Some(JsonValue::Object(map))
}

/// Append a child condition into root `conditions[index]` when that entry is a group.
pub(in crate::database) fn append_filter_condition_to_group_json(
    existing: Option<&JsonValue>,
    index: usize,
    new_cond: JsonValue,
) -> Option<JsonValue> {
    let mut map = existing?.as_object()?.clone();
    let mut conds = map.get("conditions")?.as_array()?.clone();
    let obj = conds.get_mut(index)?.as_object_mut()?;
    if obj.get("type").and_then(JsonValue::as_str) != Some("group") {
        return None;
    }
    let mut inner = obj
        .get("conditions")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    inner.push(new_cond);
    obj.insert("conditions".to_string(), JsonValue::Array(inner));
    map.insert("conditions".to_string(), JsonValue::Array(conds));
    Some(JsonValue::Object(map))
}

/// Remove `child_index` from root `conditions[index].conditions` when that entry is a group.
pub fn remove_filter_child_from_group_json(
    existing: Option<&JsonValue>,
    index: usize,
    child_index: usize,
) -> Option<JsonValue> {
    let mut map = existing?.as_object()?.clone();
    let mut conds = map.get("conditions")?.as_array()?.clone();
    let obj = conds.get_mut(index)?.as_object_mut()?;
    if obj.get("type").and_then(JsonValue::as_str) != Some("group") {
        return None;
    }
    let mut inner = obj.get("conditions")?.as_array()?.clone();
    if child_index >= inner.len() {
        return None;
    }
    inner.remove(child_index);
    obj.insert("conditions".to_string(), JsonValue::Array(inner));
    map.insert("conditions".to_string(), JsonValue::Array(conds));
    Some(JsonValue::Object(map))
}

/// Remove `sortBy[index]` in place while preserving `manuallySort` and all other fields.
pub fn remove_sort_rule_json(existing: Option<&JsonValue>, index: usize) -> Option<JsonValue> {
    let (mut map, mut arr) = clone_sort_map_and_array(existing);
    if index >= arr.len() {
        return None;
    }
    arr.remove(index);
    map.insert("sortBy".to_string(), JsonValue::Array(arr));
    Some(JsonValue::Object(map))
}

/// Build a `DatabaseGroupBy` struct for a column id (`0.27.5` `group-by/define.ts`).
pub fn build_group_by_for_column(col: &DatabaseColumn) -> DatabaseGroupBy {
    let name = match col.column_type.as_str() {
        "select" => "select",
        "multi-select" => "multi-select",
        "checkbox" => "boolean",
        "number" | "progress" => "number",
        "date" | "created-time" => "date-month",
        _ => "text",
    };
    DatabaseGroupBy {
        kind: "groupBy".to_string(),
        column_id: col.id.clone(),
        name: name.to_string(),
        sort: None,
        hide_empty: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_columns() -> Vec<DatabaseColumn> {
        vec![
            DatabaseColumn {
                id: "c-tags".into(),
                column_type: "multi-select".into(),
                name: "Tags".into(),
                data: json!({
                    "options": [
                        { "id": "opt-a", "value": "Alpha", "color": "var(--affine-tag-blue)" },
                        { "id": "opt-b", "value": "Beta", "color": "var(--affine-tag-green)" },
                    ]
                }),
            },
            DatabaseColumn {
                id: "c-due".into(),
                column_type: "date".into(),
                name: "Due".into(),
                data: json!({}),
            },
            DatabaseColumn {
                id: "c-num".into(),
                column_type: "number".into(),
                name: "Score".into(),
                data: json!({}),
            },
            DatabaseColumn {
                id: "c-done".into(),
                column_type: "checkbox".into(),
                name: "Done".into(),
                data: json!({}),
            },
            DatabaseColumn {
                id: "c-note".into(),
                column_type: "rich-text".into(),
                name: "Note".into(),
                data: json!({}),
            },
        ]
    }

    #[test]
    fn web_0275_operators_and_literal_arg_tags() {
        let cols = test_columns();

        let num_cond = rule_to_condition_json(
            &FilterRuleItem {
                column_id: "c-num".into(),
                function: "is".into(),
                value: "42".into(),
            },
            &cols,
            &|_| 0,
        );
        assert_eq!(num_cond["function"], "equal");
        assert_eq!(num_cond["args"][0]["type"], "literal");
        assert_eq!(num_cond["args"][0]["value"], json!(42.0));

        let cb_cond = rule_to_condition_json(
            &FilterRuleItem {
                column_id: "c-done".into(),
                function: "isNotChecked".into(),
                value: String::new(),
            },
            &cols,
            &|_| 0,
        );
        assert_eq!(cb_cond["function"], "isUnchecked");
        assert!(cb_cond["args"].as_array().unwrap().is_empty());

        let tag_cond = rule_to_condition_json(
            &FilterRuleItem {
                column_id: "c-tags".into(),
                function: "isOneOf".into(),
                value: "Alpha, opt-b".into(),
            },
            &cols,
            &|_| 0,
        );
        assert_eq!(tag_cond["function"], "containsOneOf");
        assert_eq!(tag_cond["args"][0]["type"], "literal");
        assert_eq!(tag_cond["args"][0]["value"], json!(["opt-a", "opt-b"]));

        // Exhaustively verify every `(col_type, operator)` emitted by `operators_for_column_type`
        // + `rule_to_condition_json` belongs to BlockSuite JS `filter-fn/*.ts` for that type.
        let str_ops = "is isNot contains doesNoContains startsWith endsWith isEmpty isNotEmpty";
        let num_ops =
            "equal notEqual greatThan lessThan greatThanOrEqual lessThanOrEqual isEmpty isNotEmpty";
        let multi_ops =
            "containsOneOf doesNotContainOneOf containsAll doesNotContainAll isEmpty isNotEmpty";
        let js_allowed: &[(&str, &str)] = &[
            ("title", str_ops),
            ("rich-text", str_ops),
            ("link", str_ops),
            ("number", num_ops),
            ("progress", num_ops),
            ("checkbox", "isChecked isUnchecked"),
            ("date", "before after isEmpty isNotEmpty"),
            ("created-time", "before after isEmpty isNotEmpty"),
            ("select", "isOneOf isNotOneOf isEmpty isNotEmpty"),
            ("multi-select", multi_ops),
        ];
        for (col_type, allowed_ws) in js_allowed {
            let expected: Vec<&str> = allowed_ws.split_whitespace().collect();
            assert_eq!(
                operators_for_column_type(col_type),
                expected.as_slice(),
                "col_type={col_type} operator table must match locked ordered set (including JS 0.27.5 number/progress 8-op order)"
            );
            let probe_cols = vec![DatabaseColumn {
                id: "c-probe".into(),
                column_type: (*col_type).into(),
                name: "Probe".into(),
                data: json!({}),
            }];
            for op_id in operators_for_column_type(col_type) {
                let cond = rule_to_condition_json(
                    &FilterRuleItem {
                        column_id: "c-probe".into(),
                        function: (*op_id).into(),
                        value: "1".into(),
                    },
                    &probe_cols,
                    &|_| 0,
                );
                let emitted = cond["function"].as_str().unwrap();
                assert_eq!(
                    emitted, *op_id,
                    "col_type={col_type} op={op_id} must round-trip without rewriting"
                );
            }
        }

        // Legacy numeric aliases normalize to canonical 0.27.5 wire names without falling back to "equal".
        for (col_type, input, expected) in [
            ("number", "greatThanOrEqual", "greatThanOrEqual"),
            ("number", "lessThanOrEqual", "lessThanOrEqual"),
            ("number", "greaterThan", "greatThan"),
            ("number", "greaterThanOrEqual", "greatThanOrEqual"),
            ("progress", "greatThanOrEqual", "greatThanOrEqual"),
            ("progress", "lessThanOrEqual", "lessThanOrEqual"),
        ] {
            assert_eq!(
                normalize_operator_for_column_type(col_type, input, "10"),
                expected
            );
        }

        // Operator labels use Sentence case with distinct multi-select labels and
        // grammatical English (correcting the three JS typos "Does no contains" /
        // "Does not contains ...").
        for (op, expected) in [
            ("equal", "="),
            ("notEqual", "≠"),
            ("greatThan", ">"),
            ("lessThan", "<"),
            ("greatThanOrEqual", "≥"),
            ("lessThanOrEqual", "≤"),
            ("isChecked", "Is checked"),
            ("isUnchecked", "Is unchecked"),
            ("doesNoContains", "Does not contain"),
            ("doesNotContainOneOf", "Does not contain one of"),
            ("doesNotContainAll", "Does not contain all"),
            ("containsOneOf", "Contains one of"),
            ("containsAll", "Contains all"),
            ("isEmpty", "Is empty"),
            ("isNotEmpty", "Is not empty"),
        ] {
            assert_eq!(filter_op_label(op, Locale::En), expected, "op={op}");
        }

        let date_cond = rule_to_condition_json(
            &FilterRuleItem {
                column_id: "c-due".into(),
                function: "after".into(),
                value: "2026-11-28".into(),
            },
            &cols,
            &|_| 0,
        );
        assert_eq!(date_cond["function"], "after");
        assert_eq!(date_cond["args"][0]["type"], "literal");
        assert!(date_cond["args"][0]["value"].is_i64());
    }

    #[test]
    fn append_and_remove_filter_preserve_or_groups_nested_groups_multiselect_and_numeric_dates() {
        let cols = test_columns();
        let web_filter = json!({
            "type": "group",
            "op": "or",
            "conditions": [
                {
                    "type": "filter",
                    "left": { "type": "ref", "name": "c-tags" },
                    "function": "isOneOf",
                    "args": [{ "type": "literal", "value": ["opt-a", "opt-b"] }]
                },
                {
                    "type": "group",
                    "op": "and",
                    "conditions": [
                        {
                            "type": "filter",
                            "left": { "type": "ref", "name": "c-due" },
                            "function": "after",
                            "args": [{ "type": "literal", "value": 1_795_824_000_000_i64 }]
                        },
                        {
                            "type": "filter",
                            "left": { "type": "ref", "name": "c-note" },
                            "function": "contains",
                            "args": [{ "type": "literal", "value": "nested" }]
                        }
                    ]
                }
            ]
        });

        let next = append_filter_rule_json(
            Some(&web_filter),
            &FilterRuleItem {
                column_id: "c-due".into(),
                function: "before".into(),
                value: "2026-11-28".into(),
            },
            &cols,
            &|_| 0,
        );
        assert_eq!(next["op"], "and");
        let conds = next["conditions"].as_array().unwrap();
        assert_eq!(conds.len(), 2);
        assert_eq!(conds[0], web_filter);
        assert_eq!(conds[1]["function"], "before");
        assert_eq!(conds[1]["args"][0]["type"], "literal");
        assert!(conds[1]["args"][0]["value"].is_i64());

        let after_rm = remove_filter_condition_json(Some(&next), 1).unwrap();
        assert_eq!(after_rm, web_filter);
    }

    #[test]
    fn sort_mutations_preserve_manually_sort_and_extra_fields() {
        let web_sort = json!({
            "manuallySort": ["r3", "r1", "r2"],
            "sortBy": [
                { "ref": { "type": "ref", "name": "c-due" }, "desc": false }
            ]
        });
        let added = upsert_sort_rule_json(Some(&web_sort), "c-note");
        assert_eq!(added["manuallySort"], json!(["r3", "r1", "r2"]));
        assert_eq!(added["sortBy"].as_array().unwrap().len(), 2);

        let flipped = set_sort_rule_dir_json(Some(&added), 0, true).unwrap();
        assert_eq!(flipped["manuallySort"], json!(["r3", "r1", "r2"]));
        assert_eq!(flipped["sortBy"][0]["desc"], json!(true));

        let removed = remove_sort_rule_json(Some(&flipped), 1).unwrap();
        assert_eq!(removed["manuallySort"], json!(["r3", "r1", "r2"]));
        assert_eq!(removed["sortBy"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn sort_and_filter_group_helpers_table() {
        let sort = json!({
            "manuallySort": ["r1"],
            "sortBy": [{ "ref": { "type": "ref", "name": "title" }, "desc": false }]
        });
        let dir_cases = [(0, true, true), (0, false, false)];
        for (idx, desc, expected) in dir_cases {
            let next = set_sort_rule_dir_json(Some(&sort), idx, desc).unwrap();
            assert_eq!(next["sortBy"][idx]["desc"], json!(expected));
            assert_eq!(next["manuallySort"], json!(["r1"]));
        }
        let col_changed = set_sort_rule_column_json(Some(&sort), 0, "c-due").unwrap();
        assert_eq!(col_changed["sortBy"][0]["ref"]["name"], json!("c-due"));
        assert_eq!(col_changed["sortBy"][0]["desc"], json!(false));

        let cleared = clear_sort_rules_json(Some(&sort));
        assert_eq!(cleared["sortBy"], json!([]));
        assert_eq!(cleared["manuallySort"], json!(["r1"]));

        let default_cond = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "contains",
            "args": []
        });
        let (grouped, g_idx) = append_filter_group_json(None, default_cond.clone());
        assert_eq!(g_idx, 0);
        assert_eq!(grouped["conditions"][0]["op"], json!("and"));

        let or_grouped = toggle_filter_group_op_json(Some(&grouped), 0).unwrap();
        assert_eq!(or_grouped["conditions"][0]["op"], json!("or"));

        let with_child =
            append_filter_condition_to_group_json(Some(&or_grouped), 0, default_cond).unwrap();
        assert_eq!(
            with_child["conditions"][0]["conditions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let trimmed = remove_filter_child_from_group_json(Some(&with_child), 0, 1).unwrap();
        assert_eq!(
            trimmed["conditions"][0]["conditions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
