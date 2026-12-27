//! How a click opens a route: the modifier and middle button rules that the sidebar rows, the
//! sidebar entries, the document lists, the Tags and Collections overviews, and the Trash list
//! share (`inferOpenMode` of `0.27.5`).

use std::fmt::Write as _;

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

/// Percent-encodes one query component for Web Desktop URLs.
pub(crate) fn percent_encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Builds the Web Desktop URL that opens `route` in a browser tab, or `None` when the page link
/// query has no representation for `route`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn route_web_tab_url(workspace_id: &str, route: &DesktopRoute) -> Option<String> {
    let (key, id) = match route {
        DesktopRoute::Doc(id) => ("doc", id),
        DesktopRoute::Tag(id) => ("tag", id),
        DesktopRoute::Collection(id) => ("collection", id),
        _ => return None,
    };
    let workspace = percent_encode_component(workspace_id);
    let id = percent_encode_component(id);
    Some(format!("/desktop/?workspace={workspace}&{key}={id}"))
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

/// The document list follows `WorkbenchLink` and leaves new browser tabs to the browser.
pub(crate) fn doc_list_open_mode(
    modifiers: ui::Modifiers,
    button: MouseButton,
    split_allowed: bool,
    browser_tabs: bool,
) -> OpenMode {
    let browser_new_view = browser_tabs
        && modifiers.alt
        && (modifiers.platform || modifiers.control)
        && !modifiers.shift;
    match button {
        MouseButton::Middle => OpenMode::NewTab,
        MouseButton::Left if browser_new_view => OpenMode::NewTab,
        MouseButton::Left => {
            click_open_mode(modifiers, split_allowed, false).unwrap_or(OpenMode::ActiveView)
        }
        _ => OpenMode::ActiveView,
    }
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
                let Some(url) =
                    route_web_tab_url(&shell.state.store.active_workspace().id, &target)
                else {
                    // The page link has no form for the other views.
                    return open_route(shell, route, OpenMode::ActiveView, cx);
                };
                shell.save_local_workspaces();
                crate::wasm_entry::open_document_tab(&url, "_blank", "noopener");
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

#[cfg(test)]
mod tests {
    use ui::Modifiers;

    use super::*;

    #[test]
    fn click_open_mode_maps_modifiers_and_split_breakpoint() {
        let none = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let cmd_alt = Modifiers {
            platform: true,
            alt: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };

        for (modifiers, split_allowed, allow_peek, expected) in [
            (none, true, false, Some(OpenMode::ActiveView)),
            (cmd, true, false, Some(OpenMode::NewTab)),
            (ctrl, true, false, Some(OpenMode::NewTab)),
            (alt, true, false, Some(OpenMode::SplitView)),
            (alt, false, false, Some(OpenMode::ActiveView)),
            (cmd_alt, true, false, Some(OpenMode::SplitView)),
            (cmd_alt, false, false, Some(OpenMode::ActiveView)),
            (shift, true, true, Some(OpenMode::CenterPeek)),
            (shift, true, false, None),
            (cmd_shift, true, true, None),
            (alt_shift, true, true, None),
        ] {
            assert_eq!(
                click_open_mode(modifiers, split_allowed, allow_peek),
                expected,
                "{modifiers:?} split={split_allowed} peek={allow_peek}"
            );
        }
    }

    #[test]
    fn doc_list_command_alt_uses_a_browser_tab_and_a_native_split() {
        for modifiers in [
            Modifiers {
                platform: true,
                alt: true,
                ..Default::default()
            },
            Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
        ] {
            for (split_allowed, browser_tabs, expected) in [
                (true, true, OpenMode::NewTab),
                (false, true, OpenMode::NewTab),
                (true, false, OpenMode::SplitView),
                (false, false, OpenMode::ActiveView),
            ] {
                assert_eq!(
                    doc_list_open_mode(modifiers, MouseButton::Left, split_allowed, browser_tabs),
                    expected
                );
            }
        }
    }

    #[test]
    fn route_web_tab_url_encodes_supported_routes_and_skips_others() {
        for (route, expected) in [
            (
                DesktopRoute::Doc("doc/1".into()),
                Some("/desktop/?workspace=ws%201&doc=doc%2F1"),
            ),
            (
                DesktopRoute::Tag("tag:a".into()),
                Some("/desktop/?workspace=ws%201&tag=tag%3Aa"),
            ),
            (
                DesktopRoute::Collection("col+1".into()),
                Some("/desktop/?workspace=ws%201&collection=col%2B1"),
            ),
            (DesktopRoute::AllDocs, None),
            (DesktopRoute::Trash, None),
            (DesktopRoute::Journals, None),
        ] {
            assert_eq!(
                route_web_tab_url("ws 1", &route).as_deref(),
                expected,
                "{route:?}"
            );
        }
    }
}
