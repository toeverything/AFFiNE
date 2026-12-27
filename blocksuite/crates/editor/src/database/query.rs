//! Pure Filter and Sort evaluation for `affine:database` views, aligned with
//! `0.27.5` `core/filter/filter-fn/*.ts` and `core/sort/eval.ts`.

use std::borrow::Cow;
use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, RichText,
};
use serde_json::Value as JsonValue;

use super::{
    resolve_rich_text_query,
    sort_key::{parse_active_sort_rules, sort_row_refs_with_rules},
};

/// Precompiled `affine:database` filter tree for zero-allocation row evaluation.
///
/// Compiles the JSON filter tree, resolves column metadata and select options,
/// and parses scalar/date arguments once before scanning rows.
pub(crate) struct CompiledDatabaseFilter<'a> {
    root: CompiledNode<'a>,
}

enum CompiledNode<'a> {
    AlwaysTrue,
    AlwaysFalse,
    And(Box<[CompiledNode<'a>]>),
    Or(Box<[CompiledNode<'a>]>),
    Leaf(CompiledLeaf<'a>),
}

struct CompiledLeaf<'a> {
    col_id: &'a str,
    is_title_col: bool,
    is_created_time_col: bool,
    negate: bool,
    op: CompiledFilterOp<'a>,
}

struct CompiledTextNeedle<'a> {
    raw: &'a str,
    lower: Cow<'a, str>,
    is_ascii: bool,
}

struct CompiledSelectTarget<'a> {
    token: &'a str,
    target_id: &'a str,
    target_label: Option<&'a str>,
    has_comma_space: bool,
}

#[derive(Clone, Copy)]
enum NumCmpOp {
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
}

enum CompiledFilterOp<'a> {
    IsEmpty,
    IsText(CompiledTextNeedle<'a>),
    IsSelect(CompiledSelectTarget<'a>),
    NumCmp(NumCmpOp, f64),
    Contains(CompiledTextNeedle<'a>),
    StartsWith(CompiledTextNeedle<'a>),
    EndsWith(CompiledTextNeedle<'a>),
    IsOneOf(Box<[CompiledSelectTarget<'a>]>),
    SelectSet {
        targets: Box<[CompiledSelectTarget<'a>]>,
        require_all: bool,
    },
    IsChecked,
}

impl<'a> CompiledDatabaseFilter<'a> {
    /// Compile a BlockSuite `FilterGroup` / `Filter` tree against `data` once per view pass.
    pub(crate) fn compile(filter: &'a JsonValue, data: &'a DatabaseData) -> Self {
        Self {
            root: compile_node(filter, data),
        }
    }

    /// Evaluate the compiled filter tree against one database row.
    pub(crate) fn matches(
        &self,
        data: &DatabaseData,
        row: &DatabaseRow,
        page_titles: &BTreeMap<String, String>,
    ) -> bool {
        eval_node(&self.root, data, row, page_titles)
    }
}

impl<'a> CompiledTextNeedle<'a> {
    fn compile(raw: &'a str) -> Self {
        let is_ascii = raw.is_ascii();
        let lower = if is_ascii && !raw.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Borrowed(raw)
        } else {
            Cow::Owned(raw.to_lowercase())
        };
        Self {
            raw,
            lower,
            is_ascii,
        }
    }

    #[inline]
    fn eq_icase(&self, haystack: &str) -> bool {
        if haystack.is_ascii() && self.is_ascii {
            haystack.eq_ignore_ascii_case(self.raw)
        } else {
            haystack.to_lowercase() == self.lower.as_ref()
        }
    }

    #[inline]
    fn contains_icase(&self, haystack: &str) -> bool {
        if haystack.is_ascii() && self.is_ascii {
            contains_ascii_icase(haystack, self.raw)
        } else {
            haystack.to_lowercase().contains(self.lower.as_ref())
        }
    }

    #[inline]
    fn starts_with_icase(&self, haystack: &str) -> bool {
        if haystack.is_ascii() && self.is_ascii {
            haystack
                .as_bytes()
                .get(..self.raw.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(self.raw.as_bytes()))
        } else {
            haystack.to_lowercase().starts_with(self.lower.as_ref())
        }
    }

    #[inline]
    fn ends_with_icase(&self, haystack: &str) -> bool {
        if haystack.is_ascii() && self.is_ascii {
            haystack
                .len()
                .checked_sub(self.raw.len())
                .and_then(|start| haystack.as_bytes().get(start..))
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(self.raw.as_bytes()))
        } else {
            haystack.to_lowercase().ends_with(self.lower.as_ref())
        }
    }
}

#[inline]
fn contains_ascii_icase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

impl<'a> CompiledSelectTarget<'a> {
    fn compile(col_opts: &[(&'a str, &'a str)], token: &'a str) -> Self {
        let opt = col_opts
            .iter()
            .find(|&&(id, value)| id == token || value.eq_ignore_ascii_case(token));
        let target_id = opt.map_or(token, |&(id, _)| id);
        let target_label = opt.map(|&(_, value)| value);
        let has_comma_space = token.contains(", ")
            || target_id.contains(", ")
            || target_label.is_some_and(|lbl| lbl.contains(", "));
        Self {
            token,
            target_id,
            target_label,
            has_comma_space,
        }
    }

    #[inline]
    fn matches_candidate(&self, candidate: &str) -> bool {
        candidate == self.token
            || candidate == self.target_id
            || self
                .target_label
                .is_some_and(|lbl| candidate.eq_ignore_ascii_case(lbl))
    }
}

fn column_select_options(col: Option<&DatabaseColumn>) -> Vec<(&str, &str)> {
    let Some(col) = col.filter(|c| matches!(c.column_type.as_str(), "select" | "multi-select"))
    else {
        return Vec::new();
    };
    let Some(items) = col.data.get("options").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let id = obj.get("id")?.as_str()?;
            let value = obj
                .get("value")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            Some((id, value))
        })
        .collect()
}

fn arg_str_list(arg: Option<&JsonValue>) -> Vec<&str> {
    arg.and_then(JsonValue::as_array)
        .map(|arr| arr.iter().filter_map(JsonValue::as_str).collect())
        .unwrap_or_default()
}

fn arg_as_f64_or_date(arg: Option<&JsonValue>) -> Option<f64> {
    let v = arg?;
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    let s = v.as_str()?.trim();
    if let Ok(n) = s.parse::<f64>()
        && n.is_finite()
    {
        return Some(n);
    }
    super::cell_editor::parse_date_input_ms(s, &|_| 0).map(|ms| ms as f64)
}

fn compile_node<'a>(filter: &'a JsonValue, data: &'a DatabaseData) -> CompiledNode<'a> {
    let Some(obj) = filter.as_object() else {
        return CompiledNode::AlwaysTrue;
    };
    match obj.get("type").and_then(JsonValue::as_str) {
        Some("group") => {
            let Some(conditions) = obj.get("conditions").and_then(JsonValue::as_array) else {
                return CompiledNode::AlwaysTrue;
            };
            let is_or = obj.get("op").and_then(JsonValue::as_str) == Some("or");
            let mut compiled = Vec::with_capacity(conditions.len());
            for cond in conditions {
                let node = compile_node(cond, data);
                if is_or {
                    match node {
                        CompiledNode::AlwaysTrue => return CompiledNode::AlwaysTrue,
                        CompiledNode::AlwaysFalse => {}
                        other => compiled.push(other),
                    }
                } else {
                    match node {
                        CompiledNode::AlwaysFalse => return CompiledNode::AlwaysFalse,
                        CompiledNode::AlwaysTrue => {}
                        other => compiled.push(other),
                    }
                }
            }
            if compiled.is_empty() {
                if is_or {
                    CompiledNode::AlwaysFalse
                } else {
                    CompiledNode::AlwaysTrue
                }
            } else if compiled.len() == 1 {
                compiled
                    .into_iter()
                    .next()
                    .unwrap_or(CompiledNode::AlwaysTrue)
            } else if is_or {
                CompiledNode::Or(compiled.into_boxed_slice())
            } else {
                CompiledNode::And(compiled.into_boxed_slice())
            }
        }
        Some("filter") => compile_single_filter(obj, data),
        _ => CompiledNode::AlwaysTrue,
    }
}

fn compile_single_filter<'a>(
    obj: &'a serde_json::Map<String, JsonValue>,
    data: &'a DatabaseData,
) -> CompiledNode<'a> {
    let Some(col_id) = obj
        .get("left")
        .and_then(|l| l.get("name"))
        .and_then(JsonValue::as_str)
    else {
        return CompiledNode::AlwaysTrue;
    };
    let Some(func) = obj.get("function").and_then(JsonValue::as_str) else {
        return CompiledNode::AlwaysTrue;
    };
    let arg0 = obj
        .get("args")
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|v| v.get("value"));
    let col = data.columns.iter().find(|c| c.id == col_id);
    let is_title_col = col_id == "title" || col.is_some_and(|c| c.column_type == "title");
    let is_created_time_col = col.is_some_and(|c| c.column_type == "created-time");

    let (op, negate) = match func {
        "isEmpty" => (CompiledFilterOp::IsEmpty, false),
        "isNotEmpty" => (CompiledFilterOp::IsEmpty, true),
        "is" | "equal" | "isNot" | "notEqual" => {
            let Some(arg) = arg0 else {
                return CompiledNode::AlwaysTrue;
            };
            let is_not = matches!(func, "isNot" | "notEqual");
            if let Some(s) = arg.as_str() {
                let col_opts = column_select_options(col);
                if !col_opts.is_empty() {
                    (
                        CompiledFilterOp::IsSelect(CompiledSelectTarget::compile(&col_opts, s)),
                        is_not,
                    )
                } else {
                    (
                        CompiledFilterOp::IsText(CompiledTextNeedle::compile(s)),
                        is_not,
                    )
                }
            } else if let Some(n) = arg.as_f64() {
                let cmp = if is_not { NumCmpOp::Ne } else { NumCmpOp::Eq };
                (CompiledFilterOp::NumCmp(cmp, n), false)
            } else if let Some(b) = arg.as_bool() {
                (CompiledFilterOp::IsChecked, b == is_not)
            } else {
                return CompiledNode::AlwaysTrue;
            }
        }
        "contains" | "doesNoContains" | "doesNotContain" => {
            match arg0.and_then(JsonValue::as_str) {
                Some(s) => (
                    CompiledFilterOp::Contains(CompiledTextNeedle::compile(s)),
                    func != "contains",
                ),
                None => return CompiledNode::AlwaysTrue,
            }
        }
        "startsWith" => match arg0.and_then(JsonValue::as_str) {
            Some(s) => (
                CompiledFilterOp::StartsWith(CompiledTextNeedle::compile(s)),
                false,
            ),
            None => return CompiledNode::AlwaysTrue,
        },
        "endsWith" => match arg0.and_then(JsonValue::as_str) {
            Some(s) => (
                CompiledFilterOp::EndsWith(CompiledTextNeedle::compile(s)),
                false,
            ),
            None => return CompiledNode::AlwaysTrue,
        },
        "greatThan" | "greaterThan" | "after" => match arg_as_f64_or_date(arg0) {
            Some(rhs) => (CompiledFilterOp::NumCmp(NumCmpOp::Gt, rhs), false),
            None => return CompiledNode::AlwaysTrue,
        },
        "lessThan" | "before" => match arg_as_f64_or_date(arg0) {
            Some(rhs) => (CompiledFilterOp::NumCmp(NumCmpOp::Lt, rhs), false),
            None => return CompiledNode::AlwaysTrue,
        },
        "greatThanOrEqual" | "greaterThanOrEqual" => match arg_as_f64_or_date(arg0) {
            Some(rhs) => (CompiledFilterOp::NumCmp(NumCmpOp::Ge, rhs), false),
            None => return CompiledNode::AlwaysTrue,
        },
        "lessThanOrEqual" => match arg_as_f64_or_date(arg0) {
            Some(rhs) => (CompiledFilterOp::NumCmp(NumCmpOp::Le, rhs), false),
            None => return CompiledNode::AlwaysTrue,
        },
        "isOneOf"
        | "isNotOneOf"
        | "containsOneOf"
        | "doesNotContainOneOf"
        | "containsAll"
        | "doesNotContainAll" => {
            let raw_targets = arg_str_list(arg0);
            if raw_targets.is_empty() {
                return CompiledNode::AlwaysTrue;
            }
            let col_opts = column_select_options(col);
            let targets: Box<[CompiledSelectTarget<'a>]> = raw_targets
                .into_iter()
                .map(|t| CompiledSelectTarget::compile(&col_opts, t))
                .collect();
            let (op, negate) = match func {
                "isOneOf" => (CompiledFilterOp::IsOneOf(targets), false),
                "isNotOneOf" => (CompiledFilterOp::IsOneOf(targets), true),
                "containsOneOf" | "doesNotContainOneOf" => (
                    CompiledFilterOp::SelectSet {
                        targets,
                        require_all: false,
                    },
                    func == "doesNotContainOneOf",
                ),
                _ => (
                    CompiledFilterOp::SelectSet {
                        targets,
                        require_all: true,
                    },
                    func == "doesNotContainAll",
                ),
            };
            (op, negate)
        }
        "isChecked" | "true" => (CompiledFilterOp::IsChecked, false),
        "isNotChecked" | "isUnchecked" | "false" => (CompiledFilterOp::IsChecked, true),
        _ => return CompiledNode::AlwaysTrue,
    };

    CompiledNode::Leaf(CompiledLeaf {
        col_id,
        is_title_col,
        is_created_time_col,
        negate,
        op,
    })
}

fn eval_node(
    node: &CompiledNode<'_>,
    data: &DatabaseData,
    row: &DatabaseRow,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    match node {
        CompiledNode::AlwaysTrue => true,
        CompiledNode::AlwaysFalse => false,
        CompiledNode::And(children) => children
            .iter()
            .all(|c| eval_node(c, data, row, page_titles)),
        CompiledNode::Or(children) => children
            .iter()
            .any(|c| eval_node(c, data, row, page_titles)),
        CompiledNode::Leaf(leaf) => eval_leaf(leaf, data, row, page_titles),
    }
}

fn eval_leaf(
    leaf: &CompiledLeaf<'_>,
    data: &DatabaseData,
    row: &DatabaseRow,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    let cell = data.cell(&row.row_id, leaf.col_id);
    let matched = match &leaf.op {
        CompiledFilterOp::IsEmpty => {
            if leaf.is_created_time_col {
                row.created_at.is_none() && cell.and_then(DatabaseCellValue::as_i64).is_none()
            } else {
                cell.and_then(DatabaseCellValue::as_f64).is_none()
                    && cell_list_is_empty(cell)
                    && cell_text_is_empty(leaf.is_title_col, row, cell)
            }
        }
        CompiledFilterOp::IsText(needle) => {
            let text = row_cell_query_cow(leaf.is_title_col, row, cell, page_titles);
            needle.eq_icase(&text) || cell_list_any(cell, |item| item == needle.raw)
        }
        CompiledFilterOp::IsSelect(target) => matches_select_targets(
            std::slice::from_ref(target),
            false,
            leaf.is_title_col,
            row,
            cell,
            page_titles,
        ),
        CompiledFilterOp::NumCmp(cmp, rhs) => {
            let lhs = if leaf.is_created_time_col {
                row.created_at
                    .map(|ts| ts as f64)
                    .or_else(|| cell.and_then(DatabaseCellValue::as_f64))
            } else {
                cell.and_then(DatabaseCellValue::as_f64)
            };
            lhs.is_some_and(|lhs| match cmp {
                NumCmpOp::Eq => lhs == *rhs,
                NumCmpOp::Ne => lhs != *rhs,
                NumCmpOp::Gt => lhs > *rhs,
                NumCmpOp::Lt => lhs < *rhs,
                NumCmpOp::Ge => lhs >= *rhs,
                NumCmpOp::Le => lhs <= *rhs,
            })
        }
        CompiledFilterOp::Contains(needle) => {
            let text = row_cell_query_cow(leaf.is_title_col, row, cell, page_titles);
            needle.contains_icase(&text)
        }
        CompiledFilterOp::StartsWith(needle) => {
            let text = row_cell_query_cow(leaf.is_title_col, row, cell, page_titles);
            needle.starts_with_icase(&text)
        }
        CompiledFilterOp::EndsWith(needle) => {
            let text = row_cell_query_cow(leaf.is_title_col, row, cell, page_titles);
            needle.ends_with_icase(&text)
        }
        CompiledFilterOp::IsOneOf(targets) => {
            if cell_list_is_empty(cell) && cell_text_is_empty(leaf.is_title_col, row, cell) {
                false
            } else {
                matches_select_targets(targets, false, leaf.is_title_col, row, cell, page_titles)
            }
        }
        CompiledFilterOp::SelectSet {
            targets,
            require_all,
        } => matches_select_targets(
            targets,
            *require_all,
            leaf.is_title_col,
            row,
            cell,
            page_titles,
        ),
        CompiledFilterOp::IsChecked => cell.and_then(DatabaseCellValue::as_bool).unwrap_or(false),
    };
    matched ^ leaf.negate
}

fn matches_select_targets(
    targets: &[CompiledSelectTarget<'_>],
    require_all: bool,
    is_title_col: bool,
    row: &DatabaseRow,
    cell: Option<&DatabaseCellValue>,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    if !is_title_col
        && let Some(DatabaseCellValue::MultiSelect(items)) = cell
        && items.len() >= 2
    {
        let mut joined: Option<String> = None;
        let mut matches_one = |t: &CompiledSelectTarget<'_>| {
            if items.iter().any(|item| t.matches_candidate(item)) {
                return true;
            }
            if !t.has_comma_space {
                return false;
            }
            let text = joined.get_or_insert_with(|| items.join(", "));
            t.matches_candidate(text)
        };
        return if require_all {
            targets.iter().all(&mut matches_one)
        } else {
            targets.iter().any(&mut matches_one)
        };
    }
    let text = row_cell_query_cow(is_title_col, row, cell, page_titles);
    let matches_one = |t: &CompiledSelectTarget<'_>| {
        t.matches_candidate(&text) || cell_list_any(cell, |c| t.matches_candidate(c))
    };
    if require_all {
        targets.iter().all(matches_one)
    } else {
        targets.iter().any(matches_one)
    }
}

#[cfg(test)]
pub(crate) fn eval_database_filter(
    filter: &JsonValue,
    data: &DatabaseData,
    row: &DatabaseRow,
) -> bool {
    eval_database_filter_with_titles(filter, data, row, &BTreeMap::new())
}

/// Evaluate a BlockSuite `FilterGroup` / `Filter` tree against one database row, expanding
/// `@reference` (`LinkedPage`) chips via `page_titles`.
pub fn eval_database_filter_with_titles(
    filter: &JsonValue,
    data: &DatabaseData,
    row: &DatabaseRow,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    CompiledDatabaseFilter::compile(filter, data).matches(data, row, page_titles)
}

fn cell_list_is_empty(cell: Option<&DatabaseCellValue>) -> bool {
    match cell {
        Some(DatabaseCellValue::MultiSelect(items)) => items.is_empty(),
        Some(DatabaseCellValue::Text(s)) => s.is_empty(),
        Some(DatabaseCellValue::Json(JsonValue::Array(items))) => {
            !items.iter().any(JsonValue::is_string)
        }
        _ => true,
    }
}

fn cell_list_any(cell: Option<&DatabaseCellValue>, mut pred: impl FnMut(&str) -> bool) -> bool {
    match cell {
        Some(DatabaseCellValue::MultiSelect(items)) => items.iter().any(|s| pred(s)),
        Some(DatabaseCellValue::Text(s)) if !s.is_empty() => pred(s),
        Some(DatabaseCellValue::Json(JsonValue::Array(items))) => {
            items.iter().filter_map(JsonValue::as_str).any(pred)
        }
        _ => false,
    }
}

fn format_has_page_reference(format: Option<&BTreeMap<String, y_octo::Any>>) -> bool {
    format.and_then(|f| f.get("reference")).is_some_and(|r| {
        matches!(
            r,
            y_octo::Any::Object(m)
                if matches!(m.get("pageId"), Some(y_octo::Any::String(_)))
        )
    })
}

fn rich_text_query_is_empty(rt: &RichText) -> bool {
    if rt.delta.is_empty() {
        return rt.plain.is_empty();
    }
    for op in &rt.delta {
        if let y_octo::TextDeltaOp::Insert { insert, format } = op {
            if format_has_page_reference(format.as_ref()) {
                return false;
            }
            if let y_octo::TextInsert::Text(s) = insert
                && !s.is_empty()
            {
                return false;
            }
        }
    }
    rt.plain.is_empty()
}

fn resolve_rich_text_query_cow<'r>(
    rt: &'r RichText,
    page_titles: &BTreeMap<String, String>,
) -> Cow<'r, str> {
    if rt.delta.is_empty() {
        return Cow::Borrowed(rt.plain.as_str());
    }
    if let [
        y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(s),
            format,
        },
    ] = rt.delta.as_slice()
        && !format_has_page_reference(format.as_ref())
    {
        return if s.is_empty() {
            Cow::Borrowed(rt.plain.as_str())
        } else {
            Cow::Borrowed(s.as_str())
        };
    }
    Cow::Owned(resolve_rich_text_query(rt, page_titles))
}

fn cell_text_is_empty(
    is_title_col: bool,
    row: &DatabaseRow,
    cell: Option<&DatabaseCellValue>,
) -> bool {
    if is_title_col {
        return rich_text_query_is_empty(&row.title);
    }
    match cell {
        Some(DatabaseCellValue::Text(s)) => s.is_empty(),
        Some(DatabaseCellValue::RichText(rt)) => rich_text_query_is_empty(rt),
        Some(
            DatabaseCellValue::Bool(_)
            | DatabaseCellValue::Integer(_)
            | DatabaseCellValue::Number(_),
        ) => false,
        Some(DatabaseCellValue::MultiSelect(items)) => match items.as_slice() {
            [] => true,
            [only] => only.is_empty(),
            _ => false,
        },
        _ => true,
    }
}

fn cell_value_query_cow<'r>(
    cell: Option<&'r DatabaseCellValue>,
    page_titles: &BTreeMap<String, String>,
) -> Cow<'r, str> {
    match cell {
        Some(DatabaseCellValue::Text(s)) => Cow::Borrowed(s.as_str()),
        Some(DatabaseCellValue::RichText(rt)) => resolve_rich_text_query_cow(rt, page_titles),
        Some(DatabaseCellValue::Bool(true)) => Cow::Borrowed("true"),
        Some(DatabaseCellValue::Bool(false)) => Cow::Borrowed("false"),
        Some(DatabaseCellValue::Integer(n)) => Cow::Owned(n.to_string()),
        Some(DatabaseCellValue::Number(n)) => Cow::Owned(n.to_string()),
        Some(DatabaseCellValue::MultiSelect(items)) => match items.as_slice() {
            [] => Cow::Borrowed(""),
            [only] => Cow::Borrowed(only.as_str()),
            _ => Cow::Owned(items.join(", ")),
        },
        _ => Cow::Borrowed(""),
    }
}

fn row_cell_query_cow<'r>(
    is_title_col: bool,
    row: &'r DatabaseRow,
    cell: Option<&'r DatabaseCellValue>,
    page_titles: &BTreeMap<String, String>,
) -> Cow<'r, str> {
    if is_title_col {
        resolve_rich_text_query_cow(&row.title, page_titles)
    } else {
        cell_value_query_cow(cell, page_titles)
    }
}

#[cfg(test)]
pub(crate) fn sort_database_rows(
    rows: &[DatabaseRow],
    sort: Option<&JsonValue>,
    data: &DatabaseData,
) -> Vec<DatabaseRow> {
    sort_database_rows_with_titles(rows, sort, data, &BTreeMap::new())
}

/// Sort filtered database rows expanding `@reference` (`LinkedPage`) chips via `page_titles`.
pub fn sort_database_rows_with_titles(
    rows: &[DatabaseRow],
    sort: Option<&JsonValue>,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
) -> Vec<DatabaseRow> {
    let rules = parse_active_sort_rules(sort);
    if rows.len() < 2 || rules.is_empty() {
        return rows.to_vec();
    }
    let refs: Vec<&DatabaseRow> = rows.iter().collect();
    sort_row_refs_with_rules(&refs, &rules, data, page_titles)
}

pub(super) fn row_cell_text_with_titles(
    data: &DatabaseData,
    row: &DatabaseRow,
    col_id: &str,
    page_titles: &BTreeMap<String, String>,
) -> String {
    if col_id == "title"
        || data
            .columns
            .iter()
            .find(|c| c.id == col_id)
            .is_some_and(|c| c.column_type == "title")
    {
        return resolve_rich_text_query(&row.title, page_titles);
    }
    cell_value_query_cow(data.cell(&row.row_id, col_id), page_titles).into_owned()
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;
    use crate::database::sort_key::compare_sort_string;
    use blocksuite_playground_doc::read::{DatabaseColumn, RichText};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn database_filter_0275_wire_functions_table_driven() {
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r1".into(), "col-num".into()),
            DatabaseCellValue::Number(100.0),
        );
        cells.insert(
            ("r1".into(), "col-str".into()),
            DatabaseCellValue::Text("Native Database".into()),
        );
        cells.insert(
            ("r1".into(), "col-tag".into()),
            DatabaseCellValue::Text("opt-doing".into()),
        );
        cells.insert(
            ("r1".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["t-mobile".into(), "t-ui".into()]),
        );
        cells.insert(
            ("r1".into(), "col-done".into()),
            DatabaseCellValue::Bool(true),
        );
        cells.insert(
            ("r1".into(), "col-date".into()),
            DatabaseCellValue::Number(1_773_000_000_000.0),
        );
        cells.insert(
            ("r1".into(), "col-unicode".into()),
            DatabaseCellValue::Text("École".into()),
        );
        cells.insert(
            ("r1".into(), "col-tiny".into()),
            DatabaseCellValue::Number(0.0000000005),
        );

        let rt = |s: &str| RichText {
            plain: s.into(),
            delta: vec![],
        };
        let r1 = DatabaseRow {
            row_id: "r1".into(),
            title: rt("Row 1"),
            created_at: Some(1_773_000_000_000),
        };
        let r_empty = DatabaseRow {
            row_id: "r-empty".into(),
            title: rt("Empty"),
            created_at: None,
        };
        let data = DatabaseData {
            title: rt("Tasks"),
            columns: vec![
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Budget".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-str".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tag".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-date".into(),
                    column_type: "date".into(),
                    name: "Due".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-created".into(),
                    column_type: "created-time".into(),
                    name: "Created Time".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows: vec![r1.clone(), r_empty.clone()],
        };

        let rule = |col: &str, func: &str, arg: Option<JsonValue>| {
            let args = arg
                .map(|v| vec![json!({"type": "constant", "value": v})])
                .unwrap_or_default();
            json!({
                "type": "filter",
                "function": func,
                "left": {"type": "ref", "name": col},
                "args": args
            })
        };

        let cases: Vec<(&str, JsonValue, bool, bool)> = vec![
            (
                "greatThan true",
                rule("col-num", "greatThan", Some(json!(50))),
                true,
                false,
            ),
            (
                "greatThan false",
                rule("col-num", "greatThan", Some(json!(100))),
                false,
                false,
            ),
            (
                "greatThanOrEqual",
                rule("col-num", "greatThanOrEqual", Some(json!(100))),
                true,
                false,
            ),
            (
                "lessThanOrEqual",
                rule("col-num", "lessThanOrEqual", Some(json!(100))),
                true,
                false,
            ),
            (
                "equal num",
                rule("col-num", "equal", Some(json!(100))),
                true,
                false,
            ),
            (
                "notEqual num",
                rule("col-num", "notEqual", Some(json!(99))),
                true,
                false,
            ),
            (
                "doesNoContains",
                rule("col-str", "doesNoContains", Some(json!("kanban"))),
                true,
                true,
            ),
            (
                "doesNoContains miss",
                rule("col-str", "doesNoContains", Some(json!("DATA"))),
                false,
                true,
            ),
            (
                "startsWith",
                rule("col-str", "startsWith", Some(json!("native"))),
                true,
                false,
            ),
            (
                "endsWith",
                rule("col-str", "endsWith", Some(json!("BASE"))),
                true,
                false,
            ),
            (
                "isOneOf match",
                rule("col-tag", "isOneOf", Some(json!(["opt-todo", "opt-doing"]))),
                true,
                false,
            ),
            (
                "isOneOf empty arg",
                rule("col-tag", "isOneOf", Some(json!([]))),
                true,
                true,
            ),
            (
                "isNotOneOf",
                rule("col-tag", "isNotOneOf", Some(json!(["opt-todo"]))),
                true,
                true,
            ),
            (
                "isNotOneOf excluded",
                rule("col-tag", "isNotOneOf", Some(json!(["opt-doing"]))),
                false,
                true,
            ),
            (
                "containsOneOf",
                rule("col-tags", "containsOneOf", Some(json!(["t-ui", "t-core"]))),
                true,
                false,
            ),
            (
                "doesNotContainOneOf",
                rule("col-tags", "doesNotContainOneOf", Some(json!(["t-core"]))),
                true,
                true,
            ),
            (
                "containsAll hit",
                rule("col-tags", "containsAll", Some(json!(["t-mobile", "t-ui"]))),
                true,
                false,
            ),
            (
                "containsAll miss",
                rule(
                    "col-tags",
                    "containsAll",
                    Some(json!(["t-mobile", "t-core"])),
                ),
                false,
                false,
            ),
            (
                "doesNotContainAll",
                rule(
                    "col-tags",
                    "doesNotContainAll",
                    Some(json!(["t-mobile", "t-core"])),
                ),
                true,
                true,
            ),
            (
                "isChecked",
                rule("col-done", "isChecked", None),
                true,
                false,
            ),
            (
                "isUnchecked",
                rule("col-done", "isUnchecked", None),
                false,
                true,
            ),
            (
                "isNot bool",
                rule("col-done", "isNot", Some(json!(false))),
                true,
                false,
            ),
            (
                "before date",
                rule("col-date", "before", Some(json!(1_774_000_000_000_i64))),
                true,
                false,
            ),
            (
                "after date",
                rule("col-date", "after", Some(json!(1_772_000_000_000_i64))),
                true,
                false,
            ),
            (
                "before created-time",
                rule("col-created", "before", Some(json!(1_774_000_000_000_i64))),
                true,
                false,
            ),
            (
                "after created-time",
                rule("col-created", "after", Some(json!(1_772_000_000_000_i64))),
                true,
                false,
            ),
            (
                "isEmpty created-time",
                rule("col-created", "isEmpty", None),
                false,
                true,
            ),
            (
                "isNotEmpty created-time",
                rule("col-created", "isNotEmpty", None),
                true,
                false,
            ),
            (
                "unicode is case-insensitive",
                rule("col-unicode", "is", Some(json!("école"))),
                true,
                false,
            ),
            (
                "unicode isNot case-insensitive",
                rule("col-unicode", "isNot", Some(json!("école"))),
                false,
                true,
            ),
            (
                "exact f64 equal rejects 5e-10 vs 0.0",
                rule("col-tiny", "equal", Some(json!(0.0))),
                false,
                false,
            ),
            (
                "exact f64 notEqual accepts 5e-10 vs 0.0 and rejects empty",
                rule("col-tiny", "notEqual", Some(json!(0.0))),
                true,
                false,
            ),
        ];

        for (label, filter, exp_r1, exp_empty) in cases {
            assert_eq!(
                eval_database_filter(&filter, &data, &r1),
                exp_r1,
                "r1 failed for {label}"
            );
            assert_eq!(
                eval_database_filter(&filter, &data, &r_empty),
                exp_empty,
                "r_empty failed for {label}"
            );
        }

        // Empty `or` group returns `false`, empty `and` group returns `true`.
        let empty_or = json!({"type": "group", "op": "or", "conditions": []});
        let empty_and = json!({"type": "group", "op": "and", "conditions": []});
        let nested_empty_or = json!({
            "type": "group",
            "op": "and",
            "conditions": [
                rule("col-num", "equal", Some(json!(100))),
                empty_or
            ]
        });
        assert!(!eval_database_filter(&empty_or, &data, &r1));
        assert!(eval_database_filter(&empty_and, &data, &r1));
        assert!(!eval_database_filter(&nested_empty_or, &data, &r1));
    }

    #[test]
    fn database_sort_0275_sort_by_and_eval_comparators() {
        let rt = |s: &str| RichText {
            plain: s.into(),
            delta: vec![],
        };
        let rows: Vec<DatabaseRow> = [
            ("r-alpha", "Alpha"),
            ("r-bravo", "Bravo"),
            ("r-charlie", "Charlie"),
            ("r-delta", "Delta"),
            ("r-echo", "Echo"),
            ("r-foxtrot", "Foxtrot"),
        ]
        .into_iter()
        .map(|(id, title)| DatabaseRow {
            row_id: id.into(),
            title: rt(title),
            created_at: None,
        })
        .collect();

        let mut cells = BTreeMap::new();
        // Number: Alpha=10, Bravo=empty, Charlie=50, Delta=20, Echo=empty, Foxtrot=5
        cells.insert(
            ("r-alpha".into(), "col-num".into()),
            DatabaseCellValue::Number(10.0),
        );
        cells.insert(
            ("r-charlie".into(), "col-num".into()),
            DatabaseCellValue::Number(50.0),
        );
        cells.insert(
            ("r-delta".into(), "col-num".into()),
            DatabaseCellValue::Number(20.0),
        );
        cells.insert(
            ("r-foxtrot".into(), "col-num".into()),
            DatabaseCellValue::Number(5.0),
        );

        // Rich-text: ["banana", "Apple", "", "cherry", "10.b", "2.a"]
        for (id, text) in [
            ("r-alpha", "banana"),
            ("r-bravo", "Apple"),
            ("r-charlie", ""),
            ("r-delta", "cherry"),
            ("r-echo", "10.b"),
            ("r-foxtrot", "2.a"),
        ] {
            cells.insert(
                (id.into(), "col-str".into()),
                DatabaseCellValue::Text(text.into()),
            );
        }

        // Select options order: [opt-todo (Todo), opt-doing (In Progress), opt-done (Done)]
        for (id, opt) in [
            ("r-alpha", "opt-done"),
            ("r-bravo", "opt-todo"),
            ("r-delta", "opt-doing"),
            ("r-foxtrot", "opt-todo"),
        ] {
            cells.insert(
                (id.into(), "col-status".into()),
                DatabaseCellValue::Text(opt.into()),
            );
        }

        let data = DatabaseData {
            title: rt("Sort Test"),
            columns: vec![
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-str".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-gray)"},
                            {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"},
                            {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                        ]
                    }),
                },
            ],
            views: vec![],
            cells,
            rows: rows.clone(),
        };

        let ids_of = |sorted: Vec<DatabaseRow>| -> Vec<String> {
            sorted.into_iter().map(|r| r.title.plain).collect()
        };

        // (a) Number desc: 50, 20, 10, 5, empty (Bravo, Echo) ALWAYS last.
        let sort_num_desc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-num"}, "desc": true}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_num_desc), &data)),
            vec!["Charlie", "Delta", "Alpha", "Foxtrot", "Bravo", "Echo"]
        );

        // (b) Rich-text asc: ["2.a", "10.b", "Apple", "banana", "cherry", ""]
        let sort_str_asc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-str"}, "desc": false}]
        });
        let sorted_str: Vec<String> = sort_database_rows(&rows, Some(&sort_str_asc), &data)
            .iter()
            .map(|r| {
                row_cell_text_with_titles(&data, r, "col-str", &std::collections::BTreeMap::new())
            })
            .collect();
        assert_eq!(
            sorted_str,
            vec!["2.a", "10.b", "Apple", "banana", "cherry", ""]
        );

        // (c) Select asc & desc by options order [Todo, In Progress, Done], empty always last.
        let sort_sel_asc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-status"}, "desc": false}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_sel_asc), &data)),
            vec!["Bravo", "Foxtrot", "Delta", "Alpha", "Charlie", "Echo"]
        );
        let sort_sel_desc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-status"}, "desc": true}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_sel_desc), &data)),
            vec!["Alpha", "Delta", "Bravo", "Foxtrot", "Charlie", "Echo"]
        );

        // (d) `0.27.5` `eval.ts` `compareList` prefix equality (`["1.2", "1"]` stays in order),
        // `Number.parseInt` hex prefix (`["10", "0x20"]` -> 10 < 32), NFD canonical diacritic
        // collation (`"École"` == `"E\u{0301}cole"` and `"École"` < `"Zulu"`), and 80-row
        // stability without Rust `slice::sort_by` non-total-order panic.
        assert_eq!(compare_sort_string("1.2", "1"), Ordering::Equal);
        assert_eq!(compare_sort_string("10", "0x20"), Ordering::Less);
        assert_eq!(
            compare_sort_string("École", "E\u{0301}cole"),
            Ordering::Equal
        );
        assert_eq!(compare_sort_string("École", "Zulu"), Ordering::Less);
        assert_eq!(compare_sort_string("ecole", "école"), Ordering::Less);

        let seed_titles = [
            "1.2",
            "1",
            "1.3",
            "1.1",
            "1.10",
            "2",
            "2.1",
            "École",
            "E\u{0301}cole",
            "Zulu",
        ];
        let many_rows: Vec<DatabaseRow> = (0..80)
            .map(|i| DatabaseRow {
                row_id: format!("m-{i}"),
                title: rt(seed_titles[i % seed_titles.len()]),
                created_at: None,
            })
            .collect();
        let many_data = DatabaseData {
            title: rt("Many"),
            columns: vec![DatabaseColumn {
                id: "title".into(),
                column_type: "title".into(),
                name: "Title".into(),
                data: json!({}),
            }],
            views: vec![],
            cells: BTreeMap::new(),
            rows: many_rows.clone(),
        };
        for desc in [false, true] {
            let rule = json!({
                "sortBy": [{"ref": {"type": "ref", "name": "title"}, "desc": desc}]
            });
            let sorted = sort_database_rows(&many_rows, Some(&rule), &many_data);
            assert_eq!(sorted.len(), 80);
        }

        // Reference resolution in filter/sort matches BlockSuite `0.27.5` `title-doc.ts`
        // (`getTextWithResolvedReferences`: no `@` prefix, `"Deleted doc"` for missing pages,
        // and inline `reference.title` alias support).
        let ref_op = |pid: &str, alias: Option<&str>| {
            let mut m = y_octo::AHashMap::default();
            m.insert("type".to_string(), y_octo::Any::String("LinkedPage".into()));
            m.insert("pageId".to_string(), y_octo::Any::String(pid.into()));
            if let Some(a) = alias {
                m.insert("title".to_string(), y_octo::Any::String(a.into()));
            }
            let mut fmt = BTreeMap::new();
            fmt.insert("reference".to_string(), y_octo::Any::Object(Box::new(m)));
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: Some(fmt),
            }
        };
        let row_live = DatabaseRow {
            row_id: "rl".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-road", None)],
            },
            created_at: None,
        };
        let row_del = DatabaseRow {
            row_id: "rd".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-gone", None)],
            },
            created_at: None,
        };
        let row_alias = DatabaseRow {
            row_id: "ra".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-road", Some("Custom Alias"))],
            },
            created_at: None,
        };
        let titles = BTreeMap::from([("doc-road".to_string(), "Roadmap".to_string())]);
        let is_roadmap = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Roadmap" }]
        });
        let is_deleted = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Deleted doc" }]
        });
        let is_alias = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Custom Alias" }]
        });
        assert!(eval_database_filter_with_titles(
            &is_roadmap,
            &many_data,
            &row_live,
            &titles
        ));
        assert!(eval_database_filter_with_titles(
            &is_deleted,
            &many_data,
            &row_del,
            &titles
        ));
        assert!(eval_database_filter_with_titles(
            &is_alias, &many_data, &row_alias, &titles
        ));
    }

    /// Reference pre-compilation interpreter preserved verbatim for differential testing.
    fn reference_eval_database_filter_with_titles(
        filter: &JsonValue,
        data: &DatabaseData,
        row: &DatabaseRow,
        page_titles: &BTreeMap<String, String>,
    ) -> bool {
        let Some(obj) = filter.as_object() else {
            return true;
        };
        match obj.get("type").and_then(JsonValue::as_str) {
            Some("group") => {
                let Some(conditions) = obj.get("conditions").and_then(JsonValue::as_array) else {
                    return true;
                };
                match obj.get("op").and_then(JsonValue::as_str) {
                    Some("or") => conditions.iter().any(|c| {
                        reference_eval_database_filter_with_titles(c, data, row, page_titles)
                    }),
                    _ => conditions.iter().all(|c| {
                        reference_eval_database_filter_with_titles(c, data, row, page_titles)
                    }),
                }
            }
            Some("filter") => {
                let Some(col_id) = obj
                    .get("left")
                    .and_then(|l| l.get("name"))
                    .and_then(JsonValue::as_str)
                else {
                    return true;
                };
                let Some(func) = obj.get("function").and_then(JsonValue::as_str) else {
                    return true;
                };
                let arg0 = obj
                    .get("args")
                    .and_then(JsonValue::as_array)
                    .and_then(|a| a.first())
                    .and_then(|v| v.get("value"));
                let col = data.columns.iter().find(|c| c.id == col_id);
                let is_title_col =
                    col_id == "title" || col.is_some_and(|c| c.column_type == "title");
                let cell = data.cell(&row.row_id, col_id);
                let cell_text = || {
                    if is_title_col {
                        resolve_rich_text_query(&row.title, page_titles)
                    } else {
                        match cell {
                            Some(DatabaseCellValue::Text(s)) => s.clone(),
                            Some(DatabaseCellValue::RichText(rt)) => {
                                resolve_rich_text_query(rt, page_titles)
                            }
                            Some(DatabaseCellValue::Bool(b)) => b.to_string(),
                            Some(DatabaseCellValue::Integer(n)) => n.to_string(),
                            Some(DatabaseCellValue::Number(n)) => n.to_string(),
                            Some(DatabaseCellValue::MultiSelect(items)) => items.join(", "),
                            _ => String::new(),
                        }
                    }
                };
                let cell_num = cell.and_then(DatabaseCellValue::as_f64);
                let cell_bool = cell.and_then(DatabaseCellValue::as_bool).unwrap_or(false);
                let select_options = || {
                    col.filter(|c| matches!(c.column_type.as_str(), "select" | "multi-select"))
                        .map(|c| c.select_options())
                        .unwrap_or_default()
                };
                let matches_select_token =
                    |col_opts: &[blocksuite_playground_doc::read::DatabaseSelectOption],
                     text: &str,
                     token: &str|
                     -> bool {
                        let opt = col_opts
                            .iter()
                            .find(|o| o.id == token || o.value.eq_ignore_ascii_case(token));
                        let target_id = opt.map_or(token, |o| o.id.as_str());
                        let target_label = opt.map(|o| o.value.as_str());
                        let eq_one = |candidate: &str| {
                            candidate == token
                                || candidate == target_id
                                || target_label
                                    .is_some_and(|lbl| candidate.eq_ignore_ascii_case(lbl))
                        };
                        eq_one(text) || cell_list_any(cell, eq_one)
                    };
                match func {
                    "isEmpty" => {
                        cell_num.is_none() && cell_list_is_empty(cell) && cell_text().is_empty()
                    }
                    "isNotEmpty" => {
                        cell_num.is_some() || !cell_list_is_empty(cell) || !cell_text().is_empty()
                    }
                    "is" | "equal" => {
                        let Some(arg) = arg0 else { return true };
                        if let Some(s) = arg.as_str() {
                            let text = cell_text();
                            let col_opts = select_options();
                            if !col_opts.is_empty() {
                                matches_select_token(&col_opts, &text, s)
                            } else {
                                text.to_lowercase() == s.to_lowercase()
                                    || cell_list_any(cell, |item| item == s)
                            }
                        } else if let Some(n) = arg.as_f64() {
                            cell_num.is_some_and(|v| v == n)
                        } else if let Some(b) = arg.as_bool() {
                            cell_bool == b
                        } else {
                            true
                        }
                    }
                    "isNot" | "notEqual" => {
                        let Some(arg) = arg0 else { return true };
                        if let Some(s) = arg.as_str() {
                            let text = cell_text();
                            let col_opts = select_options();
                            if !col_opts.is_empty() {
                                !matches_select_token(&col_opts, &text, s)
                            } else {
                                text.to_lowercase() != s.to_lowercase()
                                    && !cell_list_any(cell, |item| item == s)
                            }
                        } else if let Some(n) = arg.as_f64() {
                            cell_num.is_some_and(|v| v != n)
                        } else if let Some(b) = arg.as_bool() {
                            cell_bool != b
                        } else {
                            true
                        }
                    }
                    "contains" => arg0.and_then(JsonValue::as_str).is_none_or(|needle| {
                        cell_text().to_lowercase().contains(&needle.to_lowercase())
                    }),
                    "doesNoContains" | "doesNotContain" => {
                        arg0.and_then(JsonValue::as_str).is_none_or(|needle| {
                            !cell_text().to_lowercase().contains(&needle.to_lowercase())
                        })
                    }
                    "startsWith" => arg0.and_then(JsonValue::as_str).is_none_or(|prefix| {
                        cell_text()
                            .to_lowercase()
                            .starts_with(&prefix.to_lowercase())
                    }),
                    "endsWith" => arg0.and_then(JsonValue::as_str).is_none_or(|suffix| {
                        cell_text().to_lowercase().ends_with(&suffix.to_lowercase())
                    }),
                    "greatThan" | "greaterThan" | "after" => {
                        arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|l| l > rhs))
                    }
                    "lessThan" | "before" => {
                        arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|l| l < rhs))
                    }
                    "greatThanOrEqual" | "greaterThanOrEqual" => arg_as_f64_or_date(arg0)
                        .is_none_or(|rhs| cell_num.is_some_and(|l| l >= rhs)),
                    "lessThanOrEqual" => arg_as_f64_or_date(arg0)
                        .is_none_or(|rhs| cell_num.is_some_and(|l| l <= rhs)),
                    "isOneOf" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            if text.is_empty() && cell_list_is_empty(cell) {
                                false
                            } else {
                                let col_opts = select_options();
                                targets
                                    .iter()
                                    .any(|t| matches_select_token(&col_opts, &text, t))
                            }
                        }
                    }
                    "isNotOneOf" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            if text.is_empty() && cell_list_is_empty(cell) {
                                true
                            } else {
                                let col_opts = select_options();
                                !targets
                                    .iter()
                                    .any(|t| matches_select_token(&col_opts, &text, t))
                            }
                        }
                    }
                    "containsOneOf" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            let col_opts = select_options();
                            targets
                                .iter()
                                .any(|t| matches_select_token(&col_opts, &text, t))
                        }
                    }
                    "doesNotContainOneOf" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            let col_opts = select_options();
                            !targets
                                .iter()
                                .any(|t| matches_select_token(&col_opts, &text, t))
                        }
                    }
                    "containsAll" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            let col_opts = select_options();
                            targets
                                .iter()
                                .all(|t| matches_select_token(&col_opts, &text, t))
                        }
                    }
                    "doesNotContainAll" => {
                        let targets = arg_str_list(arg0);
                        if targets.is_empty() {
                            true
                        } else {
                            let text = cell_text();
                            let col_opts = select_options();
                            !targets
                                .iter()
                                .all(|t| matches_select_token(&col_opts, &text, t))
                        }
                    }
                    "isChecked" | "true" => cell_bool,
                    "isNotChecked" | "isUnchecked" | "false" => !cell_bool,
                    _ => true,
                }
            }
            _ => true,
        }
    }

    #[test]
    fn compiled_database_filter_matches_reference_interpreter_across_all_operators_and_edge_cases()
    {
        let rt_plain = |s: &str| RichText {
            plain: s.into(),
            delta: vec![],
        };
        let ref_op = |pid: &str, alias: Option<&str>| {
            let mut m = y_octo::AHashMap::default();
            m.insert("type".to_string(), y_octo::Any::String("LinkedPage".into()));
            m.insert("pageId".to_string(), y_octo::Any::String(pid.into()));
            if let Some(a) = alias {
                m.insert("title".to_string(), y_octo::Any::String(a.into()));
            }
            let mut fmt = BTreeMap::new();
            fmt.insert("reference".to_string(), y_octo::Any::Object(Box::new(m)));
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: Some(fmt),
            }
        };

        let mut cells = BTreeMap::new();
        cells.insert(
            ("r-ascii".into(), "col-num".into()),
            DatabaseCellValue::Number(100.0),
        );
        cells.insert(
            ("r-ascii".into(), "col-str".into()),
            DatabaseCellValue::Text("Native Database".into()),
        );
        cells.insert(
            ("r-ascii".into(), "col-rt".into()),
            DatabaseCellValue::RichText(RichText {
                plain: "Single Span".into(),
                delta: vec![y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text("Single Span".into()),
                    format: None,
                }],
            }),
        );
        cells.insert(
            ("r-ascii".into(), "col-sel-opts".into()),
            DatabaseCellValue::Text("opt-doing".into()),
        );
        cells.insert(
            ("r-ascii".into(), "col-sel-empty".into()),
            DatabaseCellValue::Text("RawTag".into()),
        );
        cells.insert(
            ("r-ascii".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["t-a".into(), "t-b".into()]),
        );
        cells.insert(
            ("r-ascii".into(), "col-done".into()),
            DatabaseCellValue::Bool(true),
        );
        cells.insert(
            ("r-ascii".into(), "col-date".into()),
            DatabaseCellValue::Integer(1_773_014_400_000),
        );

        cells.insert(
            ("r-unicode".into(), "col-num".into()),
            DatabaseCellValue::Number(5e-10),
        );
        cells.insert(
            ("r-unicode".into(), "col-str".into()),
            DatabaseCellValue::Text("École Straße 设计文档".into()),
        );
        cells.insert(
            ("r-unicode".into(), "col-rt".into()),
            DatabaseCellValue::RichText(RichText {
                plain: "Plain Fallback".into(),
                delta: vec![
                    y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(String::new()),
                        format: None,
                    },
                    y_octo::TextDeltaOp::Retain {
                        retain: 2,
                        format: None,
                    },
                ],
            }),
        );
        cells.insert(
            ("r-unicode".into(), "col-sel-opts".into()),
            DatabaseCellValue::Text("opt-todo".into()),
        );
        cells.insert(
            ("r-unicode".into(), "col-sel-empty".into()),
            DatabaseCellValue::Text("Café".into()),
        );
        cells.insert(
            ("r-unicode".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["t-only".into()]),
        );
        cells.insert(
            ("r-unicode".into(), "col-done".into()),
            DatabaseCellValue::Bool(false),
        );

        cells.insert(
            ("r-ref".into(), "col-num".into()),
            DatabaseCellValue::Number(f64::NAN),
        );
        cells.insert(
            ("r-ref".into(), "col-rt".into()),
            DatabaseCellValue::RichText(RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-gone", None)],
            }),
        );
        cells.insert(
            ("r-ref".into(), "col-str".into()),
            DatabaseCellValue::RichText(RichText {
                plain: String::new(),
                delta: vec![y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(String::new()),
                    format: None,
                }],
            }),
        );
        cells.insert(
            ("r-ref".into(), "col-tags".into()),
            DatabaseCellValue::Json(json!(["j1", 99])),
        );

        cells.insert(
            ("r-title-cell".into(), "title".into()),
            DatabaseCellValue::Number(55.0),
        );
        cells.insert(
            ("r-title-cell".into(), "col-rt".into()),
            DatabaseCellValue::RichText(RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-gone", Some("Pinned Alias"))],
            }),
        );

        let rows = vec![
            DatabaseRow {
                row_id: "r-ascii".into(),
                title: rt_plain("Alpha Row"),
                created_at: None,
            },
            DatabaseRow {
                row_id: "r-unicode".into(),
                title: rt_plain("İstanbul"),
                created_at: None,
            },
            DatabaseRow {
                row_id: "r-ref".into(),
                title: RichText {
                    plain: " ".into(),
                    delta: vec![ref_op("doc-road", None)],
                },
                created_at: None,
            },
            DatabaseRow {
                row_id: "r-title-cell".into(),
                title: rt_plain(""),
                created_at: None,
            },
            DatabaseRow {
                row_id: "r-empty".into(),
                title: rt_plain(""),
                created_at: None,
            },
        ];

        let data = DatabaseData {
            title: rt_plain("Parity"),
            columns: vec![
                DatabaseColumn {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Budget".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-str".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-rt".into(),
                    column_type: "rich-text".into(),
                    name: "Rich".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-sel-opts".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-gray)"},
                            {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"}
                        ]
                    }),
                },
                DatabaseColumn {
                    id: "col-sel-empty".into(),
                    column_type: "select".into(),
                    name: "RawSelect".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({
                        "options": [
                            {"id": "t-a", "value": "Alpha", "color": "var(--affine-tag-blue)"},
                            {"id": "t-b", "value": "Beta", "color": "var(--affine-tag-green)"},
                            {"id": "t-pair", "value": "t-a, t-b", "color": "var(--affine-tag-red)"}
                        ]
                    }),
                },
                DatabaseColumn {
                    id: "col-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-date".into(),
                    column_type: "date".into(),
                    name: "Due".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-created".into(),
                    column_type: "created-time".into(),
                    name: "Created Time".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows: rows.clone(),
        };

        let rule = |col: &str, func: &str, arg: Option<JsonValue>| {
            let args = arg
                .map(|v| vec![json!({"type": "constant", "value": v})])
                .unwrap_or_default();
            json!({
                "type": "filter",
                "function": func,
                "left": {"type": "ref", "name": col},
                "args": args
            })
        };

        let filters: Vec<(&str, JsonValue)> = vec![
            ("non-object null", json!(null)),
            ("non-object num", json!(42)),
            ("unknown type", json!({"type": "other"})),
            ("missing conditions", json!({"type": "group", "op": "or"})),
            (
                "empty or",
                json!({"type": "group", "op": "or", "conditions": []}),
            ),
            (
                "empty and",
                json!({"type": "group", "op": "and", "conditions": []}),
            ),
            (
                "unknown group op",
                json!({"type": "group", "op": "xor", "conditions": []}),
            ),
            (
                "missing left name",
                json!({"type": "filter", "function": "isEmpty", "left": {}}),
            ),
            (
                "missing function",
                json!({"type": "filter", "left": {"name": "col-str"}}),
            ),
            (
                "unknown function",
                rule("col-str", "unknownOp", Some(json!("x"))),
            ),
            ("isEmpty str", rule("col-str", "isEmpty", None)),
            ("isNotEmpty str", rule("col-str", "isNotEmpty", None)),
            ("isEmpty rt", rule("col-rt", "isEmpty", None)),
            ("isNotEmpty rt", rule("col-rt", "isNotEmpty", None)),
            ("isEmpty title", rule("title", "isEmpty", None)),
            ("isNotEmpty title", rule("title", "isNotEmpty", None)),
            ("isEmpty num", rule("col-num", "isEmpty", None)),
            ("isEmpty tags", rule("col-tags", "isEmpty", None)),
            (
                "is select with opts by label",
                rule("col-sel-opts", "is", Some(json!("in progress"))),
            ),
            (
                "isNot select with opts by id",
                rule("col-sel-opts", "isNot", Some(json!("opt-doing"))),
            ),
            (
                "is select without opts unicode",
                rule("col-sel-empty", "is", Some(json!("café"))),
            ),
            (
                "isNot select without opts unicode",
                rule("col-sel-empty", "isNot", Some(json!("CAFÉ"))),
            ),
            (
                "equal num exact",
                rule("col-num", "equal", Some(json!(0.0))),
            ),
            (
                "notEqual num exact",
                rule("col-num", "notEqual", Some(json!(0.0))),
            ),
            ("is bool true", rule("col-done", "is", Some(json!(true)))),
            ("is bool false", rule("col-done", "is", Some(json!(false)))),
            (
                "isNot bool true",
                rule("col-done", "isNot", Some(json!(true))),
            ),
            (
                "isNot bool false",
                rule("col-done", "isNot", Some(json!(false))),
            ),
            ("is null arg", rule("col-str", "is", Some(json!(null)))),
            ("isNot missing arg", rule("col-str", "isNot", None)),
            (
                "contains empty needle",
                rule("col-str", "contains", Some(json!(""))),
            ),
            (
                "doesNotContain empty needle",
                rule("col-str", "doesNotContain", Some(json!(""))),
            ),
            (
                "doesNoContains ascii",
                rule("col-str", "doesNoContains", Some(json!("DATA"))),
            ),
            (
                "startsWith empty needle",
                rule("col-str", "startsWith", Some(json!(""))),
            ),
            (
                "endsWith empty needle",
                rule("col-str", "endsWith", Some(json!(""))),
            ),
            (
                "contains unicode ascii needle on turkish I",
                rule("title", "contains", Some(json!("i"))),
            ),
            (
                "contains unicode upper I on turkish I",
                rule("title", "contains", Some(json!("I"))),
            ),
            (
                "contains unicode eszett",
                rule("col-str", "contains", Some(json!("straße"))),
            ),
            (
                "contains unicode cjk",
                rule("col-str", "contains", Some(json!("文档"))),
            ),
            (
                "startsWith unicode",
                rule("col-str", "startsWith", Some(json!("école"))),
            ),
            (
                "endsWith unicode",
                rule("col-str", "endsWith", Some(json!("文档"))),
            ),
            (
                "contains ref title",
                rule("title", "contains", Some(json!("roadmap"))),
            ),
            (
                "contains deleted doc",
                rule("col-rt", "contains", Some(json!("deleted"))),
            ),
            (
                "is alias",
                rule("col-rt", "is", Some(json!("pinned alias"))),
            ),
            (
                "contains non-str arg",
                rule("col-str", "contains", Some(json!(123))),
            ),
            ("greatThan", rule("col-num", "greatThan", Some(json!(50)))),
            (
                "greaterThan str num",
                rule("col-num", "greaterThan", Some(json!("50"))),
            ),
            (
                "greaterThanOrEqual",
                rule("col-num", "greaterThanOrEqual", Some(json!(100))),
            ),
            (
                "greatThanOrEqual title cell",
                rule("title", "greatThanOrEqual", Some(json!(55))),
            ),
            ("lessThan", rule("col-num", "lessThan", Some(json!(100)))),
            (
                "lessThanOrEqual",
                rule("col-num", "lessThanOrEqual", Some(json!(100))),
            ),
            (
                "after iso date",
                rule("col-date", "after", Some(json!("2026-03-08"))),
            ),
            (
                "before iso date",
                rule("col-date", "before", Some(json!("2026-03-10"))),
            ),
            (
                "after invalid date",
                rule("col-date", "after", Some(json!("not-a-date"))),
            ),
            (
                "greaterThan NaN str",
                rule("col-num", "greaterThan", Some(json!("NaN"))),
            ),
            (
                "lessThan inf str",
                rule("col-num", "lessThan", Some(json!("inf"))),
            ),
            (
                "isOneOf opts",
                rule(
                    "col-sel-opts",
                    "isOneOf",
                    Some(json!(["Todo", "opt-doing"])),
                ),
            ),
            (
                "isOneOf empty string target",
                rule("col-sel-opts", "isOneOf", Some(json!([""]))),
            ),
            (
                "isNotOneOf empty string target",
                rule("col-sel-opts", "isNotOneOf", Some(json!([""]))),
            ),
            (
                "isOneOf empty list",
                rule("col-sel-opts", "isOneOf", Some(json!([]))),
            ),
            (
                "isNotOneOf empty list",
                rule("col-sel-opts", "isNotOneOf", Some(json!([]))),
            ),
            (
                "containsOneOf multi",
                rule("col-tags", "containsOneOf", Some(json!(["Beta", "j1"]))),
            ),
            (
                "containsOneOf comma pair",
                rule("col-tags", "containsOneOf", Some(json!(["t-pair"]))),
            ),
            (
                "containsOneOf empty list",
                rule("col-tags", "containsOneOf", Some(json!([]))),
            ),
            (
                "doesNotContainOneOf multi",
                rule("col-tags", "doesNotContainOneOf", Some(json!(["Alpha"]))),
            ),
            (
                "doesNotContainOneOf empty",
                rule("col-tags", "doesNotContainOneOf", Some(json!([]))),
            ),
            (
                "containsAll multi",
                rule("col-tags", "containsAll", Some(json!(["Alpha", "Beta"]))),
            ),
            (
                "containsAll empty",
                rule("col-tags", "containsAll", Some(json!([]))),
            ),
            (
                "doesNotContainAll multi",
                rule(
                    "col-tags",
                    "doesNotContainAll",
                    Some(json!(["Alpha", "Beta"])),
                ),
            ),
            (
                "doesNotContainAll empty",
                rule("col-tags", "doesNotContainAll", Some(json!([]))),
            ),
            ("isChecked", rule("col-done", "isChecked", None)),
            ("true", rule("col-done", "true", None)),
            ("isNotChecked", rule("col-done", "isNotChecked", None)),
            ("isUnchecked", rule("col-done", "isUnchecked", None)),
            ("false", rule("col-done", "false", None)),
            (
                "nested and/or compound",
                json!({
                    "type": "group",
                    "op": "and",
                    "conditions": [
                        {
                            "type": "group",
                            "op": "or",
                            "conditions": [
                                rule("col-sel-opts", "isOneOf", Some(json!(["In Progress", "Todo"]))),
                                rule("col-rt", "contains", Some(json!("deleted")))
                            ]
                        },
                        rule("col-rt", "isNotEmpty", None)
                    ]
                }),
            ),
            (
                "and with empty or short-circuits false",
                json!({
                    "type": "group",
                    "op": "and",
                    "conditions": [
                        rule("col-done", "isChecked", None),
                        {"type": "group", "op": "or", "conditions": []}
                    ]
                }),
            ),
            (
                "or with always-true short-circuits true",
                json!({
                    "type": "group",
                    "op": "or",
                    "conditions": [
                        {"type": "group", "op": "or", "conditions": []},
                        rule("col-str", "unknownOp", None)
                    ]
                }),
            ),
        ];

        let title_maps = [
            BTreeMap::from([("doc-road".to_string(), "Roadmap".to_string())]),
            BTreeMap::new(),
        ];

        for titles in &title_maps {
            for (label, filter) in &filters {
                let compiled = CompiledDatabaseFilter::compile(filter, &data);
                for row in &rows {
                    let expected =
                        reference_eval_database_filter_with_titles(filter, &data, row, titles);
                    assert_eq!(
                        compiled.matches(&data, row, titles),
                        expected,
                        "CompiledDatabaseFilter mismatch for `{label}` on row `{}` (titles={})",
                        row.row_id,
                        titles.len()
                    );
                    assert_eq!(
                        eval_database_filter_with_titles(filter, &data, row, titles),
                        expected,
                        "eval_database_filter_with_titles mismatch for `{label}` on row `{}`",
                        row.row_id
                    );
                }
            }
        }

        // Direct contract assertions on key P0 guards.
        let r_empty = &rows[4];
        let r_unicode = &rows[1];
        assert!(
            !CompiledDatabaseFilter::compile(
                &rule("col-sel-opts", "isOneOf", Some(json!([""]))),
                &data
            )
            .matches(&data, r_empty, &title_maps[0]),
            "empty cell must not match isOneOf([\"\"])"
        );
        assert!(
            CompiledDatabaseFilter::compile(&rule("col-rt", "isNotEmpty", None), &data).matches(
                &data,
                r_unicode,
                &title_maps[0]
            ),
            "non-empty delta with empty output must fall back to non-empty rt.plain"
        );
        assert!(
            CompiledDatabaseFilter::compile(&rule("col-str", "contains", Some(json!(""))), &data)
                .matches(&data, r_empty, &title_maps[0]),
            "contains(\"\") must return true without panicking"
        );
        assert!(
            CompiledDatabaseFilter::compile(
                &rule("col-sel-empty", "is", Some(json!("café"))),
                &data
            )
            .matches(&data, r_unicode, &title_maps[0]),
            "select column with empty options must use Unicode case-insensitive match"
        );
    }
}
