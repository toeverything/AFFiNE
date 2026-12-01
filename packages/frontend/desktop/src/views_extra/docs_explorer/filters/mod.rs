//! `Filters`: the filter conditions of a collection draft in `EditCollection`, or of the
//! temporary filters of `All Docs`. Both show the same bar and menus, and both match documents
//! with `CompiledCollection` of the store.

mod definition;
mod menu;
mod people;

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use affine_client::remote::WorkspaceMember;

use affine_i18n::Key;
use definition::{definition, method_label};
use ui_i18n::Locale;

use super::resolve_overview_tag_color;

use affine_store::workspace_db::CollectionFilter;
use ui::{
    App, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    all_docs_filters::AllDocsFilters, max_width, popup_anchor::TriggerBounds, text_field::TextField,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette, doc_store::DesktopDocStore,
    motion::anchored_overlay::trigger_probe, workbench::DesktopShellView,
};

pub(super) use menu::{handle_key, render as render_menu};

/// The open menu of a filter bar, or the button that opens it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FilterMenu {
    AddFilter,
    Method(usize),
    Value(usize),
}

/// The open menu of one filter bar and the button that opened it, the menu row that the arrow
/// keys moved to, and the scroll of a tall menu.
#[derive(Default)]
pub(crate) struct FilterMenuState {
    pub(super) menu: Option<(FilterMenu, FilterMenu)>,
    /// The bounds of each button that opens a menu. A button writes them while the bar paints,
    /// so the open menu follows its button.
    triggers: RefCell<HashMap<FilterMenu, TriggerBounds>>,
    pub(super) highlight: Option<usize>,
    highlighted_property: Option<String>,
    rendered_add_rows: RefCell<Vec<Option<String>>>,
    pub(super) focus_field: Option<usize>,
    scroll: f32,
    search: Option<Entity<TextField>>,
    query: String,
    focus_search: bool,
}

/// Where a filter bar keeps its conditions.
#[derive(Clone)]
pub(crate) enum FilterOwner {
    /// The draft of the open collection editor.
    CollectionEditor,
    /// The temporary filters of an `All Docs` list.
    AllDocs(Entity<AllDocsFilters>),
}

/// Everything that a filter bar and its menus read and change.
#[derive(Clone)]
pub(crate) struct FilterCx {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) owner: FilterOwner,
    pub(super) menu: Entity<FilterMenuState>,
    /// The focus that takes the keys of an open menu.
    pub(super) focus: FocusHandle,
    /// Tells apart the text fields of two openings of the bar.
    pub(super) session: i64,
    /// The snapshot parent, and the prefix of the snapshot IDs of the bar.
    pub(super) root: &'static str,
    pub(super) palette: DesktopPalette,
    pub(super) theme: ThemeMode,
    pub(super) locale: Locale,
    pub(super) people: (Option<Rc<[WorkspaceMember]>>, bool),
}

/// The snapshot root of the filter bar in `All Docs`.
pub(super) const ALL_DOCS_ROOT: &str = "desktop.explorer.filters";

impl FilterCx {
    /// The snapshot parent of the rows of the open menu.
    fn menu_root(&self) -> &'static str {
        match self.owner {
            FilterOwner::CollectionEditor => "desktop.collection_editor.menu",
            FilterOwner::AllDocs(_) => "desktop.explorer.filters.menu",
        }
    }

    /// The snapshot ID of row `row` of the open menu.
    fn menu_item_id(&self, row: usize) -> ui::SnapshotId {
        match self.owner {
            FilterOwner::CollectionEditor => {
                ui::snap_id!("desktop.collection_editor.menu.item.{row}")
            }
            FilterOwner::AllDocs(_) => ui::snap_id!("desktop.explorer.filters.menu.item.{row}"),
        }
    }

    /// The snapshot ID of the remove button of condition `index`.
    fn remove_id(&self, index: usize) -> ui::SnapshotId {
        match self.owner {
            FilterOwner::CollectionEditor => {
                ui::snap_id!("desktop.collection_editor.filter.remove.{index}")
            }
            FilterOwner::AllDocs(_) => {
                ui::snap_id!("desktop.explorer.filters.filter.remove.{index}")
            }
        }
    }

    /// The conditions of the owner, or `None` when the owner holds none.
    pub(super) fn filters<'a>(&self, app: &'a App) -> Option<&'a [CollectionFilter]> {
        match &self.owner {
            FilterOwner::CollectionEditor => self
                .shell
                .read(app)
                .state
                .collection_editor
                .as_ref()
                .map(|editor| editor.value.filters.as_slice()),
            FilterOwner::AllDocs(filters) => filters.read(app).filters.as_deref(),
        }
    }

    pub(super) fn edit(&self, app: &mut App, change: impl FnOnce(&mut Vec<CollectionFilter>)) {
        match &self.owner {
            FilterOwner::CollectionEditor => self.shell.update(app, |shell, cx| {
                if let Some(editor) = shell.state.collection_editor.as_mut() {
                    change(&mut editor.value.filters);
                    cx.notify();
                }
            }),
            FilterOwner::AllDocs(filters) => {
                filters.update(app, |filters, cx| {
                    if let Some(list) = filters.filters.as_mut() {
                        change(list);
                        cx.notify();
                    }
                });
                self.shell.update(app, |_, cx| cx.notify());
            }
        }
    }

    /// The bounds of the button that opens `menu`.
    fn trigger(&self, menu: FilterMenu, app: &App) -> TriggerBounds {
        self.menu
            .read(app)
            .triggers
            .borrow_mut()
            .entry(menu)
            .or_default()
            .clone()
    }

    /// Set the open menu and the button that opened it. A menu that a row opens keeps the
    /// button of the menu before it.
    pub(super) fn set_menu(&self, app: &mut App, menu: Option<(FilterMenu, FilterMenu)>) {
        let changed = self.menu.read(app).menu.map(|(open, _)| open) != menu.map(|(open, _)| open);
        let search = if changed && self.people_index(menu.map(|(open, _)| open), app).is_some() {
            Some(people::search(self, app))
        } else {
            None
        };
        let read_members = search.is_some();
        self.menu.update(app, |state, cx| {
            if changed {
                state.highlight = None;
                state.highlighted_property = None;
                state.rendered_add_rows.get_mut().clear();
                state.scroll = 0.0;
                state.query.clear();
                state.focus_search = read_members;
                state.search = search;
            }
            state.menu = menu;
            cx.notify();
        });
        self.shell.update(app, |shell, cx| {
            if read_members {
                shell.request_filter_members(self.menu.entity_id(), "", false, cx);
            } else if changed {
                shell.cancel_filter_members(self.menu.entity_id());
            }
            cx.notify();
        });
    }

    fn people_index(&self, menu: Option<FilterMenu>, app: &App) -> Option<usize> {
        let FilterMenu::Value(index) = menu? else {
            return None;
        };
        let filter = self.filters(app)?.get(index)?;
        let store = &self.shell.read(app).state.store;
        matches!(definition(filter, store)?.0.value, ValueKind::People).then_some(index)
    }

    /// Open `menu` below its button, and move the focus to the owner so that the arrow keys,
    /// `Enter`, and `Escape` reach the menu.
    pub(super) fn open_menu(&self, menu: FilterMenu, window: &mut Window, app: &mut App) {
        window.focus(&self.focus, app);
        self.set_menu(app, Some((menu, menu)));
    }

    /// A one-line field whose edits write the value of condition `index`. A new `slot` makes a
    /// new field that shows `text`.
    fn field(
        &self,
        (name, index, slot): (&'static str, usize, u64),
        placeholder: &'static str,
        text: &str,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<TextField> {
        let (owner, root, shell) = (self.clone(), self.root, self.shell.clone());
        let key = ElementId::NamedInteger(
            SharedString::from(format!("{root}.{name}.{}", self.session)),
            slot,
        );
        window.use_keyed_state(key, app, move |_, cx| {
            TextField::new(
                cx.focus_handle(),
                shell,
                (format!("{root}.{name}.{index}").into(), root),
                placeholder,
                text.to_owned(),
                move |text, app| {
                    let text = text.to_owned();
                    owner.edit(app, |filters| filters.set_value(index, Some(text)));
                },
            )
            .plain(14.0)
        })
    }
}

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

const IS: &[&str] = &["is", "is-not"];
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

/// The input shape expected by a filter method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ValueShape {
    None,
    SingleDate,
    DateRange,
    Tags,
    Other,
}

fn value_shape(def: &FilterDef, method: &str) -> ValueShape {
    match def.value {
        ValueKind::Tags => {
            if has_value(def, method) {
                ValueShape::Tags
            } else {
                ValueShape::None
            }
        }
        ValueKind::Date => match method {
            "after" | "before" => ValueShape::SingleDate,
            "between" => ValueShape::DateRange,
            _ => ValueShape::None,
        },
        _ if has_value(def, method) => ValueShape::Other,
        _ => ValueShape::None,
    }
}

/// Whether the condition shows a value after its method.
pub(super) fn has_value(def: &FilterDef, method: &str) -> bool {
    match def.value {
        ValueKind::Tags => method.starts_with("include") || method.starts_with("not-include"),
        ValueKind::Date => matches!(method, "after" | "before" | "between"),
        ValueKind::Text | ValueKind::Number => !matches!(method, "is-empty" | "is-not-empty"),
        ValueKind::Flag | ValueKind::Choice(_) | ValueKind::People => true,
    }
}

/// The changes that the bar and its menus make to a list of conditions.
pub(super) trait FilterEdits {
    fn add_filter(&mut self, kind: &str, key: &str, def: FilterDef) -> Option<usize>;
    fn set_method(&mut self, index: usize, method: &str, def: FilterDef);
    fn set_value(&mut self, index: usize, value: Option<String>);
    fn toggle_tag(&mut self, index: usize, tag: &str);
    fn remove_filter(&mut self, index: usize);
}

impl FilterEdits for Vec<CollectionFilter> {
    /// Add a condition with the default method and value of `key`.
    fn add_filter(&mut self, kind: &str, key: &str, def: FilterDef) -> Option<usize> {
        let (method, value) = def.default?;
        self.push(CollectionFilter {
            kind: kind.into(),
            key: key.into(),
            method: method.into(),
            value: value.map(Into::into),
        });
        Some(self.len() - 1)
    }

    /// Change the method of a condition. A value whose shape does not match the new method is
    /// cleared.
    fn set_method(&mut self, index: usize, method: &str, def: FilterDef) {
        let Some(filter) = self.get_mut(index) else {
            return;
        };
        if value_shape(&def, &filter.method) != value_shape(&def, method) {
            filter.value = None;
        }
        filter.method = method.into();
    }

    fn set_value(&mut self, index: usize, value: Option<String>) {
        if let Some(filter) = self.get_mut(index) {
            filter.value = value;
        }
    }

    /// Add the tag to the value of a tag condition, or remove it when the value has it.
    fn toggle_tag(&mut self, index: usize, tag: &str) {
        let Some(filter) = self.get_mut(index) else {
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

    fn remove_filter(&mut self, index: usize) {
        if index < self.len() {
            self.remove(index);
        }
    }
}

/// The conditions and the add button. `resets` counts the resets of the conditions, so that
/// a field from before a reset never shows a stale value.
pub(super) fn render(
    filters: &[CollectionFilter],
    resets: u64,
    store: &DesktopDocStore,
    fcx: &FilterCx,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (palette, root) = (fcx.palette, fcx.root);
    // Each button writes its bounds again while this frame paints. The bounds of a button that
    // this frame does not show stay empty, so its open menu closes.
    for bounds in fcx.menu.read(app).triggers.borrow().values() {
        bounds.set(None);
    }
    let mut bar = div().flex().flex_wrap().items_center().gap(px(10.0));
    for (index, filter) in filters.iter().enumerate() {
        bar = bar.child(condition(
            (index, filters.len(), resets),
            filter,
            store,
            fcx,
            window,
            app,
        ));
    }
    let open = {
        let fcx = fcx.clone();
        move |_: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            app.stop_propagation();
            fcx.open_menu(FilterMenu::AddFilter, window, app);
        }
    };
    let plus = svg()
        .data(icons::PLUS.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(palette.text_secondary);
    let add = div()
        .id("filters.add")
        .snapshot(ui::snap_id!("{root}.add_filter"), Some(root))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color))
        .on_click(open)
        .relative()
        .child(trigger_probe(fcx.trigger(FilterMenu::AddFilter, app)));
    bar.child(if filters.is_empty() {
        add.h(px(32.0))
            .px(px(12.0))
            .border_1()
            .border_color(palette.border)
            .text_size(px(14.0))
            .child(plus)
            .child(Key::ShellWorkbenchAddFilterRule.t(fcx.locale))
    } else {
        add.size(px(24.0)).justify_center().child(plus)
    })
}

fn condition(
    (index, count, resets): (usize, usize, u64),
    filter: &CollectionFilter,
    store: &DesktopDocStore,
    fcx: &FilterCx,
    window: &mut Window,
    app: &mut App,
) -> Stateful<Div> {
    let (palette, root) = (fcx.palette, fcx.root);
    let def = definition(filter, store);
    let segment = |id: &'static str,
                   label: SharedString,
                   (menu, trigger): (FilterMenu, TriggerBounds),
                   muted: bool,
                   content: Option<ui::AnyElement>| {
        let fcx = fcx.clone();
        div()
            .id((id, index))
            .snapshot(ui::snap_id!("{root}.{id}.{index}"), Some(root))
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
            .child(content.unwrap_or_else(|| label.into_any_element()))
            .relative()
            .child(trigger_probe(trigger))
            .on_click(move |_, window, app| {
                app.stop_propagation();
                fcx.open_menu(menu, window, app);
            })
    };
    let mut chip = max_width(div(), ui::relative(1.0))
        .id(("filters.condition", index))
        .snapshot(ui::snap_id!("{root}.filter.{index}"), Some(root))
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
    let Some((def, custom_name)) = def else {
        // `UnknownFilterCondition`: this client neither shows nor edits the condition.
        chip = chip.child(
            div()
                .min_w_0()
                .truncate()
                .text_color(palette.text_muted)
                .child(format!("{} {}", filter.key, filter.method)),
        );
        return chip.child(remove_button(index, fcx));
    };
    let field_name = custom_name.unwrap_or_else(|| def.name(fcx.locale).to_owned());
    chip = chip.snapshot_text(field_name.clone()).child(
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
            .child(field_name),
    );
    let method = def
        .methods
        .iter()
        .find(|method| **method == filter.method)
        .map_or("unknown", |method| method_label(fcx.locale, method));
    if def.methods.len() > 1 || matches!(def.value, ValueKind::People) {
        let menu = FilterMenu::Method(index);
        chip = chip.child(segment(
            "filter.method",
            method.into(),
            (menu, fcx.trigger(menu, app)),
            true,
            None,
        ));
    }
    if has_value(&def, &filter.method) {
        let value = filter.value.clone().unwrap_or_default();
        chip = chip.child(match def.value {
            ValueKind::Date | ValueKind::Text | ValueKind::Number => {
                // A new field takes the stored value, so a field of another condition count,
                // index, value shape, or from before `Reset` never shows a stale value.
                let shape = value_shape(&def, &filter.method);
                let field = fcx.field(
                    (
                        if matches!(def.value, ValueKind::Date) {
                            "filter.date"
                        } else {
                            "filter.text"
                        },
                        index,
                        ui::hash(&(index, count, resets, shape)),
                    ),
                    if matches!(def.value, ValueKind::Date) {
                        if filter.method == "between" {
                            "YYYY-MM-DD,YYYY-MM-DD"
                        } else {
                            "YYYY-MM-DD"
                        }
                    } else {
                        Key::ShellWorkbenchEmptyValue.t(fcx.locale)
                    },
                    &value,
                    window,
                    app,
                );
                if fcx.menu.read(app).focus_field == Some(index) {
                    let focus = field.read(app).focus.clone();
                    window.focus(&focus, app);
                    fcx.menu.update(app, |state, _| state.focus_field = None);
                }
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
                let label = value_label(kind, &value, store, fcx.locale);
                let empty = label.is_empty();
                let menu = FilterMenu::Value(index);
                segment(
                    "filter.value",
                    if empty {
                        Key::ShellWorkbenchEmptyValue.t(fcx.locale).into()
                    } else {
                        label.into()
                    },
                    (menu, fcx.trigger(menu, app)),
                    empty,
                    (matches!(kind, ValueKind::People) && !empty)
                        .then(|| people::chips(&value, store, fcx, None).into_any_element()),
                )
                .into_any_element()
            }
        });
    }
    chip.child(remove_button(index, fcx))
}

fn value_label(kind: ValueKind, value: &str, store: &DesktopDocStore, locale: Locale) -> String {
    match kind {
        ValueKind::Tags => value
            .split(',')
            .filter(|id| !id.is_empty())
            .map(|id| store.tag_label(id))
            .collect::<Vec<_>>()
            .join(", "),
        ValueKind::Flag => match value {
            "true" => crate::locale_format::bool_label(locale, true).into(),
            "false" => crate::locale_format::bool_label(locale, false).into(),
            _ => String::new(),
        },
        ValueKind::Choice(choices) => choices
            .iter()
            .find(|stored| **stored == value)
            .map_or_else(String::new, |stored| choice_label(stored, locale).into()),
        ValueKind::People => value
            .split(',')
            .filter(|id| !id.is_empty())
            .map(|id| {
                store
                    .member_display_name(id)
                    .unwrap_or(Key::DocPageHeaderNoRecord.t(locale))
            })
            .collect::<Vec<_>>()
            .join(", "),
        ValueKind::Date | ValueKind::Text | ValueKind::Number => value.into(),
    }
}

fn remove_button(index: usize, fcx: &FilterCx) -> impl IntoElement {
    let (palette, root, fcx) = (fcx.palette, fcx.root, fcx.clone());
    div()
        .id(("filters.remove", index))
        .snapshot(fcx.remove_id(index), Some(root))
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
            fcx.set_menu(app, None);
            fcx.edit(app, |filters| filters.remove_filter(index));
        })
}
