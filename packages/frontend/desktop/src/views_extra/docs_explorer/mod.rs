mod all_docs_filters;
mod body_view;
mod cache;
mod collection_create;
#[cfg(test)]
mod collection_create_tests;
mod collection_editor;
mod confirm;
mod controls;
mod display_menu;
mod display_sections;
#[cfg(test)]
mod empty_state_tests;
mod filters;
pub(super) mod floating_toolbar;
#[cfg(test)]
mod group_state_tests;
mod grouping;
mod header;
mod menu;
mod new_tab;
mod ordering;
mod overview;
mod overview_controls;
mod pinned_collections;
mod popup_anchor;
#[cfg(test)]
mod quick_actions_order;
mod row_properties;
pub(in crate::views_extra) mod rows;
mod save_filters;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_group_order;
pub(super) mod text_field;

use super::illustrations::{EmptyLayoutSpec, empty_action_button, render_empty_layout};

use std::{rc::Rc, sync::Arc};

use ui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, div, px,
};
use ui_tokens::{FONT_SANS, icons};

use cache::ExplorerOrderCache;
pub(crate) use cache::ExplorerOrderLru;
pub(super) use confirm::{TrashPrompt, render_trash_prompt};
pub(crate) use controls::Destination;
use controls::{Controls, ControlsInner, DocAction, ExplorerState, Menu, Popup};
use display_menu::{DisplayMenuState, render_display_menu};
use floating_toolbar::FloatingToolbar;
use header::{
    DocsExplorerTopbarHeader, collection_empty_actions, collection_header,
    collection_is_unconfigured, tag_breadcrumb,
};
use menu::{render_menu, render_selection_controls};
use pinned_collections::{render_add_pinned_menu, render_pinned_collections};
use popup_anchor::{MenuAnchor, MenuPlacement};
use rows::{doc_card, doc_row, wrap_list_scroll};

use super::{
    PaneLocation, button, display_time,
    doc_order::{DocOrder, order_docs},
    journals::LocalZone,
    masonry::{MasonryGroupInput, MasonryLayout, MasonryLayoutKey, PlacedCard, masonry_scroll},
    max_width, menu_button, normalize_timestamp, resolve_tag_color as resolve_overview_tag_color,
    scroll::{DocRowKey, RowStyle, doc_identity, virtual_scroll_at_width},
    selection_icon, update_tag, vertical_scroll,
};
use crate::{
    DesktopPalette,
    doc_store::{ExplorerRouteScope, ExplorerViewMode, PageWidth},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(crate) fn render_doc_list_view(
    pane_idx: usize,
    heading: &str,
    view_picker: bool,
    ids: Arc<[String]>,
    pane_width: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(DocsExplorerPart::Body(DocsExplorer {
        pane_idx,
        pane_width,
        view_picker,
        heading: heading.into(),
        ids,
        palette,
        shell: cx.entity(),
    }))
}

/// The pane header and the body of a list. A view without an entity keys its subtree with its
/// type name, so both parts render as this one type to reach [`Controls::keyed`] on the same
/// element path below their pane.
enum DocsExplorerPart {
    Header(DocsExplorerTopbarHeader),
    Body(DocsExplorer),
}

impl RenderOnce for DocsExplorerPart {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        match self {
            Self::Header(header) => header.render(window, app).into_any_element(),
            Self::Body(body) => body.render(window, app).into_any_element(),
        }
    }
}

struct DocsExplorer {
    pane_idx: usize,
    pane_width: f32,
    view_picker: bool,
    heading: SharedString,
    ids: Arc<[String]>,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
}

/// A short window drops the pinned collections and tightens the body, so that the rows keep their
/// height.
fn compact_height(window: &Window) -> bool {
    window.viewport_size().height < px(280.0)
}

impl Controls {
    /// The state of the list at `location`. An element state takes its key from the identified
    /// elements around it, so the header and the body must both call this directly below their
    /// pane to share one state.
    fn keyed(
        shell: ui::Entity<DesktopShellView>,
        location: PaneLocation,
        window: &mut Window,
        app: &mut App,
    ) -> Self {
        let state = window.use_keyed_state(location.key("desktop.explorer.state"), app, |_, _| {
            ExplorerState::default()
        });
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
        let request = &shell.read(app).state.quick_search.explorer_overview_request;
        if let Some((pane, tab, destination)) = request.get()
            && location.route == DesktopRoute::AllDocs
            && (location.pane, location.tab) == (pane, tab)
        {
            request.set(None);
            overview.update(app, |overview, _| *overview = destination);
            state.update(app, |state, _| {
                state.leave_selection();
                state.popup = None;
                state.navigation_list.reset();
            });
        }
        let focus = window
            .use_keyed_state(location.key("desktop.explorer.focus"), app, |_, cx| {
                cx.focus_handle()
            })
            .read(app)
            .clone();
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
        Self::new(ControlsInner {
            active_trigger_bounds: state.read(app).active_trigger_bounds.clone(),
            prefs: shell.read(app).explorer_prefs.clone(),
            shell,
            location,
            state,
            display_menu,
            overview,
            focus,
            pinned_add_focus,
            pinned_menu_focus,
            prompt,
            collection_create,
            filters,
            filter_menu,
        })
    }

    fn destination(&self, app: &App) -> Destination {
        match &self.location.route {
            DesktopRoute::Collection(_) => Destination::Collections,
            DesktopRoute::Tag(_) => Destination::Tags,
            DesktopRoute::AllDocs => *self.overview.read(app),
            _ => Destination::Docs,
        }
    }

    /// Keys of the list and its header. The open filter menu gets a key first. Then a first
    /// `Escape` closes the open menu, and a second one ends the selection.
    fn escape_key(&self) -> impl Fn(&ui::KeyDownEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |event, window, app| {
            let key = &event.keystroke.key;
            // An open modal layer, such as a confirmation of this list, takes `Escape` from
            // the root of the window.
            if key == "escape" && ui_kit::DismissStack::has_active_layer(window, app) {
                return;
            }
            let handled = this.filter_menu_key(key, window, app)
                || key == "escape"
                    && this.state.update(app, |state, cx| {
                        let handled = state.popup.take().is_some()
                            || state.selecting && {
                                state.leave_selection();
                                true
                            };
                        cx.notify();
                        handled
                    });
            if handled {
                window.prevent_default();
                app.stop_propagation();
            }
        }
    }
}

impl RenderOnce for DocsExplorer {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(location) = PaneLocation::read(self.shell.read(app), self.pane_idx) else {
            return div().into_any_element();
        };
        let controls = Controls::keyed(self.shell.clone(), location, window, app);
        controls.active_trigger_bounds.set(None);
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
        let order = prefs.order.clone();

        let (writable, today_date, theme, locale, t) = {
            let shell = self.shell.read(app);
            (
                !shell.is_workspace_readonly(),
                shell.state.today_date.clone(),
                shell.state.theme,
                shell.state.locale(),
                shell.state.locale(),
            )
        };

        let placeholder = collection_is_unconfigured(&on_route, &self.shell.read(app).state.store);
        let destination = controls.destination(app);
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
        let compact_height = compact_height(window);

        let selecting = controls.state.read(app).selecting;

        let cached = (!overview).then(|| {
            let shell = self.shell.read(app);
            let st = controls.state.read(app);
            shell.explorer_order_cache.borrow_mut().resolve(
                &shell.state.store,
                Some(&st.active_order),
                effective_ids,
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
        });

        let padding_x = match self.pane_width {
            _ if compact_height => 12.0,
            width if width > 500.0 => 24.0,
            width if width > 393.0 => 20.0,
            _ => 16.0,
        };
        let mut root = div()
            .id("desktop.explorer")
            .track_focus(&controls.focus)
            .on_key_down(controls.escape_key())
            .relative()
            .flex()
            .flex_col()
            .size_full()
            // The responsive side padding of the web docs list, smaller in a short pane.
            .px(px(padding_x))
            .pt(px(if compact_height { 4.0 } else { 12.0 }))
            .gap(px(if compact_height { 4.0 } else { 12.0 }))
            .font_family(FONT_SANS)
            .text_color(palette.text_primary);

        let can_split = viewport_size.width >= px(640.0);
        let (popup_menu, popup_submenu) = body_view::render_popup_overlay(
            &self.shell,
            &controls,
            cached.as_ref(),
            &on_route,
            scope,
            self.view_picker,
            overview,
            (palette, theme, writable, can_split),
            viewport_size,
            window,
            app,
        );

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
        } else if !placeholder && matches!(on_route, DesktopRoute::Collection(_)) {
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
            root = root.child(render_selection_controls(
                cached.selected_count,
                Rc::clone(&cached.order_ids),
                &controls,
                palette,
                app,
            ));
        }

        let empty_view = cached
            .as_ref()
            .is_some_and(|cached| cached.order_ids.is_empty())
            .then(|| {
                body_view::render_empty_view(
                    &self.shell,
                    &controls,
                    &on_route,
                    placeholder,
                    (locale, palette, theme, writable),
                    window,
                    app,
                )
            });

        let toolbar = if writable && !overview {
            let selection = cached.as_ref().filter(|_| selecting);
            FloatingToolbar {
                key: controls.location.key("docs-selection-toolbar-motion"),
                selection: selection.map(|cached| cached.selected_count),
                snapshot: ui::snap_id!("desktop.explorer.selection.toolbar"),
                count_snapshot: ui::snap_id!("desktop.explorer.selected"),
                parent: ui::snap_id!("desktop.workbench"),
                locale,
                palette,
                theme,
                allow_tooltips: floating_toolbar::explorer_tooltips_allowed(&controls, app)
                    && filter_menu.is_none(),
            }
            .render(window, app, |buttons| {
                let close = buttons.button(
                    (
                        "selection-close",
                        ui::snap_id!("desktop.explorer.selection.close"),
                    ),
                    icons::CLOSE,
                    None,
                    true,
                    controls.change(|state, _| state.leave_selection()),
                );
                let order = selection
                    .map(|cached| Rc::clone(&cached.order_ids))
                    .unwrap_or_default();
                let delete = buttons.button(
                    ("selection-trash", ui::snap_id!("desktop.explorer.trash")),
                    icons::DELETE,
                    Some(affine_i18n::Key::ShellWorkbenchMoveToTrash.t(locale)),
                    buttons.has_selection,
                    controls.with_selected(order, |controls, ids| controls.trash(ids, true)),
                );
                (close, None, delete)
            })
        } else {
            None
        };

        let scroll_key = ("desktop.explorer.scroll", self.pane_idx);
        root = if overview {
            root.px(px(0.)).pt(px(0.)).child(overview::render(
                &controls,
                destination,
                (palette, theme, writable),
                window,
                app,
            ))
        } else if let Some(cached) = cached.filter(|cached| !cached.order_ids.is_empty()) {
            body_view::render_scroll_body(
                root,
                scroll_key,
                cached,
                &controls,
                &on_route,
                active_pinned_col.as_deref(),
                view_mode,
                prefs,
                (grid, selecting, writable, can_split),
                padding_x,
                window.layout_direction(),
                t,
                palette,
                app,
            )
        } else if let Some(empty_view) = empty_view {
            root.child(empty_view)
        } else {
            root
        };

        root = root
            .children(toolbar)
            .children(popup_menu)
            .children(popup_submenu)
            .children(filter_menu);

        let on_trashed = {
            let state = controls.state.clone();
            let selection_count = controls.prompt.read(app).selection_count();
            move |trashed: &[String], app: &mut App| {
                state.update(app, |state, cx| {
                    if selection_count == Some(trashed.len()) {
                        state.leave_selection();
                    } else {
                        for id in trashed {
                            state.selected.remove(id);
                        }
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
