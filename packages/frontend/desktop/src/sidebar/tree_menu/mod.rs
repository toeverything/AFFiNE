//! Sidebar tree commands and rename menu.

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};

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
    DesktopFlexExt, DesktopPalette,
    doc_store::ExplorerIconKind,
    i18n::{WorkbenchStrings, tree_menu_label},
    motion::anchored_overlay::AnchoredOverlay,
    sidebar_tree::DocPath,
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

mod commands;

use commands::Command;
pub(crate) use commands::add_doc_or_folder;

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
        .text_size(px(14.0))
        .text_color(palette.text_primary)
        .when(danger && enabled, |row| row.group(id))
        .child(
            svg()
                .data(icon)
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary)
                .when(danger && enabled, |icon| {
                    icon.group_hover(id, move |s| s.text_color(palette.danger))
                }),
        )
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when(enabled, |row| {
            row.cursor_pointer().hover(move |s| {
                if danger {
                    s.bg(palette.danger_soft).text_color(palette.danger)
                } else {
                    s.bg(palette.hover_color)
                }
            })
        })
        .when(!enabled, |row| row.cursor_default().opacity(0.3))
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
