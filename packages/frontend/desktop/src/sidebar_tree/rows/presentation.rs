//! The rows of documents, groups, folders, and sections.

use affine_i18n::Key;
use ui::{
    ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px,
};
use ui_kit::LogicalStyled as _;

use ui_tokens::icons;

use super::{
    DocPath, Expand, NodeIcon, OpenMode, RowPresentation, SPLIT_BREAKPOINT, SidebarRowKey,
    add_button_el, add_target_action, can_expand, chevron, click_open_mode, icon_view, indent,
    node_icon, open_sidebar_route, row_shell, title_label,
};
use crate::{
    COLLECTION_ICON_SVG, FOLDER_ICON_SVG, TAG_ICON_SVG,
    doc_store::{DocViews, ExplorerIconKind},
    open_mode::is_middle_click,
    sidebar::{SidebarSection, TreeTarget},
    split_view::DesktopRoute,
    theme_color, theme_tokens_for,
    workbench::page_header::doc_icon::DocFallbackIcon,
};

impl RowPresentation<'_> {
    pub(super) fn theme(&self) -> &'static ui_tokens::ThemeTokens {
        theme_tokens_for(self.theme_mode())
    }

    pub(super) fn theme_mode(&self) -> ui_tokens::ThemeMode {
        if self.palette.bg_canvas.l < 0.5 {
            ui_tokens::ThemeMode::Dark
        } else {
            ui_tokens::ThemeMode::Light
        }
    }

    pub(super) fn empty_section(&self, section: SidebarSection) -> ui::Div {
        let (icon, message, action) = match section {
            SidebarSection::Favorites => (
                ui_tokens::icons::FAVORITE.svg.as_bytes(),
                Key::ShellWorkbenchNoFavorites.t(self.locale),
                None,
            ),
            SidebarSection::Folders => (
                FOLDER_ICON_SVG,
                Key::ShellWorkbenchNoFolders.t(self.locale),
                Some((
                    "desktop.sidebar.empty.new_folder",
                    Key::ShellWorkbenchNewFolder.t(self.locale),
                )),
            ),
            SidebarSection::Collections => (
                COLLECTION_ICON_SVG,
                Key::ShellWorkbenchNoCollections.t(self.locale),
                Some((
                    "desktop.sidebar.empty.new_collection",
                    Key::ShellWorkbenchNewCollection.t(self.locale),
                )),
            ),
            SidebarSection::Tags => (TAG_ICON_SVG, Key::ShellWorkbenchNoTags.t(self.locale), None),
            SidebarSection::Others => return div(),
        };
        let (palette, theme) = (self.palette, self.theme());
        let color = |var, fallback| theme_color(theme, var, fallback);
        let (icon_bg, icon_color, message_color, button_bg) = (
            color(
                "--affine-v2-button-emptyIconBackground",
                theme.background_secondary,
            ),
            color("--affine-v2-icon-secondary", theme.text_secondary),
            color("--affine-v2-text-tertiary", theme.text_secondary),
            color("--affine-v2-button-secondary", theme.background_primary),
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .items_center()
            .py(px(12.0))
            .gap(px(4.0))
            .text_size(px(13.0))
            .text_color(message_color)
            .child(
                div()
                    .size(px(36.0))
                    .rounded(px(18.0))
                    .bg(icon_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_view(icon, palette).text_color(icon_color)),
            )
            .child(div().line_height(px(22.0)).child(message))
            .children(action.map(|(id, label)| {
                let el = div()
                    .id(id)
                    .snapshot(
                        ui::snap_id!("{id}"),
                        Some(ui::snap_id!("desktop.sidebar.scroll")),
                    )
                    .snapshot_text(label)
                    .mt(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(button_bg)
                    .text_color(palette.text_primary)
                    .child(label);
                add_target_action(
                    self.cx,
                    self.readonly,
                    el,
                    TreeTarget::Section(section),
                    palette.hover_overlay,
                )
            }))
    }

    pub(super) fn section(&self, section: SidebarSection) -> ui::Stateful<ui::Div> {
        let (snap_id, add_snap_id, label) = match section {
            SidebarSection::Favorites => (
                ui::snap_id!("desktop.sidebar.sec.favorites"),
                ui::snap_id!("desktop.sidebar.sec.favorites.add"),
                Key::ShellWorkbenchFavorites.t(self.locale),
            ),
            SidebarSection::Folders => (
                ui::snap_id!("desktop.sidebar.sec.folders"),
                ui::snap_id!("desktop.sidebar.sec.folders.add"),
                Key::ShellWorkbenchOrganize.t(self.locale),
            ),
            SidebarSection::Collections => (
                ui::snap_id!("desktop.sidebar.sec.collections"),
                ui::snap_id!("desktop.sidebar.sec.collections.add"),
                Key::ShellWorkbenchCollections.t(self.locale),
            ),
            SidebarSection::Tags => (
                ui::snap_id!("desktop.sidebar.sec.tags"),
                ui::snap_id!("desktop.sidebar.sec.tags.add"),
                Key::ShellWorkbenchTags.t(self.locale),
            ),
            SidebarSection::Others => (
                ui::snap_id!("desktop.sidebar.sec.others"),
                ui::snap_id!("desktop.sidebar.sec.others.add"),
                Key::ShellWorkbenchOthers.t(self.locale),
            ),
        };
        let key = SidebarRowKey::Section(section);
        let palette = self.palette;
        let open = self.sidebar.expanded_sections.contains(&section);
        let row = div()
            .id(key.element_id())
            .snapshot(snap_id, Some(ui::snap_id!("desktop.sidebar.scroll")))
            .snapshot_text(label)
            .w_full()
            .h(px(24.0))
            .pt(px(4.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_muted)
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_overlay))
            .child(label)
            .child(chevron(open, 12.0, palette))
            .on_click(self.cx.listener(move |this, _, _, cx| {
                this.state.sidebar.toggle_section(section);
                this.state.sidebar.dismiss_popups();
                cx.notify();
            }));
        match section {
            SidebarSection::Favorites
            | SidebarSection::Folders
            | SidebarSection::Tags
            | SidebarSection::Collections => {
                let show = self.show_actions(&key);
                self.hover_row(row, key).when(show, |el| {
                    let (parent_id, icon, tooltip_key) = match section {
                        SidebarSection::Favorites => (
                            ui::snap_id!("desktop.sidebar.sec.favorites"),
                            icons::PLUS,
                            Key::ShellWorkbenchNewDoc,
                        ),
                        SidebarSection::Folders => (
                            ui::snap_id!("desktop.sidebar.sec.folders"),
                            icons::ADD_ORGANIZE,
                            Key::ShellWorkbenchNewFolder,
                        ),
                        SidebarSection::Collections => (
                            ui::snap_id!("desktop.sidebar.sec.collections"),
                            icons::ADD_COLLECTION,
                            Key::ShellWorkbenchNewCollection,
                        ),
                        SidebarSection::Tags => (
                            ui::snap_id!("desktop.sidebar.sec.tags"),
                            icons::ADD_TAG,
                            Key::ShellWorkbenchNewTag,
                        ),
                        SidebarSection::Others => (
                            ui::snap_id!("desktop.sidebar.sec.others"),
                            icons::PLUS,
                            Key::ShellWorkbenchNewDoc,
                        ),
                    };
                    let label = tooltip_key.t(self.locale);
                    let button = add_button_el(22.0, icon, palette)
                        .snapshot(add_snap_id, Some(parent_id))
                        .snapshot_text(label);
                    let button = add_target_action(
                        self.cx,
                        self.readonly,
                        button,
                        TreeTarget::Section(section),
                        palette.hover_overlay,
                    );
                    el.child(div().flex_1()).child(
                        if !self.readonly && self.sidebar.popup.is_none() {
                            ui::ViewElement::new(super::actions::AddDocTooltip {
                                button,
                                label,
                                theme: self.theme_mode(),
                                snapshot_id: ui::snap_id!("desktop.sidebar.section.add.tooltip"),
                            })
                            .into_any_element()
                        } else {
                            button
                        },
                    )
                })
            }
            _ => row,
        }
    }

    pub(super) fn document(
        &self,
        key: SidebarRowKey,
        snap_id: ui::SnapshotId,
        folder_id: Option<String>,
        path: DocPath,
        depth: usize,
    ) -> ui::AnyElement {
        let Some(doc) = self.store.get_doc(path.doc_id()).map(|doc| &doc.meta) else {
            return div().into_any_element();
        };
        let icon = DocFallbackIcon::from_doc(doc, self.today_date).icon_svg();
        let expandable = can_expand(self.sidebar, &path);
        let expanded = expandable && self.sidebar.expanded_docs.contains(&path);
        let doc_icon = NodeIcon::Doc(self.store.doc_icon(&doc.id), icon);
        let disclosure = div()
            .id("disclosure")
            .size(px(20.0))
            .flex_shrink(0.0)
            .child(self.node_icon(&key, doc_icon, expandable.then_some(expanded)))
            .when(expandable, |el| {
                let path = path.clone();
                el.on_click(self.cx.listener(move |this, _, _, cx| {
                    if !this.state.sidebar.expanded_docs.remove(&path) {
                        // The links of a document that is not loaded yet are not known.
                        let _ = this.state.store.ensure_doc_hydrated(path.doc_id());
                        this.state.sidebar.expanded_docs.insert(path.clone());
                    }
                    this.state.sidebar.dismiss_popups();
                    cx.stop_propagation();
                    cx.notify();
                }))
            });
        let target = TreeTarget::Doc {
            id: doc.id.clone(),
            folder_id,
            path: Some(path),
        };
        let palette = self.palette;
        let row = row_shell(
            key.element_id(),
            matches!(self.active_route, DesktopRoute::Doc(id) if id == &doc.id),
            palette.hover_color,
        )
        .snapshot(snap_id, Some(ui::snap_id!("desktop.sidebar.scroll")))
        .ps(px(indent(depth)), self.direction)
        .child(disclosure)
        .child(title_label(
            doc.title.clone(),
            Key::ShellWorkbenchUntitled.t(self.locale),
            palette,
        ));
        let row = self.bind_route_open(row, DesktopRoute::Doc(doc.id.clone()), true);
        let row = self.actions(row, &key, target);
        self.hover_row(row, key).into_any_element()
    }

    pub(super) fn group(
        &self,
        key: SidebarRowKey,
        snap_id: ui::SnapshotId,
        icon: NodeIcon,
        label: String,
        expand: Expand,
        route: DesktopRoute,
    ) -> ui::AnyElement {
        let expanded = expand.is_open(self.sidebar);
        let palette = self.palette;
        let icon = self.group_icon(&route, icon);
        let target = TreeTarget::Group {
            route: route.clone(),
            in_favorites: matches!(expand, Expand::Favorite(_)),
        };
        let disclosure = div()
            .id("disclosure")
            .size(px(20.0))
            .flex_shrink(0.0)
            .child(self.node_icon(&key, icon, Some(expanded)))
            .on_click(self.cx.listener(move |this, _, _, cx| {
                expand.toggle(&mut this.state.sidebar);
                this.state.sidebar.dismiss_popups();
                cx.stop_propagation();
                cx.notify();
            }));
        let row = row_shell(
            key.element_id(),
            self.active_route == &route,
            palette.hover_color,
        )
        .snapshot(snap_id, Some(ui::snap_id!("desktop.sidebar.scroll")))
        .child(disclosure)
        .child(title_label(
            label,
            Key::ShellWorkbenchUntitled.t(self.locale),
            palette,
        ));
        let row = self.bind_route_open(row, route, false);
        let row = self.actions(row, &key, target);
        self.hover_row(row, key).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn folder(
        &self,
        key: SidebarRowKey,
        snap_id: ui::SnapshotId,
        id: &str,
        depth: usize,
        expand: Expand,
        views: &DocViews,
    ) -> ui::AnyElement {
        let name = views.folders.name(id).unwrap_or_default().to_owned();
        let expanded = expand.is_open(self.sidebar);
        let row = self
            .node(
                &key,
                snap_id,
                self.store
                    .explorer_icon(ExplorerIconKind::Folder, id)
                    .map_or(NodeIcon::Svg(FOLDER_ICON_SVG), NodeIcon::Custom),
                name,
                depth,
                Some(expanded),
                false,
            )
            .on_click(self.cx.listener(move |this, _, _, cx| {
                expand.toggle(&mut this.state.sidebar);
                this.state.sidebar.dismiss_popups();
                cx.notify();
            }));
        self.actions(row, &key, TreeTarget::Folder(id.to_owned()))
            .into_any_element()
    }

    pub(super) fn bind_route_open(
        &self,
        row: ui::Stateful<ui::Div>,
        route: DesktopRoute,
        allow_peek: bool,
    ) -> ui::Stateful<ui::Div> {
        let aux_route = route.clone();
        let mut row = row.on_click(self.cx.listener(
            move |this, event: &ClickEvent, window, cx| {
                let split_allowed = window.viewport_size().width >= SPLIT_BREAKPOINT;
                if let Some(mode) = click_open_mode(event.modifiers(), split_allowed, allow_peek) {
                    open_sidebar_route(this, &route, mode, window, cx);
                }
            },
        ));
        row.interactivity().on_aux_click(self.cx.listener(
            move |this, event: &ClickEvent, window, cx| {
                if is_middle_click(event) {
                    open_sidebar_route(this, &aux_route, OpenMode::NewTab, window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        row
    }

    pub(super) fn node(
        &self,
        key: &SidebarRowKey,
        snap_id: ui::SnapshotId,
        icon: NodeIcon,
        label: String,
        depth: usize,
        expanded: Option<bool>,
        active: bool,
    ) -> ui::Stateful<ui::Div> {
        let palette = self.palette;
        let row = row_shell(key.element_id(), active, palette.hover_color)
            .snapshot(snap_id, Some(ui::snap_id!("desktop.sidebar.scroll")))
            .ps(px(indent(depth)), self.direction)
            .child(self.node_icon(key, icon, expanded))
            .when(!label.is_empty(), |el| {
                el.child(title_label(
                    label,
                    Key::ShellWorkbenchUntitled.t(self.locale),
                    palette,
                ))
            });
        self.hover_row(row, key.clone())
    }

    fn node_icon(
        &self,
        key: &SidebarRowKey,
        icon: NodeIcon,
        expanded: Option<bool>,
    ) -> ui::AnyElement {
        node_icon(icon, expanded, self.show_actions(key), self.palette)
    }

    pub(super) fn group_icon(&self, route: &DesktopRoute, fallback: NodeIcon) -> NodeIcon {
        let (kind, id) = match route {
            DesktopRoute::Tag(id) => (ExplorerIconKind::Tag, id),
            DesktopRoute::Collection(id) => (ExplorerIconKind::Collection, id),
            _ => return fallback,
        };
        self.store
            .explorer_icon(kind, id)
            .map_or(fallback, NodeIcon::Custom)
    }

    pub(super) fn show_actions(&self, key: &SidebarRowKey) -> bool {
        self.sidebar.hovered_row.as_ref() == Some(key)
    }

    fn hover_row(
        &self,
        mut row: ui::Stateful<ui::Div>,
        key: SidebarRowKey,
    ) -> ui::Stateful<ui::Div> {
        row.interactivity()
            .on_hover(self.cx.listener(move |this, hover, _, cx| {
                let current = &mut this.state.sidebar.hovered_row;
                let changed = if *hover && current.as_ref() != Some(&key) {
                    *current = Some(key.clone());
                    true
                } else if !*hover && current.as_ref() == Some(&key) {
                    *current = None;
                    true
                } else {
                    false
                };
                if changed {
                    this.notify_sidebar_hover(cx);
                }
            }));
        row
    }
}
