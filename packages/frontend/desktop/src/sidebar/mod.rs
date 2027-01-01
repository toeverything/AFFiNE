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
pub mod import_workspace;
mod link_picker;
mod name_input;
mod new_pages;
pub(crate) mod popover;
mod retained;
pub(crate) mod template_menu;
mod tree_menu;
mod user_info;
mod workspace_menu;
mod workspace_sync;
use controls::{quick_actions, workspace_header};
use link_picker::capture_link_picker_key;
use tree_menu::tree_popup;

pub(crate) use controls::Popup;
pub(crate) use link_picker::{reconcile_link_picker, render_link_picker};
pub(crate) use retained::{
    ShellRenderCx, SidebarPanelSlot, SidebarPanelView, SidebarProjectionKey,
};
pub(crate) use tree_menu::{TreeMenu, TreeTarget, add_doc_or_folder};

pub(crate) fn capture_sidebar_modal_key(
    shell: &mut DesktopShellView,
    event: &ui::KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    collection_confirm::capture_collection_confirm_key(shell, event, window, cx)
        || capture_link_picker_key(shell, event, window, cx)
}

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
    pub const MAX_WIDTH: f32 = 480.0;

    pub fn toggle_open(&mut self) {
        self.open = !self.open;
        self.hover_floating = false;
        self.dismiss_popups();
    }

    pub fn set_width(&mut self, width: f32) {
        if width.is_finite() {
            self.width = width.clamp(Self::MIN_WIDTH, Self::MAX_WIDTH);
        }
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

    pub(crate) fn has_link_picker_modal(&self) -> bool {
        matches!(self.popup, Some(Popup::LinkPicker(_)))
    }

    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.has_confirm_modal() || self.has_link_picker_modal()
    }

    pub(crate) fn dismiss_link_picker(&mut self) {
        if self.has_link_picker_modal() {
            self.popup = None;
        }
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
            Some(Popup::Icon(_) | Popup::LinkPicker(_)) => false,
            Some(
                Popup::NewDoc | Popup::NewDocTemplate(_) | Popup::UserMenu | Popup::Template(_),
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
    cx: &ShellRenderCx<'_>,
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
    pub(crate) fn build_sidebar_panel_element(
        &mut self,
        active_route: &crate::split_view::DesktopRoute,
        width: f32,
        height: f32,
        palette: crate::DesktopPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ui::AnyElement {
        let mut effective_width = width;
        if f32::from(window.viewport_size().width) < DRAWER_BREAKPOINT {
            effective_width = effective_width.min(280.0);
        }
        self.build_sidebar_div(active_route, height, window.layout_direction(), palette, cx)
            .w(px(effective_width))
            .into_any_element()
    }

    pub(crate) fn build_sidebar_panel_element_ro(
        &self,
        active_route: &crate::split_view::DesktopRoute,
        width: f32,
        height: f32,
        hover_floating: bool,
        palette: crate::DesktopPalette,
        window: &Window,
        cx: &ShellRenderCx<'_>,
    ) -> ui::AnyElement {
        let mut effective_width = width;
        if f32::from(window.viewport_size().width) < DRAWER_BREAKPOINT {
            effective_width = effective_width.min(280.0);
        }
        self.build_sidebar_div_ro(
            active_route,
            height,
            hover_floating,
            window.layout_direction(),
            None,
            palette,
            cx,
        )
        .w(px(effective_width))
        .into_any_element()
    }

    pub(crate) fn render_sidebar_panel(
        &mut self,
        active_route: &crate::split_view::DesktopRoute,
        width: f32,
        height: f32,
        direction: ui::Direction,
        palette: crate::DesktopPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let panel = self.build_sidebar_div(active_route, height, direction, palette, cx);
        ViewElement::new(SidebarPanel { width, panel })
    }

    fn build_sidebar_div(
        &mut self,
        active_route: &crate::split_view::DesktopRoute,
        height: f32,
        direction: ui::Direction,
        palette: crate::DesktopPalette,
        cx: &mut Context<Self>,
    ) -> ui::Stateful<ui::Div> {
        if matches!(self.state.sidebar.popup, Some(Popup::Template(_)))
            && self.has_open_shell_overlay()
        {
            self.state.sidebar.dismiss_popups();
        }
        let readonly = self.is_workspace_readonly();
        let icon_popup = match &self.state.sidebar.popup {
            Some(Popup::Icon(picker)) if !readonly => picker
                .render(
                    &self.state.store,
                    self.state.theme,
                    self.state.display_language.as_str(),
                    palette,
                    cx,
                )
                .map(IntoElement::into_any_element),
            _ => None,
        };
        let scroll = self.state.sidebar.scroll_y;
        let previous_rows = self.sidebar_rows.row_count();
        let hover_floating = self.state.sidebar.hover_floating;
        let render_cx = ShellRenderCx::from_context(cx);
        let element = self.build_sidebar_div_ro(
            active_route,
            height,
            hover_floating,
            direction,
            icon_popup,
            palette,
            &render_cx,
        );
        let max_scroll = self.sidebar_rows.max_scroll();
        self.state.sidebar.scroll_y = scroll.clamp(0.0, max_scroll);
        if self.sidebar_rows.row_count() < previous_rows
            && scroll > max_scroll
            && max_scroll < self.sidebar_rows.viewport_height()
        {
            self.state.sidebar.scroll_y = 0.0;
            let icon_popup = match &self.state.sidebar.popup {
                Some(Popup::Icon(picker)) if !readonly => picker
                    .render(
                        &self.state.store,
                        self.state.theme,
                        self.state.display_language.as_str(),
                        palette,
                        cx,
                    )
                    .map(IntoElement::into_any_element),
                _ => None,
            };
            let render_cx = ShellRenderCx::from_context(cx);
            return self.build_sidebar_div_ro(
                active_route,
                height,
                hover_floating,
                direction,
                icon_popup,
                palette,
                &render_cx,
            );
        }
        element
    }

    #[allow(clippy::too_many_arguments)]
    fn build_sidebar_div_ro(
        &self,
        active_route: &crate::split_view::DesktopRoute,
        height: f32,
        hover_floating: bool,
        direction: ui::Direction,
        icon_popup: Option<ui::AnyElement>,
        palette: crate::DesktopPalette,
        cx: &ShellRenderCx<'_>,
    ) -> ui::Stateful<ui::Div> {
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
        render_sidebar_div(
            &self.state.sidebar,
            (
                switch,
                readonly,
                self.state.editor_settings.ask_new_doc_mode,
                invite,
                hover_floating,
            ),
            &self.state.store,
            &self.cloud,
            (&self.sidebar_rows, &self.dnd),
            active_route,
            &contrib_nav,
            (locale, language, self.state.theme, &self.state.today_date),
            direction,
            height,
            icon_popup,
            palette,
            cx,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_sidebar_div(
    sidebar: &SidebarState,
    (switch, readonly, ask, invite, hover_floating): (bool, bool, bool, bool, bool),
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    (rows, dnd): (&SidebarRowIndex, &crate::dnd::DndState),
    active_route: &DesktopRoute,
    contributed_nav: &[(&'static str, &'static [u8], &'static str)],
    (locale, language, theme, today_date): (Locale, &str, ui_tokens::ThemeMode, &str),
    direction: ui::Direction,
    viewport_height: f32,
    icon_popup: Option<ui::AnyElement>,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> ui::Stateful<ui::Div> {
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
        (readonly, invite),
        direction,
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
    .snapshot(
        ui::snap_id!("desktop.sidebar.all_docs"),
        Some(ui::snap_id!("desktop.sidebar")),
    )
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
    .snapshot(
        ui::snap_id!("desktop.sidebar.journals"),
        Some(ui::snap_id!("desktop.sidebar")),
    )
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
    .snapshot(
        ui::snap_id!("desktop.sidebar.settings"),
        Some(ui::snap_id!("desktop.sidebar")),
    )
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
            .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("desktop.sidebar")))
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
            (switch, hover_floating),
            store,
            cloud,
            (locale, theme),
            direction,
            viewport_height,
            palette,
            cx,
        ))
        .child(quick_actions(
            sidebar,
            store,
            (readonly, ask),
            (locale, language, today_date, theme),
            palette,
            cx,
        ))
        .child(nav_items);
    let tokens = crate::theme_tokens_for(theme);
    let max_scroll = rows.max_scroll();
    let scroll = sidebar.scroll_y.clamp(0.0, max_scroll);
    let scrollbar_shell = cx.weak_entity();
    let body = div()
        .id("desktop.sidebar.scroll")
        .snapshot(
            ui::snap_id!("desktop.sidebar.scroll"),
            Some(ui::snap_id!("desktop.sidebar")),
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
        .when(max_scroll > 0.0, |el| {
            el.child(ViewElement::new(
                ui_kit::vertical_scrollbar::VerticalScrollbar {
                    id: "desktop.sidebar.scrollbar",
                    thumb_id: ui::snap_id!("desktop.sidebar.scrollbar.thumb"),
                    range: move || (scroll, max_scroll),
                    thumb: crate::theme_color(tokens, "--affine-black-30", tokens.border),
                    hover_thumb: crate::theme_color(
                        tokens,
                        "--affine-icon-color",
                        tokens.text_secondary,
                    ),
                    track: ui::transparent_black(),
                    border: ui::transparent_black(),
                    now_ms: crate::motion::now_ms(cx),
                    policy: crate::motion::policy(cx),
                    on_scroll: move |offset: f32, _window: &mut Window, app: &mut App| {
                        let _ = scrollbar_shell.update(app, |this, cx| {
                            let next = offset.clamp(0.0, this.sidebar_rows.max_scroll());
                            if (this.state.sidebar.scroll_y - next).abs() > f32::EPSILON {
                                this.state.sidebar.scroll_y = next;
                                cx.notify();
                            }
                        });
                    },
                },
            ))
        });
    div()
        .id("desktop.sidebar")
        .snapshot(
            ui::snap_id!("desktop.sidebar"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .h_full()
        .flex_shrink(0.0)
        .when(!hover_floating, |el| {
            el.bg(palette.bg_canvas)
                .border_end_1(direction)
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
        .children(icon_popup)
        .children(match &sidebar.popup {
            Some(Popup::Template(popup)) => Some(crate::sidebar_tree::render_template_menu(
                popup,
                store,
                (theme, palette),
                (language, today_date),
                readonly,
                cx,
            )),
            _ => None,
        })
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
