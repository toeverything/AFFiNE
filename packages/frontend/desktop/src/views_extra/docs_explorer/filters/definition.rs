use affine_store::workspace_db::CollectionFilter;
use ui_tokens::icons;

use super::{FILTERS, FilterDef, IS, ValueKind};
use crate::DesktopDocStore;

pub(super) fn custom_definition(kind: &str) -> Option<FilterDef> {
    let (key, icon, methods, default, value) = match kind {
        "text" => (
            "Text",
            icons::TEXT,
            &["is", "is-not", "is-empty", "is-not-empty"][..],
            ("is-not-empty", None),
            ValueKind::Text,
        ),
        "number" => (
            "Number",
            icons::NUMBER,
            &["=", "≠", ">", "<", "≥", "≤", "is-empty", "is-not-empty"][..],
            ("is-not-empty", None),
            ValueKind::Number,
        ),
        "checkbox" => (
            "Checkbox",
            icons::CHECKBOX_CHECKED_LINEAR,
            IS,
            ("is", Some("true")),
            ValueKind::Flag,
        ),
        "date" => (
            "Date",
            icons::DATE_TIME,
            &[
                "after",
                "before",
                "between",
                "last-3-days",
                "last-7-days",
                "last-15-days",
                "last-30-days",
                "this-week",
                "this-month",
                "this-quarter",
                "this-year",
                "is-empty",
                "is-not-empty",
            ][..],
            ("is-not-empty", None),
            ValueKind::Date,
        ),
        _ => return None,
    };
    Some(FilterDef {
        key,
        icon: icon.svg.as_bytes(),
        methods,
        default: Some(default),
        value,
    })
}

pub(super) fn definition(
    filter: &CollectionFilter,
    store: &DesktopDocStore,
) -> Option<(FilterDef, Option<String>)> {
    match filter.kind.as_str() {
        "system" => FILTERS
            .iter()
            .find(|def| def.key == filter.key)
            .map(|def| (*def, None)),
        "property" => {
            let row = custom_property(store, &filter.key)?;
            let def = custom_definition(row.get("type")?.as_str()?)?;
            let name = row
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            Some((def, name))
        }
        _ => None,
    }
}

pub(super) fn method_label(locale: crate::i18n::Locale, method: &str) -> &str {
    match method {
        "=" | "≠" | ">" | "<" | "≥" | "≤" => method,
        _ => crate::i18n::filter_method_label(locale, method),
    }
}

pub(super) fn custom_property(store: &DesktopDocStore, id: &str) -> Option<serde_json::Value> {
    let row = store
        .directory
        .db()
        .db_table(affine_store::workspace_db::WorkspaceDbTableName::DocCustomPropertyInfo)?
        .get_raw_row(id)?;
    (row.get("isDeleted").and_then(serde_json::Value::as_bool) != Some(true)).then_some(row)
}
