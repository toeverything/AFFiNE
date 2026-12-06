//! State, actions, and overview rendering for `DocsExplorer`.

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use affine_store::directory::DocMode;
use ui::{
    App, ClickEvent, Div, Entity, FocusHandle, InteractiveElement, IntoElement as _, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::ThemeMode;

use super::{
    ExplorerOrderCache, TrashPrompt, button,
    display_menu::DisplayMenuState,
    empty,
    new_tab::open_in_new_tab,
    popup_anchor::{MenuAnchor, TriggerBounds},
    text_field::TextField,
    update_tag,
};
use crate::{
    COLLECTION_ICON_SVG, DesktopPalette,
    doc_store::{
        DesktopDocStore, DisplayPreference, ExplorerPrefsStore, ExplorerRouteScope,
        ExplorerViewMode, RouteExplorerState,
    },
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Destination {
    #[default]
    Docs,
    Collections,
    Tags,
}

#[derive(Clone, PartialEq)]
pub(super) enum Menu {
    Row(String),
    Order,
    Filter,
    Display,
    AddPinnedCollection,
    Tag,
    TagSwitch(String, Entity<TextField>),
    NewDoc,
}

pub(super) struct Popup {
    pub(super) menu: Menu,
    pub(super) anchor: MenuAnchor,
}

#[derive(Default)]
pub(super) struct ExplorerState {
    pub(super) filter: Option<DocMode>,
    pub(super) selecting: bool,
    pub(super) selected: BTreeSet<String>,
    /// The row that the last selection click toggled. `Shift+Click` selects from it.
    pub(super) anchor: Option<String>,
    pub(super) collapsed_groups: BTreeSet<String>,
    pub(super) popup: Option<Popup>,
    pub(super) active_trigger_bounds: TriggerBounds,
    pub(super) order_cache: RefCell<Option<ExplorerOrderCache>>,
}

impl ExplorerState {
    pub(super) fn open_popup(&mut self, menu: Menu, event: &ClickEvent, track: bool) {
        self.active_trigger_bounds.set(None);
        self.popup = Some(Popup {
            menu,
            anchor: MenuAnchor::new(event, track.then(|| self.active_trigger_bounds.clone())),
        });
    }

    pub(super) fn leave_selection(&mut self) {
        self.selecting = false;
        self.selected.clear();
        self.anchor = None;
    }

    /// Toggle every row from the anchor to `id` except the anchor itself, then move the anchor to
    /// `id`. Without an anchor in `order`, toggle `id` alone.
    pub(super) fn select_range(&mut self, order: &[String], id: &str) {
        let anchor = self
            .anchor
            .as_deref()
            .and_then(|anchor| order.iter().position(|row| row == anchor));
        let (Some(anchor), Some(target)) = (anchor, order.iter().position(|row| row == id)) else {
            self.toggle(id);
            return;
        };
        for row in &order[anchor.min(target)..=anchor.max(target)] {
            if *row == order[anchor] {
                continue;
            }
            if !self.selected.remove(row) {
                self.selected.insert(row.clone());
            }
        }
        self.anchor = Some(id.to_owned());
    }

    pub(super) fn toggle(&mut self, id: &str) {
        if !self.selected.remove(id) {
            self.selected.insert(id.to_owned());
        }
        self.anchor = Some(id.to_owned());
    }
}

pub(super) enum DocAction {
    Open,
    NewTab,
    Peek,
    Split,
    Duplicate,
    Favorite,
    Tag(String),
}

#[derive(Clone)]
pub(super) struct Controls {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) location: super::PaneLocation,
    pub(super) state: Entity<ExplorerState>,
    pub(super) active_trigger_bounds: TriggerBounds,
    pub(super) prefs: Entity<ExplorerPrefsStore>,
    pub(super) display_menu: Entity<DisplayMenuState>,
    pub(super) overview: Entity<Destination>,
    pub(super) focus: FocusHandle,
    pub(super) pinned_add_focus: FocusHandle,
    pub(super) pinned_menu_focus: FocusHandle,
    pub(super) prompt: Entity<TrashPrompt>,
    pub(super) collection_create: Entity<super::collection_create::CollectionCreate>,
}

impl Controls {
    fn hydrate_prefs(prefs: &mut ExplorerPrefsStore, shell: &DesktopShellView, workspace_id: &str) {
        prefs.workspace_prefs_with_local(
            workspace_id,
            &shell.state.store,
            shell.explorer_prefs_binding(workspace_id),
            || shell.local_explorer_prefs(workspace_id),
            &mut |id, json| shell.save_local_explorer_prefs(id, json),
        );
    }

    pub(super) fn update_ws_prefs<R>(
        &self,
        app: &mut App,
        read: impl FnOnce(&mut ExplorerPrefsStore, &str, &DesktopDocStore) -> R,
    ) -> R {
        self.prefs.update(app, |prefs, cx| {
            let shell = self.shell.read(cx);
            let store = &shell.state.store;
            let workspace_id = &store.active_workspace().id;
            Self::hydrate_prefs(prefs, shell, workspace_id);
            read(prefs, workspace_id, store)
        })
    }

    fn mutate_ws_prefs(
        &self,
        app: &mut App,
        change: impl FnOnce(&mut ExplorerPrefsStore, &str) -> bool,
    ) {
        self.prefs.update(app, |prefs, cx| {
            let shell = self.shell.read(cx);
            let workspace_id = &shell.state.store.active_workspace().id;
            Self::hydrate_prefs(prefs, shell, workspace_id);
            if change(prefs, workspace_id) {
                prefs.persist_with(workspace_id, &mut |id, json| {
                    shell.save_local_explorer_prefs(id, json)
                });
            }
            cx.notify();
        });
    }

    pub(super) fn read_prefs(
        &self,
        scope: ExplorerRouteScope,
        app: &mut App,
    ) -> (ExplorerViewMode, DisplayPreference) {
        self.update_ws_prefs(app, |prefs, ws, _| {
            let (view, active) = prefs.workspace_prefs(ws).active_prefs(scope);
            (view, active.clone())
        })
    }

    pub(super) fn update_route_prefs(
        &self,
        scope: ExplorerRouteScope,
        app: &mut App,
        change: impl FnOnce(&mut RouteExplorerState),
    ) {
        self.mutate_ws_prefs(app, |prefs, ws| {
            let ws_prefs = prefs.workspace_prefs(ws);
            change(ws_prefs.route_state(scope));
            true
        });
        self.state.update(app, |_, cx| cx.notify());
    }

    pub(super) fn update_display_prefs(
        &self,
        scope: ExplorerRouteScope,
        app: &mut App,
        change: impl FnOnce(&mut DisplayPreference),
    ) {
        self.update_route_prefs(scope, app, |route| change(route.active_prefs_mut()));
    }

    pub(super) fn set_active_pinned(&self, col_id: Option<String>, app: &mut App) {
        self.mutate_ws_prefs(app, |prefs, ws| {
            let ws_prefs = prefs.workspace_prefs(ws);
            if ws_prefs.active_pinned_collection != col_id {
                ws_prefs.active_pinned_collection = col_id;
                true
            } else {
                false
            }
        });
        self.state.update(app, |state, cx| {
            state.leave_selection();
            state.popup = None;
            cx.notify();
        });
    }

    pub(super) fn pin_collection(&self, col_id: &str, app: &mut App) {
        self.shell.update(app, |shell, _| {
            if shell.state.store.pin_collection_in_db(col_id) {
                shell.flush_persistence();
            }
        });
        self.mutate_ws_prefs(app, |prefs, ws| {
            prefs.workspace_prefs(ws).pin_collection(col_id)
        });
        self.state.update(app, |state, cx| {
            state.popup = None;
            cx.notify();
        });
    }

    pub(super) fn unpin_collection(&self, col_id: &str, app: &mut App) {
        let removed = self.shell.update(app, |shell, cx| {
            self.prefs.update(cx, |prefs, cx| {
                let ws = shell.state.store.active_workspace().id.clone();
                Self::hydrate_prefs(prefs, shell, &ws);
                let ws_prefs = prefs.workspace_prefs(&ws);
                if !ws_prefs
                    .unpin_collection(col_id, || shell.state.store.unpin_collection_in_db(col_id))
                {
                    return false;
                }
                shell.flush_persistence();
                prefs.persist_with(&ws, &mut |id, json| {
                    shell.save_local_explorer_prefs(id, json)
                });
                cx.notify();
                true
            })
        });
        if !removed {
            return;
        }
        self.state.update(app, |state, cx| {
            state.leave_selection();
            state.popup = None;
            cx.notify();
        });
    }

    pub(super) fn create_and_pin_collection(&self, app: &mut App) {
        let created_id = self.shell.update(app, |shell, cx| {
            let before: BTreeSet<String> = shell
                .state
                .store
                .collections
                .iter()
                .map(|c| c.id.clone())
                .collect();
            let count = before.len() + 1;
            if !shell
                .state
                .store
                .create_collection(&format!("Collection {count}"))
            {
                return None;
            }
            let new_id = shell
                .state
                .store
                .collections
                .iter()
                .find(|c| !before.contains(&c.id))
                .map(|c| c.id.clone());
            if let Some(ref id) = new_id {
                let _ = shell.state.store.pin_collection_in_db(id);
                shell.flush_persistence();
                shell.state.open_collection_editor(id, None);
            }
            cx.notify();
            new_id
        });
        if let Some(id) = created_id {
            self.mutate_ws_prefs(app, |prefs, ws| {
                let ws_prefs = prefs.workspace_prefs(ws);
                ws_prefs.pin_collection(&id);
                ws_prefs.active_pinned_collection = Some(id);
                true
            });
        }
        self.state.update(app, |state, cx| {
            state.popup = None;
            cx.notify();
        });
    }

    pub(super) fn change(
        &self,
        action: impl Fn(&mut ExplorerState, &ClickEvent) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let state = self.state.clone();
        let focus = self.focus.clone();
        move |event, window, app| {
            app.stop_propagation();
            window.focus(&focus, app);
            state.update(app, |state, cx| {
                action(state, event);
                cx.notify();
            });
        }
    }

    pub(super) fn track_popup_button(
        &self,
        button: ui::Stateful<Div>,
        menu: &Menu,
        app: &App,
    ) -> ui::Stateful<Div> {
        if self
            .state
            .read(app)
            .popup
            .as_ref()
            .is_some_and(|popup| popup.anchor.tracks_trigger() && &popup.menu == menu)
        {
            let bounds = self.active_trigger_bounds.clone();
            button.relative().child(
                ui::canvas(
                    move |rect, window, _| {
                        let visible = !rect.intersect(&window.content_mask().bounds).is_empty();
                        bounds.set(visible.then_some(rect));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        } else {
            button
        }
    }

    pub(super) fn popup_button(
        &self,
        button: ui::Stateful<Div>,
        menu: Menu,
        app: &App,
    ) -> ui::Stateful<Div> {
        let focus = if menu == Menu::AddPinnedCollection {
            self.pinned_menu_focus.clone()
        } else {
            self.focus.clone()
        };
        let state = self.state.clone();
        let display = (menu == Menu::Display).then(|| self.display_menu.clone());
        self.track_popup_button(button, &menu, app)
            .on_click(move |event, window, app| {
                app.stop_propagation();
                window.focus(&focus, app);
                if let Some(display) = &display {
                    display.update(app, |display, _| display.reset_on_open());
                }
                state.update(app, |state, cx| {
                    state.open_popup(menu.clone(), event, true);
                    cx.notify();
                });
            })
    }

    pub(super) fn navigate(
        &self,
        route: DesktopRoute,
        overview: Option<Destination>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, _, app| {
            this.shell.update(app, |shell, cx| {
                if let Some(index) = this.location.pane_index(shell) {
                    shell.state.split.focus_pane(index);
                    if let Some(destination) = overview {
                        this.overview.write(cx, destination);
                    }
                    this.state.update(cx, |state, cx| {
                        state.leave_selection();
                        state.popup = None;
                        cx.notify();
                    });
                    shell.state.navigate_active_pane(route.clone());
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn doc_action(
        &self,
        ids: Vec<String>,
        action: DocAction,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, _, app| {
            app.stop_propagation();
            this.run(&ids, &action, app);
        }
    }

    pub(super) fn view_info(
        &self,
        id: String,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (state, shell) = (self.state.clone(), self.shell.clone());
        move |_, window, app| {
            app.stop_propagation();
            state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            shell.update(app, |shell, cx| {
                shell.show_sidebar_doc_dialog(&id, false, window, cx)
            });
        }
    }

    pub(super) fn run(&self, ids: &[String], action: &DocAction, app: &mut App) {
        self.shell.update(app, |shell, cx| {
            let Some(index) = self.location.pane_index(shell) else {
                return;
            };
            shell.state.split.focus_pane(index);
            let mut completed = Vec::new();
            for id in ids {
                if shell
                    .state
                    .store
                    .get_doc(id)
                    .is_none_or(|doc| doc.meta.trashed)
                {
                    continue;
                }
                if matches!(action, DocAction::NewTab) {
                    open_in_new_tab(shell, id);
                    continue;
                }
                let state = &mut shell.state;
                match action {
                    DocAction::Open | DocAction::NewTab => state.open_doc_in_active_pane(id),
                    DocAction::Peek => state.open_peek_view(id),
                    DocAction::Split => state.open_doc_in_split(id),
                    DocAction::Duplicate => {
                        state.duplicate_header_doc(id);
                    }
                    DocAction::Favorite => {
                        if !state.store.is_readonly_sqlite() {
                            state.store.toggle_favorite(id);
                        }
                    }
                    DocAction::Tag(tag) => {
                        if update_tag(state, id, tag, true) {
                            completed.push(id);
                        }
                    }
                }
            }
            self.state.update(cx, |state, cx| {
                for id in completed {
                    state.selected.remove(id);
                }
                state.popup = None;
                cx.notify();
            });
            cx.notify();
        });
    }

    pub(super) fn trash(
        &self,
        ids: Vec<String>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            TrashPrompt::open(
                &this.prompt,
                ids.clone(),
                Some(this.focus.clone()),
                window,
                app,
            );
        }
    }

    /// A primary click on a row: toggles the row while selecting, enters selection on
    /// `Shift+Click`, opens a new tab on `Cmd/Ctrl+Click`, and opens the document otherwise.
    pub(super) fn row_click(
        &self,
        id: String,
        order: Rc<Vec<String>>,
        writable: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |event, window, app| {
            app.stop_propagation();
            let modifiers = event.modifiers();
            let selecting = this.state.read(app).selecting;
            if writable && (selecting || modifiers.shift) {
                window.focus(&this.focus, app);
                this.state.update(app, |state, cx| {
                    if !state.selecting {
                        state.selecting = true;
                        state.selected.clear();
                        state.anchor = None;
                        state.toggle(&id);
                    } else if modifiers.shift {
                        state.select_range(&order, &id);
                    } else {
                        state.toggle(&id);
                    }
                    state.popup = None;
                    cx.notify();
                });
            } else if modifiers.platform || modifiers.control {
                this.run(std::slice::from_ref(&id), &DocAction::NewTab, app);
            } else {
                this.run(std::slice::from_ref(&id), &DocAction::Open, app);
            }
        }
    }

    /// A secondary click: the middle button opens a new tab, and the right button or a long
    /// press opens the row menu.
    pub(super) fn row_aux_click(
        &self,
        id: String,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        let menu = self.change({
            let id = id.clone();
            move |state, event| {
                state.open_popup(Menu::Row(id.clone()), event, false);
            }
        });
        move |event, window, app| match event {
            ClickEvent::Mouse(click) if click.down.button == ui::MouseButton::Middle => {
                app.stop_propagation();
                this.run(std::slice::from_ref(&id), &DocAction::NewTab, app);
            }
            // The browser back and forward buttons keep their navigation meaning.
            ClickEvent::Mouse(click) if click.down.button != ui::MouseButton::Right => {}
            _ => menu(event, window, app),
        }
    }
}

enum OverviewIcon {
    Svg(&'static [u8]),
    TagDot(u32),
}

fn database_tag_color_to_affine_label(name: &str) -> &str {
    match name {
        "--affine-tag-red" | "--affine-v2-chip-label-red" => "--affine-palette-line-red",
        "--affine-tag-teal" | "--affine-v2-chip-label-teal" => "--affine-palette-line-teal",
        "--affine-tag-blue" | "--affine-v2-chip-label-blue" => "--affine-palette-line-blue",
        "--affine-tag-yellow" | "--affine-v2-chip-label-yellow" => "--affine-palette-line-yellow",
        "--affine-tag-pink" | "--affine-v2-chip-label-magenta" => "--affine-palette-line-magenta",
        "--affine-tag-white" | "--affine-v2-chip-label-white" => "--affine-palette-line-white",
        "--affine-tag-gray" | "--affine-v2-chip-label-grey" => "--affine-palette-line-grey",
        "--affine-tag-orange" | "--affine-v2-chip-label-orange" => "--affine-palette-line-orange",
        "--affine-tag-purple" | "--affine-v2-chip-label-purple" => "--affine-palette-line-purple",
        "--affine-tag-green" | "--affine-v2-chip-label-green" => "--affine-palette-line-green",
        _ => name,
    }
}

fn resolve_overview_tag_color(tag: &str, store: &DesktopDocStore, theme: ThemeMode) -> u32 {
    if let Some(visible) = store.views().tag(tag) {
        let color = visible.definition.color.trim();
        if let Some(hex) = color.strip_prefix('#')
            && hex.len() == 6
            && let Ok(rgb) = u32::from_str_radix(hex, 16)
        {
            return rgb;
        }
        let name = color
            .strip_prefix("var(")
            .and_then(|inner| inner.strip_suffix(')'))
            .map_or(color, str::trim);
        let mapped = database_tag_color_to_affine_label(name);
        return crate::theme_tokens_for(theme)
            .color(mapped)
            .map_or(DesktopDocStore::FALLBACK_TAG_RGB, |rgba| rgba.to_u32() >> 8);
    }
    store
        .tag_colors
        .get(tag)
        .copied()
        .unwrap_or(DesktopDocStore::FALLBACK_TAG_RGB)
}

pub(super) fn render_overview(
    destination: Destination,
    store: &DesktopDocStore,
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    mut content: Div,
) -> Div {
    let rows = match destination {
        Destination::Collections => store
            .collections
            .iter()
            .zip(&store.views().collection_counts)
            .map(|(collection, &count)| {
                (
                    collection.name.clone(),
                    count,
                    DesktopRoute::Collection(collection.id.clone()),
                    OverviewIcon::Svg(COLLECTION_ICON_SVG),
                )
            })
            .collect::<Vec<_>>(),
        Destination::Tags => store
            .all_tags_with_counts()
            .into_iter()
            .map(|(tag, _, count)| {
                let color = resolve_overview_tag_color(&tag, store, theme);
                (
                    store.tag_label(&tag),
                    count,
                    DesktopRoute::Tag(tag),
                    OverviewIcon::TagDot(color),
                )
            })
            .collect(),
        Destination::Docs => Vec::new(),
    };
    if rows.is_empty() {
        content = content.child(empty(
            if destination == Destination::Tags {
                "No tags"
            } else {
                "No collections"
            },
            palette,
        ));
    }
    for (index, (title, count, route, icon)) in rows.into_iter().enumerate() {
        let leading = match icon {
            OverviewIcon::Svg(data) => svg()
                .data(data)
                .size(px(18.0))
                .text_color(palette.text_muted)
                .into_any_element(),
            OverviewIcon::TagDot(rgb) => div()
                .size(px(24.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(ui::rgb(rgb & 0x00ff_ffff)),
                )
                .into_any_element(),
        };
        let add = match &route {
            DesktopRoute::Collection(id) if writable => {
                Some(super::collection_create::add_doc_button(
                    ("desktop.explorer.collection.add_doc", index),
                    ui::snap_id!("desktop.explorer.collection.add_doc.{id}"),
                    controls,
                    id,
                    palette,
                ))
            }
            _ => None,
        };
        content = content.child(
            div()
                .id(("desktop.explorer.group", index))
                .snapshot(
                    ui::snap_id!("desktop.explorer.group.{index}"),
                    Some("desktop.workbench"),
                )
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_h(px(40.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_overlay))
                .child(leading)
                .child(div().flex_1().truncate().child(title))
                .child(
                    div()
                        .text_color(palette.text_muted)
                        .child(count.to_string()),
                )
                .children(add)
                .on_click(controls.navigate(route, None)),
        );
    }
    content
}

pub(super) fn render_selection_bar(
    selected: Vec<String>,
    all_count: usize,
    order_ids: Vec<String>,
    controls: &Controls,
    palette: DesktopPalette,
    app: &App,
) -> Div {
    let all_selected = all_count > 0 && all_count == selected.len();
    let shown: BTreeSet<String> = if all_selected {
        BTreeSet::new()
    } else {
        order_ids.into_iter().collect()
    };
    let label = format!("{} selected", selected.len());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .snapshot("desktop.explorer.selected", Some("desktop.workbench"))
                .snapshot_text(label.clone())
                .child(label),
        )
        .child(
            button(
                "desktop.explorer.select_all",
                if all_selected { "Clear" } else { "Select all" },
                palette,
                true,
            )
            .snapshot("desktop.explorer.select_all", Some("desktop.workbench"))
            .on_click(controls.change(move |state, _| {
                state.selected = shown.clone();
            })),
        )
        .child(
            menu_button_elem(selected.is_empty(), palette).when(!selected.is_empty(), |btn| {
                controls.popup_button(btn, Menu::Tag, app)
            }),
        )
        .child(
            button(
                "desktop.explorer.trash",
                "Move to Trash",
                palette,
                !selected.is_empty(),
            )
            .snapshot("desktop.explorer.trash", Some("desktop.workbench"))
            .when(!selected.is_empty(), |btn| {
                btn.on_click(controls.trash(selected.clone()))
            }),
        )
}

fn menu_button_elem(empty: bool, palette: DesktopPalette) -> ui::Stateful<Div> {
    super::menu_button("desktop.explorer.add_tag", "Add tag", palette, !empty)
        .snapshot("desktop.explorer.add_tag", Some("desktop.workbench"))
}
