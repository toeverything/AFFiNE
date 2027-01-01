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
    pub(super) fn is_enabled(
        self,
        shell: &DesktopShellView,
        target: &DocTarget,
        is_hydrated: bool,
    ) -> bool {
        match self {
            Self::Favorite => shell.can_favorite_doc(&target.doc),
            Self::Duplicate => {
                shell.can_create_doc_in_workspace()
                    && shell
                        .state
                        .store
                        .get_doc(&target.doc)
                        .is_some_and(|entry| !entry.meta.trashed)
                    && is_hydrated
            }
            Self::Import => shell.can_create_doc_in_workspace(),
            Self::Rename => !shell.is_pane_readonly(target.pane, target.tab, &target.doc),
            Self::SwitchMode(..) | Self::Trash => shell.can_edit_doc(&target.doc),
            Self::Share => !shell.workspace_sharing_disabled(),
            Self::NewTab
            | Self::Outline
            | Self::Frames
            | Self::ToggleLock
            | Self::Info
            | Self::Split
            | Self::Export
            | Self::History => true,
        }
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
    let is_hydrated = shell
        .state
        .store
        .get_doc(&target.doc)
        .is_some_and(|entry| entry.is_hydrated());
    if !action.is_enabled(shell, target, is_hydrated) {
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

#[cfg(test)]
mod tests {
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{DesktopAppState, DesktopRoute, ThemeMode};

    #[test]
    fn pane_lock_blocks_rename_but_allows_switch_mode_and_trash() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    DesktopShellView::new(
                        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09"),
                        cx,
                    )
                })
            })
            .expect("desktop window")
        });
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let pane = shell.state.split.active();
                    let pane_id = pane.id;
                    let tab_id = pane.active_tab().id;
                    let DesktopRoute::Doc(doc_id) = pane.active_route().clone() else {
                        panic!("expected showcase to open on a doc route");
                    };
                    let target = DocTarget {
                        workspace: shell.state.store.active_workspace().id.clone(),
                        pane: pane_id,
                        tab: tab_id,
                        doc: doc_id.clone(),
                    };

                    assert!(shell.toggle_pane_lock(pane_id, tab_id, &doc_id));
                    assert!(!MenuAction::Rename.is_enabled(shell, &target, true));
                    assert!(
                        MenuAction::SwitchMode(DocMode::Edgeless, DocViewMode::Edgeless)
                            .is_enabled(shell, &target, true)
                    );
                    assert!(MenuAction::Trash.is_enabled(shell, &target, true));
                    assert!(
                        crate::workbench::topbar::menu::trash_confirm::can_trash_target(
                            shell, &target
                        )
                    );

                    assert!(shell.state.trash_doc(&doc_id));
                    assert!(
                        !MenuAction::SwitchMode(DocMode::Edgeless, DocViewMode::Edgeless)
                            .is_enabled(shell, &target, true)
                    );
                    assert!(!MenuAction::Trash.is_enabled(shell, &target, true));
                    assert!(
                        !crate::workbench::topbar::menu::trash_confirm::can_trash_target(
                            shell, &target
                        )
                    );
                })
                .unwrap();
        });
    }
}
