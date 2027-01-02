//! Floating workbench corner widget slot and restricted shell navigation handle for
//! contributions.

use std::{cell::RefCell, rc::Rc};

use ui::{AnyElement, AnyView, App, Context, WeakEntity, div, prelude::*, px};

use super::{DocScope, LivePanes};
use crate::{
    DesktopShellView, DocInspectorTab,
    split_view::{DesktopRoute, DocViewMode},
    views_extra::TRASH_FOOTER_HEIGHT,
};

/// Read-only shell context passed to [`CornerWidget::visible`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CornerState<'a> {
    /// Active workspace scope (`doc_id` is empty).
    pub scope: &'a DocScope,
    /// Contributed right-sidebar tab currently shown for the active document, if any.
    pub active_sidebar_tab: Option<&'static str>,
    /// Contributed nav item shown in the active pane, if any.
    pub active_nav_item: Option<&'a str>,
    /// Contributed nav item shown in the trailing (rightmost visible) pane, if any.
    pub trailing_nav_item: Option<&'a str>,
}

/// A floating widget mounted at the bottom-right corner of the main workbench content area,
/// below shell modals and overlays. A public build registers none, leaving rendering unchanged.
#[derive(Clone)]
pub struct CornerWidget {
    /// Starts with [`super::CONTRIBUTED_ID_PREFIX`].
    pub id: &'static str,
    /// Whether the widget shows for the current shell corner context. `None` shows it for every
    /// workspace.
    pub visible: Option<Rc<dyn Fn(&CornerState<'_>, &App) -> bool>>,
    /// Runs while the shell renders, so it must not update the shell.
    pub build: Rc<dyn Fn(&DocScope, &mut App) -> AnyView>,
}

impl CornerWidget {
    pub(super) fn shows(&self, state: &CornerState<'_>, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(state, cx))
    }
}

/// Where a contribution opens a workbench route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellOpenMode {
    /// Navigate the active pane.
    CurrentPane,
    /// Open an app tab on Desktop or a browser tab for a document on Web Desktop.
    NewTab,
    /// Open a pane to the right or reuse the last pane when the split is full.
    SplitView,
    /// Open a document in the centered peek preview.
    CenterPeek,
}

/// Restricted shell navigation handle for contributions. Operations return `false` while the
/// shell renders, while a shell overlay is open, or when the target is unknown or hidden.
#[derive(Clone)]
pub struct ShellNavigation {
    shell: WeakEntity<DesktopShellView>,
    live: Rc<RefCell<LivePanes>>,
}

impl ShellNavigation {
    pub(super) fn new(shell: WeakEntity<DesktopShellView>, live: Rc<RefCell<LivePanes>>) -> Self {
        Self { shell, live }
    }

    fn ready(&self) -> Option<ui::Entity<DesktopShellView>> {
        if self.live.borrow().rendering.get() {
            return None;
        }
        self.shell.upgrade()
    }

    /// Expand the right sidebar on the active document pane and switch to contributed tab
    /// `tab_id`. Returns `false` with no side effects when a modal is open, the active pane does
    /// not show a document, or `tab_id` is not registered or not visible for that document.
    pub fn open_sidebar_tab(&self, tab_id: &'static str, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        let (canonical_id, scope, visible) = {
            let shell = entity.read(cx);
            if shell.has_open_shell_overlay() {
                return false;
            }
            let Some(doc_id) = shell.state.split.active().active_route().doc_id() else {
                return false;
            };
            let Some(tab) = shell.contributions.tab(tab_id) else {
                return false;
            };
            (tab.id, shell.doc_scope(doc_id), tab.visible.clone())
        };
        if !visible.as_ref().is_none_or(|f| f(&scope, cx)) {
            return false;
        }
        entity.update(cx, |shell, cx| {
            if shell.has_open_shell_overlay()
                || shell.contributions.tab(canonical_id).is_none()
                || shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .is_none_or(|doc_id| shell.doc_scope(doc_id) != scope)
            {
                return false;
            }
            shell.state.inspector_tab = Some(DocInspectorTab::Contributed(canonical_id));
            cx.notify();
            true
        })
    }

    /// Navigate the active workbench pane to the contributed sidebar nav item `item_id`,
    /// optionally closing the right sidebar. Returns `false` with no side effects when a modal is
    /// open or `item_id` is not registered or not visible for the active workspace.
    pub fn open_nav_item(&self, item_id: &str, close_sidebar: bool, cx: &mut App) -> bool {
        self.open_nav_item_in(item_id, ShellOpenMode::CurrentPane, close_sidebar, cx)
    }

    /// Open a sidebar nav item in `mode`. Close the right sidebar on success if requested.
    /// Returns `false` with no side effects for `CenterPeek`, and for `NewTab` on Web Desktop.
    pub fn open_nav_item_in(
        &self,
        item_id: &str,
        mode: ShellOpenMode,
        close_sidebar: bool,
        cx: &mut App,
    ) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        let (canonical_id, scope, visible) = {
            let shell = entity.read(cx);
            if shell.has_open_shell_overlay() {
                return false;
            }
            let Some(item) = shell.contributions.nav_item(item_id) else {
                return false;
            };
            (item.id, shell.doc_scope(""), item.visible.clone())
        };
        if !visible.as_ref().is_none_or(|f| f(&scope, cx)) {
            return false;
        }
        entity.update(cx, |shell, cx| {
            if shell.has_open_shell_overlay()
                || shell.doc_scope("") != scope
                || shell.contributions.nav_item(canonical_id).is_none()
            {
                return false;
            }
            let route = DesktopRoute::Contributed(canonical_id.to_owned());
            if !open_route_in(shell, route, mode, None, cx) {
                return false;
            }
            if close_sidebar {
                shell.state.inspector_tab = None;
            }
            cx.notify();
            true
        })
    }

    /// Open `doc_id` in the active workbench pane. Returns `false` with no side effects when a
    /// modal is open or `doc_id` does not exist in the active workspace.
    pub fn open_doc(&self, doc_id: &str, cx: &mut App) -> bool {
        self.open_doc_in(doc_id, ShellOpenMode::CurrentPane, cx)
    }

    /// Open a document from the active workspace in `mode`. Use the document's default view mode.
    pub fn open_doc_in(&self, doc_id: &str, mode: ShellOpenMode, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            if shell.has_open_shell_overlay() {
                return false;
            }
            let Some(doc_mode) = shell.state.openable_doc_mode(doc_id) else {
                return false;
            };
            let route = DesktopRoute::Doc(doc_id.to_owned());
            if !open_route_in(shell, route, mode, Some(doc_mode), cx) {
                return false;
            }
            cx.notify();
            true
        })
    }

    /// Show a neutral line toast in the shell. Returns `false` with no side effects while the
    /// shell renders, while drawing, or after the shell has been released.
    pub fn show_line_toast(&self, message: impl Into<ui::SharedString>, cx: &mut App) -> bool {
        if ui::draw_in_progress() {
            return false;
        }
        let Some(entity) = self.ready() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            shell.show_line_toast(message, cx);
            true
        })
    }
}

fn open_route_in(
    shell: &mut DesktopShellView,
    route: DesktopRoute,
    mode: ShellOpenMode,
    doc_mode: Option<DocViewMode>,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    match mode {
        ShellOpenMode::CurrentPane => {
            let state = &mut shell.state;
            let scope = state.current_scope();
            state.split.active_mut().navigate(scope, route, doc_mode);
            if !state.web_chrome {
                state.split.sync_app_tab();
            }
        }
        ShellOpenMode::NewTab if shell.state.web_chrome => {
            #[cfg(target_arch = "wasm32")]
            if route.doc_id().is_some() {
                return crate::open_mode::open_route(
                    shell,
                    &route,
                    crate::open_mode::OpenMode::NewTab,
                    cx,
                );
            }
            #[cfg(not(target_arch = "wasm32"))]
            let _ = cx;
            return false;
        }
        ShellOpenMode::NewTab => {
            shell
                .state
                .open_route_in_new_app_tab(route, doc_mode.unwrap_or(DocViewMode::Page));
        }
        ShellOpenMode::SplitView => {
            let state = &mut shell.state;
            let scope = state.current_scope();
            state
                .split
                .open_in_split(scope, route, doc_mode.unwrap_or(DocViewMode::Page));
        }
        ShellOpenMode::CenterPeek => {
            let DesktopRoute::Doc(id) = &route else {
                return false;
            };
            // Flush active pane edits into the store before the peek mounts its snapshot.
            shell.sync_editors(cx);
            shell.state.open_peek_view(id);
            return shell.state.peek_view.doc_id.as_deref() == Some(id.as_str());
        }
    }
    true
}

/// Mount the registered corner widget at the bottom-right of `desktop.workbench`, lifted above
/// the trash footer when the trailing visible pane displays a trashed document.
pub(crate) fn render_corner_widget(
    shell: &mut DesktopShellView,
    trailing_pane_idx: usize,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    shell.contributions.corner_widget.as_ref()?;
    let scope = shell.doc_scope("");
    let epoch = shell.scope_epoch(&scope);
    let active_sidebar_tab = match (
        shell.state.split.active().active_route().doc_id(),
        shell.state.inspector_tab,
    ) {
        (Some(doc_id), Some(DocInspectorTab::Contributed(id))) => {
            let doc_scope = shell.doc_scope(doc_id);
            shell
                .contributions
                .tab(id)
                .filter(|tab| {
                    tab.visible.as_ref().is_none_or(|f| {
                        shell.contributions.is_live_scope(&doc_scope) && f(&doc_scope, cx)
                    })
                })
                .map(|tab| tab.id)
        }
        _ => None,
    };
    let active_nav_item = shell
        .state
        .split
        .active()
        .active_route()
        .contributed_id()
        .map(str::to_owned);
    let trailing_nav_item = shell
        .state
        .split
        .panes
        .get(trailing_pane_idx)
        .and_then(|pane| pane.active_route().contributed_id())
        .map(str::to_owned);
    let trailing_trashed = shell
        .state
        .split
        .panes
        .get(trailing_pane_idx)
        .and_then(|pane| pane.active_route().doc_id())
        .is_some_and(|doc_id| {
            shell
                .state
                .store
                .get_doc(doc_id)
                .is_some_and(|doc| doc.meta.trashed)
        });
    let state = CornerState {
        scope: &scope,
        active_sidebar_tab,
        active_nav_item: active_nav_item.as_deref(),
        trailing_nav_item: trailing_nav_item.as_deref(),
    };
    let (id, view) = shell.contributions.corner_widget_view(&state, epoch, cx)?;
    let bottom = if trailing_trashed {
        24.0 + TRASH_FOOTER_HEIGHT
    } else {
        24.0
    };
    Some(
        div()
            .id(ui::SharedString::from(format!("corner-widget-{id}")))
            .absolute()
            .right(px(24.0))
            .bottom(px(bottom))
            .occlude()
            .snapshot(
                ui::snap_id!("desktop.corner_widget.{}", id),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .child(view)
            .into_any_element(),
    )
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use affine_store::directory::DocMode;
    use ui_tokens::{ThemeMode, icons};

    use super::*;
    use crate::{
        DesktopAppState,
        contributions::{SidebarNavItem, WindowContributions},
        editor_host::tests::open_test_shell,
    };

    const NAV_ID: &str = "contrib.workspace_panel";

    struct WorkspacePanel;

    impl Render for WorkspacePanel {
        fn render(&mut self, _: &mut ui::Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn register_navigation(shell: &mut DesktopShellView) -> ShellNavigation {
        let mut slots = WindowContributions { shell };
        slots.add_sidebar_nav_item(SidebarNavItem {
            id: NAV_ID,
            label: "Workspace Panel",
            label_in: None,
            icon: icons::INFORMATION,
            visible: None,
            build: Rc::new(|_, cx| cx.new(|_| WorkspacePanel).into()),
        });
        slots.navigation()
    }

    #[test]
    fn desktop_open_modes_place_routes_and_apply_sidebar_preference() {
        for (mode, tabs, panes, active_pane) in [
            (ShellOpenMode::CurrentPane, 1, 1, 0),
            (ShellOpenMode::NewTab, 2, 1, 0),
            (ShellOpenMode::SplitView, 1, 2, 1),
        ] {
            for open_doc in [true, false] {
                let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                let doc = state.store.create_doc("Board", DocMode::Edgeless, None, 10);
                state.navigate_active_pane(DesktopRoute::AllDocs);
                let (_, app, handle, _) = open_test_shell(state, 1280, 800);
                app.update(|cx| {
                    let nav = handle
                        .update(cx, |shell, _, _| {
                            shell.state.inspector_tab = Some(DocInspectorTab::Outline);
                            register_navigation(shell)
                        })
                        .unwrap();
                    let (expected_route, expected_sidebar) = if open_doc {
                        assert!(nav.open_doc_in(&doc, mode, cx), "{mode:?}");
                        (DesktopRoute::Doc(doc), Some(DocInspectorTab::Outline))
                    } else {
                        assert!(nav.open_nav_item_in(NAV_ID, mode, true, cx), "{mode:?}");
                        (DesktopRoute::Contributed(NAV_ID.into()), None)
                    };
                    handle
                        .update(cx, |shell, _, _| {
                            let split = &shell.state.split;
                            assert_eq!(split.panes[0].tabs.len(), tabs, "{mode:?}");
                            assert_eq!(split.panes.len(), panes, "{mode:?}");
                            assert_eq!(split.active_pane, active_pane, "{mode:?}");
                            assert_eq!(split.active().active_route(), &expected_route, "{mode:?}");
                            assert_eq!(shell.state.inspector_tab, expected_sidebar, "{mode:?}");
                            if open_doc {
                                assert_eq!(split.active().active_mode(), DocViewMode::Edgeless);
                            }
                            match mode {
                                ShellOpenMode::CurrentPane => {}
                                ShellOpenMode::NewTab => {
                                    assert_eq!(split.panes[0].tabs[0].route, DesktopRoute::AllDocs);
                                }
                                ShellOpenMode::SplitView => {
                                    assert_eq!(
                                        split.panes[0].active_route(),
                                        &DesktopRoute::AllDocs
                                    );
                                }
                                ShellOpenMode::CenterPeek => unreachable!(),
                            }
                        })
                        .unwrap();
                });
            }
        }
    }

    #[test]
    fn open_modes_refuse_navigation_during_render_or_an_overlay() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc = state.store.create_doc("Board", DocMode::Edgeless, None, 10);
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let assert_blocked = |nav: &ShellNavigation, cx: &mut App| {
            for mode in [
                ShellOpenMode::CurrentPane,
                ShellOpenMode::NewTab,
                ShellOpenMode::SplitView,
                ShellOpenMode::CenterPeek,
            ] {
                assert!(!nav.open_doc_in(&doc, mode, cx), "{mode:?}");
                assert!(!nav.open_nav_item_in(NAV_ID, mode, true, cx), "{mode:?}");
            }
        };
        app.update(|cx| {
            let nav = handle
                .update(cx, |shell, _, cx| {
                    let nav = register_navigation(shell);
                    let _rendering = shell.rendering_contributions();
                    assert_blocked(&nav, cx);
                    shell.state.quick_search.open = true;
                    nav
                })
                .unwrap();
            assert_blocked(&nav, cx);
            handle
                .update(cx, |shell, _, _| {
                    let split = &shell.state.split;
                    assert_eq!(split.panes.len(), 1);
                    assert_eq!(split.panes[0].tabs.len(), 1);
                    assert_eq!(split.active().active_route(), &DesktopRoute::AllDocs);
                })
                .unwrap();
        });
    }

    #[test]
    fn web_new_tab_keeps_the_current_pane_and_sidebar_for_a_nav_item() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc = state.store.create_doc("Notes", DocMode::Page, None, 10);
        state.open_doc_in_active_pane(&doc);
        state.web_chrome = true;
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            let nav = handle
                .update(cx, |shell, _, _| {
                    shell.state.inspector_tab = Some(DocInspectorTab::Outline);
                    register_navigation(shell)
                })
                .unwrap();
            assert!(!nav.open_nav_item_in(NAV_ID, ShellOpenMode::NewTab, true, cx));
            handle
                .update(cx, |shell, _, _| {
                    let split = &shell.state.split;
                    assert_eq!(split.panes[0].tabs.len(), 1);
                    assert_eq!(split.active().active_route(), &DesktopRoute::Doc(doc));
                    assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Outline));
                })
                .unwrap();
        });
    }

    #[test]
    fn show_line_toast_forwards_to_shell_and_ignores_render_or_released_shell() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            let nav = handle
                .update(cx, |shell, _, cx| {
                    let nav = register_navigation(shell);
                    let _rendering = shell.rendering_contributions();
                    assert!(!nav.show_line_toast("Blocked during render", cx));
                    nav
                })
                .unwrap();
            assert!(nav.show_line_toast("Saved", cx));
        });
        // A stale handle whose shell entity was never upgraded or has been dropped returns false.
        let stale = ShellNavigation::new(
            ui::WeakEntity::new_invalid(),
            Rc::new(RefCell::new(LivePanes::default())),
        );
        app.update(|cx| {
            assert!(!stale.show_line_toast("Ignored", cx));
        });
    }
}
