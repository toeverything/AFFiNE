//! The workspace controls, navigation tree, and Settings entry of the desktop sidebar.

use std::collections::BTreeSet;

use ui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, ViewElement, Window, div, prelude::FluentBuilder as _, px,
};
use ui_tokens::FONT_SANS;

use crate::{
    DesktopFlexExt, DesktopPalette, JOURNAL_ICON_SVG, SETTINGS_ICON_SVG,
    doc_store::DesktopDocStore,
    i18n::WorkbenchStrings,
    sidebar_tree::{
        DocPath, FavoriteExpansion, SidebarRowIndex, SidebarRowKey, TreeGroup, nav_row,
        render_tree_rows,
    },
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

mod controls;
mod link_picker;
mod name_input;
mod new_pages;
mod tree_menu;
use controls::{quick_actions, workspace_header};
use link_picker::link_picker;
use tree_menu::tree_popup;

pub(crate) use controls::Popup;
pub(crate) use tree_menu::{TreeMenu, TreeTarget, add_doc_or_folder};

const TREE_TOP: f32 = 146.0;
const FOOTER_HEIGHT: f32 = 39.0;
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

    pub(crate) fn dismiss_popups(&mut self) {
        self.workspace_menu_open = false;
        self.popup = None;
    }

    /// Whether `Escape` closes an open sidebar menu. A rename field keeps the key while it
    /// composes text, so that the key cancels the composition first.
    pub(crate) fn popup_takes_escape(&self, cx: &App) -> bool {
        match &self.popup {
            Some(Popup::Tree(tree)) => !tree.composing(cx),
            Some(Popup::NewDoc | Popup::LinkPicker(_)) => true,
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

pub(crate) fn route_row(
    id: &'static str,
    icon: &'static [u8],
    label: &str,
    route: DesktopRoute,
    selected: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> ui::Stateful<ui::Div> {
    nav_row(id, icon, label, selected, palette).on_click(cx.listener(move |this, _, window, cx| {
        this.state.navigate_active_pane(route.clone());
        close_drawer(&mut this.state.sidebar, window);
        cx.notify();
    }))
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
        let scroll = self.state.sidebar.scroll_y;
        let previous_rows = self.sidebar_rows.row_count();
        let t = crate::i18n::workbench(&self.state.display_language);
        let switch = !self.tab_strip_has_sidebar_switch();
        let sidebar = &mut self.state.sidebar;
        let rows = &mut self.sidebar_rows;
        let store = &self.state.store;
        let element = render_sidebar(
            sidebar,
            switch,
            store,
            &self.cloud,
            (rows, &self.dnd),
            active_route,
            t,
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
                switch,
                store,
                &self.cloud,
                (rows, &self.dnd),
                active_route,
                t,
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
    switch: bool,
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    (rows, dnd): (&mut SidebarRowIndex, &crate::dnd::DndState),
    active_route: &DesktopRoute,
    t: &'static WorkbenchStrings,
    width: f32,
    viewport_height: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let tree_height = (viewport_height - TREE_TOP - FOOTER_HEIGHT - 1.0).max(0.0);
    let tree = render_tree_rows(
        rows,
        sidebar,
        store,
        dnd,
        active_route,
        t,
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
    let routes = [
        (
            DesktopRoute::AllDocs,
            ui_tokens::icons::ALL_DOCS.svg.as_bytes(),
            matches!(active_route, DesktopRoute::AllDocs),
        ),
        (DesktopRoute::Journals, JOURNAL_ICON_SVG, journal_selected),
    ];
    let header = div()
        .flex()
        .flex_col()
        .h(px(TREE_TOP))
        .flex_shrink(0.0)
        .px(px(8.0))
        .pt(px(8.0))
        .child(workspace_header(
            sidebar, switch, store, cloud, t, palette, cx,
        ))
        .child(quick_actions(sidebar, store, t, palette, cx))
        .children(routes.map(|(route, icon, selected)| {
            let (id, label) = match route {
                DesktopRoute::AllDocs => ("desktop.sidebar.all_docs", t.all_docs),
                _ => ("desktop.sidebar.journals", t.journals),
            };
            route_row(id, icon, label, route, selected, palette, cx)
                .snapshot(id, Some("desktop.sidebar"))
                .snapshot_text(label)
        }));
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
    let footer = nav_row(
        "desktop.sidebar.settings",
        SETTINGS_ICON_SVG,
        t.settings,
        false,
        palette,
    )
    .snapshot("desktop.sidebar.settings", Some("desktop.sidebar"))
    .snapshot_text(t.settings)
    .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
        window.prevent_default()
    })
    .on_click(cx.listener(|this, _, window, cx| {
        this.state.sidebar.dismiss_popups();
        this.open_settings(window, cx);
    }));
    let footer = div()
        .h(px(FOOTER_HEIGHT))
        .flex_shrink(0.0)
        .border_t_1()
        .border_color(palette.border)
        .px(px(6.0))
        .py(px(4.0))
        .child(footer);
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
        .child(footer)
        .children(tree_popup(
            sidebar,
            store.is_readonly_sqlite(),
            t,
            palette,
            cx,
        ))
        .children(link_picker(sidebar, store, t, palette, cx));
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
