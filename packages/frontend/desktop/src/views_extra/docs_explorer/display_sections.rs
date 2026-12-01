//! Subsections of `ExplorerDisplayMenuButton`: Grouping, Ordering, Display Properties,
//! List/Card view options (`Icon` / `Body`), Quick actions, and the selection mode.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    App, Bounds, ClickEvent, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement,
    ParentElement, Pixels, SharedString, SnapshotId, Stateful, StatefulInteractiveElement, Styled,
    Window, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    Controls,
    display_menu::{DisplayMenuState, DisplaySubmenu},
    max_width,
    popup_anchor::TriggerBounds,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DisplayPreference, ExplorerGroupBy, ExplorerOrder, ExplorerRouteScope},
};

pub(super) const SUBMENU_ROOT: &str = "desktop.explorer.submenu";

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

pub(super) fn close_submenu_on_hover(
    mut el: Stateful<Div>,
    menu_entity: &Entity<DisplayMenuState>,
) -> Stateful<Div> {
    let m = menu_entity.clone();
    el.interactivity().on_hover(move |&hovered, _, app| {
        if hovered && m.read(app).active_submenu.is_some() {
            m.update(app, |state, cx| {
                if state.active_submenu.take().is_some() {
                    state.set_focus_submenu_first(false);
                    cx.notify();
                }
            });
        }
    });
    el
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

#[allow(clippy::too_many_arguments)]
pub(super) fn submenu_trigger(
    id: &'static str,
    label: &'static str,
    (current, current_icon): (&str, Option<icons::IconDef>),
    kind: DisplaySubmenu,
    open: bool,
    palette: DesktopPalette,
    stop: StopSlot,
    trigger_out: Option<TriggerBounds>,
    menu_entity: &Entity<DisplayMenuState>,
) -> Stateful<Div> {
    let (focus, bounds_cell) = stop;
    let probe = canvas(
        move |bounds, window, _| {
            bounds_cell.set(Some(bounds));
            if let Some(out) = &trigger_out {
                let visible = !bounds.intersect(&window.content_mask().bounds).is_empty();
                out.set(visible.then_some(bounds));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    let m_hover = menu_entity.clone();
    let m_click = menu_entity.clone();
    let m_key = menu_entity.clone();
    let mut row = div()
        .id(id)
        .snapshot(id, Some("desktop.explorer.menu"))
        .track_focus(&focus)
        .tab_stop(true)
        .relative()
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .text_size(px(13.0))
        .cursor_pointer()
        .when(open, |r| r.bg(palette.hover_color))
        .hover(move |s| s.bg(palette.hover_color))
        .child(probe)
        .child(div().text_color(palette.text_primary).child(label))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .min_w_0()
                .when(!current.is_empty(), |right| {
                    right.child(
                        max_width(div(), px(120.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(current.to_owned()),
                    )
                })
                .children(current_icon.map(|glyph| {
                    svg()
                        .data(glyph.svg.as_bytes())
                        .size(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent)
                }))
                .child(
                    svg()
                        .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                        .size(px(14.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                ),
        )
        .on_click(move |_: &ClickEvent, _, app| {
            app.stop_propagation();
            m_click.update(app, |state, cx| {
                state.active_submenu = if open { None } else { Some(kind) };
                state.set_focus_submenu_first(false);
                cx.notify();
            });
        })
        .on_key_down(
            move |event, window, app| match event.keystroke.key.as_str() {
                "enter" | "space" => {
                    window.prevent_default();
                    app.stop_propagation();
                    m_key.update(app, |state, cx| {
                        if open {
                            state.active_submenu = None;
                            state.set_focus_submenu_first(false);
                        } else {
                            state.active_submenu = Some(kind);
                            state.set_focus_submenu_first(true);
                        }
                        cx.notify();
                    });
                }
                "right" => {
                    window.prevent_default();
                    app.stop_propagation();
                    m_key.update(app, |state, cx| {
                        state.active_submenu = Some(kind);
                        state.set_focus_submenu_first(true);
                        cx.notify();
                    });
                }
                _ => {}
            },
        );
    row.interactivity().on_hover(move |&hovered, _, app| {
        if hovered {
            m_hover.update(app, |state, cx| {
                if state.active_submenu != Some(kind) {
                    state.active_submenu = Some(kind);
                    state.set_focus_submenu_first(false);
                    cx.notify();
                }
            });
        }
    });
    row
}

pub(super) fn property_pill(
    (id, snapshot): (ElementId, SnapshotId),
    label: SharedString,
    active: bool,
    palette: DesktopPalette,
    stop: StopSlot,
    menu_entity: &Entity<DisplayMenuState>,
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
    close_submenu_on_hover(attach_stop(pill, stop, toggle), menu_entity)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_grouping_list(
    prefs: &DisplayPreference,
    custom_defs: &[DocCustomPropertyInfoRow],
    scope: ExplorerRouteScope,
    controls: &Controls,
    locale: Locale,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut group_options: Vec<(String, String, Option<ExplorerGroupBy>)> = vec![
        (
            "createdAt".into(),
            Key::ShellWorkbenchCreated.t(locale).into(),
            Some(ExplorerGroupBy::CreatedAt),
        ),
        (
            "updatedAt".into(),
            Key::ShellWorkbenchUpdated.t(locale).into(),
            Some(ExplorerGroupBy::UpdatedAt),
        ),
        (
            "tags".into(),
            Key::ShellWorkbenchTags.t(locale).into(),
            Some(ExplorerGroupBy::Tags),
        ),
        (
            "favourites".into(),
            Key::ShellWorkbenchFavorites.t(locale).into(),
            Some(ExplorerGroupBy::Favourites),
        ),
        (
            "docPrimaryMode".into(),
            Key::ShellWorkbenchDocMode.t(locale).into(),
            Some(ExplorerGroupBy::DocPrimaryMode),
        ),
        (
            "pageWidth".into(),
            Key::ShellWorkbenchPageWidth.t(locale).into(),
            Some(ExplorerGroupBy::PageWidth),
        ),
        (
            "journal".into(),
            Key::ShellLabelsJournal.t(locale).into(),
            Some(ExplorerGroupBy::Journal),
        ),
    ];
    for def in custom_defs {
        let label = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale))
            .to_owned();
        group_options.push((
            format!("prop.{}", def.id),
            label,
            Some(ExplorerGroupBy::Property(def.id.clone())),
        ));
    }
    group_options.push((
        "remove".into(),
        Key::ShellWorkbenchRemoveGroup.t(locale).into(),
        None,
    ));

    let mut list = div().flex().flex_col().gap(px(2.0)).p(px(6.0)).w_full();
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
                Some(SUBMENU_ROOT),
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

pub(super) fn order_direction_icon(ascending: bool) -> icons::IconDef {
    if ascending {
        icons::SORT_UP
    } else {
        icons::SORT_DOWN
    }
}

pub(super) fn render_ordering_list(
    prefs: &DisplayPreference,
    scope: ExplorerRouteScope,
    controls: &Controls,
    locale: Locale,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut list = div().flex().flex_col().gap(px(2.0)).p(px(6.0)).w_full();
    for (key, label, target_order, default_asc) in [
        (
            "updated",
            Key::ShellWorkbenchUpdated.t(locale),
            ExplorerOrder::Updated,
            false,
        ),
        (
            "created",
            Key::ShellWorkbenchCreated.t(locale),
            ExplorerOrder::Created,
            false,
        ),
        (
            "title",
            Key::ShellWorkbenchTitle.t(locale),
            ExplorerOrder::Title,
            true,
        ),
    ] {
        let active = prefs.order == target_order;
        let controls = controls.clone();
        let row = div()
            .id(SharedString::from(format!(
                "desktop.explorer.display.order.{key}"
            )))
            .snapshot(
                ui::snap_id!("desktop.explorer.display.order.{key}"),
                Some(SUBMENU_ROOT),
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
                        .data(order_direction_icon(prefs.ascending).svg.as_bytes())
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

/// Starts or ends the mode that selects several documents, and closes the menu.
pub(super) fn render_select_row(
    selecting: bool,
    controls: &Controls,
    locale: Locale,
    palette: DesktopPalette,
    stop: StopSlot,
    menu_entity: &Entity<DisplayMenuState>,
) -> Stateful<Div> {
    let label = if selecting {
        Key::ShellLabelsDone.t(locale)
    } else {
        Key::ShellLabelsSelect.t(locale)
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
    close_submenu_on_hover(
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
        }),
        menu_entity,
    )
}

pub(super) fn render_quick_actions_list(
    prefs: &DisplayPreference,
    (writable, can_split): (bool, bool),
    scope: ExplorerRouteScope,
    controls: &Controls,
    locale: Locale,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    let mut qa_list = div().flex().flex_col().gap(px(2.0)).p(px(6.0)).w_full();
    let mut items: Vec<(&'static str, &'static str, bool, fn(&mut DisplayPreference))> = vec![(
        "favorite",
        Key::ShellWorkbenchFavoriteAction.t(locale),
        prefs.quick_favorite,
        |p| p.quick_favorite = !p.quick_favorite,
    )];
    if can_split {
        items.push((
            "split",
            Key::ShellWorkbenchOpenInSplitView.t(locale),
            prefs.quick_split,
            |p| p.quick_split = !p.quick_split,
        ));
    }
    items.push((
        "tab",
        Key::ShellWorkbenchOpenInNewTab.t(locale),
        prefs.quick_tab,
        |p| p.quick_tab = !p.quick_tab,
    ));
    if writable {
        items.push((
            "trash",
            Key::ShellWorkbenchMoveToTrash.t(locale),
            prefs.quick_trash,
            |p| p.quick_trash = !p.quick_trash,
        ));
        items.push((
            "select",
            Key::ShellWorkbenchSelectCheckbox.t(locale),
            prefs.quick_select,
            |p| p.quick_select = !p.quick_select,
        ));
    }
    for (key, label, checked, toggle) in items {
        let controls = controls.clone();
        let row = div()
            .id(SharedString::from(format!(
                "desktop.explorer.display.qa.{key}"
            )))
            .snapshot(
                ui::snap_id!("desktop.explorer.display.qa.{key}"),
                Some(SUBMENU_ROOT),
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
