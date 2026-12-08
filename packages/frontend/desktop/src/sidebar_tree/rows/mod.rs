//! Visible sidebar rows and their interactions.

use affine_store::{
    directory::DocMode,
    workspace_db::{FavoriteKind, FavoriteRef},
};
use ui::{
    App, ClickEvent, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::{
    DocPath, DocRoot, Expand, FavoriteExpansion, RowOpenMode, SPLIT_BREAKPOINT, SidebarRow,
    SidebarRowKey, TreeGroup, click_open_mode,
    linked::can_expand,
    open_sidebar_route,
    row_shell::{NodeIcon, chevron, icon_view, indent, nav_row, node_icon, row_shell, title_label},
};
use crate::{
    COLLECTION_ICON_SVG, DOC_ICON_SVG, DesktopPalette, EDGELESS_ICON_SVG, FOLDER_ICON_SVG,
    JOURNAL_ICON_SVG, PLUS_ICON_SVG, TAG_ICON_SVG, TRASH_ICON_SVG,
    doc_store::{DesktopDocStore, DocViews, ExplorerIconKind},
    i18n::{WorkbenchStrings, localize_sidebar_empty},
    sidebar::{SidebarSection, SidebarState, TreeTarget, add_doc_or_folder, route_row},
    split_view::DesktopRoute,
    theme_color, theme_tokens_for,
    workbench::DesktopShellView,
};

mod actions;
mod folder_group;
pub(super) mod template;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_row(
    row: &SidebarRow,
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    views: &DocViews,
    active_route: &DesktopRoute,
    (t, learn_more): (&'static WorkbenchStrings, &'static str),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> ui::AnyElement {
    let presentation = RowPresentation {
        sidebar,
        store,
        active_route,
        t,
        palette,
        cx,
    };
    match row {
        SidebarRow::Trash => route_row(
            "desktop.sidebar.trash",
            TRASH_ICON_SVG,
            t.trash,
            DesktopRoute::Trash,
            matches!(active_route, DesktopRoute::Trash),
            palette,
            cx,
        )
        .snapshot("desktop.sidebar.trash", Some("desktop.sidebar.scroll"))
        .snapshot_text(t.trash)
        .into_any_element(),
        SidebarRow::Import => {
            let shell = cx.entity();
            let el = nav_row(
                "desktop.sidebar.import",
                ui_tokens::icons::IMPORT.svg.as_bytes(),
                t.import,
                false,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.import"),
                Some("desktop.sidebar.scroll"),
            )
            .snapshot_text(t.import);
            let click_shell = shell.clone();
            readonly_action(shell, el, None, move |_, window, app| {
                click_shell.update(app, |this, cx| {
                    if !this.is_workspace_readonly() {
                        this.show_doc_import(window, cx);
                    }
                });
            })
        }
        SidebarRow::Templates => template::entrance(sidebar, t, palette, cx).into_any_element(),
        SidebarRow::LearnMore => nav_row(
            "desktop.sidebar.learn_more",
            JOURNAL_ICON_SVG,
            learn_more,
            false,
            palette,
        )
        .snapshot("desktop.sidebar.learn_more", Some("desktop.sidebar.scroll"))
        .snapshot_text(learn_more)
        .on_click(|_, _, app| app.open_url("https://affine.pro/blog/tag/release-note"))
        .into_any_element(),
        SidebarRow::Section(section) => presentation.section(*section).into_any_element(),
        SidebarRow::Empty(message, depth) => {
            let theme = presentation.theme();
            div()
                .flex()
                .items_center()
                .h(px(30.0))
                .flex_shrink(0.0)
                .pl(px(indent(*depth) + 28.0))
                .text_size(px(13.0))
                .line_height(px(22.0))
                .text_color(theme_color(
                    theme,
                    "--affine-v2-text-disable",
                    theme.text_secondary,
                ))
                .child(localize_sidebar_empty(message, t))
                .into_any_element()
        }
        SidebarRow::EmptySection(section) => {
            presentation.empty_section(*section).into_any_element()
        }
        SidebarRow::Favorite(doc_id) => presentation.document(
            SidebarRowKey::Favorite(doc_id.clone()),
            ui::snap_id!("desktop.sidebar.fav.{doc_id}"),
            None,
            DocPath::new(DocRoot::Favorites, doc_id),
            0,
        ),
        SidebarRow::FolderDoc {
            folder_id,
            link_id,
            doc_id,
            depth,
        } => presentation.document(
            SidebarRowKey::FolderDoc {
                folder_id: folder_id.clone(),
                link_id: link_id.clone(),
                doc_id: doc_id.clone(),
            },
            ui::snap_id!(
                "desktop.sidebar.fdoc.{}.{doc_id}",
                folder_id.as_deref().unwrap_or("")
            ),
            folder_id.clone(),
            DocPath::new(DocRoot::Folder(link_id.clone()), doc_id),
            *depth,
        ),
        SidebarRow::GroupDoc { group, doc_id } => {
            let (key, snap_id, root) = match group {
                TreeGroup::Collection(id) => (
                    SidebarRowKey::CollectionDoc {
                        col_id: id.clone(),
                        doc_id: doc_id.clone(),
                    },
                    ui::snap_id!("desktop.sidebar.col_doc.{id}.{doc_id}"),
                    DocRoot::Collection(id.clone()),
                ),
                TreeGroup::Tag(tag) => (
                    SidebarRowKey::TagDoc {
                        tag_id: tag.clone(),
                        doc_id: doc_id.clone(),
                    },
                    ui::snap_id!("desktop.sidebar.tag_doc.{tag}.{doc_id}"),
                    DocRoot::Tag(tag.clone()),
                ),
            };
            presentation.document(key, snap_id, None, DocPath::new(root, doc_id), 1)
        }
        SidebarRow::LinkedDoc { path, depth } => presentation.document(
            SidebarRowKey::LinkedDoc(path.clone()),
            ui::snap_id!("desktop.sidebar.linked_doc.{path}"),
            None,
            path.clone(),
            *depth,
        ),
        SidebarRow::FolderGroup {
            link_id,
            kind,
            index,
            depth,
            favorite_path,
        } => presentation.folder_group(
            (store, views),
            link_id,
            (*kind, *index),
            *depth,
            favorite_path,
        ),
        SidebarRow::Folder { id, depth } => presentation.folder(
            SidebarRowKey::Folder(id.clone()),
            ui::snap_id!("desktop.sidebar.folder.{id}"),
            id,
            *depth,
            Expand::Folder(id.clone()),
            views,
        ),
        SidebarRow::FavoriteFolder {
            id,
            ancestors,
            depth,
        } => {
            let mut path = ancestors.clone();
            path.push(id.clone());
            let (key, snap_id) = if ancestors.is_empty() {
                (
                    SidebarRowKey::FavoriteNode(FavoriteRef::new(
                        FavoriteKind::Folder,
                        id.as_str(),
                    )),
                    ui::snap_id!("desktop.sidebar.fav_folder.{id}"),
                )
            } else {
                (
                    SidebarRowKey::FavoriteFolderDescendant(path.clone()),
                    ui::snap_id!("desktop.sidebar.fav_folder.{}", path.join(".")),
                )
            };
            presentation.folder(
                key,
                snap_id,
                id,
                *depth,
                Expand::Favorite(FavoriteExpansion::Folder(path)),
                views,
            )
        }
        SidebarRow::FavoriteDoc {
            path,
            folder_id,
            depth,
        } => presentation.document(
            SidebarRowKey::LinkedDoc(path.clone()),
            ui::snap_id!("desktop.sidebar.fav_doc.{path}"),
            folder_id.clone(),
            path.clone(),
            *depth,
        ),
        SidebarRow::FavoriteGroup(target) => {
            let (theme, id) = (presentation.theme(), target.id.clone());
            let (icon, label, route) = if target.kind == FavoriteKind::Collection {
                let name = store
                    .collections
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.name.clone());
                (
                    NodeIcon::Svg(COLLECTION_ICON_SVG),
                    name,
                    DesktopRoute::Collection(id.clone()),
                )
            } else {
                let tag = views.tag(&id);
                (
                    NodeIcon::Dot(tag.map_or(0, |t| t.color(theme))),
                    tag.map(|t| t.definition.name.clone()),
                    DesktopRoute::Tag(id.clone()),
                )
            };
            presentation.group(
                SidebarRowKey::FavoriteNode(target.clone()),
                ui::snap_id!("desktop.sidebar.fav_group.{id}"),
                icon,
                label.unwrap_or_default(),
                Expand::Favorite(FavoriteExpansion::Group(target.clone())),
                route,
            )
        }
        SidebarRow::Collection(index) => {
            let Some(col) = store.collections.get(*index) else {
                return div().into_any_element();
            };
            let id = col.id.clone();
            presentation.group(
                SidebarRowKey::Collection(id.clone()),
                ui::snap_id!("desktop.sidebar.col.{id}"),
                NodeIcon::Svg(COLLECTION_ICON_SVG),
                col.name.clone(),
                Expand::Group(TreeGroup::Collection(id.clone())),
                DesktopRoute::Collection(id),
            )
        }
        SidebarRow::Tag(index) => {
            let Some(tag) = views.tags.get(*index) else {
                return div().into_any_element();
            };
            let id = &tag.definition.id;
            presentation.group(
                SidebarRowKey::Tag(id.clone()),
                ui::snap_id!("desktop.sidebar.tag.{id}"),
                NodeIcon::Dot(tag.color(presentation.theme())),
                tag.definition.name.clone(),
                Expand::Group(TreeGroup::Tag(id.clone())),
                DesktopRoute::Tag(id.clone()),
            )
        }
    }
}

struct RowPresentation<'a, 'b> {
    sidebar: &'a SidebarState,
    store: &'a DesktopDocStore,
    active_route: &'a DesktopRoute,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    cx: &'a Context<'b, DesktopShellView>,
}

impl RowPresentation<'_, '_> {
    fn theme(&self) -> &'static ui_tokens::ThemeTokens {
        theme_tokens_for(if self.palette.bg_canvas.l < 0.5 {
            ui_tokens::ThemeMode::Dark
        } else {
            ui_tokens::ThemeMode::Light
        })
    }

    fn empty_section(&self, section: SidebarSection) -> ui::Div {
        let (icon, message, action) = match section {
            SidebarSection::Favorites => (
                ui_tokens::icons::FAVORITE.svg.as_bytes(),
                self.t.no_favorites,
                None,
            ),
            SidebarSection::Folders => (
                FOLDER_ICON_SVG,
                self.t.no_folders,
                Some(("desktop.sidebar.empty.new_folder", self.t.new_folder)),
            ),
            SidebarSection::Collections => (
                COLLECTION_ICON_SVG,
                self.t.no_collections,
                Some((
                    "desktop.sidebar.empty.new_collection",
                    self.t.new_collection,
                )),
            ),
            SidebarSection::Tags => (TAG_ICON_SVG, self.t.no_tags, None),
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
                let shell = self.cx.entity();
                let el = div()
                    .id(id)
                    .snapshot(id, Some("desktop.sidebar.scroll"))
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
                    shell,
                    el,
                    TreeTarget::Section(section),
                    palette.hover_overlay,
                )
            }))
    }

    fn section(&self, section: SidebarSection) -> ui::Stateful<ui::Div> {
        let (snap_id, add_snap_id, label) = match section {
            SidebarSection::Favorites => (
                ui::snap_id!("desktop.sidebar.sec.favorites"),
                ui::snap_id!("desktop.sidebar.sec.favorites.add"),
                self.t.favorites,
            ),
            SidebarSection::Folders => (
                ui::snap_id!("desktop.sidebar.sec.folders"),
                ui::snap_id!("desktop.sidebar.sec.folders.add"),
                self.t.organize,
            ),
            SidebarSection::Collections => (
                ui::snap_id!("desktop.sidebar.sec.collections"),
                ui::snap_id!("desktop.sidebar.sec.collections.add"),
                self.t.collections,
            ),
            SidebarSection::Tags => (
                ui::snap_id!("desktop.sidebar.sec.tags"),
                ui::snap_id!("desktop.sidebar.sec.tags.add"),
                self.t.tags,
            ),
            SidebarSection::Others => (
                ui::snap_id!("desktop.sidebar.sec.others"),
                ui::snap_id!("desktop.sidebar.sec.others.add"),
                self.t.others,
            ),
        };
        let key = SidebarRowKey::Section(section);
        let palette = self.palette;
        let open = self.sidebar.expanded_sections.contains(&section);
        let row = div()
            .id(key.element_id())
            .snapshot(snap_id, Some("desktop.sidebar.scroll"))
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
                    let parent_id = match section {
                        SidebarSection::Favorites => "desktop.sidebar.sec.favorites",
                        SidebarSection::Folders => "desktop.sidebar.sec.folders",
                        SidebarSection::Collections => "desktop.sidebar.sec.collections",
                        SidebarSection::Tags => "desktop.sidebar.sec.tags",
                        SidebarSection::Others => "desktop.sidebar.sec.others",
                    };
                    let button =
                        add_button_el(22.0, palette).snapshot(add_snap_id, Some(parent_id));
                    el.child(div().flex_1()).child(add_target_action(
                        self.cx.entity(),
                        button,
                        TreeTarget::Section(section),
                        palette.hover_overlay,
                    ))
                })
            }
            _ => row,
        }
    }

    fn document(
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
        let icon = if doc.journal_date.is_some() {
            JOURNAL_ICON_SVG
        } else if doc.default_mode == DocMode::Edgeless {
            EDGELESS_ICON_SVG
        } else {
            DOC_ICON_SVG
        };
        let (doc_id, expandable) = (doc.id.clone(), can_expand(self.sidebar, &path));
        let expanded = expandable && self.sidebar.expanded_docs.contains(&path);
        let doc_icon = NodeIcon::Doc(self.store.doc_icon(&doc.id), icon);
        let target = TreeTarget::Doc {
            id: doc_id.clone(),
            folder_id,
            path: Some(path.clone()),
        };
        let disclosure = div()
            .id("disclosure")
            .size(px(20.0))
            .flex_shrink(0.0)
            .child(self.node_icon(&key, doc_icon, expandable.then_some(expanded)))
            .when(expandable, |el| {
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
        let palette = self.palette;
        let row = row_shell(
            key.element_id(),
            matches!(self.active_route, DesktopRoute::Doc(id) if id == &doc_id),
            palette.hover_color,
        )
        .snapshot(snap_id, Some("desktop.sidebar.scroll"))
        .pl(px(indent(depth)))
        .child(disclosure)
        .child(title_label(doc.title.clone(), self.t.untitled, palette));
        let row = self.hover_row(row, key.clone());
        let row = self.bind_route_open(row, DesktopRoute::Doc(doc_id), true);
        self.finish_node_actions(row, &key, target, true)
    }

    fn group(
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
        let add_child = matches!(route, DesktopRoute::Tag(_));
        let target = TreeTarget::Group(route.clone());
        let row = row_shell(
            key.element_id(),
            self.active_route == &route,
            palette.hover_color,
        )
        .snapshot(snap_id, Some("desktop.sidebar.scroll"))
        .child(disclosure)
        .child(title_label(label, self.t.untitled, palette));
        let row = self.bind_route_open(row, route, false);
        let row = self.hover_row(row, key.clone());
        self.finish_node_actions(row, &key, target, add_child)
    }

    #[allow(clippy::too_many_arguments)]
    fn folder(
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
        self.finish_node_actions(row, &key, TreeTarget::Folder(id.to_owned()), true)
    }

    fn finish_node_actions(
        &self,
        mut row: ui::Stateful<ui::Div>,
        key: &SidebarRowKey,
        target: TreeTarget,
        allow_add: bool,
    ) -> ui::AnyElement {
        if allow_add && self.show_actions(key) {
            let button = add_button_el(24.0, self.palette).snapshot(
                ui::snap_id!("desktop.sidebar.node.add"),
                Some("desktop.sidebar.scroll"),
            );
            row = row.child(add_target_action(
                self.cx.entity(),
                button,
                target.clone(),
                self.palette.hover_overlay,
            ));
        }
        self.actions(row, key, target, false).into_any_element()
    }

    fn bind_route_open(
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
                if matches!(
                    event,
                    ClickEvent::Mouse(click)
                        if click.down.button == MouseButton::Middle
                            && click.up.button == MouseButton::Middle
                ) {
                    open_sidebar_route(this, &aux_route, RowOpenMode::NewTab, window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        row
    }

    fn node(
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
            .snapshot(snap_id, Some("desktop.sidebar.scroll"))
            .pl(px(indent(depth)))
            .child(self.node_icon(key, icon, expanded))
            .when(!label.is_empty(), |el| {
                el.child(title_label(label, self.t.untitled, palette))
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

    fn group_icon(&self, route: &DesktopRoute, fallback: NodeIcon) -> NodeIcon {
        let (kind, id) = match route {
            DesktopRoute::Tag(id) => (ExplorerIconKind::Tag, id),
            DesktopRoute::Collection(id) => (ExplorerIconKind::Collection, id),
            _ => return fallback,
        };
        self.store
            .explorer_icon(kind, id)
            .map_or(fallback, NodeIcon::Custom)
    }

    fn show_actions(&self, key: &SidebarRowKey) -> bool {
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
                if *hover && current.as_ref() != Some(&key) {
                    *current = Some(key.clone());
                    cx.notify();
                } else if !*hover && current.as_ref() == Some(&key) {
                    *current = None;
                    cx.notify();
                }
            }));
        row
    }
}

struct ReadonlyAction {
    shell: Entity<DesktopShellView>,
    el: ui::Stateful<ui::Div>,
    hover: Option<ui::Hsla>,
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
}

impl RenderOnce for ReadonlyAction {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        if self.shell.read(app).is_workspace_readonly() {
            self.el.opacity(0.3).into_any_element()
        } else {
            let el = self.el.on_click(self.on_click);
            match self.hover {
                Some(hover) => el
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .into_any_element(),
                None => el.into_any_element(),
            }
        }
    }
}

fn readonly_action(
    shell: Entity<DesktopShellView>,
    el: ui::Stateful<ui::Div>,
    hover: Option<ui::Hsla>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ui::AnyElement {
    ui::ViewElement::new(ReadonlyAction {
        shell,
        el,
        hover,
        on_click: Box::new(on_click),
    })
    .into_any_element()
}

fn add_target_action(
    shell: Entity<DesktopShellView>,
    el: ui::Stateful<ui::Div>,
    target: TreeTarget,
    hover: ui::Hsla,
) -> ui::AnyElement {
    let click_shell = shell.clone();
    readonly_action(shell, el, Some(hover), move |event, window, app| {
        let pos = event.position();
        click_shell.update(app, |this, cx| {
            this.state.sidebar.dismiss_popups();
            add_doc_or_folder(this, &target, pos, window, cx);
            cx.stop_propagation();
            cx.notify();
        });
    })
}

fn add_button_el(size: f32, palette: DesktopPalette) -> ui::Stateful<ui::Div> {
    div()
        .id("add")
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(4.0))
        .child(icon_view(PLUS_ICON_SVG, palette).size(px(14.0)))
}
