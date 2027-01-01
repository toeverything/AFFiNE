//! Visible sidebar rows and their interactions.

use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;
use ui_tokens::icons;

use super::{
    DocPath, DocRoot, Expand, FavoriteExpansion, OpenMode, SPLIT_BREAKPOINT, SidebarRow,
    SidebarRowKey, TreeGroup, click_open_mode,
    linked::can_expand,
    open_sidebar_route,
    row_shell::{NodeIcon, chevron, icon_view, indent, nav_row, node_icon, row_shell, title_label},
};
use crate::{
    COLLECTION_ICON_SVG, DesktopPalette, TRASH_ICON_SVG,
    doc_store::{DesktopDocStore, DocViews},
    sidebar::{ShellRenderCx, SidebarState, TreeTarget, add_doc_or_folder, route_row},
    split_view::DesktopRoute,
    theme_color,
};

mod actions;
mod folder_group;
mod presentation;
pub(super) mod template;

const LEARN_MORE_ICON_SVG: &[u8] = icons::JOURNAL.svg.as_bytes();

#[allow(clippy::too_many_arguments)]
pub(super) fn render_row(
    row: SidebarRow,
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    views: &DocViews,
    active_route: &DesktopRoute,
    (readonly, locale, learn_more, today_date): (bool, Locale, &'static str, &str),
    direction: ui::Direction,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> ui::AnyElement {
    let presentation = RowPresentation {
        sidebar,
        store,
        active_route,
        today_date,
        readonly,
        locale,
        direction,
        palette,
        cx,
    };
    match row {
        SidebarRow::Trash => route_row(
            "desktop.sidebar.trash",
            TRASH_ICON_SVG,
            Key::ShellWorkbenchTrash.t(locale),
            DesktopRoute::Trash,
            matches!(active_route, DesktopRoute::Trash),
            palette,
            cx,
        )
        .snapshot(
            ui::snap_id!("desktop.sidebar.trash"),
            Some(ui::snap_id!("desktop.sidebar.scroll")),
        )
        .snapshot_text(Key::ShellWorkbenchTrash.t(locale))
        .into_any_element(),
        SidebarRow::Import => {
            let shell = cx.entity();
            let el = nav_row(
                "desktop.sidebar.import",
                ui_tokens::icons::IMPORT.svg.as_bytes(),
                Key::ShellWorkbenchImport.t(locale),
                false,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.import"),
                Some(ui::snap_id!("desktop.sidebar.scroll")),
            )
            .snapshot_text(Key::ShellWorkbenchImport.t(locale));
            let click_shell = shell;
            readonly_action(readonly, el, None, move |_, window, app| {
                click_shell.update(app, |this, cx| {
                    if !this.is_workspace_readonly() {
                        this.show_doc_import(window, cx);
                    }
                });
            })
        }
        SidebarRow::Templates => {
            template::entrance(sidebar, locale, palette, cx).into_any_element()
        }
        SidebarRow::LearnMore => nav_row(
            "desktop.sidebar.learn_more",
            LEARN_MORE_ICON_SVG,
            learn_more,
            false,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.sidebar.learn_more"),
            Some(ui::snap_id!("desktop.sidebar.scroll")),
        )
        .snapshot_text(learn_more)
        .on_click(|_, _, app| app.open_url("https://affine.pro/blog/tag/release-note"))
        .into_any_element(),
        SidebarRow::Section(section) => presentation.section(section).into_any_element(),
        SidebarRow::Empty(message, depth) => {
            let theme = presentation.theme();
            div()
                .flex()
                .items_center()
                .h(px(30.0))
                .flex_shrink(0.0)
                .ps(px(indent(depth) + 28.0), direction)
                .text_size(px(13.0))
                .line_height(px(22.0))
                .text_color(theme_color(
                    theme,
                    "--affine-v2-text-disable",
                    theme.text_secondary,
                ))
                .child(crate::locale_format::localize_sidebar_empty(
                    locale, message,
                ))
                .into_any_element()
        }
        SidebarRow::EmptySection(section) => presentation.empty_section(section).into_any_element(),
        SidebarRow::Favorite(doc_id) => {
            let snap_id = ui::snap_id!("desktop.sidebar.fav.{doc_id}");
            let path = DocPath::new(DocRoot::Favorites, &doc_id);
            presentation.document(SidebarRowKey::Favorite(doc_id), snap_id, None, path, 0)
        }
        SidebarRow::FolderDoc {
            folder_id,
            link_id,
            doc_id,
            depth,
        } => {
            let snap_id = ui::snap_id!(
                "desktop.sidebar.fdoc.{}.{doc_id}",
                folder_id.as_deref().unwrap_or("")
            );
            let path = DocPath::new(DocRoot::Folder(link_id.clone()), &doc_id);
            presentation.document(
                SidebarRowKey::FolderDoc {
                    folder_id: folder_id.clone(),
                    link_id,
                    doc_id,
                },
                snap_id,
                folder_id,
                path,
                depth,
            )
        }
        SidebarRow::GroupDoc { group, doc_id } => {
            let (key, snap_id, path) = match group {
                TreeGroup::Collection(id) => (
                    SidebarRowKey::CollectionDoc {
                        col_id: id.clone(),
                        doc_id: doc_id.clone(),
                    },
                    ui::snap_id!("desktop.sidebar.col_doc.{id}.{doc_id}"),
                    DocPath::new(DocRoot::Collection(id), &doc_id),
                ),
                TreeGroup::Tag(tag) => (
                    SidebarRowKey::TagDoc {
                        tag_id: tag.clone(),
                        doc_id: doc_id.clone(),
                    },
                    ui::snap_id!("desktop.sidebar.tag_doc.{tag}.{doc_id}"),
                    DocPath::new(DocRoot::Tag(tag), &doc_id),
                ),
            };
            presentation.document(key, snap_id, None, path, 1)
        }
        SidebarRow::LinkedDoc { path, depth } => {
            let snap_id = ui::snap_id!("desktop.sidebar.linked_doc.{path}");
            presentation.document(
                SidebarRowKey::LinkedDoc(path.clone()),
                snap_id,
                None,
                path,
                depth,
            )
        }
        SidebarRow::FolderGroup {
            link_id,
            kind,
            index,
            depth,
            favorite_path,
        } => presentation.folder_group(
            (store, views),
            &link_id,
            (kind, index),
            depth,
            &favorite_path,
        ),
        SidebarRow::Folder { id, depth } => {
            let snap_id = ui::snap_id!("desktop.sidebar.folder.{id}");
            let key = SidebarRowKey::Folder(id.clone());
            let expand = Expand::Folder(id.clone());
            presentation.folder(key, snap_id, &id, depth, expand, views)
        }
        SidebarRow::FavoriteFolder {
            id,
            mut ancestors,
            depth,
        } => {
            let (key, snap_id) = if ancestors.is_empty() {
                (
                    SidebarRowKey::FavoriteNode(FavoriteRef::new(
                        FavoriteKind::Folder,
                        id.as_str(),
                    )),
                    ui::snap_id!("desktop.sidebar.fav_folder.{id}"),
                )
            } else {
                let mut path = ancestors.clone();
                path.push(id.clone());
                let snap_id = ui::snap_id!("desktop.sidebar.fav_folder.{}", path.join("."));
                (SidebarRowKey::FavoriteFolderDescendant(path), snap_id)
            };
            let id_ref = id.clone();
            ancestors.push(id);
            presentation.folder(
                key,
                snap_id,
                &id_ref,
                depth,
                Expand::Favorite(FavoriteExpansion::Folder(ancestors)),
                views,
            )
        }
        SidebarRow::FavoriteDoc {
            path,
            folder_id,
            depth,
        } => {
            let snap_id = ui::snap_id!("desktop.sidebar.fav_doc.{path}");
            presentation.document(
                SidebarRowKey::LinkedDoc(path.clone()),
                snap_id,
                folder_id,
                path,
                depth,
            )
        }
        SidebarRow::FavoriteGroup(target) => {
            let (theme, id) = (presentation.theme(), &target.id);
            let (icon, label, route) = if target.kind == FavoriteKind::Collection {
                let name = store
                    .collections
                    .iter()
                    .find(|c| c.id == *id)
                    .map(|c| c.name.clone());
                (
                    NodeIcon::Svg(COLLECTION_ICON_SVG),
                    name,
                    DesktopRoute::Collection(id.clone()),
                )
            } else {
                let tag = views.tag(id);
                (
                    NodeIcon::Dot(tag.map_or(0, |tag| tag.color(theme))),
                    tag.map(|tag| tag.definition.name.clone()),
                    DesktopRoute::Tag(id.clone()),
                )
            };
            let snap_id = ui::snap_id!("desktop.sidebar.fav_group.{id}");
            presentation.group(
                SidebarRowKey::FavoriteNode(target.clone()),
                snap_id,
                icon,
                label.unwrap_or_default(),
                Expand::Favorite(FavoriteExpansion::Group(target)),
                route,
            )
        }
        SidebarRow::Collection(index) => {
            let Some(col) = store.collections.get(index) else {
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
            let Some(tag) = views.tags.get(index) else {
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

struct RowPresentation<'a> {
    sidebar: &'a SidebarState,
    store: &'a DesktopDocStore,
    active_route: &'a DesktopRoute,
    today_date: &'a str,
    readonly: bool,
    locale: Locale,
    direction: ui::Direction,
    palette: DesktopPalette,
    cx: &'a ShellRenderCx<'a>,
}

fn readonly_action(
    readonly: bool,
    el: ui::Stateful<ui::Div>,
    hover: Option<ui::Hsla>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ui::AnyElement {
    if readonly {
        el.opacity(0.3).into_any_element()
    } else {
        let el = el.on_click(on_click);
        match hover {
            Some(hover) => el
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .into_any_element(),
            None => el.into_any_element(),
        }
    }
}

fn add_target_action(
    cx: &ShellRenderCx<'_>,
    readonly: bool,
    el: ui::Stateful<ui::Div>,
    target: TreeTarget,
    hover: ui::Hsla,
) -> ui::AnyElement {
    let on_click = cx.listener(move |this, event: &ClickEvent, window, cx| {
        if let TreeTarget::Doc { id, .. } = &target
            && !this.can_edit_doc(id)
        {
            return;
        }
        this.state.sidebar.dismiss_popups();
        add_doc_or_folder(this, &target, event.position(), window, cx);
        cx.stop_propagation();
        cx.notify();
    });
    readonly_action(readonly, el, Some(hover), on_click)
}

fn add_button_el(
    size: f32,
    glyph: icons::IconDef,
    palette: DesktopPalette,
) -> ui::Stateful<ui::Div> {
    div()
        .id("add")
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(4.0))
        .child(icon_view(glyph.svg.as_bytes(), palette).size(px(14.0)))
}

#[cfg(test)]
mod tests {
    use ui_tokens::icons;

    use super::LEARN_MORE_ICON_SVG;

    #[test]
    fn learn_more_row_uses_official_journal_book_icon() {
        assert_eq!(LEARN_MORE_ICON_SVG, icons::JOURNAL.svg.as_bytes());
        assert_ne!(LEARN_MORE_ICON_SVG, icons::TODAY.svg.as_bytes());
    }

    #[test]
    fn sidebar_tree_indent_padding_mirrors_start_edge_between_ltr_and_rtl() {
        use ui::{Direction, Styled as _, div, px};
        use ui_kit::LogicalStyled as _;

        use super::indent;

        for depth in [0usize, 1, 2, 3] {
            let pad = indent(depth);
            let mut ltr_row = div().px(px(6.0)).ps(px(pad), Direction::Ltr);
            let mut rtl_row = div().px(px(6.0)).ps(px(pad), Direction::Rtl);
            assert_eq!(ltr_row.style().padding.left, Some(px(pad).into()));
            assert_eq!(ltr_row.style().padding.right, Some(px(6.0).into()));
            assert_eq!(rtl_row.style().padding.right, Some(px(pad).into()));
            assert_eq!(rtl_row.style().padding.left, Some(px(6.0).into()));

            let empty_pad = pad + 28.0;
            let mut ltr_empty = div().ps(px(empty_pad), Direction::Ltr);
            let mut rtl_empty = div().ps(px(empty_pad), Direction::Rtl);
            assert_eq!(ltr_empty.style().padding.left, Some(px(empty_pad).into()));
            assert_eq!(ltr_empty.style().padding.right, None);
            assert_eq!(rtl_empty.style().padding.right, Some(px(empty_pad).into()));
            assert_eq!(rtl_empty.style().padding.left, None);
        }
    }
}
