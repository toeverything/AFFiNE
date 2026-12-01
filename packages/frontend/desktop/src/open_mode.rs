//! How a click opens a route: the modifier and middle button rules that the sidebar rows, the
//! sidebar entries, and the document lists share (`inferOpenMode` of `0.27.5`).

use ui::{ClickEvent, Context, MouseButton, px};

use crate::{
    sidebar::close_drawer,
    split_view::{DesktopRoute, DocViewMode},
    workbench::DesktopShellView,
};

/// The narrowest window that opens a split view from a click.
pub(crate) const SPLIT_BREAKPOINT: ui::Pixels = px(640.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenMode {
    ActiveView,
    NewTab,
    SplitView,
    CenterPeek,
}

/// The target of a primary click. `Alt`, also with `Cmd/Ctrl`, opens a split view when
/// `split_allowed` and the active view otherwise. `Cmd/Ctrl` opens a background tab, `Shift`
/// opens the center peek when `allow_peek`, and no modifier opens the active view. The other
/// combinations open nothing.
pub(crate) fn click_open_mode(
    modifiers: ui::Modifiers,
    split_allowed: bool,
    allow_peek: bool,
) -> Option<OpenMode> {
    if modifiers.alt && !modifiers.shift {
        Some(if split_allowed {
            OpenMode::SplitView
        } else {
            OpenMode::ActiveView
        })
    } else if (modifiers.platform || modifiers.control) && !modifiers.shift {
        Some(OpenMode::NewTab)
    } else if allow_peek
        && modifiers.shift
        && !modifiers.alt
        && !modifiers.platform
        && !modifiers.control
    {
        Some(OpenMode::CenterPeek)
    } else if !modifiers.shift && !modifiers.alt && !modifiers.platform && !modifiers.control {
        Some(OpenMode::ActiveView)
    } else {
        None
    }
}

/// The target of a primary click on a link (`WorkbenchLink`): `click_open_mode` without the
/// center peek, and the active view for the other combinations.
pub(crate) fn link_open_mode(event: &ClickEvent, window: &ui::Window) -> OpenMode {
    let split_allowed = window.viewport_size().width >= SPLIT_BREAKPOINT;
    click_open_mode(event.modifiers(), split_allowed, false).unwrap_or(OpenMode::ActiveView)
}

/// Whether a secondary click pressed and released the middle button, which opens a new tab.
pub(crate) fn is_middle_click(event: &ClickEvent) -> bool {
    matches!(
        event,
        ClickEvent::Mouse(click)
            if click.down.button == MouseButton::Middle && click.up.button == MouseButton::Middle
    )
}

/// Opens `route` in `mode`. Returns `false` and changes nothing when `mode` cannot open
/// `route`.
pub(crate) fn open_route(
    shell: &mut DesktopShellView,
    route: &DesktopRoute,
    mode: OpenMode,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    shell.sync_editors(cx);
    // A tab or a split view opens `Journals` on the journal of today, as the active view does.
    let target = match route {
        DesktopRoute::Journals if mode != OpenMode::ActiveView => {
            let today = shell.state.today_date.clone();
            shell
                .state
                .journal_doc_id(&today)
                .map_or(DesktopRoute::Journals, |id| {
                    DesktopRoute::Doc(id.to_owned())
                })
        }
        route => route.clone(),
    };
    match mode {
        OpenMode::CenterPeek => {
            let DesktopRoute::Doc(id) = &target else {
                return false;
            };
            shell.state.open_peek_view_with_mode(id, None);
        }
        OpenMode::NewTab => {
            if matches!(target, DesktopRoute::Contributed(_)) {
                return false;
            }
            // Web Desktop hides the app tab bar and leaves tabs to the browser.
            #[cfg(target_arch = "wasm32")]
            if shell.state.web_chrome {
                let Some((key, id)) = (match &target {
                    DesktopRoute::Doc(id) => Some(("doc", id)),
                    DesktopRoute::Tag(id) => Some(("tag", id)),
                    DesktopRoute::Collection(id) => Some(("collection", id)),
                    _ => None,
                }) else {
                    // The page link has no form for the other views.
                    return open_route(shell, route, OpenMode::ActiveView, cx);
                };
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
                return true;
            }
            if let DesktopRoute::Doc(id) = &target {
                shell.state.open_header_doc_in_background_tab(id);
            } else {
                let scope = shell.state.current_scope();
                shell.state.split.panes[0].push_background_tab(scope, target, DocViewMode::Page);
                shell.state.split.sync_app_tab();
            }
            shell.save_local_workspaces();
        }
        OpenMode::SplitView => match target {
            DesktopRoute::Doc(id) => shell.state.open_doc_in_split(&id),
            DesktopRoute::Contributed(_) => return false,
            target => {
                let scope = shell.state.current_scope();
                shell
                    .state
                    .split
                    .open_in_split(scope, target, DocViewMode::Page);
            }
        },
        OpenMode::ActiveView => match target {
            DesktopRoute::Doc(id) => shell.state.open_doc_in_active_pane(&id),
            target => {
                shell.state.navigate_active_pane(target);
                if !shell.state.web_chrome {
                    shell.state.split.sync_app_tab();
                }
            }
        },
    }
    true
}

/// Opens `route` in `mode` from the sidebar, and closes the sidebar drawer when it opens.
pub(crate) fn open_sidebar_route(
    shell: &mut DesktopShellView,
    route: &DesktopRoute,
    mode: OpenMode,
    window: &mut ui::Window,
    cx: &mut Context<DesktopShellView>,
) {
    if !open_route(shell, route, mode, cx) {
        return;
    }
    close_drawer(&mut shell.state.sidebar, window);
    cx.notify();
}
