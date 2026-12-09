//! The commands of the sidebar tree menu.

use affine_client::organize::LinkKind;
use affine_store::directory::DocMode;
use ui::{Context, Pixels, Point, Window};
use ui_tokens::icons;

use super::{
    CollectionConfirm, LinkPicker, Popup, SPLIT_BREAKPOINT, SidebarSection, TreeMenu, TreeTarget,
    begin_rename, close_drawer, create_linked_page, create_tagged_page,
};
use crate::{
    COLLECTION_ICON_SVG, DOC_ICON_SVG, FOLDER_ICON_SVG, INFO_ICON_SVG, PLUS_ICON_SVG,
    TRASH_ICON_SVG,
    sidebar_tree::TreeGroup,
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
            let default_name =
                crate::i18n::workbench(&shell.state.display_language).create_folder_default;
            let id = shell.state.create_folder(default_name, None);
            if !id.is_empty() {
                shell
                    .state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Folders);
                open_name_input(shell, TreeTarget::Folder(id), position, window, cx);
            }
        }
        TreeTarget::Section(SidebarSection::Tags | SidebarSection::Collections) => {
            open_name_input(shell, target.clone(), position, window, cx);
        }
        TreeTarget::Section(SidebarSection::Favorites) => {
            let id = shell.state.create_new_doc(DocMode::Page);
            if !id.is_empty() {
                shell.state.store.toggle_favorite(&id);
                shell
                    .state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Favorites);
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Folder(folder) => {
            let id = shell.state.create_new_doc(DocMode::Page);
            if !id.is_empty() {
                shell.state.store.move_doc_to_folder(&id, Some(folder));
                shell.state.sidebar.expanded_folders.insert(folder.clone());
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Doc { id, path, .. } => {
            shell.sync_editors(cx);
            if let Some(child) = create_linked_page(&mut shell.state, id) {
                if let Some(path) = path {
                    shell.state.sidebar.expanded_docs.insert(path.clone());
                }
                shell.state.open_doc_in_active_pane(&child);
                shell.sync_editors(cx);
                close_drawer(&mut shell.state.sidebar, window);
            }
        }
        TreeTarget::Group(DesktopRoute::Tag(tag)) => {
            if create_tagged_page(&mut shell.state, tag) {
                shell
                    .state
                    .sidebar
                    .expanded_groups
                    .insert(TreeGroup::Tag(tag.clone()));
                close_drawer(&mut shell.state.sidebar, window);
            }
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
    OpenGroup,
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
    ChildDoc,
    ChildFolder,
    /// Link tags or collections from a folder (`Add others` of `0.27.5`).
    AddTags,
    AddCollections,
    DeleteFolder,
    DeleteGroup,
}

impl Command {
    pub(super) fn presentation(self, favorite: bool) -> (&'static str, &'static [u8]) {
        match self {
            Self::OpenGroup => ("Open", DOC_ICON_SVG),
            Self::EditCollection => ("Edit collection", icons::FILTER.svg.as_bytes()),
            Self::AddDocs => ("Add docs", icons::PLUS.svg.as_bytes()),
            Self::ViewInfo => ("View Info", INFO_ICON_SVG),
            Self::OpenTab => ("Open in new tab", icons::OPEN_IN_NEW.svg.as_bytes()),
            Self::OpenSplit => ("Open in split view", icons::SPLIT_VIEW.svg.as_bytes()),
            Self::ToggleFavorite | Self::FavoriteFolder if favorite => {
                ("Remove from favorites", icons::FAVORITED.svg.as_bytes())
            }
            Self::ToggleFavorite | Self::FavoriteFolder => {
                ("Add to favorites", icons::FAVORITE.svg.as_bytes())
            }
            Self::AddLinkedPage => ("Add linked doc", icons::LINKED_PAGE.svg.as_bytes()),
            Self::Duplicate => ("Duplicate", icons::DUPLICATE.svg.as_bytes()),
            Self::Rename => ("Rename", icons::EDIT.svg.as_bytes()),
            Self::RemovePlacement => ("Remove from folder", FOLDER_ICON_SVG),
            Self::Trash => ("Move to trash", TRASH_ICON_SVG),
            Self::ChildDoc => ("New doc", PLUS_ICON_SVG),
            Self::ChildFolder => ("New folder", FOLDER_ICON_SVG),
            Self::AddTags => ("Add tags", icons::TAG.svg.as_bytes()),
            Self::AddCollections => ("Add collections", COLLECTION_ICON_SVG),
            Self::DeleteFolder => ("Delete folder", TRASH_ICON_SVG),
            Self::DeleteGroup => ("Delete", TRASH_ICON_SVG),
        }
    }

    pub(super) fn writes(self) -> bool {
        !matches!(
            self,
            Self::OpenGroup | Self::ViewInfo | Self::OpenTab | Self::OpenSplit
        )
    }

    pub(super) fn dangerous(self) -> bool {
        matches!(self, Self::Trash | Self::DeleteFolder | Self::DeleteGroup)
    }

    pub(super) fn run(
        self,
        shell: &mut DesktopShellView,
        target: &TreeTarget,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if (self.writes() && shell.is_workspace_readonly())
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
            (Self::EditCollection, TreeTarget::Group(DesktopRoute::Collection(id))) => {
                shell.state.open_collection_editor(id, None);
                close_drawer(&mut shell.state.sidebar, window);
            }
            (Self::AddDocs, TreeTarget::Group(DesktopRoute::Collection(id))) => {
                let mut tree = TreeMenu::new(target.clone(), position, &shell.state);
                tree.confirm = Some(CollectionConfirm::open(id, shell, window, cx));
                shell.state.sidebar.popup = Some(Popup::Tree(tree));
            }
            (Self::OpenGroup, TreeTarget::Group(route) | TreeTarget::FolderLink { route, .. }) => {
                shell.state.navigate_active_pane(route.clone());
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
                TreeTarget::Group(route) | TreeTarget::FolderLink { route, .. },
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
                }
            }
            (Self::Duplicate, TreeTarget::Doc { id, .. }) => {
                shell.sync_editors(cx);
                if let Some(copy) = shell.state.duplicate_header_doc(id) {
                    shell.state.open_doc_in_active_pane(&copy);
                    close_drawer(&mut shell.state.sidebar, window);
                }
            }
            (Self::RemovePlacement, TreeTarget::Doc { id, folder_id, .. }) => {
                if let Some(folder) = folder_id {
                    shell.state.store.remove_doc_from_folder(id, folder);
                }
            }
            (Self::RemovePlacement, TreeTarget::FolderLink { link_id, .. }) => {
                shell.state.store.remove_folder_link(link_id);
            }
            (Self::AddTags | Self::AddCollections, TreeTarget::Folder(id)) => {
                let kind = match self {
                    Self::AddTags => LinkKind::Tag,
                    _ => LinkKind::Collection,
                };
                shell.state.sidebar.popup = Some(Popup::LinkPicker(LinkPicker::new(
                    id.clone(),
                    kind,
                    position,
                )));
            }
            (Self::ViewInfo | Self::Trash, TreeTarget::Doc { id, .. }) => {
                close_drawer(&mut shell.state.sidebar, window);
                shell.show_sidebar_doc_dialog(id, matches!(self, Self::Trash), window, cx);
            }
            (Self::ChildDoc | Self::AddLinkedPage, _) => {
                add_doc_or_folder(shell, target, position, window, cx);
            }
            (Self::DeleteGroup, TreeTarget::Group(route)) => {
                match route {
                    DesktopRoute::Tag(id) => {
                        shell.state.store.delete_tag(id);
                    }
                    DesktopRoute::Collection(id) => {
                        shell.state.store.delete_collection(id);
                    }
                    _ => return,
                }
                if shell.state.split.active().active_route() == route {
                    shell.state.navigate_active_pane(DesktopRoute::AllDocs);
                }
            }
            (Self::ChildFolder, TreeTarget::Folder(id)) => {
                let default_name =
                    crate::i18n::workbench(&shell.state.display_language).create_folder_default;
                let child = shell.state.create_folder(default_name, Some(id.clone()));
                if !child.is_empty() {
                    shell.state.sidebar.expanded_folders.insert(id.clone());
                    open_name_input(shell, TreeTarget::Folder(child), position, window, cx);
                }
            }
            (Self::DeleteFolder, TreeTarget::Folder(id)) => {
                for removed in shell.state.store.delete_folder_subtree(id) {
                    shell.state.sidebar.expanded_folders.remove(&removed);
                }
            }
            _ => {}
        }
    }
}
