//! The actions of the `More` menu of the document header.

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

use super::*;

#[derive(Clone, Copy)]
pub(super) enum MenuAction {
    Rename,
    SwitchMode(DocMode, DocViewMode),
    NewTab,
    Outline,
    Frames,
    Favorite,
    ToggleLock,
    Info,
    Split,
    Duplicate,
    Import,
    Export,
    History,
    Trash,
    Share,
}

impl MenuAction {
    pub(super) fn edits_doc(self) -> bool {
        matches!(
            self,
            Self::Rename
                | Self::SwitchMode(..)
                | Self::Favorite
                | Self::Duplicate
                | Self::Import
                | Self::Trash
        )
    }

    pub(super) fn edits_locked_pane(self) -> bool {
        matches!(self, Self::Rename | Self::SwitchMode(..) | Self::Trash)
    }
}

pub(super) fn run_menu_action(
    action: MenuAction,
    target: &DocTarget,
    shell: &mut DesktopShellView,
    palette: DesktopPalette,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if !target.activate(shell) || !shell.state.is_openable_doc(&target.doc) {
        shell.close_header_overlay(window, cx);
        return;
    }
    if (!shell.can_edit_doc(&target.doc) && action.edits_doc())
        || (action.edits_locked_pane()
            && shell.is_pane_readonly(target.pane, target.tab, &target.doc))
    {
        return;
    }
    match action {
        MenuAction::Rename => {
            if let Some(entry) = shell.state.store.get_doc(&target.doc) {
                shell.begin_title_edit(
                    target.clone(),
                    entry.meta.title.clone(),
                    palette,
                    window,
                    cx,
                );
            }
            return;
        }
        MenuAction::SwitchMode(mode, view_mode) => {
            shell.sync_editors(cx);
            if shell.state.store.set_doc_default_mode(&target.doc, mode) {
                shell.state.split.active_mut().set_mode(view_mode);
                shell.flush_persistence();
                shell.notify_default_mode_changed(mode, cx);
            }
        }
        MenuAction::NewTab => {
            shell.sync_editors(cx);
            #[cfg(target_arch = "wasm32")]
            if shell.state.web_chrome {
                shell.save_local_workspaces();
                crate::wasm_entry::open_document_tab(
                    &doc_link::build_share_doc_url(
                        doc_link::ShareUrlBase::Web(""),
                        target,
                        None,
                        None,
                    ),
                    "_blank",
                    "noopener",
                );
                shell.close_header_overlay(window, cx);
                return;
            }
            shell.state.open_header_doc_in_new_tab(&target.doc);
        }
        MenuAction::Import => {
            shell.show_doc_import(window, cx);
            return;
        }
        MenuAction::Export => return,
        MenuAction::Outline => {
            shell.state.inspector_tab = Some(DocInspectorTab::Outline);
        }
        MenuAction::Frames => {
            shell.state.inspector_tab = Some(DocInspectorTab::Frame);
        }
        MenuAction::Trash => {
            shell.show_header_overlay(HeaderOverlay::trash(target.clone(), cx), window, cx);
            return;
        }
        MenuAction::Info => {
            shell.show_header_overlay(HeaderOverlay::info(target.clone()), window, cx);
            return;
        }
        MenuAction::Share => {
            shell.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
            return;
        }
        MenuAction::History => {
            // A local workspace keeps no versions, so it asks to enable sync.
            if shell.state.store.can_enable_cloud() {
                let tips = HeaderOverlay::history_tips(target.clone(), cx);
                shell.show_header_overlay(tips, window, cx);
            } else {
                shell.close_header_overlay(window, cx);
                if shell.state.store.active_workspace().kind == WorkspaceKind::Cloud {
                    shell.open_doc_history(&target.doc, cx);
                }
            }
            return;
        }
        MenuAction::Favorite => {
            shell.toggle_favorite_with_toast(&FavoriteRef::new(FavoriteKind::Doc, &target.doc), cx);
        }
        MenuAction::ToggleLock => {
            shell.toggle_pane_lock(target.pane, target.tab, &target.doc);
        }
        MenuAction::Split if f32::from(window.viewport_size().width) >= SPLIT_BREAKPOINT => {
            shell.sync_editors(cx);
            let mode = shell.state.split.active().active_mode();
            shell
                .state
                .open_doc_in_split_with_mode(target.doc.clone(), mode);
        }
        MenuAction::Duplicate => {
            shell.sync_editors(cx);
            if let Some(copy) = shell.state.duplicate_header_doc(&target.doc) {
                shell.state.open_doc_in_active_pane(&copy);
            }
        }
        MenuAction::Split => {}
    }
    shell.close_header_overlay(window, cx);
}
