//! Floating workbench corner widget slot and restricted shell navigation handle for
//! contributions.

use std::{cell::RefCell, rc::Rc};

use ui::{AnyElement, AnyView, App, Context, WeakEntity, div, prelude::*, px};

use super::{DocScope, LivePanes};
use crate::{
    DesktopShellView, DocInspectorTab, split_view::DesktopRoute, views_extra::TRASH_FOOTER_HEIGHT,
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

/// Restricted shell navigation handle for contributions. Every operation targets the active
/// workbench pane and safely no-ops (returning `false`) while the shell renders, while a shell
/// modal is open, or when the target ID is unknown or not visible.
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
            shell
                .state
                .navigate_active_pane(DesktopRoute::Contributed(canonical_id.to_owned()));
            if !shell.state.web_chrome {
                shell.state.split.sync_app_tab();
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
        let Some(entity) = self.ready() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            if shell.has_open_shell_overlay() || shell.state.openable_doc_mode(doc_id).is_none() {
                return false;
            }
            shell.state.open_doc_in_active_pane(doc_id);
            cx.notify();
            true
        })
    }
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
                .filter(|tab| tab.visible.as_ref().is_none_or(|f| f(&doc_scope, cx)))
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
    let trailing_pane = shell.state.split.panes.get(trailing_pane_idx);
    let trailing_nav_item = trailing_pane
        .and_then(|pane| pane.active_route().contributed_id())
        .map(str::to_owned);
    let trailing_trashed = trailing_pane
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
