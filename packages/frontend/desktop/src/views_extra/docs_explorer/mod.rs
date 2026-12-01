mod all_docs_filters;
mod cache;
mod collection_create;
mod collection_create_copy;
#[cfg(test)]
mod collection_create_tests;
mod collection_editor;
mod confirm;
mod controls;
mod display_menu;
mod display_sections;
mod filters;
mod grouping;
mod header;
mod menu;
mod new_tab;
mod pinned_collections;
mod popup_anchor;
mod rows;
mod save_filters;
#[cfg(test)]
mod tests;
mod text_field;

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::Arc,
};

use affine_store::directory::DocMode;
use ui::{
    App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use ui_tokens::FONT_SANS;

use cache::ExplorerOrderCache;
pub(super) use confirm::{TrashPrompt, render_trash_prompt};
use controls::{Controls, Destination, DocAction, ExplorerState, Menu, Popup, render_overview};
use display_menu::{DisplayMenuState, render_display_menu};
use header::{collection_actions, collection_header, new_doc_button, tag_breadcrumb};
use menu::{render_menu, render_selection_bar};
pub(super) use new_tab::open_in_new_tab;
use pinned_collections::{render_add_pinned_menu, render_pinned_collections};
use popup_anchor::{MenuAnchor, MenuPlacement};
use rows::{doc_row, empty};

use super::{
    PaneLocation, button, display_time,
    doc_order::{DocOrder, order_docs},
    journals::LocalZone,
    max_width, menu_button, normalize_timestamp, resolve_tag_color,
    scroll::{DocRowKey, RowStyle, doc_identity, virtual_scroll},
    selection_icon, update_tag, vertical_scroll,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    doc_store::{ExplorerOrder, ExplorerRouteScope, ExplorerViewMode, PageWidth},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(crate) fn render_doc_list_view(
    pane_idx: usize,
    heading: &str,
    _subtitle: &str,
    ids: Arc<[String]>,
    pane_width: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(DocsExplorer {
        pane_idx,
        pane_width,
        heading: heading.into(),
        ids,
        palette,
        shell: cx.entity(),
    })
}

struct DocsExplorer {
    pane_idx: usize,
    pane_width: f32,
    heading: SharedString,
    ids: Arc<[String]>,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
}

impl RenderOnce for DocsExplorer {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(location) = PaneLocation::read(self.shell.read(app), self.pane_idx) else {
            return div().into_any_element();
        };
        let state = window.use_keyed_state(location.key("desktop.explorer.state"), app, |_, _| {
            ExplorerState::default()
        });
        let active_trigger_bounds = state.read(app).active_trigger_bounds.clone();
        active_trigger_bounds.set(None);
        let prefs_entity = self.shell.read(app).explorer_prefs.clone();
        let display_menu = window.use_keyed_state(
            location.key("desktop.explorer.display_menu"),
            app,
            |_, _| DisplayMenuState::default(),
        );
        let overview = window.use_keyed_state(
            location.tab_key("desktop.explorer.overview"),
            app,
            |_, _| Destination::Docs,
        );
        let focus = window.use_keyed_state(location.key("desktop.explorer.focus"), app, |_, cx| {
            cx.focus_handle()
        });
        let focus = focus.read(app).clone();
        let (pinned_add_focus, pinned_menu_focus) = window
            .use_keyed_state(
                location.key("desktop.explorer.pinned.focus"),
                app,
                |_, cx| (cx.focus_handle(), cx.focus_handle()),
            )
            .read(app)
            .clone();
        let prompt = TrashPrompt::keyed(location.key("desktop.explorer.trash_prompt"), window, app);
        let collection_create = collection_create::CollectionCreate::keyed(&location, window, app);
        let (filters, filter_menu) =
            all_docs_filters::AllDocsFilters::keyed(&location, window, app);
        let controls = Controls {
            shell: self.shell.clone(),
            location,
            state,
            active_trigger_bounds,
            prefs: prefs_entity,
            display_menu,
            overview,
            focus,
            pinned_add_focus,
            pinned_menu_focus,
            prompt,
            collection_create,
            filters,
            filter_menu,
        };
        let palette = self.palette;
        let on_route = controls.location.route.clone();
        let scope = ExplorerRouteScope::from_route(&on_route);
        let (view_mode, prefs, active_pinned_col) =
            controls.update_ws_prefs(app, |store, ws, _| {
                let prefs = store.workspace_prefs(ws);
                let active_pinned_col = (on_route == DesktopRoute::AllDocs)
                    .then(|| prefs.active_pinned_collection.clone())
                    .flatten();
                let (view, display) = prefs.active_prefs(scope);
                (view, display.clone(), active_pinned_col)
            });
        let grid = view_mode == ExplorerViewMode::Grid;
        let order = match prefs.order {
            ExplorerOrder::Updated => DocOrder::Updated,
            ExplorerOrder::Created => DocOrder::Created,
            ExplorerOrder::Title => DocOrder::Title,
        };

        let (writable, today_date, theme, locale, t) = {
            let shell = self.shell.read(app);
            (
                !shell.is_workspace_readonly(),
                shell.state.today_date.clone(),
                shell.state.theme,
                crate::i18n::Locale::parse(&shell.state.display_language),
                crate::i18n::workbench(&shell.state.display_language),
            )
        };

        let destination = match &on_route {
            DesktopRoute::Collection(_) => Destination::Collections,
            DesktopRoute::Tag(_) => Destination::Tags,
            DesktopRoute::AllDocs => *controls.overview.read(app),
            _ => Destination::Docs,
        };
        let overview = on_route == DesktopRoute::AllDocs && destination != Destination::Docs;

        let all_docs = on_route == DesktopRoute::AllDocs && !overview;
        let effective_ids = if !overview && let Some(ref col_id) = active_pinned_col {
            self.shell.read(app).state.store.collection_doc_ids(col_id)
        } else if let Some(ids) = all_docs.then(|| controls.filtered_ids(app)).flatten() {
            ids
        } else {
            self.ids
        };

        let viewport_size = window.viewport_size();
        let compact_width = viewport_size.width <= px(720.0);
        let compact_height = viewport_size.height < px(280.0);
        // A narrow pane wraps the controls. A short pane makes them smaller so that the rows
        // keep their height, but every control keeps its full width.
        let compact = |button: ui::Stateful<ui::Div>| {
            button.when(compact_height, |button| button.min_h(px(24.0)).px(px(4.0)))
        };
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.0))
            .w_full()
            .min_w_0();
        for (id, name, target) in [
            ("desktop.explorer.nav.docs", t.all_docs, Destination::Docs),
            (
                "desktop.explorer.nav.collections",
                t.collections,
                Destination::Collections,
            ),
            ("desktop.explorer.nav.tags", t.tags, Destination::Tags),
        ] {
            let active = destination == target;
            let clear_hidden_filter = compact_height
                && on_route == DesktopRoute::AllDocs
                && target == Destination::Docs
                && active_pinned_col.is_some();
            let navigate = controls.navigate(DesktopRoute::AllDocs, Some(target));
            let controls = controls.clone();
            header = header.child(
                compact(button(id, name, palette, true))
                    .snapshot(id, Some("desktop.workbench"))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .bg(if active {
                        palette.bg_pill
                    } else {
                        ui::transparent_black()
                    })
                    .on_click(move |event, window, app| {
                        if clear_hidden_filter {
                            controls.set_active_pinned(None, app);
                        }
                        navigate(event, window, app);
                    }),
            );
        }

        let (selecting, filter) = {
            let st = controls.state.read(app);
            (st.selecting, st.filter)
        };

        let cached = (!overview).then(|| {
            let state_handle = controls.state.clone();
            self.shell.update(app, |shell, cx| {
                let st = state_handle.read(cx);
                ExplorerOrderCache::resolve(
                    &st.order_cache,
                    &mut shell.state.store,
                    effective_ids,
                    filter,
                    order,
                    prefs.ascending,
                    prefs.group_by.clone(),
                    &st.collapsed_groups,
                    selecting && writable,
                    &st.selected,
                    &today_date,
                    theme,
                    locale,
                    &shell.state.display_language,
                )
            })
        });

        let escape = {
            let (state, keys) = (controls.state.clone(), controls.clone());
            move |event: &ui::KeyDownEvent, window: &mut Window, app: &mut App| {
                if keys.filter_menu_key(&event.keystroke.key, window, app) {
                    window.prevent_default();
                    app.stop_propagation();
                    return;
                }
                if event.keystroke.key != "escape" {
                    return;
                }
                let handled = state.update(app, |state, cx| {
                    // A first Escape closes the open menu, and a second one ends the selection.
                    let handled = state.popup.take().is_some() || {
                        let selecting = state.selecting;
                        state.leave_selection();
                        selecting
                    };
                    cx.notify();
                    handled
                });
                if handled {
                    window.prevent_default();
                    app.stop_propagation();
                }
            }
        };

        let mut root = div()
            .id("desktop.explorer")
            .track_focus(&controls.focus)
            .on_key_down(escape)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            // The responsive side padding of the web docs list, smaller in a short pane.
            .px(px(match self.pane_width {
                _ if compact_height => 12.0,
                width if width > 500.0 => 24.0,
                width if width > 393.0 => 20.0,
                _ => 16.0,
            }))
            .pt(px(if compact_height { 4.0 } else { 14.0 }))
            .gap(px(if compact_height { 4.0 } else { 12.0 }))
            .font_family(FONT_SANS)
            .text_color(palette.text_primary);

        if !overview {
            header = header
                .child(div().flex_1())
                .child(
                    compact(button("desktop.explorer.list", t.view_list, palette, true))
                        .bg(if grid {
                            ui::transparent_black()
                        } else {
                            palette.bg_pill
                        })
                        .on_click({
                            let controls = controls.clone();
                            let state = controls.state.clone();
                            move |_, window, app| {
                                app.stop_propagation();
                                window.focus(&controls.focus, app);
                                controls.update_route_prefs(scope, app, |r| {
                                    r.view = ExplorerViewMode::List;
                                });
                                state.update(app, |s, cx| {
                                    s.popup = None;
                                    cx.notify();
                                });
                            }
                        }),
                )
                .child(
                    compact(button("desktop.explorer.grid", t.view_grid, palette, true))
                        .snapshot(
                            ui::snap_id!("desktop.explorer.grid"),
                            Some("desktop.workbench"),
                        )
                        .bg(if grid {
                            palette.bg_pill
                        } else {
                            ui::transparent_black()
                        })
                        .on_click({
                            let controls = controls.clone();
                            let state = controls.state.clone();
                            move |_, window, app| {
                                app.stop_propagation();
                                window.focus(&controls.focus, app);
                                controls.update_route_prefs(scope, app, |r| {
                                    r.view = ExplorerViewMode::Grid;
                                });
                                state.update(app, |s, cx| {
                                    s.popup = None;
                                    cx.notify();
                                });
                            }
                        }),
                )
                .child(
                    controls.popup_button(
                        compact(menu_button(
                            "desktop.explorer.sort",
                            crate::i18n::sort_label(locale),
                            palette,
                            true,
                        ))
                        .snapshot(
                            ui::snap_id!("desktop.explorer.sort"),
                            Some("desktop.workbench"),
                        ),
                        Menu::Order,
                        app,
                    ),
                )
                .child(
                    controls.popup_button(
                        compact(menu_button(
                            "desktop.explorer.display",
                            crate::i18n::display_label(locale),
                            palette,
                            true,
                        ))
                        .snapshot(
                            ui::snap_id!("desktop.explorer.display"),
                            Some("desktop.workbench"),
                        ),
                        Menu::Display,
                        app,
                    ),
                )
                .child(
                    controls.popup_button(
                        compact(menu_button(
                            "desktop.explorer.filter",
                            match filter {
                                None => t.all_types,
                                Some(DocMode::Page) => t.page,
                                Some(DocMode::Edgeless) => t.edgeless,
                            },
                            palette,
                            true,
                        ))
                        .snapshot(
                            ui::snap_id!("desktop.explorer.filter"),
                            Some("desktop.workbench"),
                        ),
                        Menu::Filter,
                        app,
                    ),
                )
                .child({
                    let select_label = if selecting {
                        crate::i18n::done_label(locale)
                    } else {
                        crate::i18n::select_label(locale)
                    };
                    compact(button(
                        "desktop.explorer.select",
                        select_label,
                        palette,
                        writable,
                    ))
                    .snapshot(
                        ui::snap_id!("desktop.explorer.select"),
                        Some("desktop.workbench"),
                    )
                    .snapshot_text(select_label)
                    .when(writable, |button| {
                        button.on_click(controls.change(|state, _| {
                            if state.selecting {
                                state.leave_selection();
                            } else {
                                state.selecting = true;
                            }
                            state.popup = None;
                        }))
                    })
                })
                .when(on_route == DesktopRoute::AllDocs, |header| {
                    header.child(
                        div()
                            .pl(px(if compact_width || compact_height {
                                2.0
                            } else {
                                8.0
                            }))
                            .child(new_doc_button(&controls, palette, writable, app)),
                    )
                });
        }

        let can_split = viewport_size.width >= px(640.0);
        let popup_menu = if let Some(popup) = controls.state.read(app).popup.as_ref() {
            let anchor = popup.anchor.clone();
            Some(match &popup.menu {
                Menu::Display => {
                    let custom_defs = cached
                        .as_ref()
                        .map(|c| c.props.custom_defs.clone())
                        .unwrap_or_default();
                    let menu = render_display_menu(
                        &controls,
                        scope,
                        (palette, theme, writable, can_split),
                        &custom_defs,
                        &controls.display_menu,
                        window,
                        app,
                    );
                    anchor
                        .place(menu, MenuPlacement::ScrollableEnd, &controls.state)
                        .into_any_element()
                }
                Menu::AddPinnedCollection => {
                    let menu = render_add_pinned_menu(
                        MenuAnchor::available_height(viewport_size),
                        &controls,
                        (palette, theme, writable),
                        app,
                    );
                    anchor
                        .place(menu, MenuPlacement::Start, &controls.state)
                        .into_any_element()
                }
                menu => {
                    let store = &self.shell.read(app).state.store;
                    let tags = if matches!(menu, Menu::Tag | Menu::TagSwitch(..)) {
                        store
                            .all_tags_with_counts()
                            .into_iter()
                            .map(|(tag, _, _)| {
                                let label = store.tag_label(&tag);
                                let color = resolve_tag_color(&tag, store, theme);
                                (tag, label, color)
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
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
                        &controls,
                        (scope, &prefs),
                        palette,
                        (writable, can_split, favorite),
                        tags,
                        cached
                            .as_ref()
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

        root = root.child(header);
        let mut filter_menu = None;
        if all_docs && !compact_height {
            root = root.child(render_pinned_collections(&controls, palette, writable, app));
            if let Some((bar, menu)) = controls.render_filters((palette, writable), window, app) {
                root = root.child(bar);
                filter_menu = menu;
            }
        }

        if let DesktopRoute::Tag(tag) = &on_route {
            let store = &self.shell.read(app).state.store;
            root = root.child(tag_breadcrumb(tag, &controls, (palette, theme), store, app));
        } else if matches!(on_route, DesktopRoute::Collection(_)) {
            root = root.child(collection_header(
                self.heading,
                &controls,
                palette,
                writable,
                app,
            ));
        }

        if selecting
            && writable
            && let Some(cached) = cached.as_ref()
        {
            root = root.child(render_selection_bar(
                cached.selected_count,
                Rc::clone(&cached.order_ids),
                &controls,
                palette,
                app,
            ));
        }

        let mut content = div().flex().flex_col().pb(px(20.0)).w_full();
        if overview {
            let shell = self.shell.read(app);
            content = render_overview(
                destination,
                &shell.state.store,
                &controls,
                (palette, theme, writable),
                crate::i18n::workbench(&shell.state.display_language),
                content,
            );
        } else if cached
            .as_ref()
            .is_some_and(|cached| cached.order_ids.is_empty())
        {
            content = content
                .child(empty(crate::i18n::explorer_no_documents(locale), palette))
                .children(collection_actions(
                    &on_route, &controls, palette, writable, true, app,
                ));
        }

        let scroll_key = ("desktop.explorer.scroll", self.pane_idx);
        root = if let Some(cached) = cached.filter(|cached| !cached.order_ids.is_empty()) {
            let render_controls = controls.clone();
            let selecting_rows = selecting && writable;
            let grouped = prefs.group_by.is_some();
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
                std::mem::discriminant(&on_route),
                match &on_route {
                    DesktopRoute::Doc(id)
                    | DesktopRoute::Collection(id)
                    | DesktopRoute::Tag(id) => Some(id),
                    _ => None,
                },
                prefs.row_layout_hash(),
                grouped,
                active_pinned_col.as_deref().unwrap_or_default(),
            )
                .hash(&mut key);
            root.child(virtual_scroll(
                scroll_key,
                ("desktop.explorer.scroll.layout", key.finish()),
                Rc::clone(&cached.row_keys),
                style,
                move |key, app| {
                    doc_row(
                        key,
                        (grid, writable, can_split),
                        &cached,
                        &prefs,
                        t,
                        palette,
                        &render_controls,
                        app,
                    )
                },
            ))
        } else {
            root.child(vertical_scroll(scroll_key, content))
        };

        root = root.children(popup_menu).children(filter_menu);

        let on_trashed = {
            let state = controls.state.clone();
            move |trashed: &[String], app: &mut App| {
                state.update(app, |state, cx| {
                    for id in trashed {
                        state.selected.remove(id);
                    }
                    cx.notify();
                });
            }
        };
        if let Some(prompt) = render_trash_prompt(
            &controls.prompt,
            &self.shell,
            (palette, theme),
            window,
            app,
            on_trashed,
        ) {
            root = root.child(prompt);
        }
        root.children(collection_create::render(
            &controls,
            (palette, theme, writable),
            window,
            app,
        ))
        .children(controls.render_save_filters((palette, theme, writable), window, app))
        .into_any_element()
    }
}

pub(super) fn resolve_overview_tag_color(
    tag: &str,
    store: &crate::DesktopDocStore,
    theme: ui_tokens::ThemeMode,
) -> u32 {
    if let Some(visible) = store.views().tag(tag) {
        let color = visible.definition.color.trim();
        if let Some(hex) = color.strip_prefix('#')
            && hex.len() == 6
            && let Ok(rgb) = u32::from_str_radix(hex, 16)
        {
            return rgb;
        }
        let name = color
            .strip_prefix("var(")
            .and_then(|inner| inner.strip_suffix(')'))
            .map_or(color, str::trim);
        let mapped = match name {
            "--affine-tag-red" | "--affine-v2-chip-label-red" => "--affine-palette-line-red",
            "--affine-tag-teal" | "--affine-v2-chip-label-teal" => "--affine-palette-line-teal",
            "--affine-tag-blue" | "--affine-v2-chip-label-blue" => "--affine-palette-line-blue",
            "--affine-tag-yellow" | "--affine-v2-chip-label-yellow" => {
                "--affine-palette-line-yellow"
            }
            "--affine-tag-pink" | "--affine-v2-chip-label-magenta" => {
                "--affine-palette-line-magenta"
            }
            "--affine-tag-white" | "--affine-v2-chip-label-white" => "--affine-palette-line-white",
            "--affine-tag-gray" | "--affine-v2-chip-label-grey" => "--affine-palette-line-grey",
            "--affine-tag-orange" | "--affine-v2-chip-label-orange" => {
                "--affine-palette-line-orange"
            }
            "--affine-tag-purple" | "--affine-v2-chip-label-purple" => {
                "--affine-palette-line-purple"
            }
            "--affine-tag-green" | "--affine-v2-chip-label-green" => "--affine-palette-line-green",
            _ => name,
        };
        return crate::theme_tokens_for(theme)
            .color(mapped)
            .map_or(crate::DesktopDocStore::FALLBACK_TAG_RGB, |rgba| {
                rgba.to_u32() >> 8
            });
    }
    store
        .tag_colors
        .get(tag)
        .copied()
        .unwrap_or(crate::DesktopDocStore::FALLBACK_TAG_RGB)
}
