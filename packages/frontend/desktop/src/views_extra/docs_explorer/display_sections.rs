//! Subsections of `ExplorerDisplayMenuButton`: Grouping, Ordering, Display Properties,
//! List/Card view options (`Icon` / `Body`), and Quick actions.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    App, Bounds, ClickEvent, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement,
    ParentElement, Pixels, SharedString, SnapshotId, Stateful, StatefulInteractiveElement, Styled,
    Window, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls,
    display_menu::{DisplayMenuState, DisplaySubmenu},
    max_width,
    popup_anchor::TriggerBounds,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{
        DisplayPreference, ExplorerGroupBy, ExplorerOrder, ExplorerRouteScope, ExplorerViewMode,
    },
    widgets::menu_item::{
        MENU_GAP, MENU_ICON_SIZE, MENU_PADDING, MenuRowKind, menu_check, menu_divider, menu_label,
        menu_row_box, menu_submenu_arrow,
    },
};

pub(super) const SUBMENU_ROOT: &str = "desktop.explorer.submenu";

/// `ViewToggle`: one icon button for each view of the list.
pub(super) fn view_toggle(
    controls: &Controls,
    gap: f32,
    palette: DesktopPalette,
    app: &mut App,
    stops: Option<[StopSlot; 3]>,
) -> Div {
    let scope = ExplorerRouteScope::from_route(&controls.location.route);
    let (view, _) = controls.read_prefs(scope, app);
    let tokens = crate::theme_tokens_for(controls.shell.read(app).state.theme);
    let color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.icon);
    div().flex().items_center().gap(px(gap)).children(
        [
            (
                "desktop.explorer.masonry",
                ui::snap_id!("desktop.explorer.masonry"),
                icons::AUTO_TIDY_UP.svg.as_bytes(),
                ExplorerViewMode::Masonry,
            ),
            (
                "desktop.explorer.grid",
                ui::snap_id!("desktop.explorer.grid"),
                icons::RESIZE_TIDY_UP.svg.as_bytes(),
                ExplorerViewMode::Grid,
            ),
            (
                "desktop.explorer.list",
                ui::snap_id!("desktop.explorer.list"),
                icons::PROPERTY.svg.as_bytes(),
                ExplorerViewMode::List,
            ),
        ]
        .into_iter()
        .zip(stops.map_or([None, None, None], |stops| stops.map(Some)))
        .map(|((id, snapshot, icon, target), stop)| {
            let controls = controls.clone();
            let button = div()
                .id(id)
                .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
                .block_mouse_except_scroll()
                .size(px(24.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .when(view == target, |button| button.bg(palette.hover_overlay))
                .hover(move |style| style.bg(palette.hover_overlay))
                .child(svg().data(icon).size(px(16.0)).text_color(color));
            let activate = move |window: &mut Window, app: &mut App| {
                window.focus(&controls.focus, app);
                controls.update_route_prefs(scope, app, |route| route.view = target);
                controls.state.update(app, |state, cx| {
                    state.popup = None;
                    cx.notify();
                });
            };
            match stop {
                Some(stop) => attach_stop(button, stop, activate),
                None => button.tab_stop(true).on_click(move |_, window, app| {
                    app.stop_propagation();
                    activate(window, app);
                }),
            }
        }),
    )
}

pub(super) fn supported_custom_property_defs(
    custom_defs: &[DocCustomPropertyInfoRow],
) -> Vec<&DocCustomPropertyInfoRow> {
    custom_defs
        .iter()
        .filter(|def| {
            matches!(
                def.property_type.as_str(),
                "text"
                    | "date"
                    | "number"
                    | "checkbox"
                    | "createdBy"
                    | "updatedBy"
                    | "createdAt"
                    | "updatedAt"
                    | "edgelessTheme"
                    | "pageWidth"
                    | "template"
                    | "journal"
                    | "docPrimaryMode"
            )
        })
        .collect()
}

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

pub(super) fn section_label(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .p(px(4.0))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_primary)
        .child(label)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn submenu_trigger(
    (id, snapshot): (&'static str, SnapshotId),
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
    let mut row = menu_row_box(id, MenuRowKind::Normal, palette)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.explorer.menu")))
        .snapshot_text(ui::snap_id!("{label}\n{current}"))
        .track_focus(&focus)
        .tab_stop(true)
        .relative()
        .when(open, |r| r.bg(palette.hover_color))
        .child(probe)
        .child(menu_label(label))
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
                .child(menu_submenu_arrow(palette)),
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

/// A display property chip: a `0.27.5` secondary `Button` of the default size, on
/// `button/secondary` when shown and on `button/emptyIconBackground` with secondary text when
/// hidden (`display-menu/properties.css.ts`).
pub(super) fn property_pill(
    (id, snapshot): (ElementId, SnapshotId),
    label: SharedString,
    active: bool,
    (palette, theme): (DesktopPalette, ThemeMode),
    stop: StopSlot,
    menu_entity: &Entity<DisplayMenuState>,
    toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tokens = crate::theme_tokens_for(theme);
    let token = |name, fallback| crate::theme_color(tokens, name, fallback);
    let pill = div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.explorer.menu")))
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(token(
            "--affine-v2-layer-insideBorder-blackBorder",
            tokens.border,
        ))
        .bg(if active {
            token("--affine-v2-button-secondary", tokens.background_primary)
        } else {
            token("--affine-v2-button-emptyIconBackground", tokens.hover)
        })
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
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
    // Matches JS 0.27.5 `SystemPropertyTypes` (`allowInGroupBy`, excluding `integrationType`),
    // followed by built-in workspace properties (`docPrimaryMode`, `journal`), `favourites`,
    // and custom properties.
    let mut group_options: Vec<(String, String, Option<ExplorerGroupBy>)> = vec![
        (
            "tags".into(),
            Key::ShellWorkbenchTags.t(locale).into(),
            Some(ExplorerGroupBy::Tags),
        ),
        (
            "createdBy".into(),
            Key::SettingsWorkspacePropertyKindsCreatedBy
                .t(locale)
                .into(),
            Some(ExplorerGroupBy::CreatedBy),
        ),
        (
            "updatedBy".into(),
            Key::SettingsWorkspacePropertyKindsLastEditedBy
                .t(locale)
                .into(),
            Some(ExplorerGroupBy::UpdatedBy),
        ),
        (
            "updatedAt".into(),
            Key::ShellWorkbenchUpdated.t(locale).into(),
            Some(ExplorerGroupBy::UpdatedAt),
        ),
        (
            "createdAt".into(),
            Key::ShellWorkbenchCreated.t(locale).into(),
            Some(ExplorerGroupBy::CreatedAt),
        ),
        (
            "edgelessTheme".into(),
            Key::SettingsWorkspacePropertyKindsEdgelessTheme
                .t(locale)
                .into(),
            Some(ExplorerGroupBy::EdgelessTheme),
        ),
        (
            "pageWidth".into(),
            Key::ShellWorkbenchPageWidth.t(locale).into(),
            Some(ExplorerGroupBy::PageWidth),
        ),
        (
            "template".into(),
            Key::SettingsWorkspacePropertyKindsTemplate.t(locale).into(),
            Some(ExplorerGroupBy::Template),
        ),
        (
            "docPrimaryMode".into(),
            Key::ShellWorkbenchDocMode.t(locale).into(),
            Some(ExplorerGroupBy::DocPrimaryMode),
        ),
        (
            "journal".into(),
            Key::ShellLabelsJournal.t(locale).into(),
            Some(ExplorerGroupBy::Journal),
        ),
        (
            "favourites".into(),
            Key::ShellWorkbenchGroupByFavourites.t(locale).into(),
            Some(ExplorerGroupBy::Favourites),
        ),
    ];
    for def in supported_custom_property_defs(custom_defs) {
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

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(MENU_GAP))
        .p(px(MENU_PADDING))
        .w_full();
    for (idx, (key, label, value)) in group_options.into_iter().enumerate() {
        if value.is_none() {
            list = list.child(menu_divider(palette));
        }
        let active = prefs.group_by == value;
        let controls = controls.clone();
        let val = value.clone();
        let row = menu_row_box(
            ("explorer-display-group", idx),
            MenuRowKind::Normal,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.explorer.display.group.{key}"),
            Some(ui::snap_id!("{SUBMENU_ROOT}")),
        )
        .snapshot_text(ui::snap_id!("{label}"))
        .child(menu_label(label))
        .when(active, |r| r.child(menu_check(palette)));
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

#[allow(clippy::too_many_arguments)]
pub(super) fn render_ordering_list(
    prefs: &DisplayPreference,
    custom_defs: &[DocCustomPropertyInfoRow],
    scope: ExplorerRouteScope,
    controls: &Controls,
    locale: Locale,
    palette: DesktopPalette,
    next_stop: &mut impl FnMut() -> StopSlot,
) -> Div {
    // Matches JS 0.27.5 `SystemPropertyTypes` (`allowInOrderBy`, excluding `integrationType`),
    // followed by built-in workspace properties (`docPrimaryMode`, `journal`) and custom defs.
    let mut order_options: Vec<(String, String, ExplorerOrder)> = vec![
        (
            "title".into(),
            Key::ShellWorkbenchTitle.t(locale).into(),
            ExplorerOrder::Title,
        ),
        (
            "tags".into(),
            Key::ShellWorkbenchTags.t(locale).into(),
            ExplorerOrder::Tags,
        ),
        (
            "createdBy".into(),
            Key::SettingsWorkspacePropertyKindsCreatedBy
                .t(locale)
                .into(),
            ExplorerOrder::CreatedBy,
        ),
        (
            "updatedBy".into(),
            Key::SettingsWorkspacePropertyKindsLastEditedBy
                .t(locale)
                .into(),
            ExplorerOrder::UpdatedBy,
        ),
        (
            "updated".into(),
            Key::ShellWorkbenchUpdated.t(locale).into(),
            ExplorerOrder::Updated,
        ),
        (
            "created".into(),
            Key::ShellWorkbenchCreated.t(locale).into(),
            ExplorerOrder::Created,
        ),
        (
            "edgelessTheme".into(),
            Key::SettingsWorkspacePropertyKindsEdgelessTheme
                .t(locale)
                .into(),
            ExplorerOrder::EdgelessTheme,
        ),
        (
            "pageWidth".into(),
            Key::ShellWorkbenchPageWidth.t(locale).into(),
            ExplorerOrder::PageWidth,
        ),
        (
            "template".into(),
            Key::SettingsWorkspacePropertyKindsTemplate.t(locale).into(),
            ExplorerOrder::Template,
        ),
        (
            "docPrimaryMode".into(),
            Key::ShellWorkbenchDocMode.t(locale).into(),
            ExplorerOrder::DocPrimaryMode,
        ),
        (
            "journal".into(),
            Key::ShellLabelsJournal.t(locale).into(),
            ExplorerOrder::Journal,
        ),
    ];
    for def in supported_custom_property_defs(custom_defs) {
        let label = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale))
            .to_owned();
        order_options.push((
            format!("prop.{}", def.id),
            label,
            ExplorerOrder::Property(def.id.clone()),
        ));
    }

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(MENU_GAP))
        .p(px(MENU_PADDING))
        .w_full();
    for (idx, (key, label, target_order)) in order_options.into_iter().enumerate() {
        let active = prefs.order == target_order;
        let controls = controls.clone();
        let row = menu_row_box(
            ("desktop.explorer.display.order", idx),
            MenuRowKind::Normal,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.explorer.display.order.{key}"),
            Some(ui::snap_id!("{SUBMENU_ROOT}")),
        )
        .child(menu_label(label))
        .when(active, |r| {
            r.child(
                svg()
                    .data(order_direction_icon(prefs.ascending).svg.as_bytes())
                    .size(px(MENU_ICON_SIZE))
                    .flex_shrink(0.0)
                    .text_color(palette.accent),
            )
        });
        list = list.child(attach_stop(row, next_stop(), move |_, app| {
            let target = target_order.clone();
            controls.update_display_prefs(scope, app, move |p| {
                if p.order == target {
                    p.ascending = !p.ascending;
                } else {
                    p.order = target.clone();
                    p.ascending = true;
                }
            });
        }));
    }
    list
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
    let mut qa_list = div()
        .flex()
        .flex_col()
        .gap(px(MENU_GAP))
        .p(px(MENU_PADDING))
        .w_full();
    let mut items: Vec<(&'static str, &'static str, bool, fn(&mut DisplayPreference))> = vec![(
        "favorite",
        Key::ShellWorkbenchFavoriteAction.t(locale),
        prefs.quick_favorite,
        |p| p.quick_favorite = !p.quick_favorite,
    )];
    if writable {
        items.push((
            "trash",
            Key::ShellWorkbenchMoveToTrash.t(locale),
            prefs.quick_trash,
            |p| p.quick_trash = !p.quick_trash,
        ));
    }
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
            "select",
            Key::ShellWorkbenchSelectCheckbox.t(locale),
            prefs.quick_select,
            |p| p.quick_select = !p.quick_select,
        ));
    }
    for (key, label, checked, toggle) in items {
        let controls = controls.clone();
        let row = menu_row_box(
            SharedString::from(format!("desktop.explorer.display.qa.{key}")),
            MenuRowKind::Normal,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.explorer.display.qa.{key}"),
            Some(ui::snap_id!("{SUBMENU_ROOT}")),
        )
        .child(
            svg()
                .data(if checked {
                    icons::CHECKBOX_CHECKED_LINEAR.svg.as_bytes()
                } else {
                    icons::CHECKBOX_UNCHECKED.svg.as_bytes()
                })
                .size(px(MENU_ICON_SIZE))
                .flex_shrink(0.0)
                .text_color(if checked {
                    palette.accent
                } else {
                    palette.icon_primary
                }),
        )
        .child(menu_label(label));
        qa_list = qa_list.child(attach_stop(row, next_stop(), move |_, app| {
            controls.update_display_prefs(scope, app, toggle);
        }));
    }
    qa_list
}

#[cfg(test)]
mod tests {
    use affine_i18n::Key;
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, views_extra::docs_explorer::tests::ExplorerShell};

    #[test]
    fn grouping_menu_and_its_value_spell_favourites_unlike_the_favorites_section() {
        for (language, grouping, favourites, section) in [
            ("en", "Grouping", "Favourites", "Favorites"),
            ("de", "Gruppierung", "Favoriten", "Favoriten"),
            ("zh-Hans", "分组", "收藏", "收藏夹"),
            ("zh-TW", "分組", "收藏", "收藏夾"),
            ("ru", "Группировка", "Избранное", "Избранное"),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
            state.display_language = language.into();
            let locale = state.locale();
            assert_eq!(
                Key::ShellWorkbenchFavorites.t(locale),
                section,
                "{language}"
            );
            let shell = ExplorerShell::open(1280, 800, state);
            let text = |id: &str| {
                shell.update(|_, window, _| window.frame_snapshot().elements[id].text.clone())
            };
            let (trigger, row) = (
                "desktop.explorer.display.grouping",
                "desktop.explorer.display.group.favourites",
            );
            shell.click("desktop.explorer.display");
            shell.click(trigger);
            assert_eq!(text(row).as_deref(), Some(favourites), "{language}");
            shell.click(row);
            assert_eq!(
                text(trigger).as_deref(),
                Some(format!("{grouping}\n{favourites}").as_str()),
                "{language}"
            );
        }
    }
}
