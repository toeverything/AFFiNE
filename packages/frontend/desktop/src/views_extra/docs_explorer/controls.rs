//! State and actions for `DocsExplorer`.

use std::{cell::RefCell, collections::BTreeSet, ops::Deref, rc::Rc};

use ui::{
    App, ClickEvent, Div, Entity, FocusHandle, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, px,
};

use super::{
    ExplorerOrderCache, TrashPrompt,
    cache::RevSet,
    display_menu::DisplayMenuState,
    new_tab::open_in_new_tab,
    popup_anchor::{MenuAnchor, TriggerBounds},
    text_field::TextField,
    update_tag,
};
use crate::{
    doc_store::{
        DesktopDocStore, DisplayPreference, ExplorerPrefsStore, ExplorerRouteScope,
        ExplorerViewMode, RouteExplorerState,
    },
    open_mode::{OpenMode, SPLIT_BREAKPOINT, doc_list_open_mode, is_middle_click, open_route},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Destination {
    #[default]
    Docs,
    Collections,
    Tags,
}

#[derive(Clone, PartialEq)]
pub(super) enum Menu {
    Row(SharedString),
    Display,
    Navigation { display: bool, create: bool },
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
    pub(super) navigation_list: super::overview::OverviewState,
    pub(super) selecting: bool,
    pub(super) selected: RevSet,
    pub(super) anchor: Option<String>,
    pub(super) collapsed_groups: RevSet,
    pub(super) popup: Option<Popup>,
    pub(super) active_trigger_bounds: TriggerBounds,
    pub(super) active_order: RefCell<Option<Rc<ExplorerOrderCache>>>,
    pub(super) tag_menu: RefCell<super::menu::TagMenuCache>,
    pub(super) tag_search_rev: u64,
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
    NewTab,
    Split,
    Duplicate,
    Favorite,
    Tag(String),
}

#[derive(Clone)]
pub(super) struct Controls(Rc<ControlsInner>);

pub(super) struct ControlsInner {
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
    pub(super) filters: Entity<super::all_docs_filters::AllDocsFilters>,
    pub(super) filter_menu: Entity<super::filters::FilterMenuState>,
}

impl Deref for Controls {
    type Target = ControlsInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Controls {
    pub(super) fn new(inner: ControlsInner) -> Self {
        Self(Rc::new(inner))
    }

    fn hydrate_prefs(prefs: &mut ExplorerPrefsStore, shell: &DesktopShellView, workspace_id: &str) {
        prefs.sync_workspace_prefs_with_local(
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

    pub(super) fn mutate_ws_prefs(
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
        self.clear_filters(app);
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
        let allowed = self.shell.update(app, |shell, _| {
            if shell.is_workspace_readonly() {
                return false;
            }
            if shell.state.store.pin_collection_in_db(col_id) {
                shell.flush_persistence();
            }
            true
        });
        if !allowed {
            return;
        }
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
            if shell.is_workspace_readonly() {
                return false;
            }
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
            if shell.is_workspace_readonly() {
                return None;
            }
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
            // The canvas fills the padding box, so add the border back to anchor at the outer edge.
            let mut button = button;
            let border = button.style().border_widths.clone();
            button.relative().child(
                ui::canvas(
                    move |rect, window, _| {
                        let width = |edge: Option<ui::AbsoluteLength>| {
                            edge.map_or(px(0.0), |edge| edge.to_pixels(window.rem_size()))
                        };
                        let rect = rect.extend(ui::Edges {
                            top: width(border.top),
                            right: width(border.right),
                            bottom: width(border.bottom),
                            left: width(border.left),
                        });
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
        let press = self.open_menu(menu.clone(), true);
        self.track_popup_button(button, &menu, app).on_click(press)
    }

    pub(super) fn open_menu(
        &self,
        menu: Menu,
        track: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let focus = if menu == Menu::AddPinnedCollection {
            self.pinned_menu_focus.clone()
        } else {
            self.focus.clone()
        };
        let state = self.state.clone();
        let display = matches!(menu, Menu::Display).then(|| self.display_menu.clone());
        move |event, window, app| {
            app.stop_propagation();
            window.focus(&focus, app);
            if let Some(display) = &display {
                display.update(app, |display, _| display.reset_on_open());
            }
            state.update(app, |state, cx| {
                state.open_popup(menu.clone(), event, track);
                cx.notify();
            });
        }
    }

    pub(super) fn navigate(
        &self,
        route: DesktopRoute,
        overview: Option<Destination>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        self.navigate_with(move || route.clone(), overview)
    }

    pub(super) fn navigate_with(
        &self,
        route: impl Fn() -> DesktopRoute + 'static,
        overview: Option<Destination>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            // The pinned collections row hides in a short window.
            if overview == Some(Destination::Docs)
                && super::compact_height(window)
                && this.location.route == DesktopRoute::AllDocs
                && this.update_ws_prefs(app, |prefs, ws, _| {
                    prefs.workspace_prefs(ws).active_pinned_collection.is_some()
                })
            {
                this.set_active_pinned(None, app);
            }
            this.shell.update(app, |shell, cx| {
                if let Some(index) = this.location.pane_index(shell) {
                    shell.state.split.focus_pane(index);
                    if let Some(destination) = overview {
                        this.overview.write(cx, destination);
                    }
                    this.state.update(cx, |state, cx| {
                        state.leave_selection();
                        state.popup = None;
                        state.navigation_list.reset();
                        cx.notify();
                    });
                    shell.state.navigate_active_pane(route());
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn doc_action<T: AsRef<str> + 'static, I: AsRef<[T]> + 'static>(
        &self,
        ids: I,
        action: DocAction,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<T, I> {
        let this = self.clone();
        move |_, _, app| {
            app.stop_propagation();
            this.run(ids.as_ref(), &action, app);
        }
    }

    pub(super) fn doc_one_action(
        &self,
        id: SharedString,
        action: DocAction,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        self.doc_action([id], action)
    }

    /// Gives `handler` the rows of `order` that are selected at the click, so a frame copies no
    /// selection.
    pub(super) fn with_selected<H: Fn(&ClickEvent, &mut Window, &mut App)>(
        &self,
        order: Rc<Vec<String>>,
        handler: impl Fn(&Self, Vec<String>) -> H + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |event, window, app| {
            let selected = &this.state.read(app).selected;
            let ids = order.iter().filter(|id| selected.contains(*id)).cloned();
            handler(&this, ids.collect())(event, window, app);
        }
    }

    pub(super) fn view_info(
        &self,
        id: SharedString,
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

    fn run(&self, ids: &[impl AsRef<str>], action: &DocAction, app: &mut App) {
        self.shell.update(app, |shell, cx| {
            let Some(index) = self.location.pane_index(shell) else {
                return;
            };
            shell.state.split.focus_pane(index);
            let mut completed = Vec::new();
            for id in ids {
                let id = id.as_ref();
                if shell
                    .state
                    .store
                    .get_doc(id)
                    .is_none_or(|doc| doc.meta.trashed)
                {
                    continue;
                }
                let can_create = shell.can_create_doc_in_workspace();
                let can_favorite = shell.can_favorite_doc(id);
                let can_edit = shell.can_edit_doc(id);
                let state = &mut shell.state;
                match action {
                    DocAction::NewTab => open_in_new_tab(shell, id),
                    DocAction::Split => state.open_doc_in_split(id),
                    DocAction::Duplicate => {
                        if can_create {
                            state.duplicate_header_doc(id);
                        }
                    }
                    DocAction::Favorite => {
                        if can_favorite {
                            state.store.toggle_favorite(id);
                        }
                    }
                    DocAction::Tag(tag) => {
                        if can_edit && update_tag(state, id, tag, true) {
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

    pub(super) fn trash<T: AsRef<str> + 'static, I: AsRef<[T]> + 'static>(
        &self,
        ids: I,
        from_selection: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<T, I> {
        let this = self.clone();
        move |_, window, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            TrashPrompt::open_for(
                &this.prompt,
                (
                    ids.as_ref()
                        .iter()
                        .map(|id| id.as_ref().to_owned())
                        .collect(),
                    from_selection,
                ),
                Some(this.focus.clone()),
                window,
                app,
            );
        }
    }

    pub(super) fn trash_one(
        &self,
        id: SharedString,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        self.trash([id], false)
    }

    /// Starts select mode focused on `self.focus` with only `id` selected.
    pub(super) fn start_selection(&self, id: &str, window: &mut Window, app: &mut App) {
        window.focus(&self.focus, app);
        self.state.update(app, |state, cx| {
            state.selecting = true;
            state.selected.clear();
            state.anchor = None;
            state.toggle(id);
            state.popup = None;
            cx.notify();
        });
    }

    /// Left and middle clicks share selection rules. Right clicks and long presses open the menu.
    pub(super) fn row_click(
        &self,
        id: SharedString,
        order: Rc<Vec<String>>,
        writable: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + Clone + 'static {
        let this = self.clone();
        move |event, window, app| {
            let middle = is_middle_click(event);
            let menu = match event {
                ClickEvent::Mouse(click) if click.down.button != click.up.button => return,
                ClickEvent::Mouse(click) => match click.down.button {
                    ui::MouseButton::Right => true,
                    ui::MouseButton::Left => false,
                    _ if middle => false,
                    _ => return,
                },
                ClickEvent::Touch(touch) => touch.long_press,
                ClickEvent::Keyboard(_) => false,
            };
            app.stop_propagation();
            if menu {
                window.focus(&this.focus, app);
                this.state.update(app, |state, cx| {
                    state.open_popup(Menu::Row(id.clone()), event, false);
                    cx.notify();
                });
                return;
            }
            let modifiers = event.modifiers();
            let selecting = this.state.read(app).selecting;
            if writable && (selecting || modifiers.shift) {
                this.shell.update(app, |shell, cx| {
                    if let Some(index) = this.location.pane_index(shell)
                        && shell.state.split.active_pane != index
                    {
                        shell.state.split.focus_pane(index);
                        cx.notify();
                    }
                });
                if !selecting {
                    this.start_selection(&id, window, app);
                } else {
                    window.focus(&this.focus, app);
                    this.state.update(app, |state, cx| {
                        if modifiers.shift {
                            state.select_range(&order, &id);
                        } else {
                            state.toggle(&id);
                        }
                        state.popup = None;
                        cx.notify();
                    });
                }
            } else {
                let web_chrome = this.shell.read(app).state.web_chrome;
                let mode = doc_list_open_mode(
                    modifiers,
                    if middle {
                        ui::MouseButton::Middle
                    } else {
                        ui::MouseButton::Left
                    },
                    window.viewport_size().width >= SPLIT_BREAKPOINT,
                    cfg!(target_family = "wasm") && web_chrome,
                );
                this.open_doc(&id, mode, window, app);
            }
        }
    }

    /// Opens a document of a row in `mode` from the pane of the list.
    fn open_doc(&self, id: &str, mode: OpenMode, window: &mut Window, app: &mut App) {
        self.shell.update(app, |shell, cx| {
            let Some(index) = self.location.pane_index(shell) else {
                return;
            };
            if shell
                .state
                .store
                .get_doc(id)
                .is_none_or(|doc| doc.meta.trashed)
            {
                return;
            }
            if mode != OpenMode::NewTab {
                shell.state.split.focus_pane(index);
                window.focus(&shell.peek_focus.active_pane_focus, cx);
            }
            open_route(shell, &DesktopRoute::Doc(id.to_owned()), mode, cx);
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use ui::{
        AppContext, Application, Bounds, Context, HeadlessPlatform, IntoElement, Render, Window,
        WindowBounds, WindowOptions, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::Controls;
    use crate::{
        DesktopAppState, DesktopRoute, register_desktop_fonts,
        views_extra::PaneLocation,
        workbench::{DesktopShellView, StoredWorkspaces},
    };

    struct ControlsProbe {
        shell: ui::Entity<DesktopShellView>,
        location: PaneLocation,
        same_rc: Rc<Cell<bool>>,
    }

    impl Render for ControlsProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let controls = Controls::keyed(self.shell.clone(), self.location.clone(), window, cx);
            let cloned = controls.clone();
            self.same_rc.set(Rc::ptr_eq(&controls.0, &cloned.0));
            ui::div()
        }
    }

    #[test]
    fn controls_clone_shares_rc_inner() {
        let (mut state, _) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            1_796_385_600_000,
        )
        .expect("open workspace");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell_window = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let (shell_entity, location) = app.update(|cx| {
            shell_window
                .update(cx, |view, _, cx| {
                    (cx.entity(), PaneLocation::read(view, 0).expect("pane 0"))
                })
                .expect("read shell")
        });
        let same_rc = Rc::new(Cell::new(false));
        let same_rc_probe = Rc::clone(&same_rc);
        let probe_shell = shell_entity.clone();
        app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(400.0), px(300.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|_| ControlsProbe {
                        shell: probe_shell,
                        location,
                        same_rc: same_rc_probe,
                    })
                },
            )
            .expect("probe window")
        });
        let probe_window = platform.windows().into_iter().nth(1).expect("probe window");
        probe_window.request_frame();
        assert!(same_rc.get());
    }

    #[test]
    fn readonly_workspace_blocks_collection_pin_unpin_create_and_tag_but_allows_viewer_favorite() {
        use std::sync::{Arc, Mutex};

        use affine_client::{auth::AccountAccess, remote::RemoteWorkspace};
        use affine_store::{AccountScope, CanonicalOrigin};

        use super::DocAction;
        use crate::{
            WorkspaceKind,
            doc_store::{PendingUpdates, SessionWriter},
        };

        let (mut state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            1_796_385_600_000,
        )
        .expect("open workspace");
        let ws_id = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &ws_id)
            .expect("workspace session");
        let (_, session) = sessions.swap_remove(index);
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &ws_id,
            session.clone(),
            editor_updates.clone(),
            1_796_385_600_000,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let doc_id = state.store.visible_docs()[0].id.clone();
        let tag_id = state
            .store
            .create_tag_with_color("ViewerTag", "#2574a9")
            .expect("create tag");
        if state.store.collections.is_empty() {
            assert!(state.store.create_collection("ViewerCol"));
        }
        let col_id = state.store.collections[0].id.clone();
        state.navigate_active_pane(DesktopRoute::AllDocs);

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell_window = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
            user_id: "viewer-user".into(),
        };
        let remote_id = "remote-ws-1".to_owned();
        let (shell_entity, location) = app.update(|cx| {
            shell_window
                .update(cx, |view, _, cx| {
                    view.cloud.active_scope = Some(scope.clone());
                    view.cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    view.cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .workspaces
                        .push(RemoteWorkspace {
                            id: remote_id.clone(),
                            name: "Team Cloud".into(),
                            read_only: true,
                        });
                    view.cloud
                        .mounted_keys
                        .insert((scope.clone(), remote_id.clone()), ws_id.clone());
                    view.cloud.binding = Some(crate::cloud::CloudBinding {
                        scope: scope.clone(),
                        remote_id: remote_id.clone(),
                        shell_id: ws_id.clone(),
                        session: session.clone(),
                        editor_updates: editor_updates.clone(),
                        doc_id: Some(doc_id.clone()),
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    (cx.entity(), PaneLocation::read(view, 0).expect("pane 0"))
                })
                .expect("read shell")
        });

        let captured: Rc<std::cell::RefCell<Option<Controls>>> = Rc::default();
        struct CaptureControls {
            shell: ui::Entity<DesktopShellView>,
            location: PaneLocation,
            out: Rc<std::cell::RefCell<Option<Controls>>>,
        }
        impl Render for CaptureControls {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                *self.out.borrow_mut() = Some(Controls::keyed(
                    self.shell.clone(),
                    self.location.clone(),
                    window,
                    cx,
                ));
                ui::div()
            }
        }
        let out = Rc::clone(&captured);
        let probe_shell = shell_entity.clone();
        app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(400.0), px(300.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|_| CaptureControls {
                        shell: probe_shell,
                        location,
                        out,
                    })
                },
            )
            .expect("capture window")
        });
        platform
            .windows()
            .into_iter()
            .nth(1)
            .expect("capture window")
            .request_frame();
        let controls = captured.borrow().clone().expect("captured controls");

        app.update(|cx| {
            let cols_before = shell_entity.read(cx).state.store.collections.len();
            let docs_before = shell_entity.read(cx).state.store.visible_docs().len();
            let pinned_before = shell_entity
                .read(cx)
                .state
                .store
                .pinned_collection_ids_from_db();
            let tags_before = shell_entity
                .read(cx)
                .state
                .store
                .get_doc(&doc_id)
                .unwrap()
                .meta
                .tags
                .clone();
            let fav_before = shell_entity
                .read(cx)
                .state
                .store
                .get_doc(&doc_id)
                .unwrap()
                .meta
                .is_favorite;

            // Cloud viewer: collection pin/unpin/create, doc tag, and duplicate are blocked.
            controls.pin_collection(&col_id, cx);
            controls.unpin_collection(&col_id, cx);
            controls.create_and_pin_collection(cx);
            controls.run(&[doc_id.as_str()], &DocAction::Tag(tag_id.clone()), cx);
            controls.run(&[doc_id.as_str()], &DocAction::Duplicate, cx);

            let shell = shell_entity.read(cx);
            assert_eq!(shell.state.store.collections.len(), cols_before);
            assert_eq!(shell.state.store.visible_docs().len(), docs_before);
            assert_eq!(
                shell.state.store.pinned_collection_ids_from_db(),
                pinned_before
            );
            assert_eq!(
                shell.state.store.get_doc(&doc_id).unwrap().meta.tags,
                tags_before
            );

            // Cloud viewer: personal favorite IS allowed.
            controls.run(&[doc_id.as_str()], &DocAction::Favorite, cx);
            let fav_after_viewer = shell_entity
                .read(cx)
                .state
                .store
                .get_doc(&doc_id)
                .unwrap()
                .meta
                .is_favorite;
            assert_ne!(fav_after_viewer, fav_before);

            // Write-fenced workspace: even personal favorite is blocked.
            shell_entity.update(cx, |view, _| {
                view.cloud
                    .set_workspace_write_fenced(scope.clone(), remote_id.clone(), true);
            });
            controls.run(&[doc_id.as_str()], &DocAction::Favorite, cx);
            let fav_after_fenced = shell_entity
                .read(cx)
                .state
                .store
                .get_doc(&doc_id)
                .unwrap()
                .meta
                .is_favorite;
            assert_eq!(fav_after_fenced, fav_after_viewer);
        });
    }
}
