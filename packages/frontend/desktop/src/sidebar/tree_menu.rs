//! Sidebar tree commands and rename menu.

use affine_store::{
    directory::DocMode,
    workspace_db::{FavoriteKind, FavoriteRef, derive_page_id_for_op},
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    try_random_client_id,
};
use ui::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, prelude::FluentBuilder as _, px, svg,
};

use ui_tokens::icons;
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{
    Popup, SidebarSection, SidebarState, close_drawer, controls::popup_panel, name_input::NameInput,
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, FOLDER_ICON_SVG, INFO_ICON_SVG, PLUS_ICON_SVG,
    TRASH_ICON_SVG,
    i18n::{WorkbenchStrings, tree_menu_label},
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
}

impl TreeTarget {
    /// The entity that `Add to favourites` adds.
    fn favorite(&self) -> Option<FavoriteRef> {
        let (kind, id) = match self {
            Self::Doc { id, .. } => (FavoriteKind::Doc, id),
            Self::Folder(id) => (FavoriteKind::Folder, id),
            Self::Group(DesktopRoute::Tag(id)) => (FavoriteKind::Tag, id),
            Self::Group(DesktopRoute::Collection(id)) => (FavoriteKind::Collection, id),
            _ => return None,
        };
        Some(FavoriteRef::new(kind, id.as_str()))
    }

    pub(crate) fn has_placement(&self) -> bool {
        matches!(
            self,
            Self::Doc {
                folder_id: Some(_),
                ..
            }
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
    if shell.state.store.is_readonly_sqlite() {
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

fn create_tagged_page(state: &mut crate::DesktopAppState, tag: &str) -> bool {
    if state.store.views().tag(tag).is_none() {
        return false;
    }
    let id = state.create_new_doc(DocMode::Page);
    if id.is_empty() {
        return false;
    }
    let store = &mut state.store;
    let tags = vec![tag.to_owned()];
    let now = state.logical_clock_ms;
    let saved = match store.with_session(now, |session| session.set_document_tags(&id, &tags, now))
    {
        Some(result) => result.is_ok(),
        None if store.directory.db().root().is_meta_initialized() => {
            store.directory.db_mut().set_page_tags(&id, &tags).is_ok()
        }
        None => true,
    };
    if !saved {
        state.trash_doc(&id);
        return false;
    }
    if let Some(doc) = store.docs.get_mut(&id) {
        doc.meta.tags = tags;
        store.touch_meta();
    }
    true
}

fn create_linked_page(state: &mut crate::DesktopAppState, parent: &str) -> Option<String> {
    if !state.is_openable_doc(parent) || !state.store.ensure_doc_hydrated(parent).ok()? {
        return None;
    }
    let entry = state.store.get_doc(parent)?;
    let note = entry.note_id.clone();
    if note.is_empty() {
        return None;
    }
    let client_id = try_random_client_id().ok()?;
    let mut page = PageDocSession::new(parent, client_id).ok()?;
    page.apply_remote_update_v1(&entry.session.encode_update_v1().ok()?)
        .ok()?;

    let intent = format!("sidebar-link-{client_id:x}");
    let child = derive_page_id_for_op(&state.store.active_workspace().id, &intent);
    state.logical_clock_ms += 10;
    let now_ms = state.logical_clock_ms;
    let now = now_ms.max(0) as u64;
    let block = format!("p-{client_id:x}");
    let commit = page
        .structural_edit(now, |page| {
            page.add_block(
                &block,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some(&note),
                None,
                now,
            )?;
            page.apply_text_delta(
                &block,
                "prop:text",
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "reference".into(),
                        Any::Object(Box::new(
                            [
                                ("type".into(), Any::String("LinkedPage".into())),
                                ("pageId".into(), Any::String(child.clone())),
                            ]
                            .into_iter()
                            .collect(),
                        )),
                    )])),
                }],
                now,
            )?;
            Ok(())
        })
        .ok()??;

    let id = state
        .store
        .create_linked_doc(String::new(), DocMode::Page, now_ms, &intent);
    if id.is_empty() {
        return None;
    }
    if state.store.apply_remote_doc_update(parent, &commit.update) {
        return Some(id);
    }
    state.trash_doc(&id);
    None
}

#[derive(Clone, Debug)]
pub(crate) struct TreeMenu {
    target: TreeTarget,
    position: Point<Pixels>,
    rename: Option<Entity<NameInput>>,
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
            favorite,
            scroll_y: px(0.0),
        }
    }

    fn commands(&self) -> &'static [Command] {
        use Command::*;
        match &self.target {
            TreeTarget::Doc { .. } => &[
                ViewInfo,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                AddLinkedPage,
                Duplicate,
                Rename,
                RemovePlacement,
                Trash,
            ],
            TreeTarget::Folder(_) => &[ChildDoc, ChildFolder, Rename, FavoriteFolder, DeleteFolder],
            TreeTarget::Group(DesktopRoute::Tag(_)) => &[
                ChildDoc,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                Rename,
                DeleteGroup,
            ],
            TreeTarget::Group(DesktopRoute::Collection(_)) => &[
                OpenGroup,
                EditCollection,
                AddDocs,
                ToggleFavorite,
                OpenTab,
                OpenSplit,
                Rename,
                DeleteGroup,
            ],
            _ => &[],
        }
    }
}

pub(super) fn tree_popup(
    sidebar: &SidebarState,
    readonly: bool,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<impl IntoElement + use<>> {
    let Some(Popup::Tree(tree)) = &sidebar.popup else {
        return None;
    };
    let mut panel = popup_panel("desktop.sidebar.tree_menu", 214.0, palette, None, cx);
    let mut rows = Vec::new();
    if let Some(rename) = &tree.rename {
        panel = panel.child(
            div()
                .id("desktop.sidebar.rename_menu")
                .child(rename.clone())
                .on_key_down(cx.listener(edit_name)),
        );
    } else {
        for &command in tree.commands() {
            if matches!(command, Command::RemovePlacement) && !tree.target.has_placement() {
                continue;
            }
            let (key, icon) = command.presentation(tree.favorite);
            let label = tree_menu_label(key, t);
            let target = tree.target.clone();
            let enabled = !readonly || !command.writes();
            let row = tree_menu_row(key, label, icon, palette, enabled, command.dangerous())
                .snapshot(key, Some("desktop.sidebar.tree_menu"))
                .snapshot_text(label)
                .when(enabled, |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        command.run(this, &target, window, cx);
                        cx.notify();
                    }))
                });
            rows.push((command, row));
        }
    }
    Some(ui::ViewElement::new(TreePopup {
        panel,
        rows,
        position: tree.position,
        palette,
        scroll_y: tree.scroll_y,
        shell: cx.entity(),
    }))
}

struct TreePopup {
    panel: Stateful<Div>,
    rows: Vec<(Command, Stateful<Div>)>,
    position: Point<Pixels>,
    palette: DesktopPalette,
    scroll_y: Pixels,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for TreePopup {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let viewport = window.viewport_size();
        let mut panel = self.panel;
        panel.style().max_size.width = Some(viewport.width.into());
        panel.style().max_size.height = Some(viewport.height.into());

        let mut content = div().w_full().flex().flex_col().flex_shrink(0.0);
        let mut height = px(0.0);
        for (command, row) in self.rows {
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
            height += MENU_ROW_HEIGHT;
            content = content.child(row);
        }

        if height > px(0.0) {
            let max_scroll = (height + MENU_PADDING_AND_BORDER - viewport.height).max(px(0.0));
            panel = panel.child(content.relative().top(-self.scroll_y.min(max_scroll)));
            if max_scroll > px(0.0) {
                let shell = self.shell;
                panel = panel
                    .snapshot_scroll_range(
                        ui::point(px(0.0), self.scroll_y.min(max_scroll)),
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
        deferred(anchored().position(self.position).child(panel))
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
    DeleteFolder,
    DeleteGroup,
}

impl Command {
    fn presentation(self, favorite: bool) -> (&'static str, &'static [u8]) {
        match self {
            Self::OpenGroup => ("Open", DOC_ICON_SVG),
            Self::EditCollection => ("Edit collection", icons::EDIT.svg.as_bytes()),
            Self::AddDocs => ("Add docs", icons::ALL_DOCS.svg.as_bytes()),
            Self::ViewInfo => ("View Info", INFO_ICON_SVG),
            Self::OpenTab => ("Open in new tab", icons::OPEN_IN_NEW.svg.as_bytes()),
            Self::OpenSplit => ("Open in split view", icons::SPLIT_VIEW.svg.as_bytes()),
            Self::ToggleFavorite if favorite => {
                ("Remove from favourites", icons::FAVORITED.svg.as_bytes())
            }
            Self::ToggleFavorite => ("Add to favourites", icons::FAVORITE.svg.as_bytes()),
            Self::FavoriteFolder if favorite => {
                ("Remove from favorites", icons::FAVORITED.svg.as_bytes())
            }
            Self::FavoriteFolder => ("Add to favorites", icons::FAVORITE.svg.as_bytes()),
            Self::AddLinkedPage => ("Add linked doc", icons::LINKED_PAGE.svg.as_bytes()),
            Self::Duplicate => ("Duplicate", icons::DUPLICATE.svg.as_bytes()),
            Self::Rename => ("Rename", icons::EDIT.svg.as_bytes()),
            Self::RemovePlacement => ("Remove from folder", FOLDER_ICON_SVG),
            Self::Trash => ("Move to trash", TRASH_ICON_SVG),
            Self::ChildDoc => ("New doc", PLUS_ICON_SVG),
            Self::ChildFolder => ("New folder", FOLDER_ICON_SVG),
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
        if (self.writes() && shell.state.store.is_readonly_sqlite())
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
            && let Some((key, id)) = match target {
                TreeTarget::Doc { id, .. } => Some(("doc", id)),
                TreeTarget::Group(DesktopRoute::Tag(id)) => Some(("tag", id)),
                TreeTarget::Group(DesktopRoute::Collection(id)) => Some(("collection", id)),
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
                Self::EditCollection | Self::AddDocs,
                TreeTarget::Group(DesktopRoute::Collection(id)),
            ) => {
                let rules = matches!(self, Self::AddDocs).then_some(false);
                shell.state.open_collection_editor(id, rules);
                close_drawer(&mut shell.state.sidebar, window);
            }
            (Self::OpenGroup, TreeTarget::Group(route)) => {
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
            (Self::OpenTab | Self::OpenSplit, TreeTarget::Group(route)) => {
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
                let child = shell.state.create_folder("New Folder", Some(id.clone()));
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
            .find(|row| &row.id == id)
            .map(|row| row.data.clone()),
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
        let (palette, lang) = (
            crate::palette_for(shell.state.theme),
            &shell.state.display_language,
        );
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
            if !name.is_empty() && !shell.state.store.is_readonly_sqlite() {
                match &target {
                    TreeTarget::Doc { id, .. } => {
                        shell.state.logical_clock_ms += 10;
                        shell
                            .state
                            .store
                            .rename_doc(id, &name, shell.state.logical_clock_ms);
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
