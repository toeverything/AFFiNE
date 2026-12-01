//! How a click on a sidebar row opens its route.

use ui::Context;

use crate::{
    sidebar::close_drawer,
    split_view::{DesktopRoute, DocViewMode},
    workbench::DesktopShellView,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowOpenMode {
    ActiveView,
    NewTab,
    SplitView,
    CenterPeek,
}

pub(super) fn click_open_mode(
    modifiers: ui::Modifiers,
    split_allowed: bool,
    allow_peek: bool,
) -> Option<RowOpenMode> {
    if modifiers.alt && !modifiers.shift {
        Some(if split_allowed {
            RowOpenMode::SplitView
        } else {
            RowOpenMode::ActiveView
        })
    } else if (modifiers.platform || modifiers.control) && !modifiers.shift {
        Some(RowOpenMode::NewTab)
    } else if allow_peek
        && modifiers.shift
        && !modifiers.alt
        && !modifiers.platform
        && !modifiers.control
    {
        Some(RowOpenMode::CenterPeek)
    } else if !modifiers.shift && !modifiers.alt && !modifiers.platform && !modifiers.control {
        Some(RowOpenMode::ActiveView)
    } else {
        None
    }
}

pub(super) fn open_sidebar_route(
    shell: &mut DesktopShellView,
    route: &DesktopRoute,
    mode: RowOpenMode,
    window: &mut ui::Window,
    cx: &mut Context<DesktopShellView>,
) {
    shell.sync_editors(cx);
    match mode {
        RowOpenMode::CenterPeek => {
            if let DesktopRoute::Doc(id) = route {
                shell.state.open_peek_view_with_mode(id, None);
            }
        }
        RowOpenMode::NewTab => {
            #[cfg(target_arch = "wasm32")]
            if shell.state.web_chrome
                && let Some((key, id)) = match route {
                    DesktopRoute::Doc(id) => Some(("doc", id)),
                    DesktopRoute::Tag(id) => Some(("tag", id)),
                    DesktopRoute::Collection(id) => Some(("collection", id)),
                    _ => None,
                }
            {
                let workspace = String::from(js_sys::encode_uri_component(
                    &shell.state.store.active_workspace().id,
                ));
                let id = String::from(js_sys::encode_uri_component(id));
                shell.save_local_workspaces();
                crate::wasm_entry::open_document_tab(
                    &format!("/desktop/?workspace={workspace}&{key}={id}"),
                    "_blank",
                    "noopener",
                );
                close_drawer(&mut shell.state.sidebar, window);
                return;
            }
            match route {
                DesktopRoute::Doc(id) => shell.state.open_header_doc_in_background_tab(id),
                DesktopRoute::Tag(_) | DesktopRoute::Collection(_) => {
                    let scope = shell.state.current_scope();
                    shell.state.split.panes[0].push_background_tab(
                        scope,
                        route.clone(),
                        DocViewMode::Page,
                    );
                    shell.state.split.sync_app_tab();
                }
                _ => return,
            }
            shell.save_local_workspaces();
        }
        RowOpenMode::SplitView => match route {
            DesktopRoute::Doc(id) => shell.state.open_doc_in_split(id),
            DesktopRoute::Tag(_) | DesktopRoute::Collection(_) => {
                let scope = shell.state.current_scope();
                shell
                    .state
                    .split
                    .open_in_split(scope, route.clone(), DocViewMode::Page);
            }
            _ => return,
        },
        RowOpenMode::ActiveView => match route {
            DesktopRoute::Doc(id) => shell.state.open_doc_in_active_pane(id),
            _ => {
                shell.state.navigate_active_pane(route.clone());
                if !shell.state.web_chrome {
                    shell.state.split.sync_app_tab();
                }
            }
        },
    }
    close_drawer(&mut shell.state.sidebar, window);
    cx.notify();
}
