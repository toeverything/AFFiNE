//! The commands of the sidebar tree menu.

use affine_client::organize::LinkKind;
use affine_i18n::Key;
use affine_store::{
    directory::DocMode,
    workspace_db::{FavoriteKind, FavoriteRef},
};
use ui::{Context, Pixels, Point, Window};
use ui_tokens::icons;

use super::{
    CollectionConfirm, LinkPicker, Popup, SPLIT_BREAKPOINT, SidebarSection, TreeMenu, TreeTarget,
    begin_rename, close_drawer, create_linked_page, create_tagged_page,
};
use crate::{
    COLLECTION_ICON_SVG, FOLDER_ICON_SVG, INFO_ICON_SVG, TRASH_ICON_SVG,
    sidebar_tree::{FavoriteExpansion, TreeGroup},
    split_view::{DesktopRoute, DocViewMode},
    workbench::DesktopShellView,
};

pub(crate) fn add_doc_or_folder(
    shell: &mut DesktopShellView,
    target: &TreeTarget,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if shell.is_workspace_readonly() {
        return;
    }
    match target {
        TreeTarget::Section(SidebarSection::Folders) => {
            let default_name = Key::ShellWorkbenchCreateFolderDefault.t(shell.state.locale());
            let id = shell.state.create_folder(default_name, None);
            if !id.is_empty() {
                shell
                    .state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Folders);
                shell.flush_persistence();
                open_name_input(shell, TreeTarget::Folder(id), position, window, cx);
            }
        }
        TreeTarget::Section(SidebarSection::Tags) => {
            open_name_input(shell, target.clone(), position, window, cx);
        }
        TreeTarget::Section(SidebarSection::Collections) => {
            shell.open_collection_prompt(None, None, window, cx);
        }
        TreeTarget::Section(SidebarSection::Favorites) => {
            shell.sync_editors(cx);
            let id = shell.state.create_new_doc(DocMode::Page);
            if !id.is_empty() {
                shell.state.store.toggle_favorite(&id);
                shell
                    .state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Favorites);
                shell.flush_persistence();
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Folder(folder) => {
            shell.sync_editors(cx);
            let id = shell.state.create_new_doc(DocMode::Page);
            if !id.is_empty() {
                shell.state.store.move_doc_to_folder(&id, Some(folder));
                shell.state.sidebar.expanded_folders.insert(folder.clone());
                shell.flush_persistence();
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Doc { id, path, .. } => {
            if !shell.can_edit_doc(id) {
                return;
            }
            shell.sync_editors(cx);
            if let Some(child) = create_linked_page(&mut shell.state, id) {
                if let Some(path) = path {
                    shell.state.sidebar.expanded_docs.insert(path.clone());
                }
                shell.state.open_doc_in_active_pane(&child);
                shell.sync_editors(cx);
                shell.flush_persistence();
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Group {
            route: DesktopRoute::Tag(tag),
            in_favorites,
        } => {
            shell.sync_editors(cx);
            if create_tagged_page(&mut shell.state, tag) {
                let sidebar = &mut shell.state.sidebar;
                if *in_favorites {
                    sidebar
                        .expanded_favorites
                        .insert(FavoriteExpansion::Group(FavoriteRef::new(
                            FavoriteKind::Tag,
                            tag.as_str(),
                        )));
                } else {
                    sidebar.expanded_groups.insert(TreeGroup::Tag(tag.clone()));
                }
                shell.flush_persistence();
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        // A tag link of a folder has no expansion state.
        TreeTarget::FolderLink {
            route: DesktopRoute::Tag(tag),
            ..
        } => {
            shell.sync_editors(cx);
            if create_tagged_page(&mut shell.state, tag) {
                shell.flush_persistence();
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Group {
            route: DesktopRoute::Collection(id),
            ..
        }
        | TreeTarget::FolderLink {
            route: DesktopRoute::Collection(id),
            ..
        } => {
            let mut tree = TreeMenu::new(target.clone(), position, &shell.state);
            tree.confirm = Some(CollectionConfirm::open(id, shell, window, cx));
            shell.state.sidebar.popup = Some(Popup::Tree(tree));
        }
        _ => {}
    }
}

fn open_name_input(
    shell: &mut DesktopShellView,
    target: TreeTarget,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    shell.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
        target.clone(),
        position,
        &shell.state,
    )));
    begin_rename(shell, &target, window, cx);
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    EditCollection,
    AddDocs,
    ViewInfo,
    OpenTab,
    OpenSplit,
    ToggleFavorite,
    /// The folder variant of [`Self::ToggleFavorite`], which `0.27.5` labels apart.
    FavoriteFolder,
    AddLinkedPage,
    Duplicate,
    Rename,
    RemovePlacement,
    Trash,
    ChildFolder,
    /// Open the document selector to link existing documents in a folder (`Add docs` of `0.27.5`).
    AddFolderDocs,
    /// Open the `Add others` submenu (`Add tags` and `Add collections` of `0.27.5`).
    AddOthers,
    /// Link tags or collections from a folder (`Add others` of `0.27.5`).
    AddTags,
    AddCollections,
    DeleteFolder,
    DeleteGroup,
}

impl Command {
    /// The element ID of the row, the same in every display language.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::EditCollection => "desktop.sidebar.tree_menu.edit_collection",
            Self::AddDocs | Self::AddFolderDocs => "desktop.sidebar.tree_menu.add_docs",
            Self::AddOthers => "desktop.sidebar.tree_menu.add_others",
            Self::ViewInfo => "desktop.sidebar.tree_menu.view_info",
            Self::OpenTab => "desktop.sidebar.tree_menu.open_tab",
            Self::OpenSplit => "desktop.sidebar.tree_menu.open_split",
            Self::ToggleFavorite | Self::FavoriteFolder => "desktop.sidebar.tree_menu.favorite",
            Self::AddLinkedPage => "desktop.sidebar.tree_menu.add_linked_doc",
            Self::Duplicate => "desktop.sidebar.tree_menu.duplicate",
            Self::Rename => "desktop.sidebar.tree_menu.rename",
            Self::RemovePlacement => "desktop.sidebar.tree_menu.remove_from_folder",
            Self::Trash => "desktop.sidebar.tree_menu.trash",
            Self::ChildFolder => "desktop.sidebar.tree_menu.create_subfolder",
            Self::AddTags => "desktop.sidebar.tree_menu.add_tags",
            Self::AddCollections => "desktop.sidebar.tree_menu.add_collections",
            Self::DeleteFolder => "desktop.sidebar.tree_menu.delete_folder",
            Self::DeleteGroup => "desktop.sidebar.tree_menu.delete",
        }
    }

    /// The catalog text and the icon of the row.
    pub(super) fn presentation(self, favorite: bool) -> (Key, &'static [u8]) {
        match self {
            Self::EditCollection => (
                Key::ShellWorkbenchEditCollection,
                icons::FILTER.svg.as_bytes(),
            ),
            Self::AddDocs => (
                Key::DesktopSidebarNewCollectionDoc,
                icons::PLUS.svg.as_bytes(),
            ),
            Self::ViewInfo => (Key::ShellWorkbenchViewInfo, INFO_ICON_SVG),
            Self::OpenTab => (
                Key::ShellWorkbenchOpenInNewTab,
                icons::OPEN_IN_NEW.svg.as_bytes(),
            ),
            Self::OpenSplit => (
                Key::DesktopSidebarOpenInSplitView,
                icons::SPLIT_VIEW.svg.as_bytes(),
            ),
            Self::ToggleFavorite if favorite => (
                Key::ShellWorkbenchRemoveFromFavourites,
                icons::FAVORITED.svg.as_bytes(),
            ),
            Self::FavoriteFolder if favorite => (
                Key::ShellWorkbenchRemoveFromFavorites,
                icons::FAVORITED.svg.as_bytes(),
            ),
            Self::ToggleFavorite => (
                Key::ShellWorkbenchAddToFavourites,
                icons::FAVORITE.svg.as_bytes(),
            ),
            Self::FavoriteFolder => (
                Key::ShellWorkbenchAddToFavorites,
                icons::FAVORITE.svg.as_bytes(),
            ),
            Self::AddLinkedPage => (
                Key::ShellWorkbenchAddLinkedDoc,
                icons::LINKED_PAGE.svg.as_bytes(),
            ),
            Self::Duplicate => (
                Key::ShellWorkbenchDuplicate,
                icons::DUPLICATE.svg.as_bytes(),
            ),
            Self::Rename => (Key::ShellWorkbenchRename, icons::EDIT.svg.as_bytes()),
            Self::RemovePlacement => (
                Key::ShellWorkbenchRemoveFromFolder,
                icons::REMOVE_FOLDER.svg.as_bytes(),
            ),
            Self::Trash => (Key::ShellWorkbenchMoveToTrash, TRASH_ICON_SVG),
            Self::ChildFolder => (Key::DesktopSidebarCreateSubfolder, FOLDER_ICON_SVG),
            Self::AddFolderDocs => (Key::ShellWorkbenchAddDocs, icons::PAGE.svg.as_bytes()),
            Self::AddOthers => (Key::DesktopSidebarAddOthers, icons::PLUS.svg.as_bytes()),
            Self::AddTags => (Key::ShellWorkbenchAddTags, icons::TAGS.svg.as_bytes()),
            Self::AddCollections => (Key::ShellWorkbenchAddCollections, COLLECTION_ICON_SVG),
            Self::DeleteFolder | Self::DeleteGroup => (Key::ShellWorkbenchDelete, TRASH_ICON_SVG),
        }
    }

    /// Whether the row shows a favorite in the brand color, as `IsFavoriteIcon` of `0.27.5` does.
    pub(super) fn accent_icon(self, favorite: bool) -> bool {
        favorite && matches!(self, Self::ToggleFavorite | Self::FavoriteFolder)
    }

    pub(super) fn is_enabled(self, shell: &DesktopShellView, target: &TreeTarget) -> bool {
        match self {
            Self::ViewInfo | Self::OpenTab | Self::OpenSplit => true,
            Self::ToggleFavorite | Self::FavoriteFolder => shell.can_favorite_in_workspace(),
            Self::AddLinkedPage | Self::Rename => match target {
                TreeTarget::Doc { id, .. } => shell.can_edit_doc(id),
                _ => !shell.is_workspace_readonly(),
            },
            _ => !shell.is_workspace_readonly(),
        }
    }

    pub(super) fn dangerous(self) -> bool {
        matches!(
            self,
            Self::Trash | Self::DeleteFolder | Self::DeleteGroup | Self::RemovePlacement
        )
    }

    pub(super) fn run(
        self,
        shell: &mut DesktopShellView,
        target: &TreeTarget,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if !self.is_enabled(shell, target)
            || (matches!(self, Self::OpenSplit) && window.viewport_size().width < SPLIT_BREAKPOINT)
        {
            return;
        }
        if matches!(self, Self::Rename) {
            begin_rename(shell, target, window, cx);
            return;
        }
        let position = match &shell.state.sidebar.popup {
            Some(Popup::Tree(menu)) => menu.position,
            _ => window.mouse_position(),
        };
        shell.state.sidebar.dismiss_popups();
        #[cfg(target_arch = "wasm32")]
        if matches!(self, Self::OpenTab)
            && shell.state.web_chrome
            && let Some((key, id)) = match (target, target.group_route()) {
                (TreeTarget::Doc { id, .. }, _) => Some(("doc", id)),
                (_, Some(DesktopRoute::Tag(id))) => Some(("tag", id)),
                (_, Some(DesktopRoute::Collection(id))) => Some(("collection", id)),
                _ => None,
            }
        {
            shell.sync_editors(cx);
            let workspace = String::from(js_sys::encode_uri_component(
                &shell.state.store.active_workspace().id,
            ));
            let id = String::from(js_sys::encode_uri_component(id));
            shell.save_local_workspaces();
            crate::wasm_entry::open_document_tab(
                &format!("/desktop/?workspace={workspace}&{key}={id}"),
                "_blank",
                "noopener",
            );
            close_drawer(&mut shell.state.sidebar, window);
            return;
        }
        match (self, target) {
            (
                Self::EditCollection,
                TreeTarget::Group {
                    route: DesktopRoute::Collection(id),
                    ..
                }
                | TreeTarget::FolderLink {
                    route: DesktopRoute::Collection(id),
                    ..
                },
            ) => {
                shell.state.open_collection_editor(id, None);
                close_drawer(&mut shell.state.sidebar, window);
            }
            (Self::OpenTab, TreeTarget::Doc { id, .. }) => {
                shell.sync_editors(cx);
                shell.state.open_header_doc_in_new_tab(id);
                close_drawer(&mut shell.state.sidebar, window);
            }
            (Self::OpenSplit, TreeTarget::Doc { id, .. }) => {
                shell.sync_editors(cx);
                if let Some(mode) = shell.state.openable_doc_mode(id) {
                    shell.state.open_doc_in_split_with_mode(id.clone(), mode);
                    close_drawer(&mut shell.state.sidebar, window);
                }
            }
            (
                Self::OpenTab | Self::OpenSplit,
                TreeTarget::Group { route, .. } | TreeTarget::FolderLink { route, .. },
            ) => {
                shell.sync_editors(cx);
                let split = &mut shell.state.split;
                let Some(scope) = split
                    .active()
                    .history
                    .current()
                    .map(|entry| entry.scope.clone())
                else {
                    return;
                };
                if matches!(self, Self::OpenSplit) {
                    split.open_in_split(scope, route.clone(), DocViewMode::Page);
                } else {
                    split.panes[0].push_tab(scope, route.clone(), DocViewMode::Page);
                    split.sync_app_tab();
                    split.focus_pane(0);
                }
                close_drawer(&mut shell.state.sidebar, window);
            }
            (Self::ToggleFavorite | Self::FavoriteFolder, target) => {
                if let Some(target) = target.favorite() {
                    shell.state.store.toggle_favorite_target(&target);
                    shell.flush_persistence();
                }
            }
            (Self::Duplicate, TreeTarget::Doc { id, .. }) => {
                shell.sync_editors(cx);
                if let Some(copy) = shell.state.duplicate_header_doc(id) {
                    shell.state.open_doc_in_active_pane(&copy);
                    shell.flush_persistence();
                    close_drawer(&mut shell.state.sidebar, window);
                }
            }
            (Self::RemovePlacement, TreeTarget::Doc { id, folder_id, .. }) => {
                if let Some(folder) = folder_id {
                    shell.state.store.remove_doc_from_folder(id, folder);
                    shell.flush_persistence();
                }
            }
            (Self::RemovePlacement, TreeTarget::FolderLink { link_id, .. }) => {
                shell.state.store.remove_folder_link(link_id);
                shell.flush_persistence();
            }
            (
                Self::AddFolderDocs | Self::AddTags | Self::AddCollections,
                TreeTarget::Folder(id),
            ) => {
                let kind = match self {
                    Self::AddFolderDocs => LinkKind::Doc,
                    Self::AddTags => LinkKind::Tag,
                    _ => LinkKind::Collection,
                };
                shell.state.sidebar.popup = Some(Popup::LinkPicker(LinkPicker::open(
                    id, kind, shell, window, cx,
                )));
            }
            (Self::ViewInfo | Self::Trash, TreeTarget::Doc { id, .. }) => {
                close_drawer(&mut shell.state.sidebar, window);
                shell.show_sidebar_doc_dialog(id, matches!(self, Self::Trash), window, cx);
            }
            (Self::AddDocs | Self::AddLinkedPage, _) => {
                add_doc_or_folder(shell, target, position, window, cx);
            }
            (
                Self::DeleteGroup,
                TreeTarget::Group { route, .. } | TreeTarget::FolderLink { route, .. },
            ) => {
                match route {
                    DesktopRoute::Tag(id) => {
                        if shell.state.store.delete_tag(id) {
                            let message = Key::ShellToastTagDeleted.t(shell.state.locale());
                            shell.show_line_toast(message, cx);
                            shell.flush_persistence();
                        }
                    }
                    DesktopRoute::Collection(id) => {
                        shell.state.store.delete_collection(id);
                        shell.flush_persistence();
                    }
                    _ => return,
                }
                if shell.state.split.active().active_route() == route {
                    shell.state.navigate_active_pane(DesktopRoute::AllDocs);
                }
            }
            (Self::ChildFolder, TreeTarget::Folder(id)) => {
                let default_name = Key::ShellWorkbenchCreateFolderDefault.t(shell.state.locale());
                let child = shell.state.create_folder(default_name, Some(id.clone()));
                if !child.is_empty() {
                    shell.state.sidebar.expanded_folders.insert(id.clone());
                    shell.flush_persistence();
                    open_name_input(shell, TreeTarget::Folder(child), position, window, cx);
                }
            }
            (Self::DeleteFolder, TreeTarget::Folder(id)) => {
                let folder_name = shell
                    .state
                    .store
                    .folder_rows
                    .iter()
                    .find(|row| row.folder_type == "folder" && row.id == *id)
                    .map(|row| row.data.clone())
                    .unwrap_or_default();
                let removed = shell.state.store.delete_folder_subtree(id);
                if !removed.is_empty() {
                    for removed_id in removed {
                        shell.state.sidebar.expanded_folders.remove(&removed_id);
                    }
                    shell.flush_persistence();
                    shell.notify_folder_deleted(&folder_name, cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use ui_i18n::Locale;
    use ui_tokens::icons;

    use super::Command;

    #[test]
    fn tree_menu_rows_take_the_0_27_5_labels_icons_and_favorite_tint() {
        // (command, favorite, English label, icon, brand tint)
        let rows = [
            (
                Command::ToggleFavorite,
                true,
                "Remove from favourites",
                icons::FAVORITED,
                true,
            ),
            (
                Command::ToggleFavorite,
                false,
                "Add to favourites",
                icons::FAVORITE,
                false,
            ),
            (
                Command::FavoriteFolder,
                true,
                "Remove from favorites",
                icons::FAVORITED,
                true,
            ),
            (
                Command::FavoriteFolder,
                false,
                "Add to favorites",
                icons::FAVORITE,
                false,
            ),
            (
                Command::AddFolderDocs,
                false,
                "Add docs",
                icons::PAGE,
                false,
            ),
            (Command::AddOthers, false, "Add others", icons::PLUS, false),
            (Command::AddTags, false, "Add tags", icons::TAGS, false),
            (
                Command::AddLinkedPage,
                false,
                "Add linked doc",
                icons::LINKED_PAGE,
                false,
            ),
            (
                Command::Duplicate,
                true,
                "Duplicate",
                icons::DUPLICATE,
                false,
            ),
            (Command::AddDocs, false, "New doc", icons::PLUS, false),
        ];
        for (command, favorite, label, icon, tint) in rows {
            let (text, svg) = command.presentation(favorite);
            assert_eq!(text.t(Locale::En), label);
            assert_eq!(svg, icon.svg.as_bytes(), "{label}");
            assert_eq!(command.accent_icon(favorite), tint, "{label}");
        }
        for (command, label) in [
            (Command::ChildFolder, "Create a subfolder"),
            (Command::DeleteFolder, "Delete"),
            (Command::ViewInfo, "View Info"),
        ] {
            assert_eq!(command.presentation(false).0.t(Locale::En), label);
        }
        let (text, _) = Command::AddTags.presentation(false);
        assert_ne!(text.t(Locale::ZhHans), text.t(Locale::En));
    }

    #[test]
    fn doc_add_linked_and_rename_require_can_edit_doc() {
        use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions, point, px};
        use ui_tokens::ThemeMode;

        use super::{TreeTarget, add_doc_or_folder};
        use crate::{DesktopAppState, StoredWorkspaces, workbench::DesktopShellView};

        let (state, _) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-06",
            1_765_000_000_000,
        )
        .expect("open local state");
        let doc_id = state.store.visible_docs()[0].id.clone();
        let target = TreeTarget::Doc {
            id: doc_id.clone(),
            folder_id: None,
            path: None,
        };
        let app =
            Application::with_platform(HeadlessPlatform::new(800, 600, 1.0)).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| DesktopShellView::new(state, cx))
            })
            .expect("desktop window")
        });
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    assert!(Command::AddLinkedPage.is_enabled(shell, &target));
                    assert!(Command::Rename.is_enabled(shell, &target));

                    // Trashing the doc disables AddLinkedPage & Rename even in a writable workspace.
                    shell
                        .state
                        .store
                        .docs
                        .get_mut(&doc_id)
                        .unwrap()
                        .meta
                        .trashed = true;
                    assert!(!Command::AddLinkedPage.is_enabled(shell, &target));
                    assert!(!Command::Rename.is_enabled(shell, &target));
                    let docs_before = shell.state.store.docs.len();
                    add_doc_or_folder(shell, &target, point(px(10.0), px(10.0)), window, cx);
                    assert_eq!(shell.state.store.docs.len(), docs_before);
                    Command::Rename.run(shell, &target, window, cx);
                    assert!(shell.state.sidebar.popup.is_none());
                })
                .expect("window update");
        });
    }
}
