//! Root view of the embedded window: a bare page editor or the mobile product shell.
//!
//! [`EditorView`] resolves the page editor that owns text input at call time, so
//! `InputConnection`, selection handles, and selection actions reach the root editor, or the
//! shell's embedded editor while the shell shows a `Page` route.

use std::{cell::Cell, rc::Rc};

use affine_client::Scope;
use affine_mobile::host_sync_bridge::{DeepLink, HostSyncBridge};
use affine_mobile::{InMemoryPlatformAccessibility, MobileRoute, MobileSheet, MobileShellView};
use affine_store::AccountScope;
use anyhow::Context as _;
use playground::PlaygroundView;
use ui::{
    AnyWindowHandle, App, AppContext, Context, Entity, Window, WindowHandle, scheduler::Instant,
};

use super::shell_workspace::TokioStoreRuntime;

/// Root view type mounted in the embedded window.
#[derive(Clone, Copy)]
pub(crate) enum RuntimeRoot {
    Editor(WindowHandle<PlaygroundView>),
    Shell(WindowHandle<MobileShellView>),
}

impl RuntimeRoot {
    pub(crate) fn window(self) -> AnyWindowHandle {
        match self {
            Self::Editor(handle) => handle.into(),
            Self::Shell(handle) => handle.into(),
        }
    }

    pub(crate) fn shell(self) -> Option<WindowHandle<MobileShellView>> {
        match self {
            Self::Editor(_) => None,
            Self::Shell(handle) => Some(handle),
        }
    }

    /// The root editor, or the shell's embedded editor while the `Page` route shows
    /// without a sheet that captures input.
    pub(crate) fn editor(self, cx: &App) -> Option<Entity<PlaygroundView>> {
        match self {
            Self::Editor(handle) => handle.entity(cx).ok(),
            Self::Shell(handle) => {
                let shell = handle.read(cx).ok()?;
                if !matches!(shell.state.route, MobileRoute::Page(_))
                    || shell.state.active_sheet_captures_input()
                {
                    return None;
                }
                shell.page_editor().cloned()
            }
        }
    }
}

/// Handle to the page editor that owns text input, with the `WindowHandle` call shape.
#[derive(Clone, Copy)]
pub(crate) struct EditorView(pub(crate) RuntimeRoot);

impl EditorView {
    pub(crate) fn read_with<R>(
        self,
        cx: &App,
        read: impl FnOnce(&PlaygroundView, &App) -> R,
    ) -> anyhow::Result<R> {
        let entity = self.0.editor(cx).context("no page editor is shown")?;
        Ok(read(entity.read(cx), cx))
    }

    pub(crate) fn update<R>(
        self,
        cx: &mut App,
        update: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> anyhow::Result<R> {
        let entity = self.0.editor(cx).context("no page editor is shown")?;
        cx.update_window(self.0.window(), |_, window, cx| {
            entity.update(cx, |view, cx| update(view, window, cx))
        })
    }
}

/// Host-side state of a mounted shell.
pub(crate) struct ShellHost {
    pub(crate) a11y: InMemoryPlatformAccessibility,
    /// The owner of the shown workspace's SQLite store, once the host mounted its workspaces.
    pub(crate) sync: Option<HostSyncBridge>,
    /// The runtime of that store, for writes that run while the store is detached.
    pub(crate) runtime: Option<TokioStoreRuntime>,
    /// Unix epoch milliseconds and scheduler time of the mount.
    pub(crate) epoch: Option<(i64, Instant)>,
    /// The last workspace link that waits for the workspace list.
    pub(crate) pending_link: Option<PendingWorkspaceLink>,
    /// The vault or workspace list has new data to apply to a waiting link.
    pub(crate) catalog_changed: Rc<Cell<bool>>,
}

pub(crate) struct PendingWorkspaceLink {
    pub(crate) link: DeepLink,
    pub(crate) navigation: LinkNavigation,
    pub(crate) account: Option<(AccountScope, Option<u64>)>,
}

/// The place that a late link can leave, until the person navigates somewhere else.
pub(crate) struct LinkNavigation {
    scope: Scope,
    visit: Option<u64>,
    route: MobileRoute,
    sheet: MobileSheet,
}

impl LinkNavigation {
    pub(crate) fn of(shell: &MobileShellView) -> Self {
        let state = &shell.state;
        let workspace = state.active_workspace();
        Self {
            scope: workspace.scope.clone(),
            visit: workspace
                .history
                .current()
                .map(affine_client::NavEntry::visit_seq),
            route: state.route.clone(),
            sheet: state.active_sheet,
        }
    }

    pub(crate) fn is_current(&self, shell: &MobileShellView) -> bool {
        let state = &shell.state;
        let workspace = state.active_workspace();
        self.scope == workspace.scope
            && self.visit
                == workspace
                    .history
                    .current()
                    .map(affine_client::NavEntry::visit_seq)
            && self.route == state.route
            && self.sheet == state.active_sheet
    }
}
