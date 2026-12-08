//! Sidebar tree commands and rename menu.

use affine_client::organize::LinkKind;
use affine_store::{
    directory::DocMode,
    workspace_db::{FavoriteKind, FavoriteRef},
};
use ui::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};

use ui_tokens::icons;

use super::{
    Popup, SidebarSection, SidebarState, close_drawer,
    collection_confirm::CollectionConfirm,
    controls::popup_panel,
    icon_picker::rename_icon_button,
    link_picker::LinkPicker,
    name_input::NameInput,
    new_pages::{create_linked_page, create_tagged_page},
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, FOLDER_ICON_SVG, INFO_ICON_SVG, PLUS_ICON_SVG,
    TRASH_ICON_SVG,
    doc_store::ExplorerIconKind,
    i18n::{WorkbenchStrings, tree_menu_label},
    motion::anchored_overlay::AnchoredOverlay,
    sidebar_tree::{DocPath, TreeGroup},
    split_view::{DesktopRoute, DocViewMode},
    workbench::DesktopShellView,
};

const SPLIT_BREAKPOINT: Pixels = px(640.0);
const MENU_ROW_HEIGHT: Pixels = px(30.0);
const MENU_SEPARATOR_MARGIN: Pixels = px(4.0);
const MENU_PADDING_AND_BORDER: Pixels = px(10.0);

#[derive(Clone, Debug)]
pub(crate) enum TreeTarget {
    Section(SidebarSection),
    Doc {
        id: String,
        folder_id: Option<String>,
        /// The sidebar row of the document, which shows a new linked document.
        path: Option<DocPath>,
    },
    Folder(String),
    Group(DesktopRoute),
    /// A collection or tag link of a folder, which opens `route`.
    FolderLink {
        link_id: String,
        route: DesktopRoute,
    },
}

impl TreeTarget {
    fn explorer_icon(&self) -> Option<(ExplorerIconKind, &str)> {
        let (kind, id) = match self {
            Self::Doc { id, .. } => (ExplorerIconKind::Doc, id),
            Self::Folder(id) => (ExplorerIconKind::Folder, id),
            Self::Group(DesktopRoute::Tag(id)) => (ExplorerIconKind::Tag, id),
            Self::Group(DesktopRoute::Collection(id)) => (ExplorerIconKind::Collection, id),
            _ => return None,
        };
        Some((kind, id))
    }

    /// The collection or tag route of a group row or of a folder link row.
    fn group_route(&self) -> Option<&DesktopRoute> {
        match self {
            Self::Group(route) | Self::FolderLink { route, .. } => Some(route),
            _ => None,
        }
    }

    /// The entity that `Add to favourites` adds.
    fn favorite(&self) -> Option<FavoriteRef> {
        let (kind, id) = match self {
            Self::Doc { id, .. } => (FavoriteKind::Doc, id),
            Self::Folder(id) => (FavoriteKind::Folder, id),
            _ => match self.group_route()? {
                DesktopRoute::Tag(id) => (FavoriteKind::Tag, id),
                DesktopRoute::Collection(id) => (FavoriteKind::Collection, id),
                _ => return None,
            },
        };
        Some(FavoriteRef::new(kind, id.as_str()))
    }

    pub(crate) fn has_placement(&self) -> bool {
        matches!(
            self,
            Self::Doc {
                folder_id: Some(_),
                ..
            } | Self::FolderLink { .. }
        )
    }
}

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

#[derive(Clone, Debug)]
pub(crate) struct TreeMenu {
    target: TreeTarget,
    position: Point<Pixels>,
    rename: Option<Entity<NameInput>>,
    pub(super) confirm: Option<Entity<CollectionConfirm>>,
    favorite: bool,
    scroll_y: Pixels,
}
impl TreeMenu {
    pub(super) fn composing(&self, cx: &App) -> bool {
        self.rename
            .as_ref()
            .is_some_and(|name| name.read(cx).composing())
    }

    pub(crate) fn new(
        target: TreeTarget,
        position: Point<Pixels>,
        state: &crate::DesktopAppState,
    ) -> Self {
        let favorite = target
            .favorite()
            .is_some_and(|target| state.store.is_favorite(&target));
        Self {
            target,
            position,
            rename: None,
            confirm: None,
            favorite,
            scroll_y: px(0.0),
        }
    }

    fn commands(&self) -> &'static [Command] {
        use Command::*;
        match &self.target {
            TreeTarget::Doc { .. } => &[
                Rename,
                ViewInfo,
                AddLinkedPage,
                Duplicate,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                RemovePlacement,
                Trash,
            ],
            TreeTarget::Folder(_) => &[
                ChildDoc,
                ChildFolder,
                AddTags,
                AddCollections,
                Rename,
                FavoriteFolder,
                DeleteFolder,
            ],
            TreeTarget::FolderLink { .. } => &[
                OpenGroup,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                RemovePlacement,
            ],
            TreeTarget::Group(DesktopRoute::Tag(_)) => &[
                ChildDoc,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                Rename,
                DeleteGroup,
            ],
            TreeTarget::Group(DesktopRoute::Collection(_)) => &[
                Rename,
                OpenSplit,
                OpenTab,
                ToggleFavorite,
                AddDocs,
                EditCollection,
                DeleteGroup,
            ],
            _ => &[],
        }
    }
}

pub(super) fn tree_popup(
    sidebar: &SidebarState,
    readonly: bool,
    store: &crate::doc_store::DesktopDocStore,
    language: &str,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<impl IntoElement + use<>> {
    let Some(Popup::Tree(tree)) = &sidebar.popup else {
        return None;
    };
    let mut panel = popup_panel("desktop.sidebar.tree_menu", 214.0, palette, None, cx);
    let mut commands = Vec::new();
    if let Some(rename) = &tree.rename {
        let mut row = div()
            .id("desktop.sidebar.rename_menu")
            .flex()
            .items_center()
            .gap(px(4.0))
            .on_key_down(cx.listener(edit_name));
        if !readonly && let Some((kind, id)) = tree.target.explorer_icon() {
            row = row.child(rename_icon_button((kind, id), store, language, palette, cx));
        }
        panel = panel.child(row.child(div().flex_1().min_w_0().child(rename.clone())));
    } else {
        for &command in tree.commands() {
            if matches!(command, Command::RemovePlacement) && !tree.target.has_placement() {
                continue;
            }
            commands.push(command);
        }
    }
    Some(ui::ViewElement::new(TreePopup {
        panel,
        tree: tree.clone(),
        commands,
        t,
        palette,
        shell: cx.entity(),
    }))
}

struct TreePopup {
    panel: Stateful<Div>,
    tree: TreeMenu,
    commands: Vec<Command>,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for TreePopup {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        if let Some(prompt) = &self.tree.confirm {
            return CollectionConfirm::render(prompt, &self.shell, self.palette, window, app);
        }
        let readonly = self.shell.read(app).is_workspace_readonly();
        let viewport = window.viewport_size();
        let max_h = (viewport.height - px(16.0)).max(px(0.0));
        let mut panel = self.panel;
        panel.style().max_size.height = Some(max_h.into());

        let mut content = div().w_full().flex().flex_col().flex_shrink(0.0);
        let mut height = px(0.0);
        for command in self.commands {
            if matches!(command, Command::OpenSplit) && viewport.width < SPLIT_BREAKPOINT {
                continue;
            }
            if command.dangerous() {
                height += MENU_SEPARATOR_MARGIN * 2.0 + px(1.0);
                content = content.child(
                    div()
                        .h(px(1.0))
                        .my(MENU_SEPARATOR_MARGIN)
                        .flex_shrink(0.0)
                        .bg(self.palette.border),
                );
            }
            let (key, icon) = command.presentation(self.tree.favorite);
            let label = if matches!(command, Command::AddDocs) {
                self.t.new_page
            } else {
                tree_menu_label(key, self.t)
            };
            let target = self.tree.target.clone();
            let enabled = !readonly || !command.writes();
            let shell = self.shell.clone();
            let row = tree_menu_row(key, label, icon, self.palette, enabled, command.dangerous())
                .snapshot(key, Some("desktop.sidebar.tree_menu"))
                .snapshot_text(label)
                .when(enabled, |el| {
                    el.on_click(move |_, window, app| {
                        shell.update(app, |this, cx| {
                            command.run(this, &target, window, cx);
                            cx.notify();
                        });
                    })
                });
            height += MENU_ROW_HEIGHT;
            content = content.child(row);
        }

        if height > px(0.0) {
            let max_scroll = (height + MENU_PADDING_AND_BORDER - max_h).max(px(0.0));
            let scroll_y = self.tree.scroll_y.min(max_scroll);
            panel = panel.child(content.relative().top(-scroll_y));
            if max_scroll > px(0.0) {
                let shell = self.shell;
                panel = panel
                    .snapshot_scroll_range(
                        ui::point(px(0.0), scroll_y),
                        ui::point(px(0.0), max_scroll),
                    )
                    .overflow_hidden()
                    .on_scroll(move |event, _, app| {
                        let dy = event.delta.pixel_delta(MENU_ROW_HEIGHT).y;
                        shell.update(app, |shell, cx| {
                            if let Some(Popup::Tree(tree)) = &mut shell.state.sidebar.popup {
                                tree.scroll_y = (tree.scroll_y - dy).clamp(px(0.0), max_scroll);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    });
            }
        }
        AnchoredOverlay::at_point(self.tree.position, panel)
            .margin(px(8.0))
            .enter_key("desktop.sidebar.tree_menu")
            .into_any_element()
    }
}

fn tree_menu_row(
    id: &'static str,
    label: &'static str,
    icon: &'static [u8],
    palette: DesktopPalette,
    enabled: bool,
    danger: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(MENU_ROW_HEIGHT)
        .flex_shrink(0.0)
        .px(px(6.0))
        .rounded(px(4.0))
        .overflow_hidden()
        .child(
            svg()
                .data(icon)
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(if danger {
                    palette.danger
                } else {
                    palette.text_secondary
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .text_color(if danger {
                    palette.danger
                } else {
                    palette.text_primary
                })
                .child(label),
        )
        .when(enabled, |row| {
            row.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .when(!enabled, |row| row.cursor_default().opacity(0.3))
}

#[derive(Clone, Copy)]
enum Command {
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
    fn presentation(self, favorite: bool) -> (&'static str, &'static [u8]) {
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
            Self::AddCollections => ("Add collections", crate::COLLECTION_ICON_SVG),
            Self::DeleteFolder => ("Delete folder", TRASH_ICON_SVG),
            Self::DeleteGroup => ("Delete", TRASH_ICON_SVG),
        }
    }

    fn writes(self) -> bool {
        !matches!(
            self,
            Self::OpenGroup | Self::ViewInfo | Self::OpenTab | Self::OpenSplit
        )
    }

    fn dangerous(self) -> bool {
        matches!(self, Self::Trash | Self::DeleteFolder | Self::DeleteGroup)
    }

    fn run(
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

fn begin_rename(
    shell: &mut DesktopShellView,
    target: &TreeTarget,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let store = &shell.state.store;
    let name = match target {
        TreeTarget::Doc { id, .. } => store.get_doc(id).map(|doc| doc.meta.title.clone()),
        TreeTarget::Folder(id) => store
            .folder_rows
            .iter()
            .find(|r| &r.id == id)
            .map(|r| r.data.clone()),
        TreeTarget::Group(DesktopRoute::Tag(id)) => Some(store.tag_label(id)),
        TreeTarget::Group(DesktopRoute::Collection(id)) => store
            .collections
            .iter()
            .find(|c| &c.id == id)
            .map(|c| c.name.clone()),
        TreeTarget::Section(_) => Some(String::new()),
        _ => None,
    };
    if let (Some(value), Some(Popup::Tree(tree))) = (name, &mut shell.state.sidebar.popup) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        window.request_virtual_keyboard();
        tree.scroll_y = px(0.0);
        let palette = crate::palette_for(shell.state.theme);
        let lang = &shell.state.display_language;
        tree.rename = Some(cx.new(|_| NameInput::new(value, focus, palette, lang)));
    }
}

fn edit_name(
    shell: &mut DesktopShellView,
    event: &ui::KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(Popup::Tree(TreeMenu {
        target,
        rename: Some(rename),
        ..
    })) = &shell.state.sidebar.popup
    else {
        return;
    };
    let key = &event.keystroke;
    match key.key.as_str() {
        "escape" => shell.state.sidebar.dismiss_popups(),
        "enter" => {
            let name = rename.read(cx).text().trim().to_owned();
            let target = target.clone();
            if !name.is_empty() && !shell.is_workspace_readonly() {
                match &target {
                    TreeTarget::Doc { id, .. } => {
                        shell.state.logical_clock_ms += 10;
                        let ts = shell.state.logical_clock_ms;
                        shell.state.store.rename_doc(id, &name, ts);
                    }
                    TreeTarget::Folder(id) => {
                        shell.state.store.rename_folder(id, &name);
                    }
                    TreeTarget::Group(DesktopRoute::Tag(id)) => {
                        shell.state.store.rename_tag(id, &name);
                    }
                    TreeTarget::Group(DesktopRoute::Collection(id)) => {
                        shell.state.store.rename_collection(id, &name);
                    }
                    TreeTarget::Section(section) => {
                        match section {
                            SidebarSection::Tags => {
                                shell.state.store.create_tag(&name);
                            }
                            SidebarSection::Collections => {
                                shell.state.store.create_collection(&name);
                            }
                            _ => {}
                        }
                        shell.state.sidebar.expanded_sections.insert(*section);
                    }
                    _ => {}
                }
            }
            shell.state.sidebar.dismiss_popups();
        }
        _ => return,
    }
    window.prevent_default();
    cx.stop_propagation();
    cx.notify();
}
