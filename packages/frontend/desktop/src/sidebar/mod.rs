//! The workspace controls, navigation tree, and Settings entry of the desktop sidebar.

use std::{cell::Cell, collections::BTreeSet, rc::Rc};

use affine_i18n::Key;
use ui::{
    App, Bounds, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    RenderOnce, StatefulInteractiveElement, Styled, ViewElement, Window, div,
    prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_tokens::FONT_SANS;

use crate::{
    DesktopFlexExt, DesktopPalette, JOURNAL_ICON_SVG, SETTINGS_ICON_SVG,
    doc_store::DesktopDocStore,
    open_mode::{OpenMode, is_middle_click, link_open_mode, open_sidebar_route},
    sidebar_tree::{
        DocPath, FavoriteExpansion, SidebarRowIndex, SidebarRowKey, TreeGroup, nav_row,
        render_tree_rows,
    },
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

mod collection_confirm;
mod controls;
pub(crate) mod icon_picker;
mod link_picker;
mod name_input;
mod new_pages;
pub(crate) mod popover;
pub(crate) mod template_menu;
mod tree_menu;
mod user_info;
mod workspace_sync;
use controls::{quick_actions, workspace_header};
use link_picker::link_picker;
use tree_menu::tree_popup;

pub(crate) use collection_confirm::capture_collection_confirm_key;
pub(crate) use controls::Popup;
pub(crate) use tree_menu::{TreeMenu, TreeTarget, add_doc_or_folder};

const HEADER_BASE_TOP: f32 = 86.0;
const NAV_ROW_HEIGHT: f32 = 30.0;
const NAV_ROW_GAP: f32 = 2.0;
const HEADER_BOTTOM_PAD: f32 = 6.0;
/// Fallback vertical offset of the `Notifications` menu row inside the sidebar panel.
pub(crate) const NOTIFICATIONS_ROW_TOP_OFFSET: f32 =
    HEADER_BASE_TOP + (NAV_ROW_HEIGHT + NAV_ROW_GAP) * 2.0;
const DRAWER_BREAKPOINT: f32 = 700.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Hash)]
pub enum SidebarSection {
    Favorites,
    Folders,
    Collections,
    Tags,
    Others,
}

#[derive(Clone, Debug)]
pub struct SidebarState {
    pub open: bool,
    pub(crate) hover_floating: bool,
    pub width: f32,
    pub scroll_y: f32,
    pub expanded_sections: BTreeSet<SidebarSection>,
    pub expanded_folders: BTreeSet<String>,
    pub workspace_menu_open: bool,
    pub(crate) expanded_groups: BTreeSet<TreeGroup>,
    /// Expanded folders, collections, and tags of the Favorites section. They expand apart
    /// from the same items in the other sections.
    pub(crate) expanded_favorites: BTreeSet<FavoriteExpansion>,
    /// Expanded document rows. A document row shows the documents that it links to.
    pub(crate) expanded_docs: BTreeSet<DocPath>,
    show_linked_doc_in_sidebar: bool,
    pub(crate) hovered_row: Option<SidebarRowKey>,
    pub(crate) popup: Option<Popup>,
    pub(crate) notifications_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            open: true,
            hover_floating: false,
            width: 248.0,
            scroll_y: 0.0,
            expanded_sections: BTreeSet::from([
                SidebarSection::Favorites,
                SidebarSection::Folders,
                SidebarSection::Collections,
                SidebarSection::Tags,
                SidebarSection::Others,
            ]),
            expanded_folders: BTreeSet::from([
                "f-eng".into(),
                "f-desktop".into(),
                "f-specs".into(),
            ]),
            workspace_menu_open: false,
            expanded_groups: BTreeSet::new(),
            expanded_favorites: BTreeSet::new(),
            expanded_docs: BTreeSet::new(),
            show_linked_doc_in_sidebar: true,
            hovered_row: None,
            popup: None,
            notifications_trigger_bounds: Rc::new(Cell::new(None)),
        }
    }
}

impl SidebarState {
    pub const MIN_WIDTH: f32 = 248.0;
    pub const MAX_WIDTH: f32 = 420.0;

    pub fn toggle_open(&mut self) {
        self.open = !self.open;
        self.hover_floating = false;
        self.dismiss_popups();
    }

    pub fn set_width(&mut self, width: f32) {
        self.width = width.clamp(Self::MIN_WIDTH, Self::MAX_WIDTH);
    }

    pub fn toggle_section(&mut self, section: SidebarSection) {
        if !self.expanded_sections.remove(&section) {
            self.expanded_sections.insert(section);
        }
    }

    pub fn toggle_folder(&mut self, folder_id: &str) {
        if !self.expanded_folders.remove(folder_id) {
            self.expanded_folders.insert(folder_id.to_string());
        }
    }

    /// Whether document rows show the documents that they link to. The shell stores the
    /// choice with the other preferences.
    pub fn show_linked_doc_in_sidebar(&self) -> bool {
        self.show_linked_doc_in_sidebar
    }

    pub fn set_show_linked_doc_in_sidebar(&mut self, show: bool) {
        self.show_linked_doc_in_sidebar = show;
    }

    pub(crate) fn has_confirm_modal(&self) -> bool {
        self.confirm_modal().is_some()
    }

    fn confirm_modal(&self) -> Option<&ui::Entity<collection_confirm::CollectionConfirm>> {
        match &self.popup {
            Some(Popup::Tree(tree)) => tree.confirm.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn dismiss_popups(&mut self) {
        self.workspace_menu_open = false;
        self.popup = None;
    }

    /// Whether `Escape` closes an open sidebar menu. A rename field keeps the key while it
    /// composes text, so that the key cancels the composition first.
    pub(crate) fn popup_takes_escape(&self, cx: &App) -> bool {
        match &self.popup {
            Some(Popup::Tree(tree)) => tree.confirm.is_none() && !tree.composing(cx),
            Some(Popup::Icon(_)) => false,
            Some(
                Popup::NewDoc
                | Popup::NewDocTemplate
                | Popup::UserMenu
                | Popup::LinkPicker(_)
                | Popup::Template(_),
            ) => true,
            None => self.workspace_menu_open,
        }
    }
}

pub(crate) fn close_drawer(sidebar: &mut SidebarState, window: &Window) {
    if f32::from(window.viewport_size().width) < DRAWER_BREAKPOINT {
        sidebar.open = false;
    }
    sidebar.hover_floating = false;
    sidebar.dismiss_popups();
}

/// A fixed sidebar entry (`All docs`, `Journals`, or `Trash`), a `WorkbenchLink` in `0.27.5`:
/// a click opens its route as `link_open_mode` tells, and a middle click in a new tab.
pub(crate) fn route_row(
    id: &'static str,
    icon: &'static [u8],
    label: &str,
    route: DesktopRoute,
    selected: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> ui::Stateful<ui::Div> {
    let aux_route = route.clone();
    let mut row = nav_row(id, icon, label, selected, palette).on_click(cx.listener(
        move |this, event: &ClickEvent, window, cx| {
            this.cloud.notifications.close();
            let mode = link_open_mode(event, window);
            open_sidebar_route(this, &route, mode, window, cx);
        },
    ));
    row.interactivity()
        .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if is_middle_click(event) {
                this.cloud.notifications.close();
                open_sidebar_route(this, &aux_route, OpenMode::NewTab, window, cx);
                cx.stop_propagation();
            }
        }));
    row
}

impl DesktopShellView {
    pub(crate) fn render_sidebar_panel(
        &mut self,
        active_route: &crate::split_view::DesktopRoute,
        width: f32,
        height: f32,
        palette: crate::DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if matches!(self.state.sidebar.popup, Some(Popup::Template(_)))
            && (self.state.quick_search.open || self.has_blocking_modal())
        {
            self.state.sidebar.dismiss_popups();
        }
        let scroll = self.state.sidebar.scroll_y;
        let previous_rows = self.sidebar_rows.row_count();
        let language = self.state.display_language.as_str();
        let switch = !self.tab_strip_has_sidebar_switch();
        let readonly = self.is_workspace_readonly();
        let scope = self.doc_scope("");
        let locale = self.state.locale();
        let contrib_nav: Vec<(&'static str, &'static [u8], &'static str)> = self
            .contributions
            .shown_nav_items(&scope, cx)
            .map(|item| (item.id, item.icon.svg.as_bytes(), item.label(locale)))
            .collect();
        let invite = crate::sidebar_tree::invite_members_available(self);
        let sidebar = &mut self.state.sidebar;
        let rows = &mut self.sidebar_rows;
        let store = &self.state.store;
        let element = render_sidebar(
            sidebar,
            (
                switch,
                readonly,
                self.state.editor_settings.ask_new_doc_mode,
                invite,
            ),
            store,
            &self.cloud,
            (rows, &self.dnd),
            active_route,
            &contrib_nav,
            (locale, language, self.state.theme, &self.state.today_date),
            width,
            height,
            palette,
            cx,
        );
        if rows.row_count() < previous_rows
            && scroll > rows.max_scroll()
            && rows.max_scroll() < rows.viewport_height()
        {
            sidebar.scroll_y = 0.0;
            return render_sidebar(
                sidebar,
                (
                    switch,
                    readonly,
                    self.state.editor_settings.ask_new_doc_mode,
                    invite,
                ),
                store,
                &self.cloud,
                (rows, &self.dnd),
                active_route,
                &contrib_nav,
                (locale, language, self.state.theme, &self.state.today_date),
                width,
                height,
                palette,
                cx,
            );
        }
        element
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_sidebar(
    sidebar: &mut SidebarState,
    (switch, readonly, ask, invite): (bool, bool, bool, bool),
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    (rows, dnd): (&mut SidebarRowIndex, &crate::dnd::DndState),
    active_route: &DesktopRoute,
    contributed_nav: &[(&'static str, &'static [u8], &'static str)],
    (locale, language, theme, today_date): (Locale, &str, ui_tokens::ThemeMode, &str),
    width: f32,
    viewport_height: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let show_notifications = cloud.notifications.available();
    if !show_notifications {
        sidebar.notifications_trigger_bounds.set(None);
    }
    let nav_count = (if show_notifications { 4 } else { 3 }) + contributed_nav.len();
    let header_height = HEADER_BASE_TOP
        + nav_count as f32 * NAV_ROW_HEIGHT
        + (nav_count - 1) as f32 * NAV_ROW_GAP
        + HEADER_BOTTOM_PAD;
    let tree_height = (viewport_height - header_height - 1.0).max(0.0);
    if let Some(Popup::Template(popup)) = &sidebar.popup {
        popup.bounds.set(None);
    }
    let tree = render_tree_rows(
        rows,
        sidebar,
        store,
        dnd,
        active_route,
        (
            locale,
            Key::ShellMenuLearnMore.t(locale),
            Key::DesktopMenuInviteMembers.t(locale),
            today_date,
        ),
        invite,
        tree_height,
        palette,
        cx,
    );
    let journal_selected = match active_route {
        DesktopRoute::Journals => true,
        DesktopRoute::Doc(id) => store
            .get_doc(id)
            .is_some_and(|doc| doc.meta.journal_date.is_some()),
        _ => false,
    };
    let all_docs_row = route_row(
        "desktop.sidebar.all_docs",
        ui_tokens::icons::ALL_DOCS.svg.as_bytes(),
        Key::ShellWorkbenchAllDocs.t(locale),
        DesktopRoute::AllDocs,
        matches!(active_route, DesktopRoute::AllDocs),
        palette,
        cx,
    )
    .snapshot("desktop.sidebar.all_docs", Some("desktop.sidebar"))
    .snapshot_text(Key::ShellWorkbenchAllDocs.t(locale));
    let journals_row = route_row(
        "desktop.sidebar.journals",
        JOURNAL_ICON_SVG,
        Key::ShellWorkbenchJournals.t(locale),
        DesktopRoute::Journals,
        journal_selected,
        palette,
        cx,
    )
    .snapshot("desktop.sidebar.journals", Some("desktop.sidebar"))
    .snapshot_text(Key::ShellWorkbenchJournals.t(locale));
    let notifications_row = crate::views_extra::notifications::sidebar_row(
        cloud,
        Rc::clone(&sidebar.notifications_trigger_bounds),
        language,
        palette,
        cx,
    );
    let settings_row = nav_row(
        "desktop.sidebar.settings",
        SETTINGS_ICON_SVG,
        Key::ShellWorkbenchSettings.t(locale),
        false,
        palette,
    )
    .snapshot("desktop.sidebar.settings", Some("desktop.sidebar"))
    .snapshot_text(Key::ShellWorkbenchSettings.t(locale))
    .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
        window.prevent_default()
    })
    .on_click(cx.listener(|this, _, window, cx| {
        this.cloud.notifications.close();
        this.state.sidebar.dismiss_popups();
        this.open_settings(window, cx);
    }));
    let contributed_rows = contributed_nav.iter().map(|&(id, icon, label)| {
        let selected = matches!(active_route, DesktopRoute::Contributed(active) if active == id);
        let route = DesktopRoute::Contributed(id.to_owned());
        nav_row(id, icon, label, selected, palette)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cloud.notifications.close();
                this.state.navigate_active_pane(route.clone());
                close_drawer(&mut this.state.sidebar, window);
                cx.notify();
            }))
            .snapshot(id, Some("desktop.sidebar"))
            .snapshot_text(label)
    });
    let nav_items = div()
        .flex()
        .flex_col()
        .gap(px(NAV_ROW_GAP))
        .mt(px(4.0))
        .child(all_docs_row)
        .child(journals_row)
        .children(notifications_row)
        .children(contributed_rows)
        .child(settings_row);
    let header = div()
        .flex()
        .flex_col()
        .h(px(header_height))
        .flex_shrink(0.0)
        .px(px(8.0))
        .pt(px(8.0))
        .pb(px(HEADER_BOTTOM_PAD))
        .child(workspace_header(
            sidebar,
            switch,
            store,
            cloud,
            (locale, theme),
            palette,
            cx,
        ))
        .child(quick_actions(
            sidebar,
            store,
            (readonly, ask),
            (locale, language, today_date),
            palette,
            cx,
        ))
        .child(nav_items);
    let (scroll, max_scroll) = (sidebar.scroll_y, rows.max_scroll());
    let thumb_height = (tree_height * tree_height / (tree_height + max_scroll)).max(16.0);
    let body = div()
        .id("desktop.sidebar.scroll")
        .snapshot(
            ui::snap_id!("desktop.sidebar.scroll"),
            Some("desktop.sidebar"),
        )
        .snapshot_scroll_range(
            ui::point(px(0.0), px(scroll)),
            ui::point(px(0.0), px(max_scroll)),
        )
        .relative()
        .flex_1()
        .min_h_0()
        .px(px(8.0))
        .overflow_hidden()
        .border_t_1()
        .border_color(if scroll > 0.0 {
            palette.border
        } else {
            ui::transparent_black()
        })
        .on_scroll(cx.listener(|this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(20.0)).y.into();
            this.state.sidebar.scroll_y =
                (this.state.sidebar.scroll_y - dy).clamp(0.0, this.sidebar_rows.max_scroll());
            cx.notify();
        }))
        .child(div().w_full().mt(px(-scroll)).child(tree))
        .when(max_scroll > 0.0 && tree_height > 16.0, |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(2.0))
                    .top(px(scroll / max_scroll * (tree_height - thumb_height)))
                    .w(px(4.0))
                    .h(px(thumb_height))
                    .rounded(px(2.0))
                    .bg(palette.border_strong),
            )
        });
    let panel = div()
        .id("desktop.sidebar")
        .snapshot("desktop.sidebar", Some("desktop.shell.root"))
        .h_full()
        .flex_shrink(0.0)
        .when(!sidebar.hover_floating, |el| {
            el.bg(palette.bg_canvas)
                .border_r_1()
                .border_color(palette.border)
        })
        .font_family(FONT_SANS)
        .flex()
        .flex_col()
        .child(header)
        .child(body)
        .children(tree_popup(
            sidebar, readonly, store, language, locale, palette, cx,
        ))
        .children(link_picker(sidebar, store, locale, palette, cx))
        .children(match &sidebar.popup {
            Some(Popup::Icon(picker)) if !readonly => {
                picker.render(store, theme, language, palette, cx)
            }
            Some(Popup::Template(popup)) => Some(crate::sidebar_tree::render_template_menu(
                popup,
                store,
                (theme, palette),
                (language, today_date),
                readonly,
                cx,
            )),
            _ => None,
        });
    ViewElement::new(SidebarPanel { width, panel })
}

struct SidebarPanel {
    width: f32,
    panel: ui::Stateful<ui::Div>,
}

impl RenderOnce for SidebarPanel {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let mut width = self.width;
        if f32::from(window.viewport_size().width) < DRAWER_BREAKPOINT {
            width = width.min(280.0);
        }
        self.panel.w(px(width))
    }
}

#[cfg(test)]
mod tests;
