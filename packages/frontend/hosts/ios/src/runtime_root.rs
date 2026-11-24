//! Root view of the embedded window: a bare page editor or the mobile product shell.
//!
//! [`EditorView`] resolves the page editor that owns text input at call time, so
//! `UITextInput`, document positions, and selection actions reach the root editor, or the
//! shell's embedded editor while the shell shows a `Page` route.

use affine_mobile::host_sync_bridge::HostSyncBridge;
use affine_mobile::{InMemoryPlatformAccessibility, MobileRoute, MobileShellView};
use anyhow::Context as _;
use playground::PlaygroundView;
use ui::{
    AnyWindowHandle, App, AppContext, Context, Entity, Window, WindowHandle, scheduler::Instant,
};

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
        if let Self::Shell(handle) = self {
            let shell = handle.read(cx).ok()?;
            if !matches!(shell.state.route, MobileRoute::Page(_))
                || shell.state.active_sheet_captures_input()
                || shell.page_editor().is_none()
            {
                return None;
            }
        }
        self.mounted_editor(cx)
    }

    /// The root editor, or the embedded editor of the shell also while it takes no input.
    pub(crate) fn mounted_editor(self, cx: &App) -> Option<Entity<PlaygroundView>> {
        match self {
            Self::Editor(handle) => handle.entity(cx).ok(),
            Self::Shell(handle) => handle.read(cx).ok()?.mounted_page_editor().cloned(),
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
    /// Unix epoch milliseconds and scheduler time of the mount.
    pub(crate) epoch: Option<(i64, Instant)>,
    pub(crate) local_catalog_mounted: bool,
    /// Workspace links that wait for the mount.
    pub(crate) pending_links: Vec<affine_mobile::host_sync_bridge::DeepLink>,
}
