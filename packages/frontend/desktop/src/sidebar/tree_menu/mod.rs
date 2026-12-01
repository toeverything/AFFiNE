//! Sidebar tree commands and rename menu.

use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    Popup, ShellRenderCx, SidebarSection, SidebarState, close_drawer,
    collection_confirm::CollectionConfirm,
    controls::{command_popup_panel, command_root, trigger_hit_area},
    icon_picker::rename_icon_button,
    link_picker::LinkPicker,
    name_input::NameInput,
    new_pages::{create_linked_page, create_tagged_page},
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::ExplorerIconKind,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    sidebar_tree::DocPath,
    split_view::DesktopRoute,
    widgets::menu_item::{MenuRowStyle, menu_divider, menu_row},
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
    Group {
        route: DesktopRoute,
        in_favorites: bool,
    },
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
            Self::Group {
                route: DesktopRoute::Tag(id),
                ..
            } => (ExplorerIconKind::Tag, id),
            Self::Group {
                route: DesktopRoute::Collection(id),
                ..
            } => (ExplorerIconKind::Collection, id),
            _ => return None,
        };
        Some((kind, id))
    }

    /// The collection or tag route of a group row or of a folder link row.
    pub(crate) fn group_route(&self) -> Option<&DesktopRoute> {
        match self {
            Self::Group { route, .. } | Self::FolderLink { route, .. } => Some(route),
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
    pub(super) target: TreeTarget,
    position: Point<Pixels>,
    rename: Option<Entity<NameInput>>,
    pub(super) confirm: Option<Entity<CollectionConfirm>>,
    favorite: bool,
    scroll_y: Pixels,
    add_others_open: bool,
    add_others_trigger: TriggerBounds,
    add_others_bounds: TriggerBounds,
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
            add_others_open: false,
            add_others_trigger: TriggerBounds::default(),
            add_others_bounds: TriggerBounds::default(),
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
                Rename,
                ChildFolder,
                AddFolderDocs,
                AddOthers,
                FavoriteFolder,
                DeleteFolder,
            ],
            TreeTarget::Group {
                route: DesktopRoute::Tag(_),
                ..
            }
            | TreeTarget::FolderLink {
                route: DesktopRoute::Tag(_),
                ..
            } => &[
                Rename,
                OpenTab,
                OpenSplit,
                ToggleFavorite,
                RemovePlacement,
                DeleteGroup,
            ],
            TreeTarget::Group {
                route: DesktopRoute::Collection(_),
                ..
            }
            | TreeTarget::FolderLink {
                route: DesktopRoute::Collection(_),
                ..
            } => &[
                Rename,
                OpenSplit,
                OpenTab,
                ToggleFavorite,
                AddDocs,
                EditCollection,
                RemovePlacement,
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
    locale: Locale,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> Option<impl IntoElement + use<>> {
    let Some(Popup::Tree(tree)) = &sidebar.popup else {
        return None;
    };
    if !tree.add_others_open {
        tree.add_others_bounds.set(None);
    }
    let mut panel = command_popup_panel(
        (
            "desktop.sidebar.tree_menu",
            ui::snap_id!("desktop.sidebar.tree_menu"),
        ),
        palette,
        Some(tree.add_others_bounds.clone()),
        Some(submit_name),
        cx,
    );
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
        locale,
        palette,
        shell: cx.entity(),
    }))
}

struct TreePopup {
    panel: Stateful<Div>,
    tree: TreeMenu,
    commands: Vec<Command>,
    locale: Locale,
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
            if command.dangerous() && !matches!(command, Command::RemovePlacement) {
                height += MENU_SEPARATOR_MARGIN * 2.0 + px(1.0);
                content = content.child(menu_divider(self.palette));
            }
            let (text, icon) = command.presentation(self.tree.favorite);
            let (key, label) = (command.id(), text.t(self.locale));
            let icon_color = if command.accent_icon(self.tree.favorite) {
                self.palette.accent
            } else {
                self.palette.text_secondary
            };
            let target = self.tree.target.clone();
            let enabled = !readonly || !command.writes();
            let shell = self.shell.clone();
            let is_add_others = matches!(command, Command::AddOthers);
            let mut row = tree_menu_row(
                key,
                label,
                (icon, icon_color),
                self.palette,
                enabled,
                command.dangerous(),
            )
            .snapshot(
                ui::snap_id!("{key}"),
                Some(ui::snap_id!("desktop.sidebar.tree_menu")),
            )
            .snapshot_text(label);
            if is_add_others {
                let hover_shell = shell.clone();
                let click_shell = shell.clone();
                row = row
                    .relative()
                    .child(
                        svg()
                            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .mirror_in_rtl(true)
                            .text_color(self.palette.text_secondary),
                    )
                    .child(trigger_hit_area(self.tree.add_others_trigger.clone()))
                    .when(enabled, |el| {
                        el.on_click(move |_, _, app| {
                            click_shell.update(app, |this, cx| {
                                if let Some(Popup::Tree(tree)) = &mut this.state.sidebar.popup {
                                    tree.add_others_open = true;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            });
                        })
                    });
                if enabled {
                    row.interactivity().on_hover(move |hovered, _, app| {
                        if *hovered {
                            hover_shell.update(app, |this, cx| {
                                if let Some(Popup::Tree(tree)) = &mut this.state.sidebar.popup
                                    && !tree.add_others_open
                                {
                                    tree.add_others_open = true;
                                    cx.notify();
                                }
                            });
                        }
                    });
                }
            } else {
                let hover_shell = shell.clone();
                if self.tree.add_others_open {
                    row.interactivity().on_hover(move |hovered, _, app| {
                        if *hovered {
                            hover_shell.update(app, |this, cx| {
                                if let Some(Popup::Tree(tree)) = &mut this.state.sidebar.popup
                                    && tree.add_others_open
                                {
                                    tree.add_others_open = false;
                                    cx.notify();
                                }
                            });
                        }
                    });
                }
                row = row.when(enabled, |el| {
                    el.on_click(move |_, window, app| {
                        shell.update(app, |this, cx| {
                            command.run(this, &target, window, cx);
                            cx.notify();
                        });
                    })
                });
            }
            height += MENU_ROW_HEIGHT;
            content = content.child(row);
        }

        if height > px(0.0) {
            let max_scroll = (height + MENU_PADDING_AND_BORDER - max_h).max(px(0.0));
            let scroll_y = self.tree.scroll_y.min(max_scroll);
            panel = panel.child(content.relative().top(-scroll_y));
            if max_scroll > px(0.0) {
                let shell = self.shell.clone();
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
        let submenu = (self.tree.add_others_open && !readonly).then(|| {
            let theme = self.shell.read(app).state.theme;
            let mut sub_panel = div()
                .id("sidebar-tree-add-others-menu")
                .snapshot(
                    ui::snap_id!("desktop.sidebar.tree_menu.add_others_menu"),
                    Some(ui::snap_id!("desktop.sidebar.tree_menu")),
                )
                .flex()
                .flex_col()
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(self.palette.bg_elevated)
                .border_1()
                .border_color(self.palette.border)
                .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
                .occlude();
            for command in [Command::AddTags, Command::AddCollections] {
                let (text, icon) = command.presentation(false);
                let (key, label) = (command.id(), text.t(self.locale));
                let target = self.tree.target.clone();
                let shell = self.shell.clone();
                let row = tree_menu_row(
                    key,
                    label,
                    (icon, self.palette.text_secondary),
                    self.palette,
                    true,
                    false,
                )
                .snapshot(
                    ui::snap_id!("{key}"),
                    Some(ui::snap_id!("desktop.sidebar.tree_menu.add_others_menu")),
                )
                .snapshot_text(label)
                .on_click(move |_, window, app| {
                    shell.update(app, |this, cx| {
                        command.run(this, &target, window, cx);
                        cx.notify();
                    });
                });
                sub_panel = sub_panel.child(row);
            }
            let sub_root = command_root("sidebar-tree-add-others-root", 180.0, sub_panel);
            AnchoredOverlay::for_trigger(
                self.tree.add_others_trigger.clone(),
                OverlayPlacement::Submenu,
                sub_root,
            )
            .margin(px(8.0))
            .priority(1)
            .bounds_out(self.tree.add_others_bounds.clone())
        });
        let root = command_root("desktop.sidebar.tree_menu.root", 214.0, panel);
        let main = AnchoredOverlay::at_point(self.tree.position, root)
            .margin(px(8.0))
            .ignore_bounds(self.tree.add_others_bounds)
            .enter_key("desktop.sidebar.tree_menu");
        div().child(main).children(submenu).into_any_element()
    }
}

fn tree_menu_row(
    id: &'static str,
    label: &'static str,
    (icon, icon_color): (&'static [u8], ui::Hsla),
    palette: DesktopPalette,
    enabled: bool,
    danger: bool,
) -> Stateful<Div> {
    let style = MenuRowStyle::new(30.0, 6.0, 4.0, 8.0, 14.0, 20.0, palette)
        .colors(palette.text_primary, icon_color)
        .disabled_opacity(0.3);
    menu_row(id, id, label, icon, style, enabled, danger, palette)
        .overflow_hidden()
        .when(!enabled, |row| row.cursor_default())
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
        TreeTarget::Group {
            route: DesktopRoute::Tag(id),
            ..
        }
        | TreeTarget::FolderLink {
            route: DesktopRoute::Tag(id),
            ..
        } => Some(store.tag_label(id)),
        TreeTarget::Group {
            route: DesktopRoute::Collection(id),
            ..
        }
        | TreeTarget::FolderLink {
            route: DesktopRoute::Collection(id),
            ..
        } => store
            .collections
            .iter()
            .find(|c| &c.id == id)
            .map(|c| c.name.clone()),
        TreeTarget::Section(SidebarSection::Tags) => {
            Some(Key::ShellWorkbenchNewTag.t(shell.state.locale()).to_owned())
        }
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
    let key = &event.keystroke;
    match key.key.as_str() {
        "escape" => shell.state.sidebar.dismiss_popups(),
        "enter" => {
            submit_name(shell, cx);
            shell.state.sidebar.dismiss_popups();
        }
        _ => return,
    }
    window.prevent_default();
    cx.stop_propagation();
    cx.notify();
}

fn submit_name(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    let Some(Popup::Tree(TreeMenu {
        target,
        rename: Some(rename),
        ..
    })) = &shell.state.sidebar.popup
    else {
        return;
    };
    let input = rename.read(cx);
    if !shell.is_workspace_readonly() && !input.composing() {
        let text = input.text().to_owned();
        let name = text.trim();
        let changes_name = input.changes_name_to(name);
        let target = target.clone();
        match target {
            TreeTarget::Section(SidebarSection::Tags) => {
                shell.state.store.create_tag(&text);
                shell
                    .state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Tags);
            }
            _ if name.is_empty() || !changes_name => {}
            TreeTarget::Doc { id, .. } => {
                shell.state.logical_clock_ms += 10;
                let ts = shell.state.logical_clock_ms;
                shell.state.store.rename_doc(&id, name, ts);
            }
            TreeTarget::Folder(id) => {
                shell.state.store.rename_folder(&id, name);
            }
            TreeTarget::Group {
                route: DesktopRoute::Tag(id),
                ..
            }
            | TreeTarget::FolderLink {
                route: DesktopRoute::Tag(id),
                ..
            } => {
                shell.state.store.rename_tag(&id, name);
            }
            TreeTarget::Group {
                route: DesktopRoute::Collection(id),
                ..
            }
            | TreeTarget::FolderLink {
                route: DesktopRoute::Collection(id),
                ..
            } => {
                // `0.27.5` shows a toast after a collection rename in the sidebar only.
                if shell.state.store.rename_collection(&id, name) {
                    let message = Key::ShellToastRenamed.t(shell.state.locale());
                    shell.show_line_toast(message, cx);
                }
            }
            _ => {}
        }
    }
}
