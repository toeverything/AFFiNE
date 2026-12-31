//! Popup overlay and masonry/list scroll body rendering for the docs explorer.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Window, div, prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons, illustrations::IllustrationId};

use super::{
    Controls, DesktopPalette, DisplayMenuState, EmptyLayoutSpec, ExplorerRouteScope,
    ExplorerViewMode, MasonryGroupInput, MasonryLayout, MasonryLayoutKey, Menu, MenuAnchor,
    MenuPlacement, RowStyle, cache::CachedExplorerOrder, collection_empty_actions, doc_card,
    doc_row, empty_action_button, grouping, masonry_scroll, overview_controls,
    render_add_pinned_menu, render_display_menu, render_empty_layout, render_menu,
    virtual_scroll_at_width, wrap_list_scroll,
};
use crate::{
    DesktopShellView,
    doc_store::DisplayPreference,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement},
    split_view::DesktopRoute,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_popup_overlay(
    shell: &ui::Entity<DesktopShellView>,
    controls: &Controls,
    cached: Option<&CachedExplorerOrder>,
    on_route: &DesktopRoute,
    scope: ExplorerRouteScope,
    view_picker: bool,
    overview: bool,
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    viewport_size: ui::Size<ui::Pixels>,
    window: &mut Window,
    app: &mut App,
) -> (Option<AnyElement>, Option<AnyElement>) {
    let mut popup_submenu = None;
    let popup_menu = if let Some(popup) = controls.state.read(app).popup.as_ref() {
        let anchor = popup.anchor.clone();
        Some(match &popup.menu {
            Menu::Row(_) | Menu::Tag if overview => overview_controls::render_popup(
                popup,
                controls,
                (palette, theme, writable, can_split),
                app,
            ),
            Menu::Display => {
                let custom_defs = cached
                    .map(|c| c.props.custom_defs.clone())
                    .unwrap_or_default();
                let (menu, submenu) = render_display_menu(
                    controls,
                    (
                        scope,
                        view_picker && !matches!(on_route, DesktopRoute::Tag(_)),
                    ),
                    (palette, theme, writable, can_split),
                    &custom_defs,
                    &controls.display_menu,
                    window,
                    app,
                );
                let submenu_bounds = controls.display_menu.read(app).submenu_bounds.clone();
                if let Some(sub) = submenu {
                    let trigger_bounds = controls
                        .display_menu
                        .read(app)
                        .submenu_trigger_bounds
                        .clone();
                    let dm: ui::Entity<DisplayMenuState> = controls.display_menu.clone();
                    popup_submenu = Some(
                        AnchoredOverlay::for_trigger(
                            trigger_bounds,
                            OverlayPlacement::Submenu,
                            sub,
                        )
                        .margin(px(8.0))
                        .priority(1)
                        .bounds_out(submenu_bounds.clone())
                        .on_missing_trigger(move |_, app| {
                            dm.update(app, |m, cx| {
                                if m.active_submenu.take().is_some() {
                                    m.set_focus_submenu_first(false);
                                    cx.notify();
                                }
                            });
                        })
                        .into_any_element(),
                    );
                } else {
                    submenu_bounds.set(None);
                }
                anchor
                    .place(menu, MenuPlacement::ScrollableEnd, &controls.state)
                    .ignore_bounds(submenu_bounds)
                    .into_any_element()
            }
            Menu::AddPinnedCollection => {
                let menu = render_add_pinned_menu(
                    MenuAnchor::available_height(viewport_size),
                    controls,
                    (palette, theme, writable),
                    app,
                );
                anchor
                    .place(menu, MenuPlacement::Start, &controls.state)
                    .into_any_element()
            }
            menu => {
                let store = &shell.read(app).state.store;
                let tags = controls
                    .state
                    .read(app)
                    .tag_menu
                    .borrow_mut()
                    .rows(controls, menu, theme, app);
                let favorite = match menu {
                    Menu::Row(id) => store.get_doc(id).is_some_and(|doc| doc.meta.is_favorite),
                    _ => false,
                };
                let placement = if matches!(menu, Menu::NewDoc | Menu::Row(_)) {
                    MenuPlacement::End
                } else {
                    MenuPlacement::Start
                };
                let menu = render_menu(
                    popup,
                    controls,
                    palette,
                    (writable, can_split, favorite),
                    &tags,
                    cached
                        .map(|cached| Rc::clone(&cached.order_ids))
                        .unwrap_or_default(),
                    (theme, MenuAnchor::available_height(viewport_size)),
                    app,
                );
                anchor
                    .place(menu, placement, &controls.state)
                    .into_any_element()
            }
        })
    } else {
        None
    };
    (popup_menu, popup_submenu)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_scroll_body(
    root: Stateful<Div>,
    scroll_key: (&'static str, usize),
    cached: CachedExplorerOrder,
    controls: &Controls,
    on_route: &DesktopRoute,
    active_pinned_col: Option<&str>,
    view_mode: ExplorerViewMode,
    prefs: DisplayPreference,
    (grid, selecting, writable, can_split): (bool, bool, bool, bool),
    padding_x: f32,
    direction: ui::Direction,
    t: Locale,
    palette: DesktopPalette,
    app: &App,
) -> Stateful<Div> {
    let render_controls = controls.clone();
    let selecting_rows = selecting && writable;
    let grouped = prefs.group_by.is_some();
    if view_mode == ExplorerViewMode::Masonry {
        let location = &controls.location;
        let scope_key: SharedString = match on_route {
            DesktopRoute::Collection(id) => format!("collection:{id}").into(),
            DesktopRoute::Tag(id) => format!("tag:{id}").into(),
            _ => active_pinned_col.map_or_else(
                || SharedString::new_static("all_docs"),
                |pin| format!("all_docs:pinned:{pin}").into(),
            ),
        };
        let collapsed_rev = grouped
            .then(|| controls.state.read(app).collapsed_groups.rev())
            .unwrap_or(0);
        let base_key = MasonryLayoutKey {
            workspace_id: SharedString::from(location.workspace.as_str()),
            scope_key,
            layout_gen: cached.layout_gen,
            order_len: cached.order_ids.len(),
            group_by: prefs.group_by.clone(),
            collapsed_rev,
            available_width_bits: 0,
            scale_factor_bits: 0,
            rem_size_bits: 0,
        };
        let masonry_state_key = location.key("desktop.explorer.masonry.layout");
        let cached = Rc::new(cached);
        let compute_cached = Rc::clone(&cached);
        let collapsed_snapshot = grouped.then(|| controls.state.read(app).collapsed_groups.clone());
        let compute_layout = move |avail_w: f32| {
            if let Some(ref collapsed) = collapsed_snapshot {
                let inputs: Vec<MasonryGroupInput<'_>> = compute_cached
                    .groups
                    .iter()
                    .map(|g| MasonryGroupInput {
                        doc_ids: &g.doc_ids,
                        collapsed: collapsed.contains(&g.key),
                    })
                    .collect();
                MasonryLayout::compute_groups(avail_w, &inputs)
            } else {
                MasonryLayout::compute_ungrouped(avail_w, &compute_cached.order_ids)
            }
        };
        let card_cached = Rc::clone(&cached);
        let card_controls = render_controls.clone();
        let card_prefs = prefs.clone();
        let render_card = move |placed: super::PlacedCard, app: &App| {
            let (group, doc_id) = match placed.group_idx {
                Some(g) => card_cached
                    .groups
                    .get(g as usize)
                    .map_or((None, None), |grp| {
                        (
                            Some(grp.key.as_str()),
                            grp.doc_ids.get(placed.item_idx as usize),
                        )
                    }),
                None => (None, card_cached.order_ids.get(placed.item_idx as usize)),
            };
            let Some(doc_id) = doc_id else {
                return div().into_any_element();
            };
            doc_card(
                doc_id,
                group,
                (writable, can_split),
                None,
                &card_cached,
                &card_prefs,
                direction,
                t,
                palette,
                &card_controls,
                app,
            )
        };
        let header_cached = Rc::clone(&cached);
        let render_header = move |group_idx: usize, app: &App| {
            let Some(group) = header_cached.groups.get(group_idx) else {
                return div().into_any_element();
            };
            let state = render_controls.state.read(app);
            let collapsed = state.collapsed_groups.contains(&group.key);
            grouping::render_group_header(
                group,
                collapsed,
                (state.selecting && writable, writable),
                &state.selected,
                palette,
                &render_controls,
                app,
            )
        };
        root.child(masonry_scroll(
            scroll_key,
            masonry_state_key,
            base_key,
            palette.bg_canvas,
            compute_layout,
            render_card,
            render_header,
        ))
    } else {
        let style = if grid {
            RowStyle::Grid {
                selecting: selecting_rows,
            }
        } else {
            RowStyle::List {
                selecting: selecting_rows,
            }
        };
        let location = &controls.location;
        let mut key = DefaultHasher::new();
        (
            &location.workspace,
            location.pane,
            location.tab,
            std::mem::discriminant(on_route),
            match on_route {
                DesktopRoute::Doc(id) | DesktopRoute::Collection(id) | DesktopRoute::Tag(id) => {
                    Some(id)
                }
                _ => None,
            },
            prefs.row_layout_hash(),
            grouped,
            active_pinned_col.unwrap_or_default(),
        )
            .hash(&mut key);
        let list_scroll = virtual_scroll_at_width(
            scroll_key,
            ("desktop.explorer.scroll.layout", key.finish()),
            Rc::clone(&cached.row_keys),
            style,
            move |key, width, app| {
                doc_row(
                    key,
                    (grid, writable, can_split),
                    (padding_x, width.into()),
                    &cached,
                    &prefs,
                    direction,
                    t,
                    palette,
                    &render_controls,
                    app,
                )
            },
        );
        root.child(wrap_list_scroll(list_scroll, grid, padding_x))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_empty_view(
    shell: &ui::Entity<DesktopShellView>,
    controls: &Controls,
    on_route: &DesktopRoute,
    placeholder: bool,
    (locale, palette, theme, writable): (Locale, DesktopPalette, ThemeMode, bool),
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let (illustration, title, description, actions) = if placeholder {
        (
            IllustrationId::CollectionDetail,
            Key::ShellWorkbenchEmptyCollection.t(locale),
            Key::ShellEmptyCollectionDetailDescription.t(locale),
            collection_empty_actions(on_route, controls, palette, theme, writable, app),
        )
    } else if let DesktopRoute::Tag(tag_id) = on_route {
        let new_doc_btn = empty_action_button(
            (
                "desktop.explorer.tag.new_doc",
                ui::snap_id!("desktop.explorer.tag.new_doc"),
            ),
            ui::snap_id!("desktop.workbench"),
            icons::ALL_DOCS,
            Key::ShellWorkbenchNewDoc.t(locale),
            palette,
            theme,
            writable,
        )
        .when(writable, |b| {
            b.on_click(controls.new_doc_with_tag(tag_id.clone()))
        })
        .into_any_element();
        (
            IllustrationId::Docs,
            Key::ShellEmptyDocsTitle.t(locale),
            Key::ShellEmptyDocsAllDescription.t(locale),
            vec![new_doc_btn],
        )
    } else {
        (
            IllustrationId::Docs,
            Key::ShellEmptyDocsTitle.t(locale),
            Key::ShellEmptyDocsAllDescription.t(locale),
            Vec::new(),
        )
    };
    render_empty_layout(
        EmptyLayoutSpec {
            illustration,
            title,
            description,
            illustration_snapshot: ui::snap_id!("desktop.explorer.empty_illustration"),
            title_snapshot: ui::snap_id!("desktop.explorer.empty_title"),
            description_snapshot: ui::snap_id!("desktop.explorer.empty_description"),
            snapshot_parent: ui::snap_id!("desktop.workbench"),
            actions,
        },
        shell,
        palette,
        theme,
        window,
        app,
    )
    .into_any_element()
}
