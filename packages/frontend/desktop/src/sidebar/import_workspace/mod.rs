//! Workspace file import from the desktop workspace menu.

use std::{cell::Cell, future::Future, pin::Pin, rc::Rc};

use affine_i18n::Key;
use ui::{
    App, BorrowAppContext as _, Context, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_i18n::Locale;

use super::close_drawer;
use crate::{
    DesktopPalette, DesktopShellView, DesktopWorkspace, StoredDocs, workbench::StoredBlobs,
};

/// A local workspace that its host has stored and registered.
pub struct ImportedWorkspace {
    pub workspace: DesktopWorkspace,
    pub docs: StoredDocs,
    pub blobs: StoredBlobs,
    pub imported_at_ms: i64,
}

/// The user-facing error from a workspace file import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportWorkspaceError {
    InvalidPath,
    InvalidFile,
    Failed,
}

impl std::fmt::Display for ImportWorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.key().t(Locale::En))
    }
}

impl std::error::Error for ImportWorkspaceError {}

impl ImportWorkspaceError {
    fn key(self) -> Key {
        match self {
            Self::InvalidPath => Key::DesktopImportWorkspaceInvalidPath,
            Self::InvalidFile => Key::DesktopImportWorkspaceInvalidFile,
            Self::Failed => Key::DesktopImportWorkspaceFailed,
        }
    }
}

/// The result is empty if the user cancels the file prompt.
pub type ImportWorkspaceFuture =
    Pin<Box<dyn Future<Output = Result<Option<ImportedWorkspace>, ImportWorkspaceError>>>>;

/// A host that can select a workspace file and store it as a new local workspace.
pub trait ImportWorkspacePort {
    fn import_workspace(&self, prompt: &'static str, app: &App) -> ImportWorkspaceFuture;
}

struct ImportWorkspace {
    port: Rc<dyn ImportWorkspacePort>,
    busy: Rc<Cell<bool>>,
}

impl ui::Global for ImportWorkspace {}

struct BusyGuard(Rc<Cell<bool>>);

impl BusyGuard {
    fn acquire(busy: &Rc<Cell<bool>>) -> Option<Self> {
        (!busy.replace(true)).then(|| Self(Rc::clone(busy)))
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Set the workspace importer for the native desktop application's windows.
pub fn set_import_workspace_port(app: &mut App, port: Rc<dyn ImportWorkspacePort>) {
    if app.has_global::<ImportWorkspace>() {
        app.update_global::<ImportWorkspace, _>(|global, _| global.port = port);
    } else {
        app.set_global(ImportWorkspace {
            port,
            busy: Rc::default(),
        });
    }
}

pub(super) fn menu_row(
    locale: Locale,
    palette: DesktopPalette,
    cx: &super::ShellRenderCx<'_>,
) -> Option<Stateful<ui::Div>> {
    if !cx.has_global::<ImportWorkspace>() {
        return None;
    }
    let id = "desktop.sidebar.import_workspace";
    let label = Key::DesktopImportWorkspaceLabel.t(locale);
    Some(
        div()
            .id(id)
            .snapshot(
                ui::snap_id!("desktop.sidebar.import_workspace"),
                Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
            )
            .snapshot_text(label)
            .flex()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .h(px(36.0))
            .flex_shrink(0.0)
            .pl(px(11.0))
            .pr(px(16.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .child(
                svg()
                    .data(ui_tokens::icons::IMPORT.svg.as_bytes())
                    .size(px(24.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_secondary),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(ui_tokens::TYPOGRAPHY.font_sm_px))
                    .line_height(px(22.0))
                    .text_color(palette.text_secondary)
                    .child(label),
            )
            .on_click(cx.listener(|shell, _, window, cx| {
                close_drawer(&mut shell.state.sidebar, window);
                start_import(shell.state.locale(), cx);
                cx.notify();
            })),
    )
}

fn start_import(locale: Locale, cx: &mut Context<DesktopShellView>) {
    let import = cx.global::<ImportWorkspace>();
    let Some(guard) = BusyGuard::acquire(&import.busy) else {
        return;
    };
    let result = import
        .port
        .import_workspace(Key::DesktopImportWorkspaceLoad.t(locale), cx);
    cx.spawn(async move |shell, cx| {
        let result = result.await;
        drop(guard);
        let _ = shell.update(cx, |shell, cx| {
            let result = match result {
                Ok(Some(imported)) => open_imported(shell, imported, cx),
                Ok(None) => return,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                shell.show_line_toast(error.key().t(shell.state.locale()), cx);
            }
        });
    })
    .detach();
}

fn open_imported(
    shell: &mut DesktopShellView,
    imported: ImportedWorkspace,
    cx: &mut Context<DesktopShellView>,
) -> Result<(), ImportWorkspaceError> {
    let id = imported.workspace.id.clone();
    shell
        .append_local_workspace(
            imported.workspace,
            &imported.docs,
            &imported.blobs,
            imported.imported_at_ms,
            cx,
        )
        .map_err(|_| ImportWorkspaceError::Failed)?;
    let index = shell
        .state
        .store
        .workspaces
        .iter()
        .position(|workspace| workspace.id == id)
        .ok_or(ImportWorkspaceError::Failed)?;
    shell.select_local_workspace(index, false, cx);
    if shell.state.store.active_workspace().id != id {
        return Err(ImportWorkspaceError::Failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
