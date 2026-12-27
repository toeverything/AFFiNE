use affine_i18n::Key;
use affine_store::workspace_db::{CollectionFilter, WorkspaceDbTableName};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::{
    doc_store::{DesktopDocStore, SYSTEM_PROPERTIES},
    workbench::DesktopShellView,
};

/// How a condition picks its value.
#[derive(Clone, Copy)]
pub(super) enum ValueKind {
    /// Tag IDs, separated by commas.
    Tags,
    /// Creator IDs, separated by commas.
    People,
    /// `YYYY-MM-DD`, or two dates separated by a comma for `between`.
    Date,
    /// `true` or `false`.
    Flag,
    /// One stored value with its localized label.
    Choice(&'static [&'static str]),
    /// Any text.
    Text,
    Number,
}

/// The controls for a system or custom property filter.
#[derive(Clone, Copy)]
pub(super) struct FilterDef {
    pub(super) key: &'static str,
    pub(super) icon: &'static [u8],
    pub(super) methods: &'static [&'static str],
    /// The method and value of a new condition, or `None` for a key that the add menu
    /// does not offer.
    pub(super) default: Option<(&'static str, Option<&'static str>)>,
    pub(super) value: ValueKind,
}

impl FilterDef {
    pub(super) fn name(&self, locale: Locale) -> &'static str {
        match self.key {
            "favorite" => Key::ShellWorkbenchFavourited.t(locale),
            "shared" => Key::ShellWorkbenchShared.t(locale),
            "tags" => Key::ShellWorkbenchTags.t(locale),
            "updatedAt" => Key::ShellWorkbenchUpdated.t(locale),
            "updatedBy" => Key::SettingsWorkspacePropertyKindsLastEditedBy.t(locale),
            "createdAt" => Key::ShellWorkbenchCreated.t(locale),
            "pageWidth" => Key::ShellWorkbenchPageWidth.t(locale),
            "docPrimaryMode" => Key::ShellWorkbenchDocMode.t(locale),
            "journal" => Key::ShellLabelsJournal.t(locale),
            "title" => Key::ShellWorkbenchTitle.t(locale),
            "Text" => Key::DocPageHeaderPropText.t(locale),
            "Number" => Key::DocPageHeaderPropNumber.t(locale),
            "Checkbox" => Key::DocPageHeaderPropCheckbox.t(locale),
            "Date" => Key::DocPageHeaderPropDate.t(locale),
            _ => DesktopShellView::workspace_property_name(locale, self.key).unwrap_or(self.key),
        }
    }
}

pub(super) fn choice_label(stored: &str, locale: Locale) -> &'static str {
    match stored {
        "standard" => Key::ShellWorkbenchStandardWidth.t(locale),
        "fullWidth" => Key::ShellWorkbenchFullWidth.t(locale),
        "page" => Key::ShellWorkbenchPage.t(locale),
        "edgeless" => Key::ShellWorkbenchEdgeless.t(locale),
        _ => DesktopShellView::edgeless_theme_options(locale)
            .into_iter()
            .find_map(|(value, label)| (value == stored).then_some(label))
            .unwrap_or_default(),
    }
}

pub(super) const IS: &[&str] = &["is", "is-not"];
const DATE_METHODS: &[&str] = &[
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
];

/// The conditions in the order of the `Add Filter Rule` menu.
pub(super) const FILTERS: &[FilterDef] = &[
    FilterDef {
        key: "favorite",
        icon: icons::FAVORITE.svg.as_bytes(),
        methods: &["is"],
        default: Some(("is", Some("true"))),
        value: ValueKind::Flag,
    },
    FilterDef {
        key: "shared",
        icon: icons::CLOUD_WORKSPACE.svg.as_bytes(),
        methods: &["is"],
        default: Some(("is", Some("true"))),
        value: ValueKind::Flag,
    },
    FilterDef {
        key: "tags",
        icon: icons::TAG.svg.as_bytes(),
        methods: &[
            "include-all",
            "include-any-of",
            "not-include-all",
            "not-include-any-of",
            "is-not-empty",
            "is-empty",
        ],
        default: Some(("is-not-empty", None)),
        value: ValueKind::Tags,
    },
    FilterDef {
        key: "updatedAt",
        icon: icons::DATE_TIME.svg.as_bytes(),
        methods: DATE_METHODS,
        default: Some(("this-week", None)),
        value: ValueKind::Date,
    },
    FilterDef {
        key: "createdAt",
        icon: icons::HISTORY.svg.as_bytes(),
        methods: DATE_METHODS,
        default: Some(("this-week", None)),
        value: ValueKind::Date,
    },
    FilterDef {
        key: "pageWidth",
        icon: icons::PAGE_WIDTH.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("fullWidth"))),
        value: ValueKind::Choice(&["standard", "fullWidth"]),
    },
    FilterDef {
        key: "docPrimaryMode",
        icon: icons::FILE.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("page"))),
        value: ValueKind::Choice(&["page", "edgeless"]),
    },
    FilterDef {
        key: "journal",
        icon: icons::TODAY.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("true"))),
        value: ValueKind::Flag,
    },
    FilterDef {
        key: "title",
        icon: icons::TITLE.svg.as_bytes(),
        methods: &["match"],
        default: None,
        value: ValueKind::Text,
    },
    FilterDef {
        key: "updatedBy",
        icon: icons::MEMBER.svg.as_bytes(),
        methods: &["include"],
        default: Some(("include", Some(""))),
        value: ValueKind::People,
    },
];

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
    if let Some(def) = FILTERS.iter().find(|def| {
        def.key == kind && def.default.is_some() && !matches!(def.key, "favorite" | "shared")
    }) {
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
