use affine_store::workspace_db::{CollectionFilter, WorkspaceDbTableName};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{FILTERS, FilterDef, IS, ValueKind};
use crate::{
    doc_store::{DesktopDocStore, SYSTEM_PROPERTIES},
    workbench::DesktopShellView,
};

fn custom_definition(kind: &str) -> Option<FilterDef> {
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
        "property" => workspace_filter(store, &filter.key),
        _ => None,
    }
}

pub(super) fn method_label(locale: Locale, method: &str) -> &str {
    match method {
        "=" | "≠" | ">" | "<" | "≥" | "≤" => method,
        _ => crate::locale_format::filter_method_label(locale, method),
    }
}

pub(super) fn property_filter(kind: &str) -> Option<FilterDef> {
    if let Some(def) = custom_definition(kind) {
        return Some(def);
    }
    if let Some(def) = FILTERS
        .iter()
        .find(|def| def.key == kind && def.default.is_some() && def.key != "favorite")
    {
        return Some(FilterDef {
            icon: DesktopShellView::workspace_property_icon(kind)
                .svg
                .as_bytes(),
            ..*def
        });
    }
    let (key, methods, value, default) = match kind {
        "template" => ("template", IS, ValueKind::Flag, ("is", Some("true"))),
        "edgelessTheme" => (
            "edgelessTheme",
            IS,
            ValueKind::Choice(&["system", "light", "dark"]),
            ("is", Some("system")),
        ),
        "createdBy" | "updatedBy" => (
            if kind == "createdBy" {
                "createdBy"
            } else {
                "updatedBy"
            },
            &["include"][..],
            ValueKind::People,
            ("include", Some("")),
        ),
        _ => return None,
    };
    Some(FilterDef {
        key,
        methods,
        value,
        default: Some(default),
        icon: if kind == "updatedBy" {
            icons::MEMBER
        } else {
            DesktopShellView::workspace_property_icon(kind)
        }
        .svg
        .as_bytes(),
    })
}

pub(super) fn workspace_filter(
    store: &DesktopDocStore,
    id: &str,
) -> Option<(FilterDef, Option<String>)> {
    let read = |db: &affine_store::workspace_db::WorkspaceDb| {
        db.db_table(WorkspaceDbTableName::DocCustomPropertyInfo)?
            .get_raw_row(id)
    };
    let row = store
        .try_read_connected_property_db(read)
        .unwrap_or_else(|| read(store.directory.db()));
    if let Some(row) = row {
        if row.get("isDeleted").and_then(serde_json::Value::as_bool) == Some(true) {
            return None;
        }
        let def = property_filter(row.get("type")?.as_str()?)?;
        let name = row
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        return Some((def, name));
    }
    let &(kind, _, _) = SYSTEM_PROPERTIES.iter().find(|(key, _, _)| *key == id)?;
    Some((property_filter(kind)?, None))
}
