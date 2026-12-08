//! Subsections of `ExplorerDisplayMenuButton`: Grouping, Ordering, Filter, Display Properties,
//! List/Card view options, Quick actions, and the selection mode.

use std::{cell::Cell, rc::Rc};

use affine_store::{directory::DocMode, workspace_db::DocCustomPropertyInfoRow};
use ui::{
    App, Bounds, ClickEvent, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement,
    ParentElement, Pixels, SharedString, SnapshotId, Stateful, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use super::{Controls, display_menu::DisplayMenuState, max_width};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DisplayPreference, ExplorerGroupBy, ExplorerOrder, ExplorerRouteScope},
};

pub(super) type StopSlot = (FocusHandle, Rc<Cell<Option<Bounds<Pixels>>>>);

pub(super) fn attach_stop(
    el: Stateful<Div>,
    (focus, bounds_cell): StopSlot,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let activate_click = Rc::new(activate);
    let activate_key = Rc::clone(&activate_click);
    let probe = canvas(
        move |bounds, _, _| {
            bounds_cell.set(Some(bounds));
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    el.track_focus(&focus)
        .tab_stop(true)
        .relative()
        .child(probe)
        .on_click(move |_: &ClickEvent, window, app| {
            app.stop_propagation();
            activate_click(window, app);
        })
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                app.stop_propagation();
                activate_key(window, app);
            }
        })
}

pub(super) fn menu_divider(palette: DesktopPalette) -> Div {
    div()
        .h(px(1.0))
        .my(px(4.0))
        .mx(px(4.0))
        .flex_shrink(0.0)
        .bg(palette.border)
}

pub(super) fn section_label(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .px(px(8.0))
        .py(px(2.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .child(label)
}

pub(super) fn accordion_header(
    id: &'static str,
    label: &'static str,
    current: &str,
    open: bool,
    palette: DesktopPalette,
    stop: StopSlot,
    toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let row = div()
        .id(id)
        .snapshot(id, Some("desktop.explorer.menu"))
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .text_size(px(13.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .child(div().text_color(palette.text_primary).child(label))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .min_w_0()
                .child(
                    max_width(div(), px(120.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(current.to_owned()),
                )
                .child(
                    svg()
                        .data(if open {
                            icons::ARROW_DOWN_SMALL.svg.as_bytes()
                        } else {
                            icons::ARROW_RIGHT_SMALL.svg.as_bytes()
                        })
                        .size(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                ),
        );
    attach_stop(row, stop, toggle)
}

pub(super) fn property_pill(
    (id, snapshot): (ElementId, SnapshotId),
    label: SharedString,
    active: bool,
    palette: DesktopPalette,
    stop: StopSlot,
    toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let pill = div()
        .id(id)
        .snapshot(snapshot, Some("desktop.explorer.menu"))
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if active {
            palette.accent
        } else {
            ui::transparent_black()
        })
        .bg(if active {
            palette.accent_soft
        } else {
            palette.bg_pill
        })
        .flex()
        .items_center()
        .text_size(px(12.0))
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .child(label);
    attach_stop(pill, stop, toggle)
}

pub(super) fn render_grouping_list(
    prefs: &DisplayPreference,
    custom_defs: &[DocCustomPropertyInfoRow],
    scope: ExplorerRouteScope,
    controls: &Controls,
    locale: crate::i18n::Locale,
    t: &'static crate::i18n::WorkbenchStrings,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut group_options: Vec<(String, String, Option<ExplorerGroupBy>)> = vec![
        (
            "createdAt".into(),
            t.created.into(),
            Some(ExplorerGroupBy::CreatedAt),
        ),
        (
            "updatedAt".into(),
            t.updated.into(),
            Some(ExplorerGroupBy::UpdatedAt),
        ),
        ("tags".into(), t.tags.into(), Some(ExplorerGroupBy::Tags)),
        (
            "favourites".into(),
            t.favorites.into(),
            Some(ExplorerGroupBy::Favourites),
        ),
        (
            "docPrimaryMode".into(),
            t.doc_mode.into(),
            Some(ExplorerGroupBy::DocPrimaryMode),
        ),
        (
            "pageWidth".into(),
            t.page_width.into(),
            Some(ExplorerGroupBy::PageWidth),
        ),
        (
            "journal".into(),
            crate::i18n::journal_label(locale).into(),
            Some(ExplorerGroupBy::Journal),
        ),
    ];
    for def in custom_defs {
        let label = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(t.property)
            .to_owned();
        group_options.push((
            format!("prop.{}", def.id),
            label,
            Some(ExplorerGroupBy::Property(def.id.clone())),
        ));
    }
    group_options.push(("remove".into(), t.remove_group.into(), None));

    let mut list = div().flex().flex_col().gap(px(1.0)).pl(px(8.0)).pb(px(4.0));
    for (idx, (key, label, value)) in group_options.into_iter().enumerate() {
        if value.is_none() {
            list = list.child(menu_divider(palette));
        }
        let active = prefs.group_by == value;
        let controls = controls.clone();
        let val = value.clone();
        let row = div()
            .id(("desktop.explorer.display.group", idx))
            .snapshot(
                ui::snap_id!("desktop.explorer.display.group.{key}"),
                Some("desktop.explorer.menu"),
            )
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(13.0))
            .text_color(if value.is_none() {
                palette.text_secondary
            } else {
                palette.text_primary
            })
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_color))
            .child(div().min_w_0().truncate().child(label))
            .when(active, |r| {
                r.child(
                    svg()
                        .data(icons::DONE.svg.as_bytes())
                        .size(px(15.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent),
                )
            });
        list = list.child(attach_stop(row, next_stop(), move |_, app| {
            let val = val.clone();
            controls.update_display_prefs(scope, app, move |p| {
                p.group_by = val.clone();
            });
        }));
    }
    list
}

pub(super) fn render_ordering_list(
    prefs: &DisplayPreference,
    scope: ExplorerRouteScope,
    controls: &Controls,
    t: &'static crate::i18n::WorkbenchStrings,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut list = div().flex().flex_col().gap(px(1.0)).pl(px(8.0)).pb(px(4.0));
    for (key, label, target_order, default_asc) in [
        ("updated", t.updated, ExplorerOrder::Updated, false),
        ("created", t.created, ExplorerOrder::Created, false),
        ("title", t.title, ExplorerOrder::Title, true),
    ] {
        let active = prefs.order == target_order;
        let controls = controls.clone();
        let row = div()
            .id(SharedString::from(format!(
                "desktop.explorer.display.order.{key}"
            )))
            .snapshot(
                ui::snap_id!("desktop.explorer.display.order.{key}"),
                Some("desktop.explorer.menu"),
            )
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_color))
            .child(label)
            .when(active, |r| {
                r.child(
                    svg()
                        .data(if prefs.ascending {
                            icons::ARROW_UP_BIG.svg.as_bytes()
                        } else {
                            icons::ARROW_DOWN_BIG.svg.as_bytes()
                        })
                        .size(px(14.0))
                        .text_color(palette.accent),
                )
            });
        list = list.child(attach_stop(row, next_stop(), move |_, app| {
            controls.update_display_prefs(scope, app, move |p| {
                if p.order == target_order {
                    p.ascending = !p.ascending;
                } else {
                    p.order = target_order;
                    p.ascending = default_asc;
                }
            });
        }));
    }
    list
}

/// The document type choices, and `Add Filter Rule` when the list has a filter bar.
pub(super) fn render_filter_list(
    current: Option<DocMode>,
    with_rules: bool,
    controls: &Controls,
    t: &'static crate::i18n::WorkbenchStrings,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let row = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .snapshot(id, Some("desktop.explorer.menu"))
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_color))
            .child(div().min_w_0().truncate().child(label))
    };
    let mut list = div().flex().flex_col().gap(px(1.0)).pl(px(8.0)).pb(px(4.0));
    for (id, label, filter) in [
        ("desktop.explorer.display.filter.all", t.all_types, None),
        (
            "desktop.explorer.display.filter.page",
            t.page,
            Some(DocMode::Page),
        ),
        (
            "desktop.explorer.display.filter.edgeless",
            t.edgeless,
            Some(DocMode::Edgeless),
        ),
    ] {
        let state = controls.state.clone();
        let row = row(id, label).when(current == filter, |row| {
            row.child(
                svg()
                    .data(icons::DONE.svg.as_bytes())
                    .size(px(15.0))
                    .flex_shrink(0.0)
                    .text_color(palette.accent),
            )
        });
        list = list.child(attach_stop(row, next_stop(), move |_, app| {
            state.update(app, |state, cx| {
                state.filter = filter;
                cx.notify();
            });
        }));
    }
    if with_rules {
        let controls = controls.clone();
        let row = row("desktop.explorer.display.filter.rule", t.add_filter_rule);
        list = list.child(menu_divider(palette)).child(attach_stop(
            row,
            next_stop(),
            move |window, app| {
                let position = controls
                    .active_trigger_bounds
                    .get()
                    .map_or_else(Default::default, |trigger| {
                        point(trigger.left(), trigger.bottom() + px(8.0))
                    });
                controls.start_filters(position, window, app);
            },
        ));
    }
    list
}

/// Starts or ends the mode that selects several documents, and closes the menu.
pub(super) fn render_select_row(
    selecting: bool,
    controls: &Controls,
    locale: crate::i18n::Locale,
    palette: DesktopPalette,
    stop: StopSlot,
) -> Stateful<Div> {
    let label = if selecting {
        crate::i18n::done_label(locale)
    } else {
        crate::i18n::select_label(locale)
    };
    let controls = controls.clone();
    let row = div()
        .id("desktop.explorer.select")
        .snapshot("desktop.explorer.select", Some("desktop.explorer.menu"))
        .snapshot_text(label)
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .text_size(px(13.0))
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .child(label);
    attach_stop(row, stop, move |window, app| {
        window.focus(&controls.focus, app);
        controls.state.update(app, |state, cx| {
            if state.selecting {
                state.leave_selection();
            } else {
                state.selecting = true;
            }
            state.popup = None;
            cx.notify();
        });
    })
}

pub(super) fn render_quick_actions_list(
    prefs: &DisplayPreference,
    (writable, can_split): (bool, bool),
    scope: ExplorerRouteScope,
    controls: &Controls,
    t: &'static crate::i18n::WorkbenchStrings,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut qa_list = div().flex().flex_col().gap(px(1.0)).pl(px(8.0)).pb(px(4.0));
    let mut items: Vec<(&'static str, &'static str, bool, fn(&mut DisplayPreference))> =
        vec![("favorite", t.favorite_action, prefs.quick_favorite, |p| {
            p.quick_favorite = !p.quick_favorite
        })];
    if can_split {
        items.push(("split", t.open_in_split_view, prefs.quick_split, |p| {
            p.quick_split = !p.quick_split
        }));
    }
    items.push(("tab", t.open_in_new_tab, prefs.quick_tab, |p| {
        p.quick_tab = !p.quick_tab
    }));
    if writable {
        items.push(("trash", t.move_to_trash, prefs.quick_trash, |p| {
            p.quick_trash = !p.quick_trash
        }));
        items.push(("select", t.select_checkbox, prefs.quick_select, |p| {
            p.quick_select = !p.quick_select
        }));
    }
    for (key, label, checked, toggle) in items {
        let controls = controls.clone();
        let row = div()
            .id(SharedString::from(format!(
                "desktop.explorer.display.qa.{key}"
            )))
            .snapshot(
                ui::snap_id!("desktop.explorer.display.qa.{key}"),
                Some("desktop.explorer.menu"),
            )
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_color))
            .child(
                svg()
                    .data(if checked {
                        icons::CHECKBOX_CHECKED_LINEAR.svg.as_bytes()
                    } else {
                        icons::CHECKBOX_UNCHECKED.svg.as_bytes()
                    })
                    .size(px(15.0))
                    .flex_shrink(0.0)
                    .text_color(if checked {
                        palette.accent
                    } else {
                        palette.text_muted
                    }),
            )
            .child(div().min_w_0().truncate().child(label));
        qa_list = qa_list.child(attach_stop(row, next_stop(), move |_, app| {
            controls.update_display_prefs(scope, app, toggle);
        }));
    }
    qa_list
}

pub(super) fn toggle_section_handler(
    menu_entity: &Entity<DisplayMenuState>,
    select: fn(&mut DisplayMenuState) -> &mut bool,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let m = menu_entity.clone();
    move |_, app| {
        m.update(app, |state, cx| {
            let flag = select(state);
            *flag = !*flag;
            cx.notify();
        });
    }
}
