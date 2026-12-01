//! The menus of the filters: `Add Filter Rule`, and the method and value menus of each
//! condition. A menu taller than the window scrolls, and the arrow keys, `Enter`, and `Space`
//! choose a row as a click does.

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use affine_store::workspace_db::CollectionFilter;

use super::{
    FILTERS, FilterCx, FilterEdits as _, FilterMenu, ValueKind, choice_label,
    definition::{definition, method_label, property_filter, workspace_filter},
    has_value,
};
use crate::{
    DesktopFlexExt as _,
    doc_store::{DesktopDocStore, SYSTEM_PROPERTIES, WorkspaceKind},
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement},
};

/// The height of one menu row.
const ROW_HEIGHT: f32 = 32.0;
/// The height of the title and its divider: `2px` padding around a 22 px line, and the 1 px
/// divider with 4 px margins.
const TITLE_HEIGHT: f32 = 35.0;
/// The padding and the border of the panel.
const CHROME_HEIGHT: f32 = 10.0;
/// The space that the menu keeps from the top and the bottom of the window.
const WINDOW_MARGIN: f32 = 8.0;

/// What a row does to the conditions. It returns the menu to show next.
type Action = Box<dyn Fn(&mut Vec<CollectionFilter>) -> Option<FilterMenu>>;

struct MenuRow {
    label: SharedString,
    icon: Option<&'static [u8]>,
    dot: Option<ui::Hsla>,
    checked: bool,
    property: Option<String>,
    member_avatar: bool,
    action: Action,
}

/// The title and the rows of `menu`, or `None` for a menu that has no rows to choose.
fn menu_rows(
    menu: FilterMenu,
    filters: &[CollectionFilter],
    store: &DesktopDocStore,
    fcx: &FilterCx,
    query: &str,
) -> Option<(Option<&'static str>, Vec<MenuRow>)> {
    let row = |label: SharedString, icon, checked, action: Action| MenuRow {
        label,
        icon,
        dot: None,
        checked,
        property: None,
        member_avatar: false,
        action,
    };
    let mut rows = Vec::new();
    match menu {
        FilterMenu::AddFilter => {
            let people_available = store.active_workspace().kind == WorkspaceKind::Cloud;
            for &def in FILTERS.iter().filter(|def| {
                def.default.is_some()
                    && (!matches!(def.value, ValueKind::People) || people_available)
            }) {
                let key = def.key;
                rows.push(row(
                    def.name(fcx.locale).into(),
                    Some(def.icon),
                    false,
                    Box::new(move |filters| {
                        let index = filters.add_filter("system", key, def)?;
                        let opens_value = has_value(&def, &filters[index].method)
                            && !matches!(
                                def.value,
                                ValueKind::Date | ValueKind::Text | ValueKind::Number
                            );
                        opens_value.then_some(FilterMenu::Value(index))
                    }),
                ));
            }
            let read = affine_client::WorkspaceSession::custom_property_definitions;
            let properties = store
                .try_read_connected_property_db(read)
                .unwrap_or_else(|| read(store.directory.db()));
            let stored = properties.iter().filter_map(|property| {
                let def = property_filter(&property.property_type)?;
                (property.is_deleted != Some(true)
                    && !FILTERS.iter().any(|system| system.key == property.id))
                .then_some((property.id.as_str(), def, property.name.as_deref()))
            });
            let defaults = SYSTEM_PROPERTIES
                .into_iter()
                .map(|(id, _, _)| id)
                .filter_map(|id| {
                    if FILTERS.iter().any(|def| def.key == id)
                        || properties.iter().any(|row| row.id == id)
                    {
                        return None;
                    }
                    Some((id, property_filter(id)?, None))
                });
            for (id, def, name) in stored
                .chain(defaults)
                .filter(|(_, def, _)| !matches!(def.value, ValueKind::People) || people_available)
            {
                let name = name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| def.name(fcx.locale));
                let id = id.to_owned();
                let mut item = row(
                    name.to_owned().into(),
                    Some(def.icon),
                    false,
                    Box::new({
                        let id = id.clone();
                        move |filters| {
                            let index = filters.add_filter("property", &id, def)?;
                            let opens_value = has_value(&def, &filters[index].method)
                                && !matches!(
                                    def.value,
                                    ValueKind::Date | ValueKind::Text | ValueKind::Number
                                );
                            opens_value.then_some(FilterMenu::Value(index))
                        }
                    }),
                );
                item.property = Some(id);
                rows.push(item);
            }
            return Some((Some(Key::ShellWorkbenchFilter.t(fcx.locale)), rows));
        }
        FilterMenu::Method(index) => {
            let filter = filters.get(index)?;
            let (def, _) = definition(filter, store)?;
            for &method in def.methods {
                rows.push(row(
                    method_label(fcx.locale, method).into(),
                    None,
                    filter.method == method,
                    Box::new(move |filters| {
                        filters.set_method(index, method, def);
                        None
                    }),
                ));
            }
        }
        FilterMenu::Value(index) => {
            let filter = filters.get(index)?;
            let value = filter.value.as_deref().unwrap_or_default();
            match definition(filter, store)?.0.value {
                ValueKind::Tags => {
                    let selected: Vec<&str> = value.split(',').collect();
                    for (tag, _, _) in store.all_tags_with_counts() {
                        let checked = selected.contains(&tag.as_str());
                        let color = super::resolve_overview_tag_color(&tag, store, fcx.theme);
                        let mut item = row(
                            store.tag_label(&tag).into(),
                            None,
                            checked,
                            Box::new(move |filters| {
                                filters.toggle_tag(index, &tag);
                                Some(FilterMenu::Value(index))
                            }),
                        );
                        item.dot = Some(ui::rgb(color).into());
                        rows.push(item);
                    }
                }
                ValueKind::Flag => {
                    for (stored, label) in [
                        ("true", crate::locale_format::bool_label(fcx.locale, true)),
                        ("false", crate::locale_format::bool_label(fcx.locale, false)),
                    ] {
                        rows.push(row(
                            label.into(),
                            None,
                            value == stored,
                            Box::new(move |filters| {
                                filters.set_value(index, Some(stored.into()));
                                None
                            }),
                        ));
                    }
                }
                ValueKind::People => {
                    let mut add = |id: &str, label: &str| {
                        let checked = value.split(',').any(|selected| selected == id);
                        let id = id.to_owned();
                        let mut item = row(
                            label.to_owned().into(),
                            None,
                            checked,
                            Box::new(move |filters| {
                                filters.toggle_tag(index, &id);
                                Some(FilterMenu::Value(index))
                            }),
                        );
                        item.member_avatar = true;
                        rows.push(item);
                    };
                    if let Some(members) = fcx.people.0.as_deref() {
                        for member in members {
                            let Some(id) = member.user_id.as_deref() else {
                                continue;
                            };
                            let label = store
                                .member_display_name(id)
                                .unwrap_or(Key::DocPageHeaderNoRecord.t(fcx.locale));
                            add(id, label);
                        }
                    } else if !fcx.people.1 && store.active_workspace().kind == WorkspaceKind::Cloud
                    {
                        let mut creators: Vec<_> = store.member_labels().collect();
                        creators.sort_by_key(|(id, label)| (*label, *id));
                        let query = query.to_lowercase();
                        for (id, label) in creators {
                            if label.to_lowercase().contains(&query) {
                                add(id, label);
                            }
                        }
                    }
                }
                ValueKind::Choice(choices) => {
                    for &stored in choices {
                        rows.push(row(
                            choice_label(stored, fcx.locale).into(),
                            None,
                            value == stored,
                            Box::new(move |filters| {
                                filters.set_value(index, Some(stored.into()));
                                None
                            }),
                        ));
                    }
                }
                ValueKind::Date | ValueKind::Text | ValueKind::Number => return None,
            }
        }
    }
    Some((None, rows))
}

/// The height of the rows area in a window `viewport` pixels high, and the height of all rows.
const PEOPLE_ROW_HEIGHT: f32 = 34.0;

fn rows_height(count: usize, title: bool, people: bool, viewport: f32) -> (f32, f32) {
    let row = if people {
        PEOPLE_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    let total = count.max(1) as f32 * row;
    let header = if people {
        super::people::HEADER_HEIGHT
    } else if title {
        TITLE_HEIGHT
    } else {
        0.0
    };
    let room = viewport - 2.0 * WINDOW_MARGIN - CHROME_HEIGHT - header;
    let room = if people { room.min(200.0) } else { room };
    (total.min(room.max(row)), total)
}

/// The rows of the open menu with the conditions of the owner and the store of the shell.
fn open_rows(fcx: &FilterCx, app: &App) -> Option<(Option<&'static str>, Vec<MenuRow>)> {
    let state = fcx.menu.read(app);
    let menu = state.menu?.0;
    menu_rows(
        menu,
        fcx.filters(app)?,
        &fcx.shell.read(app).state.store,
        fcx,
        &state.query,
    )
}

/// Do what a click on row `row` of the open menu does.
pub(crate) fn choose(fcx: &FilterCx, row: usize, app: &mut App) {
    let state = fcx.menu.read(app);
    let Some((menu, _)) = state.menu else {
        return;
    };
    let property = state.highlighted_property.as_deref();
    let item = open_rows(fcx, app).and_then(|(_, rows)| match property {
        Some(id) => rows
            .into_iter()
            .find(|row| row.property.as_deref() == Some(id)),
        None => rows.into_iter().nth(row),
    });
    if let Some(item) = item {
        apply(fcx, menu, item.property.as_deref(), &item.action, app);
    } else if property.is_some() {
        fcx.menu.update(app, |state, cx| {
            state.highlight = None;
            state.highlighted_property = None;
            cx.notify();
        });
        fcx.shell.update(app, |_, cx| cx.notify());
    }
}

fn apply(fcx: &FilterCx, menu: FilterMenu, property: Option<&str>, action: &Action, app: &mut App) {
    let Some((open, anchor)) = fcx.menu.read(app).menu.filter(|(open, _)| *open == menu) else {
        return;
    };
    if property.is_some_and(|id| workspace_filter(&fcx.shell.read(app).state.store, id).is_none()) {
        return;
    }
    let method_index = match open {
        FilterMenu::Method(index) => Some(index),
        _ => None,
    };
    let mut next = None;
    fcx.edit(app, |filters| next = action(filters));
    let focus_field = method_index.filter(|&index| {
        fcx.filters(app)
            .and_then(|filters| filters.get(index))
            .is_some_and(|filter| {
                definition(filter, &fcx.shell.read(app).state.store).is_some_and(|(def, _)| {
                    matches!(
                        def.value,
                        ValueKind::Date | ValueKind::Text | ValueKind::Number
                    ) && has_value(&def, &filter.method)
                })
            })
    });
    fcx.menu
        .update(app, |state, _| state.focus_field = focus_field);
    fcx.set_menu(app, next.map(|next| (next, anchor)));
}

/// Move the highlight of the open menu `step` rows down, and scroll the row into view.
pub(crate) fn move_highlight(fcx: &FilterCx, step: isize, window: &Window, app: &mut App) {
    let is_add = fcx
        .menu
        .read(app)
        .menu
        .is_some_and(|(menu, _)| menu == FilterMenu::AddFilter);
    let (has_title, count) = if is_add {
        (true, fcx.menu.read(app).rendered_add_rows.borrow().len())
    } else if let Some((title, rows)) = open_rows(fcx, app) {
        (title.is_some(), rows.len())
    } else {
        return;
    };
    if count == 0 {
        return;
    }
    let people = fcx.menu.read(app).search.is_some();
    let (height, _) = rows_height(
        count,
        has_title,
        people,
        f32::from(window.viewport_size().height),
    );
    let row_height = if people {
        PEOPLE_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    fcx.menu.update(app, |state, cx| {
        let rendered = state.rendered_add_rows.get_mut();
        let current = match state.highlighted_property.as_deref() {
            Some(id) => rendered
                .iter()
                .position(|property| property.as_deref() == Some(id)),
            None => state.highlight,
        };
        let row = match current {
            None if step > 0 => 0,
            None => count - 1,
            Some(row) => (row as isize + step).rem_euclid(count as isize) as usize,
        };
        state.highlight = Some(row);
        state.highlighted_property = rendered.get(row).cloned().flatten();
        let top = row as f32 * row_height;
        state.scroll = state.scroll.min(top).max(top + row_height - height);
        cx.notify();
    });
    fcx.shell.update(app, |_, cx| cx.notify());
}

pub(crate) fn handle_key(fcx: &FilterCx, key: &str, window: &mut Window, app: &mut App) -> bool {
    let state = fcx.menu.read(app);
    if state.menu.is_none() {
        return false;
    }
    match key {
        "escape" => {
            fcx.set_menu(app, None);
            window.focus(&fcx.focus, app);
        }
        "down" => move_highlight(fcx, 1, window, app),
        "up" => move_highlight(fcx, -1, window, app),
        "enter" | "space" if key == "enter" || state.search.is_none() => {
            if let Some(row) = state.highlight {
                choose(fcx, row, app);
            }
        }
        _ => return false,
    }
    true
}

/// The panel of the open menu in a window `viewport` pixels high, at the menu's position.
pub(crate) fn render(
    filters: &[CollectionFilter],
    store: &DesktopDocStore,
    fcx: &FilterCx,
    window: &mut Window,
    app: &mut App,
) -> Option<ui::AnyElement> {
    let (palette, root) = (fcx.palette, fcx.root);
    if fcx.menu.read(app).focus_search {
        let focus = fcx.menu.read(app).search.as_ref()?.read(app).focus.clone();
        window.focus(&focus, app);
        fcx.menu.update(app, |state, _| state.focus_search = false);
    }
    let state = fcx.menu.read(app);
    let (menu, trigger) = state.menu?;
    let search = state.search.clone();
    let people = search.is_some();
    let row_height = if people {
        PEOPLE_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    let (title, rows) = menu_rows(menu, filters, store, fcx, &state.query)?;
    if menu == FilterMenu::AddFilter {
        let mut rendered = state.rendered_add_rows.borrow_mut();
        rendered.clear();
        rendered.extend(rows.iter().map(|row| row.property.clone()));
    }
    let viewport = window.viewport_size();
    let (height, total) = rows_height(
        rows.len(),
        title.is_some(),
        people,
        f32::from(viewport.height),
    );
    let max_scroll = total - height;
    let offset = ScrollAxis::new(state.scroll, max_scroll).offset;
    let highlight = match state.highlighted_property.as_deref() {
        Some(id) => rows
            .iter()
            .position(|row| row.property.as_deref() == Some(id)),
        None => state.highlight,
    };
    let close = fcx.clone();
    let mut panel = div()
        .id("filters.menu")
        .snapshot(ui::snap_id!("{root}.menu"), Some(ui::snap_id!("{root}")))
        .occlude()
        .flex()
        .flex_col()
        .w(px(if people {
            400.0_f32.min((f32::from(viewport.width) - 16.0).max(0.0))
        } else {
            230.0
        }))
        .overflow_hidden()
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(fcx.theme, "--affine-menu-shadow"))
        .on_click(|_, _, app| app.stop_propagation());
    if let Some(title) = title {
        panel = panel
            .child(
                div()
                    .px(px(12.0))
                    .py(px(2.0))
                    .text_size(px(14.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .line_height(px(22.0))
                    .child(title),
            )
            .child(div().h(px(1.0)).my(px(4.0)).bg(palette.border));
    }
    if let Some(search) = search
        && let FilterMenu::Value(index) = menu
        && let Some(filter) = filters.get(index)
    {
        let keys = fcx.clone();
        let input = search.clone();
        panel = panel
            .capture_key_down(move |event, window, app| {
                let stroke = &event.keystroke;
                let key = stroke.key.as_str();
                if matches!(key, "up" | "down")
                    && !stroke.modifiers.modified()
                    && !input.read(app).composing()
                    && handle_key(&keys, key, window, app)
                {
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(super::people::header(
                filter.value.as_deref().unwrap_or_default(),
                index,
                search,
                store,
                fcx,
            ));
    }
    let mut list = div().relative().top(px(-offset)).flex().flex_col();
    if rows.is_empty() {
        list = list.child(
            div()
                .h(px(row_height))
                .px(px(8.0))
                .py(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .child(
                    if people {
                        if fcx.people.1 {
                            Key::SettingsWorkspaceLoadingMembers
                        } else {
                            Key::SettingsWorkspaceNoMembers
                        }
                    } else {
                        Key::ShellWorkbenchNoTags
                    }
                    .t(fcx.locale),
                ),
        );
    }
    let menu_parent = fcx.menu_root();
    for (row, item) in rows.into_iter().enumerate() {
        let fcx = fcx.clone();
        list = list.child(
            div()
                .id(("filters.menu.item", row))
                .snapshot(fcx.menu_item_id(row), Some(ui::snap_id!("{menu_parent}")))
                .snapshot_text(item.label.clone())
                .snapshot_focused(item.checked)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(8.0))
                .h(px(row_height))
                .px(px(8.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .cursor_pointer()
                .when(highlight == Some(row), |row| row.bg(palette.hover_color))
                .hover(move |style| style.bg(palette.hover_color))
                .children(item.dot.map(|color| {
                    div()
                        .size(px(12.0))
                        .rounded(px(6.0))
                        .flex_shrink(0.0)
                        .bg(color)
                }))
                .children(
                    item.member_avatar
                        .then(|| super::people::avatar(&item.label, 20.0, palette)),
                )
                .children(item.icon.map(|icon| {
                    svg()
                        .data(icon)
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary)
                }))
                .child(div().flex_1().min_w_0().truncate().child(item.label))
                .when(item.checked, |row| {
                    row.child(
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(20.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent),
                    )
                })
                .on_click(move |_, _, app| {
                    app.stop_propagation();
                    apply(&fcx, menu, item.property.as_deref(), &item.action, app);
                }),
        );
    }
    let scroll = fcx.menu.clone();
    let panel = panel.child(
        div()
            .id("filters.menu.rows")
            .snapshot(
                ui::snap_id!("{root}.menu.rows"),
                Some(ui::snap_id!("{menu_parent}")),
            )
            .flex_shrink(0.0)
            .h(px(height))
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                scroll.update(app, |state, cx| {
                    let (_, dy) = wheel_delta(event, 0.0);
                    let mut axis = ScrollAxis::new(state.scroll, max_scroll);
                    if axis.apply(dy) {
                        state.scroll = axis.offset;
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
            })
            .child(list),
    );
    let missing = fcx.clone();
    Some(
        AnchoredOverlay::for_trigger(fcx.trigger(trigger, app), OverlayPlacement::Start, panel)
            .margin(px(WINDOW_MARGIN))
            .priority(2)
            .enter_key("desktop.explorer.filters.menu")
            .on_dismiss(move |_, app| close.set_menu(app, None))
            .on_missing_trigger(move |_, app| missing.set_menu(app, None))
            .into_any_element(),
    )
}
