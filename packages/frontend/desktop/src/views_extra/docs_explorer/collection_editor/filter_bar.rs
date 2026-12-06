//! `Filters`: the filter conditions of a collection.

use affine_store::workspace_db::CollectionFilter;
use ui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons;

use super::{EditorCx, EditorMenu};
use crate::{DesktopFlexExt as _, doc_store::DesktopDocStore, state::CollectionEditor};

/// How a condition picks its value.
#[derive(Clone, Copy)]
pub(super) enum ValueKind {
    /// Tag IDs, separated by commas.
    Tags,
    /// `YYYY-MM-DD`, or two dates separated by a comma for `between`.
    Date,
    /// `true` or `false`.
    Flag,
    /// One stored value with its label.
    Choice(&'static [(&'static str, &'static str)]),
    /// Any text.
    Text,
}

/// A system property that a condition filters by.
pub(super) struct FilterDef {
    pub(super) key: &'static str,
    pub(super) name: &'static str,
    pub(super) icon: &'static [u8],
    pub(super) methods: &'static [(&'static str, &'static str)],
    /// The method and value of a new condition, or `None` for a key that the add menu
    /// does not offer.
    pub(super) default: Option<(&'static str, Option<&'static str>)>,
    pub(super) value: ValueKind,
}

const IS: &[(&str, &str)] = &[("is", "is"), ("is-not", "is-not")];
const DATE_METHODS: &[(&str, &str)] = &[
    ("after", "after"),
    ("before", "before"),
    ("between", "between"),
    ("last-3-days", "last 3 days"),
    ("last-7-days", "last 7 days"),
    ("last-15-days", "last 15 days"),
    ("last-30-days", "last 30 days"),
    ("this-week", "this week"),
    ("this-month", "this month"),
    ("this-quarter", "this quarter"),
    ("this-year", "this year"),
];

/// The conditions in the order of the `Add Filter Rule` menu.
pub(super) const FILTERS: &[FilterDef] = &[
    FilterDef {
        key: "favorite",
        name: "Favourited",
        icon: icons::FAVORITE.svg.as_bytes(),
        methods: &[("is", "is")],
        default: Some(("is", Some("true"))),
        value: ValueKind::Flag,
    },
    FilterDef {
        key: "tags",
        name: "Tags",
        icon: icons::TAG.svg.as_bytes(),
        methods: &[
            ("include-all", "contains all"),
            ("include-any-of", "contains one of"),
            ("not-include-all", "does not contains all"),
            ("not-include-any-of", "does not contains one of"),
            ("is-not-empty", "is not empty"),
            ("is-empty", "is empty"),
        ],
        default: Some(("is-not-empty", None)),
        value: ValueKind::Tags,
    },
    FilterDef {
        key: "updatedAt",
        name: "Updated",
        icon: icons::TODAY.svg.as_bytes(),
        methods: DATE_METHODS,
        default: Some(("this-week", None)),
        value: ValueKind::Date,
    },
    FilterDef {
        key: "createdAt",
        name: "Created",
        icon: icons::NOW.svg.as_bytes(),
        methods: DATE_METHODS,
        default: Some(("this-week", None)),
        value: ValueKind::Date,
    },
    FilterDef {
        key: "pageWidth",
        name: "Page width",
        icon: icons::PAGE_WIDTH.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("fullWidth"))),
        value: ValueKind::Choice(&[("standard", "Standard"), ("fullWidth", "Full width")]),
    },
    FilterDef {
        key: "docPrimaryMode",
        name: "Doc mode",
        icon: icons::PAGE.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("page"))),
        value: ValueKind::Choice(&[("page", "Page"), ("edgeless", "Edgeless")]),
    },
    FilterDef {
        key: "journal",
        name: "Journal",
        icon: icons::TODAY.svg.as_bytes(),
        methods: IS,
        default: Some(("is", Some("true"))),
        value: ValueKind::Flag,
    },
    FilterDef {
        key: "title",
        name: "Title",
        icon: icons::TEXT.svg.as_bytes(),
        methods: &[("match", "contains")],
        default: None,
        value: ValueKind::Text,
    },
];

pub(super) fn definition(filter: &CollectionFilter) -> Option<&'static FilterDef> {
    (filter.kind == "system")
        .then(|| FILTERS.iter().find(|def| def.key == filter.key))
        .flatten()
}

/// Whether the condition shows a value after its method.
pub(super) fn has_value(def: &FilterDef, method: &str) -> bool {
    match def.value {
        ValueKind::Tags => method.starts_with("include") || method.starts_with("not-include"),
        ValueKind::Date => matches!(method, "after" | "before" | "between"),
        ValueKind::Flag | ValueKind::Choice(_) | ValueKind::Text => true,
    }
}

impl CollectionEditor {
    /// Add a condition with the default method and value of `key`.
    pub(crate) fn add_filter(&mut self, key: &str) -> Option<usize> {
        let def = FILTERS.iter().find(|def| def.key == key)?;
        let (method, value) = def.default?;
        self.value.filters.push(CollectionFilter {
            kind: "system".into(),
            key: key.into(),
            method: method.into(),
            value: value.map(Into::into),
        });
        Some(self.value.filters.len() - 1)
    }

    /// Change the method of a condition. A value that the new method does not read is removed.
    pub(crate) fn set_filter_method(&mut self, index: usize, method: &str) {
        let Some(filter) = self.value.filters.get_mut(index) else {
            return;
        };
        let date_value = |method: &str| matches!(method, "after" | "before" | "between");
        if definition(filter).is_some_and(|def| {
            matches!(def.value, ValueKind::Date) && date_value(&filter.method) != date_value(method)
        }) {
            filter.value = None;
        }
        filter.method = method.into();
    }

    pub(crate) fn set_filter_value(&mut self, index: usize, value: Option<String>) {
        if let Some(filter) = self.value.filters.get_mut(index) {
            filter.value = value;
        }
    }

    /// Add the tag to the value of a tag condition, or remove it when the value has it.
    pub(crate) fn toggle_filter_tag(&mut self, index: usize, tag: &str) {
        let Some(filter) = self.value.filters.get_mut(index) else {
            return;
        };
        let mut ids: Vec<&str> = filter
            .value
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|id| !id.is_empty())
            .collect();
        match ids.iter().position(|id| *id == tag) {
            Some(position) => {
                ids.remove(position);
            }
            None => ids.push(tag),
        }
        filter.value = Some(ids.join(","));
    }

    pub(crate) fn remove_filter(&mut self, index: usize) {
        if index < self.value.filters.len() {
            self.value.filters.remove(index);
        }
    }
}

/// The conditions and the add button.
pub(super) fn render(
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    ecx: &EditorCx,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let palette = ecx.palette;
    let mut bar = div().flex().flex_wrap().items_center().gap(px(10.0));
    for (index, filter) in editor.value.filters.iter().enumerate() {
        let count = editor.value.filters.len();
        bar = bar.child(condition(
            (index, count, editor.resets),
            filter,
            store,
            ecx,
            window,
            app,
        ));
    }
    let open = {
        let ecx = ecx.clone();
        move |event: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            app.stop_propagation();
            ecx.open_menu(EditorMenu::AddFilter, event.position(), window, app);
        }
    };
    let plus = svg()
        .data(icons::PLUS.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(palette.text_secondary);
    let add = div()
        .id("desktop.collection_editor.add_filter")
        .snapshot(
            "desktop.collection_editor.add_filter",
            Some("desktop.collection_editor"),
        )
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color))
        .on_click(open);
    bar.child(if editor.value.filters.is_empty() {
        add.h(px(32.0))
            .px(px(12.0))
            .border_1()
            .border_color(palette.border)
            .text_size(px(14.0))
            .child(plus)
            .child(ecx.t.add_filter_rule)
    } else {
        add.size(px(24.0)).justify_center().child(plus)
    })
}

fn condition(
    (index, count, resets): (usize, usize, u64),
    filter: &CollectionFilter,
    store: &DesktopDocStore,
    ecx: &EditorCx,
    window: &mut Window,
    app: &mut App,
) -> Stateful<Div> {
    let palette = ecx.palette;
    let def = definition(filter);
    let segment = |id: &'static str, label: SharedString, menu: EditorMenu, muted: bool| {
        let ecx = ecx.clone();
        div()
            .id((id, index))
            .snapshot(
                ui::snap_id!("{id}.{index}"),
                Some("desktop.collection_editor"),
            )
            .snapshot_text(label.clone())
            .min_w_0()
            .truncate()
            .px(px(4.0))
            .rounded(px(4.0))
            .line_height(px(22.0))
            .text_color(if muted {
                palette.text_secondary
            } else {
                palette.text_primary
            })
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .child(label)
            .on_click(move |event, window, app| {
                app.stop_propagation();
                ecx.open_menu(menu, event.position(), window, app);
            })
    };
    let mut chip = super::max_width(div(), ui::relative(1.0))
        .id(("desktop.collection_editor.filter", index))
        .snapshot(
            ui::snap_id!("desktop.collection_editor.filter.{index}"),
            Some("desktop.collection_editor"),
        )
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(32.0))
        .px(px(8.0))
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_size(px(14.0));
    let Some(def) = def else {
        // `UnknownFilterCondition`: this client neither shows nor edits the condition.
        chip = chip.child(
            div()
                .min_w_0()
                .truncate()
                .text_color(palette.text_muted)
                .child(format!("{} {}", filter.key, filter.method)),
        );
        return chip.child(remove_button(index, ecx));
    };
    chip = chip.child(
        div()
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .pr(px(4.0))
            .child(
                svg()
                    .data(def.icon)
                    .size(px(18.0))
                    .mr(px(6.0))
                    .text_color(palette.text_secondary),
            )
            .child(def.name),
    );
    let method = def
        .methods
        .iter()
        .find(|(method, _)| *method == filter.method)
        .map_or("unknown", |(_, label)| label);
    if def.methods.len() > 1 {
        chip = chip.child(segment(
            "desktop.collection_editor.filter.method",
            method.into(),
            EditorMenu::Method(index),
            true,
        ));
    }
    if has_value(def, &filter.method) {
        let value = filter.value.clone().unwrap_or_default();
        chip = chip.child(match def.value {
            ValueKind::Date | ValueKind::Text => {
                // A new field takes the stored value, so a field of another condition count
                // or index, or a field from before `Reset`, never shows a stale value.
                let field = ecx.field(
                    (
                        if matches!(def.value, ValueKind::Date) {
                            "desktop.collection_editor.filter.date"
                        } else {
                            "desktop.collection_editor.filter.text"
                        },
                        Some(index),
                        ui::hash(&(index, count, resets)),
                    ),
                    if matches!(def.value, ValueKind::Date) {
                        if filter.method == "between" {
                            "YYYY-MM-DD,YYYY-MM-DD"
                        } else {
                            "YYYY-MM-DD"
                        }
                    } else {
                        ecx.t.empty_value
                    },
                    &value,
                    14.0,
                    window,
                    app,
                    move |editor, text| editor.set_filter_value(index, Some(text.to_owned())),
                );
                div()
                    .w(px(if filter.method == "between" {
                        196.0
                    } else {
                        112.0
                    }))
                    .child(field)
                    .into_any_element()
            }
            kind => {
                let label = value_label(kind, &value, store, ecx.locale);
                let empty = label.is_empty();
                segment(
                    "desktop.collection_editor.filter.value",
                    if empty {
                        ecx.t.empty_value.into()
                    } else {
                        label.into()
                    },
                    EditorMenu::Value(index),
                    empty,
                )
                .into_any_element()
            }
        });
    }
    chip.child(remove_button(index, ecx))
}

fn value_label(
    kind: ValueKind,
    value: &str,
    store: &DesktopDocStore,
    locale: crate::i18n::Locale,
) -> String {
    match kind {
        ValueKind::Tags => value
            .split(',')
            .filter(|id| !id.is_empty())
            .map(|id| store.tag_label(id))
            .collect::<Vec<_>>()
            .join(", "),
        ValueKind::Flag => match value {
            "true" => crate::i18n::bool_label(locale, true).into(),
            "false" => crate::i18n::bool_label(locale, false).into(),
            _ => String::new(),
        },
        ValueKind::Choice(choices) => choices
            .iter()
            .find(|(stored, _)| *stored == value)
            .map_or_else(String::new, |(_, label)| (*label).into()),
        ValueKind::Date | ValueKind::Text => value.into(),
    }
}

fn remove_button(index: usize, ecx: &EditorCx) -> impl IntoElement {
    let (palette, ecx) = (ecx.palette, ecx.clone());
    div()
        .id(("desktop.collection_editor.filter.remove", index))
        .snapshot(
            ui::snap_id!("desktop.collection_editor.filter.remove.{index}"),
            Some("desktop.collection_editor"),
        )
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .pl(px(4.0))
        .cursor_pointer()
        .child(
            svg()
                .data(icons::CLOSE.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
        .on_click(move |_, _, app| {
            app.stop_propagation();
            ecx.set_menu(app, None);
            ecx.edit(app, |editor| editor.remove_filter(index));
        })
}
