//! The temporary filters of `All Docs` (`tempFilters` of the `0.27.5` `AllPage`). `Filter` in
//! the menu of the pinned collections starts them, the shared filter bar edits them, `Cancel`
//! drops them, and `Save` asks for the name of a new pinned collection that keeps them. A
//! selected pinned collection drops them too.

use std::sync::Arc;

use affine_i18n::Key;
use affine_store::workspace_db::CollectionFilter;
use ui::{
    App, Div, ElementId, Entity, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;

use super::{
    Controls, PaneLocation,
    filters::{self, ALL_DOCS_ROOT, FilterCx, FilterMenu, FilterMenuState, FilterOwner},
};
use crate::{DesktopFlexExt as _, DesktopPalette, doc_store::DesktopDocStore, views_extra::button};

/// The temporary filters of one `All Docs` list.
#[derive(Default)]
pub(crate) struct AllDocsFilters {
    /// `None` hides the filter bar. A bar without conditions lists every document.
    pub(super) filters: Option<Vec<CollectionFilter>>,
    /// Counts the starts, so that the fields of a new start never show stale text.
    starts: u64,
    matched: Option<Matched>,
    /// The name in the open `Save as New Collection` prompt.
    pub(super) saving: Option<String>,
    /// Counts the prompts, so that each prompt starts with an empty name field.
    pub(super) saves: u64,
    /// Moves the focus to the name field on the next frame.
    pub(super) focus_name: bool,
    /// The collection of a save that the workspace did not store.
    pub(super) pending: Option<String>,
    /// Pending collections canceled while the workspace was read-only, keyed as
    /// `(workspace_id, collection_id)` so they are deleted once writable again.
    pub(super) pending_discards: Vec<(String, String)>,
    /// Inline error message shown when saving the collection fails or is blocked.
    pub(super) save_error: Option<&'static str>,
}

/// The documents that the conditions matched, and what they depend on.
struct Matched {
    filters: Vec<CollectionFilter>,
    revision: (usize, u64, Option<(usize, bool, Option<u64>, Option<u64>)>),
    today: String,
    ids: Arc<[String]>,
}

impl AllDocsFilters {
    pub(super) fn keyed(
        location: &PaneLocation,
        window: &mut Window,
        app: &mut App,
    ) -> (Entity<Self>, Entity<FilterMenuState>) {
        (
            window.use_keyed_state(location.key("desktop.explorer.filters"), app, |_, _| {
                Self::default()
            }),
            window.use_keyed_state(
                location.key("desktop.explorer.filters.menu"),
                app,
                |_, _| FilterMenuState::default(),
            ),
        )
    }

    /// The documents that the conditions match, or `None` while no condition filters the
    /// list. The match runs again only when the conditions, the local date, the metadata, or
    /// the custom property tables change.
    fn matched(&mut self, store: &DesktopDocStore, today: &str) -> Option<Arc<[String]>> {
        let filters = self
            .filters
            .as_ref()
            .filter(|filters| !filters.is_empty())?;
        if filters.iter().any(|filter| filter.kind == "property") {
            store.sync_property_tables();
        } else {
            store.views();
        }
        let revision = (
            store.active_workspace_idx,
            store.derived.meta_rev,
            store.properties_cache_key(),
        );
        if let Some(matched) = &self.matched
            && matched.revision == revision
            && matched.today == today
            && &matched.filters == filters
        {
            return Some(Arc::clone(&matched.ids));
        }
        let record = affine_store::workspace_db::WorkspaceCollection {
            id: String::new(),
            name: String::new(),
            allow_list: Vec::new(),
            filters: filters.clone(),
        };
        let ids: Arc<[String]> = store.filtered_doc_ids(&record).into();
        self.matched = Some(Matched {
            filters: filters.clone(),
            revision,
            today: today.to_owned(),
            ids: Arc::clone(&ids),
        });
        Some(ids)
    }
}

impl Controls {
    /// The filter bar of this list. Its menus take the keys of the list.
    pub(super) fn filter_cx(&self, app: &App) -> FilterCx {
        let shell = self.shell.read(app);
        let language = &shell.state.display_language;
        FilterCx {
            shell: self.shell.clone(),
            owner: FilterOwner::AllDocs(self.filters.clone()),
            menu: self.filter_menu.clone(),
            focus: self.focus.clone(),
            session: self.filters.read(app).starts as i64,
            root: ALL_DOCS_ROOT,
            palette: crate::palette_for(shell.state.theme),
            theme: shell.state.theme,
            locale: Locale::parse(language),
            people: shell.filter_members(self.filter_menu.entity_id()),
        }
    }

    /// `Filter`: show the filter bar on `All`, and open `Add Filter Rule` below its button.
    pub(super) fn start_filters(&self, window: &mut Window, app: &mut App) {
        self.set_active_pinned(None, app);
        self.filters.update(app, |filters, cx| {
            filters.filters = Some(Vec::new());
            filters.starts += 1;
            cx.notify();
        });
        self.filter_cx(app)
            .open_menu(FilterMenu::AddFilter, window, app);
    }

    /// Drop the temporary filters and close their menu.
    pub(super) fn clear_filters(&self, app: &mut App) {
        self.flush_pending_discards(app);
        if self.filters.read(app).filters.is_none() {
            return;
        }
        self.filter_cx(app).set_menu(app, None);
        self.filter_menu.update(app, |state, cx| {
            *state = FilterMenuState::default();
            cx.notify();
        });
        self.filters.update(app, |filters, cx| {
            filters.filters = None;
            filters.matched = None;
            cx.notify();
        });
    }

    /// The documents that the temporary filters match, or `None` while no condition filters
    /// the list.
    pub(super) fn filtered_ids(&self, app: &mut App) -> Option<Arc<[String]>> {
        let shell = self.shell.clone();
        self.filters.update(app, |filters, cx| {
            let state = &shell.read(cx).state;
            filters.matched(&state.store, &state.today_date)
        })
    }

    /// Keys of the open filter menu: the arrow keys move the highlight, `Enter` and `Space`
    /// choose, and `Escape` closes it. Returns whether the key went to the menu.
    pub(super) fn filter_menu_key(&self, key: &str, window: &mut Window, app: &mut App) -> bool {
        self.filter_menu.read(app).menu.is_some()
            && filters::handle_key(&self.filter_cx(app), key, window, app)
    }

    /// The filter bar with `Cancel` and `Save`, and its open menu.
    pub(super) fn render_filters(
        &self,
        (palette, writable): (DesktopPalette, bool),
        window: &mut Window,
        app: &mut App,
    ) -> Option<(Div, Option<ui::AnyElement>)> {
        self.flush_pending_discards(app);
        let conditions = self.filters.read(app).filters.clone()?;
        let fcx = self.filter_cx(app);
        let resets = self.filters.read(app).starts;
        let shell = self.shell.clone();
        let writable = writable && !shell.read(app).is_workspace_readonly();
        let (bar, menu) = shell.update(app, |shell, cx| {
            let store = &shell.state.store;
            let menu = filters::render_menu(&conditions, store, &fcx, window, cx);
            let bar = filters::render(&conditions, resets, store, &fcx, window, cx);
            (bar, menu)
        });
        let (cancel, save) = (self.clone(), self.clone());
        let area = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(8.0))
            .w_full()
            .min_w_0()
            .child(div().flex_1().flex_basis(px(160.0)).min_w_0().child(bar))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        button(
                            ElementId::Name(SharedString::new_static(
                                "desktop.explorer.filters.cancel",
                            )),
                            Key::ShellWorkbenchCancel.t(fcx.locale),
                            palette,
                            true,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.explorer.filters.cancel"),
                            Some(ui::snap_id!("{ALL_DOCS_ROOT}")),
                        )
                        .h(px(32.0))
                        .on_click(move |_, _, app| {
                            app.stop_propagation();
                            cancel.clear_filters(app);
                        }),
                    )
                    .child(
                        button(
                            ElementId::Name(SharedString::new_static(
                                "desktop.explorer.filters.save",
                            )),
                            Key::ShellWorkbenchSave.t(fcx.locale),
                            palette,
                            writable,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.explorer.filters.save"),
                            Some(ui::snap_id!("{ALL_DOCS_ROOT}")),
                        )
                        .h(px(32.0))
                        .border_1()
                        .border_color(palette.border)
                        // A read-only workspace keeps the button and writes nothing.
                        .when(writable, |button| {
                            button.on_click(move |_, _, app| {
                                app.stop_propagation();
                                save.open_save_filters(app);
                            })
                        }),
                    ),
            );
        Some((
            div()
                .snapshot(
                    ui::snap_id!("{ALL_DOCS_ROOT}"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .w_full()
                .child(area),
            menu,
        ))
    }
}
