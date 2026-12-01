use std::path::PathBuf;

use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use crate::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};

#[cfg(test)]
mod cloud_reader {
    use super::*;
    #[test]
    fn cloud_reader_cannot_save_all_docs_filters() {
        use std::sync::{Arc, Mutex};

        use affine_client::{AccountAccess, remote::RemoteWorkspace};
        use affine_store::AccountScope;

        use crate::{
            WorkspaceKind,
            cloud::CloudBinding,
            doc_store::{PendingUpdates, SessionWriter},
            workbench::StoredWorkspaces,
        };

        const SAVE: &str = "desktop.explorer.filters.save";
        const TIME: i64 = 1_796_385_600_000;
        let (mut state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            TIME,
        )
        .expect("open workspace");
        let workspace = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("active session");
        let (_, mut session) = sessions.swap_remove(index);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            editor_updates.clone(),
            TIME,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "reader".into(),
        };
        let shell = ExplorerShell::open(1280, 800, state);
        shell.update(|view, _, cx| {
            view.cloud.active_scope = Some(scope.clone());
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .workspaces
                .push(RemoteWorkspace {
                    id: "remote-ws".into(),
                    name: "Team Cloud".into(),
                    read_only: true,
                });
            view.cloud.binding = Some(CloudBinding {
                scope,
                remote_id: "remote-ws".into(),
                shell_id: workspace,
                session: session.clone(),
                editor_updates,
                doc_id: None,
                collaborators: Vec::new(),
                #[cfg(target_arch = "wasm32")]
                web_root_revision: None,
                #[cfg(target_arch = "wasm32")]
                web_doc_revisions: Default::default(),
            });
            assert!(view.is_cloud_workspace_readonly());
            assert!(!view.state.store.is_readonly_sqlite());
            cx.notify();
        });
        shell.window.request_frame();
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        shell.key("escape");
        assert!(shell.contains(SAVE));
        shell.click(SAVE);
        assert!(!shell.contains("desktop.explorer.save_filters.confirm"));
        assert!(
            session
                .lock()
                .expect("lock session")
                .drain_persist_updates()
                .is_empty()
        );
    }

    #[test]
    fn readonly_cloud_all_docs_list_hides_drag_handle() {
        use std::sync::{Arc, Mutex};

        use affine_client::{AccountAccess, remote::RemoteWorkspace};
        use affine_store::{AccountScope, directory::DocMode};

        use crate::{
            WorkspaceKind,
            cloud::CloudBinding,
            doc_store::{PendingUpdates, SessionWriter},
            workbench::StoredWorkspaces,
        };

        const TIME: i64 = 1_796_385_600_000;
        let (mut state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            TIME,
        )
        .expect("open workspace");
        let doc_id = state
            .store
            .create_doc("Readonly Note", DocMode::Page, None, TIME);
        let workspace = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("active session");
        let (_, mut session) = sessions.swap_remove(index);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            editor_updates.clone(),
            TIME,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let scope = AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "reader".into(),
        };
        let shell = ExplorerShell::open(1280, 800, state);
        shell.update(|view, _, cx| {
            view.cloud.active_scope = Some(scope.clone());
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .workspaces
                .push(RemoteWorkspace {
                    id: "remote-ws".into(),
                    name: "Team Cloud".into(),
                    read_only: true,
                });
            view.cloud.binding = Some(CloudBinding {
                scope,
                remote_id: "remote-ws".into(),
                shell_id: workspace,
                session,
                editor_updates,
                doc_id: None,
                collaborators: Vec::new(),
                #[cfg(target_arch = "wasm32")]
                web_root_revision: None,
                #[cfg(target_arch = "wasm32")]
                web_doc_revisions: Default::default(),
            });
            assert!(view.is_cloud_workspace_readonly());
            cx.notify();
        });
        shell.window.request_frame();
        assert!(shell.contains(&format!("desktop.list.doc.{doc_id}")));
        assert!(!shell.contains(&format!("desktop.explorer.drag_handle.{doc_id}")));
    }
}

pub(super) struct ExplorerShell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
    pub(super) platform: std::rc::Rc<HeadlessPlatform>,
}

impl ExplorerShell {
    pub(super) fn open(width: u32, height: u32, mut state: DesktopAppState) -> Self {
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        Self {
            app,
            handle,
            window,
            platform,
        }
    }

    pub(super) fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    pub(super) fn bounds(&self, id: &str) -> ui::SnapshotRect {
        self.update(|_, window, _| {
            let snap = window.frame_snapshot();
            snap.elements
                .get(id)
                .map(|entry| entry.bounds)
                .unwrap_or_else(|| {
                    let keys: Vec<&str> = snap
                        .elements
                        .keys()
                        .filter(|k| k.contains("explorer"))
                        .map(String::as_str)
                        .collect();
                    panic!("missing snapshot element `{id}`; explorer keys={keys:?}")
                })
        })
    }

    pub(super) fn click(&self, id: &str) {
        let b = self.bounds(id);
        self.click_at(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
    }

    pub(super) fn shift_click(&self, id: &str) {
        let b = self.bounds(id);
        let center = point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
        self.click_at_modified(center, Modifiers::shift());
    }

    fn click_at(&self, pos: Point<ui::Pixels>) {
        self.click_at_modified(pos, Modifiers::default());
    }

    fn click_at_modified(&self, pos: Point<ui::Pixels>, modifiers: Modifiers) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                modifiers,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers,
                click_count: 1,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    pub(super) fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("valid key"), cx);
                })
                .expect("desktop window");
        });
        self.window.request_frame();
    }

    pub(super) fn scroll(&self, pos: Point<ui::Pixels>, delta_y: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: pos,
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        self.window.request_frame();
    }
}

#[cfg(test)]
mod input_and_narrow_header {
    use super::*;

    fn click_at_with_button(
        shell: &ExplorerShell,
        pos: Point<ui::Pixels>,
        button: MouseButton,
        modifiers: Modifiers,
    ) {
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                modifiers,
                ..Default::default()
            }));
        shell
            .window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: pos,
                modifiers,
                click_count: 1,
                ..Default::default()
            }));
        shell
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: pos,
                modifiers,
                click_count: 1,
            }));
        shell.window.request_frame();
    }

    #[test]
    fn document_row_clicks_select_before_opening_a_background_tab() {
        let shell = ExplorerShell::open(
            1280,
            900,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28"),
        );
        let route = |shell: &ExplorerShell| {
            shell.update(|view, _, _| {
                (
                    view.state.split.active().active_route().clone(),
                    view.state.split.panes[0].tabs.len(),
                )
            })
        };
        let click_row = |id, button, modifiers| {
            let bounds = shell.bounds(id);
            click_at_with_button(
                &shell,
                point(px(bounds.x + bounds.width / 2.0), px(bounds.center_y())),
                button,
                modifiers,
            );
        };
        let initial = route(&shell);
        let first = "desktop.list.doc.doc-arch";
        let second = "desktop.list.doc.doc-sync";
        let first_checked = "desktop.explorer.selected.doc-arch";
        let second_checked = "desktop.explorer.selected.doc-sync";
        assert!(!shell.contains("desktop.explorer.selection.toolbar"));
        shell.shift_click(first);
        assert!(shell.contains(first_checked));
        assert!(shell.contains("desktop.explorer.selection.toolbar"));

        for (button, modifiers) in [
            (MouseButton::Middle, Modifiers::default()),
            (
                MouseButton::Left,
                Modifiers {
                    platform: true,
                    alt: true,
                    ..Default::default()
                },
            ),
        ] {
            click_row(second, button, modifiers);
            assert!(shell.contains(second_checked));
            click_row(second, button, modifiers);
            assert!(!shell.contains(second_checked));
            assert!(shell.contains(first_checked));
            assert_eq!(route(&shell), initial);
        }

        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.selection.toolbar"));
        click_row(second, MouseButton::Middle, Modifiers::default());
        assert_eq!(route(&shell), (DesktopRoute::AllDocs, initial.1 + 1));
        shell.update(|view, _, _| {
            let pane = &view.state.split.panes[0];
            let new_tab = pane.tabs.last().expect("background tab");
            assert_eq!(new_tab.route, DesktopRoute::Doc("doc-sync".into()));
            assert_ne!(new_tab.id, pane.active_tab().id);
        });
    }

    fn docs_with_inactive_left_pane() -> ExplorerShell {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_doc_in_split("doc-arch");
        state.split.focus_pane(0);
        ExplorerShell::open(1280, 900, state)
    }

    fn focus_right_editor(shell: &ExplorerShell) -> ui::FocusHandle {
        let editor = shell.update(|view, window, cx| {
            view.state.split.focus_pane(1);
            let editor = view
                .editor_host()
                .pane_entity(view.state.split.active().id)
                .expect("right editor");
            editor.update(cx, |editor, cx| editor.focus_editor(window, cx));
            cx.notify();
            editor
        });
        shell.window.request_frame();
        shell.update(|_, window, cx| {
            assert!(editor.read(cx).editor_input_is_focused(window));
            window.focused(cx).expect("right editor focus")
        })
    }

    fn center(shell: &ExplorerShell, id: &str) -> Point<ui::Pixels> {
        let bounds = shell.bounds(id);
        point(px(bounds.x + bounds.width / 2.0), px(bounds.center_y()))
    }

    #[test]
    fn document_row_uses_release_modifiers_and_keeps_focus_for_background_tabs() {
        let plain = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..plain
        };
        for (button, down, up, background) in [
            (MouseButton::Middle, plain, plain, true),
            (MouseButton::Left, plain, cmd, true),
            (MouseButton::Left, cmd, plain, false),
        ] {
            let shell = docs_with_inactive_left_pane();
            let original_focus = focus_right_editor(&shell);
            let position = center(&shell, "desktop.list.doc.doc-sync");
            shell
                .window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers: down,
                    click_count: 1,
                    ..Default::default()
                }));
            shell.window.request_frame();
            shell.update(|view, window, cx| {
                assert_eq!(view.state.split.active_pane, 1);
                assert_eq!(window.focused(cx).as_ref(), Some(&original_focus));
            });
            shell
                .window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers: up,
                    click_count: 1,
                }));
            shell.window.request_frame();
            shell.update(|view, window, cx| {
                let split = &view.state.split;
                if background {
                    assert_eq!(split.active_pane, 1);
                    assert_eq!(
                        split.active().active_route(),
                        &DesktopRoute::Doc("doc-arch".into())
                    );
                    assert_eq!(split.panes[0].active_route(), &DesktopRoute::AllDocs);
                    assert_eq!(split.panes[0].tabs.len(), 2);
                    assert_eq!(
                        split.panes[0].tabs[1].route,
                        DesktopRoute::Doc("doc-sync".into())
                    );
                    assert_eq!(window.focused(cx).as_ref(), Some(&original_focus));
                } else {
                    assert_eq!(split.active_pane, 0);
                    assert_eq!(
                        split.active().active_route(),
                        &DesktopRoute::Doc("doc-sync".into())
                    );
                    assert_eq!(split.panes[0].tabs.len(), 1);
                    assert!(
                        view.peek_focus
                            .active_pane_focus
                            .contains_focused(window, cx)
                    );
                    assert_ne!(window.focused(cx).as_ref(), Some(&original_focus));
                }
            });
        }
    }

    #[test]
    fn dragging_a_document_from_its_row_or_handle_does_not_open_it() {
        for cancel in [false, true] {
            let shell = docs_with_inactive_left_pane();
            let focus = focus_right_editor(&shell);
            let row = center(&shell, "desktop.list.doc.doc-sync");
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: row,
                    ..Default::default()
                }));
            shell.window.request_frame();
            let position = if cancel {
                center(&shell, "desktop.explorer.drag_handle.doc-sync")
            } else {
                row
            };
            shell
                .window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }));
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(position.x + px(36.0), position.y),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }));
            assert!(shell.update(|view, _, _| view.dnd.is_dragging()));
            if cancel {
                shell.key("escape");
                assert!(!shell.update(|view, _, _| view.dnd.is_dragging()));
            }
            shell
                .window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers {
                        platform: true,
                        ..Default::default()
                    },
                    click_count: 1,
                }));
            shell.window.request_frame();
            shell.update(|view, window, cx| {
                assert_eq!(view.state.split.active_pane, 1);
                assert_eq!(
                    view.state.split.panes[0].active_route(),
                    &DesktopRoute::AllDocs
                );
                assert_eq!(view.state.split.panes[0].tabs.len(), 1);
                assert_eq!(window.focused(cx).as_ref(), Some(&focus));
            });
        }
    }

    #[test]
    fn group_controls_overviews_and_row_actions_activate_the_pressed_pane() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        for (nav, target, button, opened) in [
            (
                None,
                "desktop.explorer.group_select.2026-11-28",
                MouseButton::Left,
                Some("desktop.explorer.selection.toolbar"),
            ),
            (
                None,
                "desktop.explorer.doc_menu.doc-sync",
                MouseButton::Left,
                Some("desktop.explorer.menu.info"),
            ),
            (
                Some("desktop.explorer.nav.collections"),
                "desktop.explorer.group.0",
                MouseButton::Middle,
                None,
            ),
            (
                Some("desktop.explorer.nav.tags"),
                "desktop.explorer.group.0",
                MouseButton::Middle,
                None,
            ),
        ] {
            let shell = docs_with_inactive_left_pane();
            if let Some(nav) = nav {
                shell.click(nav);
            }
            let original_focus = focus_right_editor(&shell);
            click_at_with_button(&shell, center(&shell, target), button, cmd);
            shell.update(|view, window, cx| {
                assert_eq!(view.state.split.active_pane, 0, "{target}");
                assert!(
                    view.peek_focus
                        .active_pane_focus
                        .contains_focused(window, cx),
                    "{target}"
                );
                assert_ne!(
                    window.focused(cx).as_ref(),
                    Some(&original_focus),
                    "{target}"
                );
                assert_eq!(
                    view.state.split.panes[0].tabs.len(),
                    if nav.is_some() { 2 } else { 1 }
                );
            });
            if let Some(id) = opened {
                assert!(shell.contains(id), "{id}");
            }
        }
    }

    fn right_docs_pane() -> DesktopAppState {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_doc_in_split("doc-arch");
        state.split.focus_pane(1);
        state.split.set_split_ratio(0.75);
        state
    }

    #[test]
    fn narrow_right_header_keeps_navigation_and_creation_with_docked_inspector() {
        use crate::{state::DocInspectorTab, views_extra::WORKBENCH_SIDEBAR_WIDTH};

        for width in [100, 128] {
            let mut state = right_docs_pane();
            state.sidebar.open = false;
            state.inspector_tab = Some(DocInspectorTab::Info);
            let shell = ExplorerShell::open(width * 4 + WORKBENCH_SIDEBAR_WIDTH as u32, 900, state);
            let pane = shell.bounds("desktop.pane.1");
            let nav = shell.bounds("pane.1/desktop.explorer.nav.menu");
            let display = shell.bounds("pane.1/desktop.explorer.display");
            assert_eq!(pane.width, width as f32);
            assert!((24.0..=48.0).contains(&nav.width) && nav.height >= 24.0);
            assert!(nav.x >= pane.x && nav.right() <= display.x && display.right() <= pane.right());
            shell.click("pane.1/desktop.explorer.nav.menu");
            if width == 100 {
                shell.click("pane.1/desktop.explorer.menu.nav.new_doc");
                assert!(shell.contains("pane.1/desktop.explorer.menu.new_page"));
                shell.key("escape");
                shell.click("pane.1/desktop.explorer.nav.menu");
            }
            shell.click("pane.1/desktop.explorer.menu.nav.tags");
            assert!(shell.contains("pane.1/desktop.explorer.overview.sort"));
        }
    }

    #[test]
    fn narrow_readonly_right_header_fits_badge_and_inspector_and_opens_display() {
        const NAV: &str = "pane.1/desktop.explorer.nav.menu";
        const BADGE: &str = "pane.1/desktop.pane.1.topbar.readonly_sqlite_badge";
        const INSPECTOR: &str = "pane.1/desktop.pane.1.topbar.inspector_toggle";
        for (sidebar, viewport, width) in [
            (Some(360.0), 760, 100.0),
            (Some(248.0), 760, 128.0),
            (None, 800, 200.0),
        ] {
            let mut state = right_docs_pane();
            state.sidebar.open = sidebar.is_some();
            if let Some(width) = sidebar {
                state.sidebar.width = width;
            }
            state
                .store
                .set_workspace_frozen(Some(state.store.active_workspace().id.clone()));
            let shell = ExplorerShell::open(viewport, 900, state);
            let pane = shell.bounds("desktop.pane.1");
            assert_eq!(pane.width, width);
            let nav = shell.bounds(NAV);
            let badge = shell.bounds(BADGE);
            let inspector = shell.bounds(INSPECTOR);
            assert!(
                nav.x >= pane.x && nav.right() <= badge.x,
                "{nav:?} {badge:?}"
            );
            assert!(
                badge.width > 0.0 && badge.right() <= inspector.x,
                "{badge:?} {inspector:?}"
            );
            assert!(inspector.right() <= pane.right(), "{pane:?} {inspector:?}");
            assert!((24.0..=48.0).contains(&nav.width) && nav.height >= 24.0);
            assert!(inspector.width >= 24.0 && inspector.height >= 24.0);
            shell.update(|view, window, _| {
                let badge = &window.frame_snapshot().elements[BADGE];
                assert_eq!(
                    badge.text.as_deref(),
                    Some(affine_i18n::Key::ShellWorkbenchReadOnly.t(view.state.locale()))
                );
            });
            if width < 200.0 {
                let image = shell
                    .update(|_, window, _| window.render_to_image().expect("read-only header"));
                let cx = (badge.x + badge.width / 2.0) as u32;
                let cy = badge.center_y() as u32;
                let background = image.get_pixel(badge.x as u32 + 3, cy)[0];
                let ink = (cy - 7..cy + 7).any(|y| {
                    (cx - 7..cx + 7)
                        .any(|x| image.get_pixel(x, y)[0] < background.saturating_sub(16))
                });
                assert!(ink, "the compact badge must draw its lock at {width} px");
            }
            shell.click(NAV);
            assert!(!shell.contains("pane.1/desktop.explorer.menu.nav.new_doc"));
            shell.click("pane.1/desktop.explorer.menu.nav.display");
            assert!(shell.contains("pane.1/desktop.explorer.list"));
        }
    }

    #[test]
    fn widening_with_overflow_display_open_keeps_one_clickable_view_picker() {
        let mut state = right_docs_pane();
        state.sidebar.open = false;
        state
            .store
            .set_workspace_frozen(Some(state.store.active_workspace().id.clone()));
        let shell = ExplorerShell::open(800, 900, state);
        assert_eq!(shell.bounds("desktop.pane.1").width, 200.0);
        shell.click("pane.1/desktop.explorer.nav.menu");
        shell.click("pane.1/desktop.explorer.menu.nav.display");
        assert!(shell.contains("pane.1/desktop.explorer.list"));

        ui::PlatformWindow::resize(&mut shell.window.clone(), size(px(1920.0), px(900.0)));
        shell.window.request_frame();
        assert_eq!(shell.bounds("desktop.pane.1").width, 480.0);
        shell.update(|_, window, _| {
            let frame = window.frame_snapshot();
            assert!(
                frame.repeated_ids().is_empty(),
                "{:?}",
                frame.repeated_ids()
            );
            for id in ["masonry", "grid", "list"] {
                let key = format!("pane.1/desktop.explorer.{id}");
                assert_eq!(frame.record_count(&key), 1, "{key}");
            }
        });
        use crate::doc_store::{ExplorerRouteScope, ExplorerViewMode};
        for (id, mode) in [
            ("grid", ExplorerViewMode::Grid),
            ("list", ExplorerViewMode::List),
        ] {
            shell.click(&format!("pane.1/desktop.explorer.{id}"));
            shell.update(|view, _, cx| {
                let workspace = view.state.store.active_workspace().id.clone();
                let active = view.explorer_prefs.update(cx, |store, _| {
                    store
                        .workspace_prefs(&workspace)
                        .active_prefs(ExplorerRouteScope::AllDocs)
                        .0
                });
                assert_eq!(active, mode);
            });
        }
    }

    #[test]
    fn two_hundred_pixel_docs_header_keeps_navigation_display_creation_and_filter_targets() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.sidebar.open = false;
        let scope = state.current_scope();
        state.split.open_in_split(
            scope,
            DesktopRoute::Doc("doc-sync".into()),
            crate::DocViewMode::Page,
        );
        state.split.focus_pane(0);
        state.split.set_split_ratio(0.25);
        let shell = ExplorerShell::open(800, 900, state);
        let pane = shell.bounds("desktop.pane.0");
        assert_eq!(pane.width, 200.0);

        let check_target = |id| {
            let bounds = shell.bounds(id);
            assert!(
                bounds.width >= 24.0 && bounds.height >= 24.0,
                "{id}: {bounds:?}"
            );
            assert!(
                bounds.x >= pane.x && bounds.right() <= pane.right(),
                "{id}: {bounds:?}"
            );
            bounds
        };
        let nav = check_target("desktop.explorer.nav.menu");
        assert!(nav.width <= 48.0, "{nav:?}");
        let display = check_target("desktop.explorer.display");
        let create = check_target("desktop.explorer.new_doc.menu");
        assert!(nav.right() <= display.x && display.right() <= create.x);
        assert_eq!(nav.center_y(), display.center_y());
        assert_eq!(display.center_y(), create.center_y());
        check_target("desktop.explorer.pinned.add");

        shell.click("desktop.explorer.display");
        for id in [
            "desktop.explorer.masonry",
            "desktop.explorer.grid",
            "desktop.explorer.list",
        ] {
            let bounds = shell.bounds(id);
            assert!(
                bounds.width >= 24.0 && bounds.height >= 24.0,
                "{id}: {bounds:?}"
            );
        }
        shell.click("desktop.explorer.grid");
        assert!(!shell.contains("desktop.explorer.menu"));
        shell.click("desktop.explorer.new_doc.menu");
        assert!(shell.contains("desktop.explorer.menu.new_page"));
        shell.key("escape");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        let add_filter = check_target("desktop.explorer.filters.add_filter");
        let cancel = check_target("desktop.explorer.filters.cancel");
        let save = check_target("desktop.explorer.filters.save");
        assert!(add_filter.bottom() <= cancel.y);
        assert_eq!(cancel.y, save.y);
        shell.key("escape");
        shell.click("desktop.explorer.filters.cancel");
        shell.click("desktop.explorer.nav.menu");
        shell.click("desktop.explorer.menu.nav.tags");
        assert!(shell.contains("desktop.explorer.overview.sort"));
        shell.click("desktop.explorer.nav.menu");
        shell.click("desktop.explorer.menu.nav.docs");

        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.add_option.col-whiteboards");
        shell.click("desktop.explorer.pinned.item.col-whiteboards");
        assert!(shell.contains("desktop.explorer.pinned.remove.col-whiteboards"));
        ui::PlatformWindow::resize(&mut shell.window.clone(), size(px(800.0), px(260.0)));
        shell.window.request_frame();
        assert!(!shell.contains("desktop.explorer.pinned.item.col-whiteboards"));
        shell.click("desktop.explorer.nav.menu");
        shell.click("desktop.explorer.menu.nav.docs");
        shell.update(|view, _, cx| {
            let workspace = view.state.store.active_workspace().id.clone();
            assert!(view.explorer_prefs.update(cx, |store, _| {
                store
                    .workspace_prefs(&workspace)
                    .active_pinned_collection
                    .is_none()
            }));
        });
    }
}

#[test]
fn document_selection_toolbar_draws_action_icons_and_closes_at_desktop_and_narrow_widths() {
    const ROW: &str = "desktop.list.doc.doc-arch";
    const BAR: &str = "desktop.explorer.selection.toolbar";
    const CLOSE: &str = "desktop.explorer.selection.close";
    for (width, theme) in [(1280, ThemeMode::Light), (390, ThemeMode::Dark)] {
        let shell = ExplorerShell::open(
            width,
            800,
            DesktopAppState::seed_showcase(theme, "2026-12-05"),
        );
        let select = || {
            let row = shell.bounds(ROW);
            shell.click_at_modified(
                point(px(row.x + row.width / 2.0), px(row.center_y())),
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            );
            assert!(shell.contains(BAR));
        };
        let row_y = shell.bounds(ROW).y;
        select();
        let bar = shell.bounds(BAR);
        assert!(bar.y > row_y && bar.y + bar.height <= 800.0);
        assert!(bar.x >= 0.0 && bar.right() <= width as f32);
        assert_eq!(bar.height, 42.0);
        for id in [CLOSE, "desktop.explorer.trash"] {
            let button = shell.bounds(id);
            assert_eq!(button.height, 32.0);
            shell.update(|_, window, _| {
                assert!(
                    window
                        .rendered_scene()
                        .monochrome_sprites
                        .iter()
                        .any(|sprite| {
                            let icon = sprite.bounds;
                            icon.origin.x.0 >= button.x
                                && icon.origin.x.0 + icon.size.width.0 <= button.right()
                                && icon.origin.y.0 >= button.y
                                && icon.origin.y.0 + icon.size.height.0 <= button.bottom()
                                && icon.size.width.0 == ui_tokens::TYPOGRAPHY.font_h5_px
                        }),
                    "{id} has no painted icon at {width} px"
                );
            });
        }
        shell.click(CLOSE);
        assert!(!shell.contains(BAR));

        select();
        shell.key("escape");
        assert!(!shell.contains(BAR));
        assert!(!shell.contains("desktop.explorer.selected.doc-arch"));
    }
}

#[cfg(test)]
mod selection_toolbars {
    use super::*;

    #[test]
    fn overview_selection_toolbar_uses_tag_and_collection_counts() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        state.display_language = "zh-Hans".into();
        let shell = ExplorerShell::open(1280, 800, state);
        for (route, label) in [
            ("tags", "已选择 1 个标签"),
            ("collections", "已选择 1 个精选"),
        ] {
            shell.click(&format!("desktop.explorer.nav.{route}"));
            shell.click("desktop.explorer.overview.select_all");
            shell.click("desktop.explorer.group.0");
            shell.update(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert_eq!(
                    elements["desktop.explorer.overview.selection.count"]
                        .text
                        .as_deref(),
                    Some(label)
                );
            });
            shell.click("desktop.explorer.overview.selection.close");
        }
    }

    #[test]
    fn empty_document_selection_toolbar_can_close_before_a_restored_document_opens() {
        const DOC: &str = "doc-arch";
        const ROW: &str = "desktop.list.doc.doc-arch";
        const BAR: &str = "desktop.explorer.selection.toolbar";
        const CLOSE: &str = "desktop.explorer.selection.close";
        const TRASH: &str = "desktop.explorer.trash";
        const NOW: i64 = 1_796_385_600_000;

        // Shift+Click starts select mode with the only document, which then leaves the list.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        let trash_ids: Vec<_> = state
            .store
            .docs
            .values()
            .filter(|doc| !doc.meta.trashed && doc.meta.id != DOC)
            .map(|doc| doc.meta.id.clone())
            .collect();
        for id in trash_ids {
            assert!(state.store.trash_doc(&id, NOW));
        }
        let shell = ExplorerShell::open(1280, 800, state);
        shell.shift_click(ROW);
        shell.update(|view, _, cx| {
            assert!(view.state.store.trash_doc(DOC, NOW));
            cx.notify();
        });
        shell.window.request_frame();
        assert!(!shell.contains(ROW));
        assert!(shell.contains(BAR));
        shell.update(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert_eq!(
                elements["desktop.explorer.selected"].text.as_deref(),
                Some("0 selected")
            );
            assert!(elements[CLOSE].interactive);
            assert!(!elements[TRASH].interactive);
        });
        shell.click(CLOSE);
        assert!(!shell.contains(BAR));
        shell.update(|view, _, cx| {
            assert!(view.state.store.restore_doc(DOC, NOW));
            cx.notify();
        });
        shell.window.request_frame();
        shell.click(ROW);
        shell.update(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Doc(DOC.into())
            );
        });
    }
}

fn save_pinned_frame(shell: &ExplorerShell, file: &str, dimensions: (u32, u32)) {
    let Some(dir) = std::env::var_os("AFFINE_EXPLORER_PINNED_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("create shot dir");
    let image = shell.update(|_, window, _| window.render_to_image().expect("render explorer"));
    assert_eq!(image.dimensions(), dimensions);
    image
        .save(dir.join(file))
        .expect("save explorer screenshot");
}

#[test]
fn removing_active_pinned_collection_selects_previous_collection() {
    let shell = ExplorerShell::open(
        1280,
        800,
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
    );
    for id in ["col-rust-core", "col-whiteboards"] {
        shell.click("desktop.explorer.pinned.add");
        shell.click(&format!("desktop.explorer.pinned.add_option.{id}"));
    }

    shell.click("desktop.explorer.pinned.item.col-whiteboards");
    assert!(shell.contains("desktop.list.doc.doc-board"));
    assert!(!shell.contains("desktop.list.doc.doc-sync"));
    shell.click("desktop.explorer.pinned.remove.col-whiteboards");
    save_pinned_frame(&shell, "pinned-unpin.png", (1280, 800));

    assert!(!shell.contains("desktop.explorer.pinned.item.col-whiteboards"));
    assert!(shell.contains("desktop.explorer.pinned.remove.col-rust-core"));
    assert!(shell.contains("desktop.list.doc.doc-sync"));
    assert!(!shell.contains("desktop.list.doc.doc-board"));
}

#[test]
fn compact_all_docs_tab_clears_hidden_collection_filter() {
    let mut results = Vec::new();
    for (theme, file) in [
        (ThemeMode::Light, "compact-all-docs-light.png"),
        (ThemeMode::Dark, "compact-all-docs-dark.png"),
    ] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-03");
        assert!(
            state
                .store
                .rename_doc("doc-sync", "Offline Sync Protocol", 1_796_385_600_000,)
        );
        let shell = ExplorerShell::open(1280, 800, state);
        shell.click("desktop.explorer.display");
        shell.click("desktop.explorer.display.grouping");
        shell.click("desktop.explorer.display.group.remove");
        shell.key("escape");

        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.add_option.col-whiteboards");
        shell.click("desktop.explorer.pinned.item.col-whiteboards");
        assert!(shell.contains("desktop.list.doc.doc-board"));
        assert!(!shell.contains("desktop.list.doc.doc-sync"));

        ui::PlatformWindow::resize(&mut shell.window.clone(), size(px(640.0), px(204.0)));
        shell.window.request_frame();
        assert!(!shell.contains("desktop.explorer.pinned.item.col-whiteboards"));
        assert!(!shell.contains("desktop.list.doc.doc-sync"));

        shell.click("desktop.explorer.nav.docs");
        save_pinned_frame(&shell, file, (640, 204));
        let visible = shell.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get("desktop.list.doc.doc-sync")
                .is_some_and(|row| {
                    row.content_mask.contains_point(
                        row.bounds.x + row.bounds.width / 2.0,
                        row.bounds.center_y(),
                    )
                })
        });
        results.push((theme, visible));
    }
    for (theme, visible) in results {
        assert!(
            visible,
            "All Docs must show Offline Sync Protocol in {theme:?}"
        );
    }
}

#[cfg(test)]
mod route_lifetime {
    use super::*;

    pub(super) fn open_sync_document(shell: &ExplorerShell) {
        shell.click("desktop.list.doc.doc-sync");
        shell.update(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route().doc_id(),
                Some("doc-sync")
            );
        });
        assert!(!shell.contains("desktop.explorer.grid"));
    }

    #[test]
    fn in_memory_grid_preference_survives_opening_a_document() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
        );
        shell.click("desktop.explorer.grid");
        open_sync_document(&shell);
        shell.click("desktop.sidebar.all_docs");
        assert!(shell.bounds("desktop.list.doc.doc-sync").height >= 148.0);
    }
}

#[cfg(not(target_family = "wasm"))]
const PREFS_SPACE_ID: &str = "ws-affine-desktop";

#[cfg(not(target_family = "wasm"))]
#[test]
fn display_preferences_survive_connected_sqlite_reopen_and_skip_read_only() {
    use std::process::Command;

    let dir = std::env::temp_dir().join(format!("desktop-explorer-prefs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let executable = std::env::current_exe().expect("desktop test executable");
    for save_phase in [
        "save-before-binding",
        "save-after-binding",
        "save-from-document",
    ] {
        let workspace_dir = dir.join(save_phase);
        for phase in [save_phase, "reopen"] {
            let output = Command::new(&executable)
                .args([
                    "--exact",
                    "views_extra::docs_explorer::tests::sqlite_explorer_prefs_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("AFFINE_EXPLORER_PREFS_TEST_DIR", &workspace_dir)
                .env("AFFINE_EXPLORER_PREFS_TEST_PHASE", phase)
                .output()
                .expect("run workspace shell process");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("test result: ok. 1 passed"),
                "{save_phase}, {phase}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    let db_path = affine_store::sqlite::resolve_workspace_db_path(
        &dir.join("save-after-binding"),
        "workspace",
        "local",
        PREFS_SPACE_ID,
    )
    .expect("resolve workspace database path");
    let prefs_path = db_path.with_extension("db.explorer-prefs.json");
    let database = std::fs::read(&db_path).expect("read workspace bytes");
    let saved_prefs = std::fs::read(&prefs_path).expect("read saved preferences");
    {
        let (read_only, _) =
            crate::DesktopDocStore::open_sqlite_file(&db_path).expect("open read-only workspace");
        assert!(read_only.is_readonly_sqlite());
        let state =
            DesktopAppState::from_doc_store_in_memory(read_only, ThemeMode::Light, "2026-12-04");
        let shell = ExplorerShell::open(1280, 800, state);
        shell.click("desktop.explorer.display");
        shell.click("desktop.explorer.display.body");
    }
    assert_eq!(
        std::fs::read(&db_path).expect("read workspace bytes"),
        database
    );
    assert_eq!(
        std::fs::read(&prefs_path).expect("read saved preferences"),
        saved_prefs
    );
    std::fs::remove_dir_all(&dir).expect("remove explorer test databases");
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the connected Explorer preference test"]
async fn sqlite_explorer_prefs_child() {
    use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use std::sync::{Arc, Mutex};

    const NOW_MS: i64 = 1_796_385_600_000;
    let dir =
        PathBuf::from(std::env::var_os("AFFINE_EXPLORER_PREFS_TEST_DIR").expect("test directory"));
    let phase = std::env::var("AFFINE_EXPLORER_PREFS_TEST_PHASE").expect("test phase");
    let store = Arc::new(
        SqliteWorkspaceStore::open(&dir, "workspace", "local", PREFS_SPACE_ID)
            .await
            .expect("open workspace database"),
    );
    let checkpointed_database = async || {
        store
            .storage()
            .checkpoint()
            .await
            .expect("checkpoint workspace");
        std::fs::read(store.storage().path()).expect("read workspace bytes")
    };
    let session = store
        .load_workspace_session(
            "desktop",
            41,
            HostKind::Native,
            "local",
            "https://example.com",
            NOW_MS,
        )
        .await
        .expect("load workspace session");
    let bridge = MemoryHostBridge::new(HostKind::Native, "desktop");
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(bridge)),
        "wss://example.com/socket.io/?EIO=4&transport=websocket".into(),
        tokio::runtime::Handle::current(),
    );
    let shell = ExplorerShell::open(
        1280,
        800,
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04"),
    );
    let configure_display = || {
        shell.click("desktop.explorer.grid");
        shell.click("desktop.explorer.display");
        shell.click("desktop.explorer.display.grouping");
        shell.click("desktop.explorer.display.group.docPrimaryMode");
        shell.click("desktop.explorer.display.grouping");
        shell.click("desktop.explorer.display.body");
        shell.key("escape");
    };
    let prefs_path = PathBuf::from(store.storage().path()).with_extension("db.explorer-prefs.json");
    let database = checkpointed_database().await;
    let from_document = phase == "save-from-document";
    if phase == "save-before-binding" || from_document {
        configure_display();
        assert!(!prefs_path.exists());
    }
    if from_document {
        route_lifetime::open_sync_document(&shell);
    }
    shell.update(|view, _, cx| {
        view.connect_workspace(Arc::new(Mutex::new(session)), host, NOW_MS, |_| {}, cx)
            .expect("connect workspace");
    });
    if !from_document {
        shell.window.request_frame();
    }
    if phase == "save-after-binding" {
        configure_display();
    }
    let saved = std::fs::read_to_string(&prefs_path).expect("preferences saved on binding");
    let saved: serde_json::Value = serde_json::from_str(&saved).expect("saved preference JSON");
    let all_docs = &saved["scopes"]["allDocs"];
    assert_eq!(all_docs["view"], "grid");
    assert_eq!(all_docs["grid"]["groupBy"]["type"], "docPrimaryMode");
    assert_eq!(all_docs["grid"]["showDocPreview"], false);
    if from_document {
        shell.click("desktop.sidebar.all_docs");
    }
    assert!(shell.contains("desktop.explorer.group_header.page"));
    assert!(shell.bounds("desktop.list.doc.doc-sync").height >= 148.0);
    if phase == "reopen" {
        let toggle_body = || {
            shell.click("desktop.explorer.display");
            shell.click("desktop.explorer.display.body");
            shell.key("escape");
            shell.update(|_, window, _| window.rendered_scene().monochrome_sprites.len())
        };
        let shown = toggle_body();
        let hidden = toggle_body();
        assert!(shown > hidden);
    }
    assert_eq!(checkpointed_database().await, database);
    shell.update(|view, window, _| {
        view.disconnect_workspace().expect("disconnect workspace");
        window.remove_window();
    });
    shell.platform.run_until_parked();
    drop(shell);
    store.close().await;
}

fn seed_with_custom_properties(theme: ThemeMode) -> (DesktopAppState, String, String) {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-03");
    let status_id = state
        .store
        .create_custom_property("doc-sync", "Status", "text")
        .expect("create text property");
    let reviewed_id = state
        .store
        .create_custom_property("doc-sync", "Reviewed", "checkbox")
        .expect("create checkbox property");
    assert!(
        state
            .store
            .set_custom_property_value("doc-sync", &status_id, "In Review")
    );
    assert!(
        state
            .store
            .set_custom_property_value("doc-sync", &reviewed_id, "true")
    );
    assert!(
        state
            .store
            .set_custom_property_value("doc-arch", &status_id, "Approved")
    );
    (state, status_id, reviewed_id)
}

#[test]
fn display_menu_grouping_properties_quick_actions_and_route_persistence() {
    let (state, status_id, reviewed_id) = seed_with_custom_properties(ThemeMode::Light);
    let shell = ExplorerShell::open(1280, 800, state);

    // Open Display menu and expand Grouping + Quick actions.
    shell.click("desktop.explorer.display");
    assert!(shell.contains("desktop.explorer.menu"));
    shell.click("desktop.explorer.display.grouping");
    assert!(shell.contains("desktop.explorer.display.group.tags"));
    assert!(shell.contains("desktop.explorer.display.group.favourites"));
    assert!(shell.contains("desktop.explorer.display.group.createdAt"));
    assert!(shell.contains("desktop.explorer.display.group.updatedAt"));
    assert!(shell.contains(&format!("desktop.explorer.display.group.prop.{status_id}")));

    // Group by Tags -> close Display popover, then test group collapse and group Select all.
    shell.click("desktop.explorer.display.group.tags");
    shell.key("escape");
    assert!(!shell.contains("desktop.explorer.menu"));
    assert!(shell.contains("desktop.explorer.group_header.rust"));
    assert!(shell.contains("desktop.list.doc.doc-sync"));

    // The toggle of the `rust` group hides the docs inside it and shows them on a second click.
    shell.click("desktop.explorer.group_toggle.rust");
    assert!(shell.contains("desktop.explorer.group_header.rust"));
    shell.click("desktop.explorer.group_toggle.rust");
    assert!(shell.contains("desktop.list.doc.doc-sync"));

    // Group Select all selects documents in that group.
    shell.click("desktop.explorer.group_select.rust");
    assert!(shell.contains("desktop.explorer.selected"));
    shell.key("escape");
    assert!(!shell.contains("desktop.explorer.selected"));

    // Test remaining built-in + 27C custom property GroupBy modes.
    shell.click("desktop.explorer.display");
    assert!(!shell.contains("desktop.explorer.submenu"));
    shell.click("desktop.explorer.display.grouping");
    assert!(shell.contains("desktop.explorer.submenu"));
    for group_id in [
        "desktop.explorer.display.group.createdAt",
        "desktop.explorer.display.group.updatedAt",
        "desktop.explorer.display.group.favourites",
        "desktop.explorer.display.group.docPrimaryMode",
        "desktop.explorer.display.group.pageWidth",
        "desktop.explorer.display.group.journal",
    ] {
        shell.click(group_id);
        assert!(shell.contains("desktop.list.doc.doc-sync"), "{group_id}");
    }
    shell.click(&format!(
        "desktop.explorer.display.group.prop.{reviewed_id}"
    ));
    assert!(shell.contains("desktop.explorer.group_header.true"));
    shell.click(&format!("desktop.explorer.display.group.prop.{status_id}"));
    assert!(shell.contains("desktop.explorer.group_header.In Review"));
    shell.click("desktop.explorer.display.group.remove");
    // Clicking the expanded Grouping trigger closes its flyout submenu cleanly.
    shell.click("desktop.explorer.display.grouping");
    assert!(!shell.contains("desktop.explorer.submenu"));

    // Toggle 27C custom property + List Body + Quick Split action.
    shell.click(&format!(
        "desktop.explorer.display.prop.property:{status_id}"
    ));
    shell.click("desktop.explorer.display.body");
    shell.click("desktop.explorer.display.quick_actions");
    shell.click("desktop.explorer.display.qa.split");
    shell.key("escape");
    assert!(!shell.contains("desktop.explorer.menu"));
    assert!(shell.contains("desktop.explorer.quick_split.doc-sync"));

    // Route-level preference isolation: switching to Tag route keeps List mode without AllDocs's quick_split.
    shell.update(|s, _, cx| {
        s.state
            .navigate_active_pane(DesktopRoute::Tag("rust".into()));
        cx.notify();
    });
    shell.window.request_frame();
    assert!(!shell.contains("desktop.explorer.quick_split.doc-sync"));

    // Switching back to AllDocs restores quick_split preference.
    shell.update(|s, _, cx| {
        s.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    shell.window.request_frame();
    assert!(shell.contains("desktop.explorer.quick_split.doc-sync"));
}

#[cfg(test)]
mod display_menu_frames {
    use super::*;

    #[test]
    fn display_menu_clamps_to_640x400_and_supports_wheel_and_keyboard() {
        let (state, _, _) = seed_with_custom_properties(ThemeMode::Light);
        let shell = ExplorerShell::open(640, 400, state);

        shell.click("desktop.explorer.display");
        assert!(shell.contains("desktop.explorer.menu"));
        shell.click("desktop.explorer.display.grouping");

        let menu = shell.bounds("desktop.explorer.menu");
        let submenu = shell.bounds("desktop.explorer.submenu");
        assert!(
            menu.x >= 0.0
                && menu.y >= 0.0
                && menu.x + menu.width <= 640.5
                && menu.y + menu.height <= 400.5,
            "display menu exceeded 640x400 viewport: {menu:?}"
        );
        assert!(
            submenu.x >= 0.0
                && submenu.y >= 0.0
                && submenu.x + submenu.width <= 640.5
                && submenu.y + submenu.height <= 400.5,
            "display submenu exceeded 640x400 viewport: {submenu:?}"
        );

        // Mouse wheel scrolls inside the clamped Display menu, revealing bottom sections for click.
        shell.scroll(
            point(
                px(menu.x + menu.width / 2.0),
                px(menu.y + menu.height / 2.0),
            ),
            -600.0,
        );
        shell.click("desktop.explorer.display.quick_actions");
        assert!(shell.contains("desktop.explorer.display.qa.favorite"));

        // Keyboard Tab / Down / Up / Enter / Escape operate the Display menu cleanly.
        shell.key("down");
        shell.key("tab");
        shell.key("up");
        shell.key("enter");
        assert!(shell.contains("desktop.explorer.menu"));
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.menu"));

        // Reverse navigation (`Shift+Tab` and `Up`) from the first stop lands on a live handle
        // (Quick actions toggle at the bottom) rather than an unmounted phantom handle.
        shell.click("desktop.explorer.display");
        shell.key("shift-tab");
        shell.key("enter");
        assert!(shell.contains("desktop.explorer.display.qa.favorite"));
        shell.click("desktop.explorer.display.quick_actions");
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.menu"));

        shell.click("desktop.explorer.display");
        shell.key("up");
        shell.key("enter");
        assert!(shell.contains("desktop.explorer.display.qa.favorite"));
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.menu"));
    }

    #[test]
    fn render_explorer_display_and_pinned_light_and_dark_frames() {
        let out_dir = std::env::var_os("AFFINE_EXPLORER_DISPLAY_SHOT_DIR").map(PathBuf::from);
        if let Some(ref dir) = out_dir {
            std::fs::create_dir_all(dir).expect("create shot dir");
        }
        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let (state, status_id, reviewed_id) = seed_with_custom_properties(theme);
            let shell = ExplorerShell::open(1280, 800, state);

            // Pin both showcase collections at the top capsule bar.
            shell.click("desktop.explorer.pinned.add");
            shell.click("desktop.explorer.pinned.add_option.col-rust-core");
            shell.click("desktop.explorer.pinned.add");
            shell.click("desktop.explorer.pinned.add_option.col-whiteboards");

            // Configure Display: toggle 27C custom properties + Quick Split (`Body` defaults on),
            // Group by Tags, collapse `design` group, keep Display menu open with Grouping expanded.
            shell.click("desktop.explorer.display");
            shell.click(&format!(
                "desktop.explorer.display.prop.property:{status_id}"
            ));
            shell.click(&format!(
                "desktop.explorer.display.prop.property:{reviewed_id}"
            ));
            shell.click("desktop.explorer.display.quick_actions");
            shell.click("desktop.explorer.display.qa.split");
            shell.click("desktop.explorer.display.quick_actions");
            shell.click("desktop.explorer.display.grouping");
            shell.click("desktop.explorer.display.group.tags");
            shell.key("escape");
            if shell.contains("desktop.explorer.group_header.design") {
                shell.click("desktop.explorer.group_toggle.design");
            }
            shell.click("desktop.explorer.display");
            if !shell.contains("desktop.explorer.display.group.tags") {
                shell.click("desktop.explorer.display.grouping");
            }
            assert!(shell.contains("desktop.explorer.submenu"));
            assert!(shell.contains("desktop.explorer.display.group.tags"));
            // Verify Display menu anchors strictly below the Display button (`side: bottom, align: end, sideOffset: 8`)
            // and its flyout submenu covers only the padding of the menu and is not clipped in 1280x800.
            let trigger = shell.bounds("desktop.explorer.display");
            let menu = shell.bounds("desktop.explorer.menu");
            let submenu = shell.bounds("desktop.explorer.submenu");
            let qa = shell.bounds("desktop.explorer.display.quick_actions");
            assert!(
                menu.y >= trigger.y + trigger.height + 7.5,
                "{tag}: Display popover overlapped trigger row: trigger={trigger:?} menu={menu:?}"
            );
            assert!(
                (menu.x + menu.width - (trigger.x + trigger.width)).abs() <= 2.0,
                "{tag}: Display popover right edge not aligned to Display trigger: trigger={trigger:?} menu={menu:?}"
            );
            assert!(
                submenu.right() <= menu.x + 9.0 || submenu.x >= menu.right() - 9.0,
                "{tag}: flyout submenu covers more than the padding of the Display menu: menu={menu:?} submenu={submenu:?}"
            );
            assert!(
                qa.y + qa.height <= menu.y + menu.height + 1.0,
                "{tag}: bottom section clipped in 1280x800 Display menu: qa={qa:?} menu={menu:?}"
            );
            shell.update(|_, window, _| {
                let violations: Vec<_> = ui::audit_frame_snapshot(window.frame_snapshot())
                    .into_iter()
                    .filter(|v| {
                        v.element_id == "desktop.explorer.menu"
                            || v.element_id == "desktop.explorer.submenu"
                            || v.element_id.starts_with("desktop.explorer.display.")
                    })
                    .collect();
                assert!(
                    violations.is_empty(),
                    "{tag}: Display menu + submenu frame audit violations: {violations:?}"
                );
            });

            let (image, glyphs) = shell.update(|_, window, _| {
                let glyphs = window.rendered_scene().monochrome_sprites.len();
                let image = window
                    .render_to_image()
                    .expect("render explorer display PNG");
                (image, glyphs)
            });
            assert!(glyphs > 0, "{tag}: rendered 0 glyphs");
            assert_eq!((image.width(), image.height()), (1280, 800));
            if let Some(ref dir) = out_dir {
                image
                    .save(dir.join(format!("explorer-display-{tag}.png")))
                    .expect("save screenshot");
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ExplorerTestLocalStore {
    pub(super) docs: std::cell::RefCell<crate::StoredWorkspaces>,
    explorer_prefs: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
    explorer_reads: std::cell::Cell<usize>,
}

impl crate::LocalDocStore for ExplorerTestLocalStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        self.docs
            .borrow_mut()
            .entry(workspace_id.to_owned())
            .or_default()
            .entry(doc_id.to_owned())
            .or_default()
            .push(update);
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        if let Some(docs) = self.docs.borrow_mut().get_mut(workspace_id) {
            docs.remove(doc_id);
        }
    }

    fn set_route(&self, _workspace_id: &str, _doc_id: Option<&str>) {}

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        self.explorer_prefs
            .borrow_mut()
            .insert(workspace_id.to_owned(), prefs.to_owned());
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.explorer_reads.set(self.explorer_reads.get() + 1);
        self.explorer_prefs.borrow().get(workspace_id).cloned()
    }
}

#[test]
fn pinned_collections_and_display_prefs_load_once_per_local_workspace_open() {
    use std::rc::Rc;

    const NOW_MS: i64 = 1_796_385_600_000;
    let local = Rc::new(ExplorerTestLocalStore::default());

    let (doc_id, col_id) = {
        let stored = local.docs.borrow().clone();
        let (state, sessions) =
            DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-04", NOW_MS)
                .expect("open local 1");
        let shell = ExplorerShell::open(1280, 800, state);
        let (doc_id, col_id) = shell.update(|s, _, cx| {
            s.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
            let doc_id = s.state.store.create_doc(
                "Cold Reopen Note",
                affine_store::directory::DocMode::Page,
                None,
                NOW_MS,
            );
            assert!(s.state.store.create_collection("Pinned Suite"));
            let col_id = s
                .state
                .store
                .collections
                .last()
                .expect("created collection")
                .id
                .clone();
            s.state.navigate_active_pane(DesktopRoute::AllDocs);
            s.flush_persistence();
            cx.notify();
            (doc_id, col_id)
        });
        shell.window.request_frame();

        // Default List preference groups by UpdatedAt.
        assert!(shell.contains("desktop.explorer.group_header.2026-12-04"));
        assert!(shell.contains(&format!("desktop.list.doc.{doc_id}")));

        // Pin collection via UI + enable quick_split + explicitly turn off Grouping and Body.
        shell.click("desktop.explorer.pinned.add");
        shell.click(&format!("desktop.explorer.pinned.add_option.{col_id}"));
        assert!(shell.contains(&format!("desktop.explorer.pinned.item.{col_id}")));

        shell.click("desktop.explorer.display");
        shell.click("desktop.explorer.display.grouping");
        shell.click("desktop.explorer.display.group.remove");
        shell.click("desktop.explorer.display.grouping");
        shell.click("desktop.explorer.display.body");
        shell.click("desktop.explorer.display.quick_actions");
        shell.click("desktop.explorer.display.qa.split");
        shell.key("escape");
        assert!(shell.contains(&format!("desktop.explorer.quick_split.{doc_id}")));
        assert!(!shell.contains("desktop.explorer.group_header.2026-12-04"));
        shell.update(|s, _, _| s.flush_persistence());
        (doc_id, col_id)
    };
    assert_eq!(local.explorer_reads.get(), 1);

    // Cold reopen #1: pinned collection, quick_split, and explicit Remove-group/Body-off survive.
    {
        let stored = local.docs.borrow().clone();
        let (state, sessions) =
            DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-04", NOW_MS)
                .expect("open local 2");
        let shell = ExplorerShell::open(1280, 800, state);
        shell.update(|s, _, cx| {
            s.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
            s.state.navigate_active_pane(DesktopRoute::AllDocs);
            cx.notify();
        });
        shell.window.request_frame();

        assert!(shell.contains(&format!("desktop.explorer.pinned.item.{col_id}")));
        assert!(shell.contains(&format!("desktop.explorer.quick_split.{doc_id}")));
        assert!(!shell.contains("desktop.explorer.group_header.2026-12-04"));
        let ws = shell.update(|s, _, _| s.state.store.active_workspace().id.clone());
        let raw_prefs = local
            .explorer_prefs
            .borrow()
            .get(&ws)
            .cloned()
            .expect("saved explorer prefs");
        assert!(raw_prefs.contains("\"showDocPreview\":false"));

        // Unpin collection via UI and flush.
        shell.click(&format!("desktop.explorer.pinned.item.{col_id}"));
        shell.click(&format!("desktop.explorer.pinned.remove.{col_id}"));
        assert!(!shell.contains(&format!("desktop.explorer.pinned.item.{col_id}")));
        shell.update(|s, _, _| s.flush_persistence());
    }

    // Cold reopen #2: unpinned stays gone while display prefs still survive.
    {
        let stored = local.docs.borrow().clone();
        let (state, sessions) =
            DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-04", NOW_MS)
                .expect("open local 3");
        let shell = ExplorerShell::open(1280, 800, state);
        shell.update(|s, _, cx| {
            s.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
            s.state.navigate_active_pane(DesktopRoute::AllDocs);
            cx.notify();
        });
        shell.window.request_frame();

        assert!(!shell.contains(&format!("desktop.explorer.pinned.item.{col_id}")));
        assert!(shell.contains(&format!("desktop.explorer.quick_split.{doc_id}")));
    }
    assert_eq!(local.explorer_reads.get(), 3);
}

#[cfg(test)]
mod tags_overview {
    use super::*;

    #[test]
    fn all_docs_tags_overview_uses_theme_tag_colors_and_navigates() {
        use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
        use ui::Background;

        let assert_row_tag_dot =
            |shell: &ExplorerShell, index: usize, expected_rgb: u32, ctx: &str| {
                let id = format!("desktop.explorer.group.{index}");
                let row = shell.bounds(&id);
                let color = Background::from(ui::rgb(expected_rgb));
                shell.update(|_, window, _| {
                    let scene = window.rendered_scene();
                    let has_dot = scene.quads.iter().any(|quad| {
                        let b = quad.bounds;
                        (b.size.width.0 - 8.0).abs() < 0.1
                            && (b.size.height.0 - 8.0).abs() < 0.1
                            && (quad.corner_radii.top_left.0 - 4.0).abs() < 0.1
                            && (b.origin.x.0 - (row.x + 16.0)).abs() < 0.5
                            && ((b.origin.y.0 + 4.0) - (row.y + row.height / 2.0)).abs() < 0.5
                            && quad.background == color
                    });
                    assert!(
                        has_dot,
                        "{ctx}: missing centered 8x8 circular tag dot #{expected_rgb:06x} in {id}"
                    );
                    let has_leading_svg = scene.monochrome_sprites.iter().any(|sprite| {
                        let b = sprite.bounds;
                        b.origin.x.0 >= row.x
                            && b.origin.x.0 < row.x + 34.0
                            && b.origin.y.0 >= row.y
                            && b.origin.y.0 < row.y + row.height
                    });
                    assert!(
                        !has_leading_svg,
                        "{ctx}: unexpected monochrome SVG icon inside tag row {id}"
                    );
                });
            };

        let shot_dir = std::env::var_os("AFFINE_EXPLORER_TAGS_SHOT_DIR").map(PathBuf::from);
        if let Some(ref dir) = shot_dir {
            std::fs::create_dir_all(dir).expect("create tag shot dir");
        }

        for (theme, label) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let shell = ExplorerShell::open(
                1280,
                800,
                DesktopAppState::seed_showcase(theme, "2026-12-05"),
            );
            shell.click("desktop.explorer.nav.tags");

            for (index, expected_rgb) in [
                (0, 0x1e96eb), // rust
                (1, 0x7c5cfa), // architecture
                (2, 0x16a34a), // release
                (3, 0xe11d48), // design
                (4, 0xd97706), // journal
            ] {
                assert_row_tag_dot(&shell, index, expected_rgb, label);
            }

            if let Some(ref dir) = shot_dir {
                let image = shell.update(|_, window, _| {
                    assert!(!window.rendered_scene().monochrome_sprites.is_empty());
                    window.render_to_image().expect("render tags overview PNG")
                });
                assert_eq!((image.width(), image.height()), (1280, 800));
                image
                    .save(dir.join(format!("tags-{label}.png")))
                    .expect("save tag overview screenshot");
            }

            shell.click("desktop.explorer.group.0");
            shell.update(|s, _, _| {
                assert_eq!(
                    s.state.split.active().active_route(),
                    &DesktopRoute::Tag("rust".into())
                );
            });
            assert!(shell.contains("desktop.explorer.breadcrumb.tag"));
            assert!(shell.contains("desktop.list.doc.doc-arch"));

            // Verify Web databaseTagColorToAffineLabel foreground palette mapping for legacy, V2,
            // bare, palette-line, literal hex, and unknown colors without mutating stored colors.
            let cases = [
                ("00-tag-red", "var(--affine-tag-red)", 0xed3f3f),
                ("01-chip-red", "var(--affine-v2-chip-label-red)", 0xed3f3f),
                ("02-tag-teal", "var(--affine-tag-teal)", 0x7ae2d5),
                ("03-chip-teal", "var(--affine-v2-chip-label-teal)", 0x7ae2d5),
                ("04-tag-blue", "var(--affine-tag-blue)", 0x4f90ff),
                ("05-chip-blue", "var(--affine-v2-chip-label-blue)", 0x4f90ff),
                ("06-bare-blue", "--affine-tag-blue", 0x4f90ff),
                ("07-line-blue", "var(--affine-palette-line-blue)", 0x4f90ff),
                ("08-tag-yellow", "var(--affine-tag-yellow)", 0xffd338),
                (
                    "09-chip-yellow",
                    "var(--affine-v2-chip-label-yellow)",
                    0xffd338,
                ),
                ("10-tag-pink", "var(--affine-tag-pink)", 0xe660a4),
                (
                    "11-chip-magenta",
                    "var(--affine-v2-chip-label-magenta)",
                    0xe660a4,
                ),
                ("12-tag-white", "var(--affine-tag-white)", 0xffffff),
                (
                    "13-chip-white",
                    "var(--affine-v2-chip-label-white)",
                    0xffffff,
                ),
                ("14-tag-gray", "var(--affine-tag-gray)", 0xbfc0bf),
                ("15-chip-grey", "var(--affine-v2-chip-label-grey)", 0xbfc0bf),
                ("16-bare-grey", "--affine-v2-chip-label-grey", 0xbfc0bf),
                ("17-tag-orange", "var(--affine-tag-orange)", 0xffaf38),
                (
                    "18-chip-orange",
                    "var(--affine-v2-chip-label-orange)",
                    0xffaf38,
                ),
                ("19-tag-purple", "var(--affine-tag-purple)", 0x6e52df),
                (
                    "20-chip-purple",
                    "var(--affine-v2-chip-label-purple)",
                    0x6e52df,
                ),
                ("21-tag-green", "var(--affine-tag-green)", 0x7cc270),
                (
                    "22-chip-green",
                    "var(--affine-v2-chip-label-green)",
                    0x7cc270,
                ),
                ("23-custom-pink", "#D04796", 0xd04796),
                ("24-unknown", "var(--unknown-tag-color)", 0x1e96eb),
            ];
            let mut themed_state = DesktopAppState::seed_showcase(theme, "2026-12-05");
            for (id, color, _) in cases {
                themed_state
                    .store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: id.into(),
                            name: id.into(),
                            color: color.into(),
                        }),
                        1_764_300_950,
                    )
                    .expect("edit navigation")
                    .expect("create tag");
            }
            themed_state.store.load_navigation();
            themed_state.store.touch_meta();
            let themed_shell = ExplorerShell::open(1280, 1400, themed_state);
            themed_shell.click("desktop.explorer.nav.tags");
            themed_shell.update(|s, _, _| {
                for (id, raw_color, _) in cases {
                    assert_eq!(
                        s.state
                            .store
                            .views()
                            .tag(id)
                            .expect("tag definition")
                            .definition
                            .color,
                        raw_color
                    );
                }
            });
            let wheel = point(px(620.0), px(450.0));
            for (offset, (_, _, expected_rgb)) in cases.iter().enumerate() {
                let index = offset + 5;
                let bounds = themed_shell.bounds(&format!("desktop.explorer.group.{index}"));
                if bounds.bottom() > 1400.0 {
                    themed_shell.scroll(wheel, -2.0 * bounds.height);
                }
                assert_row_tag_dot(&themed_shell, index, *expected_rgb, label);
            }
            themed_shell.scroll(wheel, 1400.0);
            themed_shell.click("desktop.explorer.group.5");
            themed_shell.update(|s, _, _| {
                assert_eq!(
                    s.state.split.active().active_route(),
                    &DesktopRoute::Tag("00-tag-red".into())
                );
            });
        }
    }

    #[test]
    fn new_tag_defaults_rotate_nine_color_palette_and_match_preview_dot() {
        use affine_client::domain::tag_color::default_tag_color;

        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10"),
        );
        shell.click("desktop.explorer.nav.tags");

        let mut created = Vec::new();
        for key_name in ["q", "w"] {
            let expected_token = shell.update(|s, _, _| {
                let len = s.state.store.views().tags.len();
                (len, default_tag_color(len))
            });
            let expected_rgb = crate::doc_store::DesktopDocStore::resolve_tag_dot_color(
                expected_token.1,
                ThemeMode::Light,
            );
            let [_, er, eg, eb] = expected_rgb.to_be_bytes();

            shell.click("desktop.explorer.overview.create");
            shell.update(|_, window, _| {
                let b =
                    window.frame_snapshot().elements["desktop.explorer.overview.palette"].bounds;
                let image = window.render_to_image().expect("render new tag preview");
                let px = image
                    .get_pixel((b.x + b.width / 2.0) as u32, (b.y + b.height / 2.0) as u32)
                    .0;
                assert_eq!(px[..3], [er, eg, eb], "preview dot mismatch for {key_name}");
            });
            shell.key(key_name);
            shell.click("desktop.explorer.overview.save");
            let saved_color = shell.update(|s, _, _| {
                let views = s.state.store.views();
                assert_eq!(views.tags.len(), expected_token.0 + 1);
                views
                    .tags
                    .iter()
                    .find(|tag| tag.definition.name == key_name)
                    .expect("created tag")
                    .definition
                    .color
                    .clone()
            });
            assert_eq!(saved_color, expected_token.1);
            created.push(saved_color);
        }
        assert_ne!(created[0], created[1]);
    }
}

#[cfg(test)]
mod menu_popups {
    use super::*;
    use affine_i18n::Key;
    use ui_i18n::Locale;

    #[test]
    fn explorer_popups_open_below_their_buttons_inside_the_viewport() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        for (trigger_id, align_end) in [
            ("desktop.explorer.display", true),
            ("desktop.explorer.new_doc.menu", true),
            ("desktop.explorer.pinned.add", false),
        ] {
            let trigger = shell.bounds(trigger_id);
            shell.click(trigger_id);
            let menu = shell.bounds("desktop.explorer.menu");
            // The clip of the pane header does not cut a menu that opens from it.
            let mask = shell.update(|_, window, _| {
                window.frame_snapshot().elements["desktop.explorer.menu"].content_mask
            });
            assert!(
                mask.y <= menu.y && mask.bottom() >= menu.bottom(),
                "{trigger_id}: menu {menu:?} is clipped to {mask:?}"
            );
            assert!(
                menu.y >= trigger.y + trigger.height + 7.0,
                "{trigger_id}: menu {menu:?} overlaps trigger {trigger:?}"
            );
            let aligned_x = if align_end {
                trigger.x + trigger.width - menu.width
            } else {
                trigger.x
            }
            .clamp(8.0, 1280.0 - 8.0 - menu.width);
            assert!(
                (menu.x - aligned_x).abs() <= 1.0
                    && menu.x >= 8.0
                    && menu.x + menu.width <= 1272.0
                    && menu.y + menu.height <= 792.0,
                "{trigger_id}: menu {menu:?} is misaligned or outside the viewport"
            );
            shell.key("escape");
            assert!(!shell.contains("desktop.explorer.menu"));
        }
    }

    #[test]
    fn pane_header_switches_views_and_display_filters_and_selects_on_every_list() {
        for (route, doc) in [
            (DesktopRoute::AllDocs, "doc-sync"),
            (DesktopRoute::Collection("col-rust-core".into()), "doc-sync"),
            (DesktopRoute::Tag("architecture".into()), "doc-arch"),
        ] {
            let shell = ExplorerShell::open(
                1280,
                800,
                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
            );
            shell.update(|view, _, cx| {
                view.state.navigate_active_pane(route.clone());
                cx.notify();
            });
            shell.window.request_frame();

            let header = shell.bounds("desktop.workbench.topbar");
            assert_eq!(header.height, 52.0);
            let is_tag = matches!(route, DesktopRoute::Tag(_));
            for id in ["nav.docs", "nav.collections", "nav.tags", "display"] {
                let control = shell.bounds(&format!("desktop.explorer.{id}"));
                assert!(
                    (control.center_y() - header.center_y()).abs() <= 1.0,
                    "{route:?}: {id} at {control:?} is not on the header row {header:?}"
                );
            }
            let row = format!("desktop.list.doc.{doc}");
            if is_tag {
                for id in [
                    "desktop.explorer.masonry",
                    "desktop.explorer.grid",
                    "desktop.explorer.list",
                ] {
                    assert!(!shell.contains(id), "{route:?}: tag hides {id}");
                }
            } else {
                let toggle: Vec<_> = [
                    "desktop.explorer.masonry",
                    "desktop.explorer.grid",
                    "desktop.explorer.list",
                ]
                .into_iter()
                .map(|id| {
                    let button = shell.bounds(id);
                    assert_eq!((button.width, button.height), (24.0, 24.0), "{id}");
                    assert!((button.center_y() - header.center_y()).abs() <= 1.0, "{id}");
                    button.x
                })
                .collect();
                assert!(toggle[0] < toggle[1] && toggle[1] < toggle[2], "{route:?}");
                shell.click("desktop.explorer.masonry");
                assert!(shell.bounds(&row).height >= 148.0, "{route:?}: masonry");
                shell.click("desktop.explorer.grid");
                assert!(shell.bounds(&row).height >= 148.0, "{route:?}: grid");
                shell.click("desktop.explorer.list");
                assert!(shell.bounds(&row).height < 148.0, "{route:?}: list");
            }

            // Display menu omits the non-original Filter section and uses flyout submenus with
            // Right/Left/Escape keyboard semantics.
            shell.click("desktop.explorer.display");
            assert!(!shell.contains("desktop.explorer.display.filter"));
            shell.key("right");
            assert!(shell.contains("desktop.explorer.submenu"));
            assert!(shell.contains("desktop.explorer.display.group.createdAt"));
            shell.key("left");
            assert!(shell.contains("desktop.explorer.menu"));
            assert!(!shell.contains("desktop.explorer.submenu"));
            shell.key("right");
            assert!(shell.contains("desktop.explorer.submenu"));
            shell.key("escape");
            assert!(!shell.contains("desktop.explorer.menu"));
            assert!(!shell.contains("desktop.explorer.submenu"));

            // Hover across the gap keeps the flyout submenu open; hovering a parent non-submenu
            // item closes it.
            shell.click("desktop.explorer.display");
            let grouping = shell.bounds("desktop.explorer.display.grouping");
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(
                        px(grouping.x + grouping.width / 2.0),
                        px(grouping.center_y()),
                    ),
                    ..Default::default()
                }));
            shell.window.request_frame();
            assert!(shell.contains("desktop.explorer.submenu"));
            let submenu = shell.bounds("desktop.explorer.submenu");
            let gap_x = if submenu.right() < grouping.x {
                (submenu.right() + grouping.x) / 2.0
            } else {
                (grouping.right() + submenu.x) / 2.0
            };
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(gap_x), px(grouping.center_y())),
                    ..Default::default()
                }));
            shell.window.request_frame();
            assert!(
                shell.contains("desktop.explorer.submenu"),
                "{route:?}: crossing the submenu gap must not close the flyout"
            );
            let body_pill = shell.bounds("desktop.explorer.display.body");
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(
                        px(body_pill.x + body_pill.width / 2.0),
                        px(body_pill.center_y()),
                    ),
                    ..Default::default()
                }));
            shell.window.request_frame();
            assert!(
                !shell.contains("desktop.explorer.submenu"),
                "{route:?}: hovering a non-submenu control must close the flyout"
            );

            // As in `0.27.5`, the menu has no row that starts select mode.
            assert!(!shell.contains("desktop.explorer.select"), "{route:?}");
            shell.key("escape");
            assert!(!shell.contains("desktop.explorer.menu"));

            // Only All docs has the pinned filter bar entry.
            if route == DesktopRoute::AllDocs {
                shell.click("desktop.explorer.pinned.add");
                shell.click("desktop.explorer.pinned.filter");
                shell.key("escape");
                assert!(shell.contains("desktop.explorer.filters.cancel"));
            }
        }
    }

    #[test]
    fn explorer_row_button_flips_its_popup_above_near_the_bottom_edge() {
        use affine_store::directory::DocMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        for index in 0..24 {
            state.store.create_doc(
                &format!("Project note {index}"),
                DocMode::Page,
                None,
                1_796_385_600_000,
            );
        }
        let shell = ExplorerShell::open(1280, 800, state);
        let (trigger_id, trigger) = shell.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .iter()
                .filter(|(id, item)| {
                    ui::harness::local_id_of(id).starts_with("desktop.explorer.doc_menu.")
                        && item.bounds.y > 640.0
                        && item.bounds.y + item.bounds.height <= 792.0
                })
                .map(|(id, item)| (id.clone(), item.bounds))
                .max_by(|(_, a), (_, b)| a.y.total_cmp(&b.y))
                .expect("row button near the bottom edge")
        });
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(trigger.x + trigger.width / 2.0), px(trigger.center_y())),
                ..Default::default()
            }));
        shell.window.request_frame();
        shell.click(&trigger_id);
        let menu = shell.bounds("desktop.explorer.menu");
        assert!(
            (trigger.y - menu.y - menu.height - 8.0).abs() <= 1.0
                && (menu.x + menu.width - trigger.x - trigger.width).abs() <= 1.0
                && menu.y >= 8.0,
            "menu {menu:?} must open above the row button {trigger:?}"
        );
    }

    #[test]
    fn document_row_and_filter_menus_scroll_to_their_last_row_in_a_short_window_and_run_it() {
        let open = |height| {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
            ExplorerShell::open(1280, height, state)
        };
        let scroll_to_end = |shell: &ExplorerShell, panel: &str, height: f32| {
            let menu = shell.bounds(panel);
            assert!(menu.y >= 0.0 && menu.bottom() <= height, "{menu:?}");
            shell.scroll(point(px(menu.x + 20.0), px(menu.center_y())), -10_000.0);
            menu
        };
        let assert_inside = |shell: &ExplorerShell, row: &str, menu: ui::SnapshotRect| {
            let row = shell.bounds(row);
            assert!(row.y >= menu.y && row.bottom() <= menu.bottom(), "{row:?}");
        };

        let shell = open(210);
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: {
                    let row = shell.bounds("desktop.list.doc.doc-arch");
                    point(px(row.x + 60.0), px(row.center_y()))
                },
                ..Default::default()
            }));
        shell.window.request_frame();
        shell.click("desktop.explorer.doc_menu.doc-arch");
        let menu = scroll_to_end(&shell, "desktop.explorer.menu", 210.0);
        // Six rows need 216 px, and the window has 210 px.
        assert!(menu.height < 216.0, "{menu:?} must scroll");
        let trash = "desktop.explorer.menu.trash";
        assert_inside(&shell, trash, menu);
        shell.click(trash);
        assert!(!shell.contains("desktop.explorer.menu"));

        // A window under 280 px high shows no filter bar.
        let shell = open(300);
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        let menu = scroll_to_end(&shell, "desktop.explorer.filters.menu", 300.0);
        let last = "desktop.explorer.filters.menu.item.9";
        assert!(!shell.contains("desktop.explorer.filters.menu.item.10"));
        assert_inside(&shell, last, menu);
        shell.click(last);
        assert!(shell.contains("desktop.explorer.filters.filter.method.0"));
    }

    #[test]
    fn collection_row_menu_stays_inside_a_short_window() {
        let shell = ExplorerShell::open(
            1280,
            330,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.click("desktop.explorer.nav.collections");
        shell.click("desktop.explorer.overview.more.col-rust-core");
        for row in ["favorite", "delete"] {
            let row = shell.bounds(&format!("desktop.explorer.overview.menu.{row}"));
            assert!(row.y >= 0.0 && row.bottom() <= 330.0, "{row:?}");
        }
    }

    #[test]
    fn document_row_menu_trash_row_stays_neutral_under_the_pointer() {
        // `explorer/docs-view/more-menu.tsx` of `0.27.5` gives this item no `type="danger"`.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        let palette = crate::palette_for(ThemeMode::Light);
        let hover = |id: &str| {
            let row = shell.bounds(id);
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(row.x + 60.0), px(row.center_y())),
                    ..Default::default()
                }));
            shell.window.request_frame();
        };
        hover("desktop.list.doc.doc-arch");
        shell.click("desktop.explorer.doc_menu.doc-arch");
        let trash = "desktop.explorer.menu.trash";
        hover(trash);
        let row = shell.bounds(trash);
        shell.update(|_, window, _| {
            let scene = window.rendered_scene();
            let has_fill = |color: ui::Hsla| {
                scene.quads.iter().any(|quad| {
                    let center = quad.bounds.center();
                    (row.x..row.right()).contains(&center.x.0)
                        && (row.y..row.bottom()).contains(&center.y.0)
                        && quad.background == color.into()
                })
            };
            assert!(has_fill(palette.hover_color));
            assert!(!has_fill(palette.danger_soft));
        });
    }

    #[test]
    fn explorer_tag_popups_leave_their_triggers_visible() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.shift_click("desktop.list.doc.doc-arch");
        shell.click("desktop.explorer.select_all");
        let tag_action = "desktop.explorer.add_tag";
        shell.click(tag_action);
        let menu = shell.bounds("desktop.explorer.menu");
        let trigger = shell.bounds(tag_action);
        assert!(menu.y >= trigger.y + trigger.height + 7.0);
        shell.key("escape");
        shell.update(|s, _, cx| {
            s.state
                .navigate_active_pane(DesktopRoute::Tag("rust".into()));
            cx.notify();
        });
        shell.window.request_frame();
        let tag_chip = "desktop.explorer.breadcrumb.tag";
        shell.click(tag_chip);
        let menu = shell.bounds("desktop.explorer.menu");
        let trigger = shell.bounds(tag_chip);
        assert!(menu.y >= trigger.y + trigger.height + 7.0);
    }
    #[test]
    fn overview_row_menus_show_leading_icons_and_dynamic_favorite_copy() {
        let shot_dir = std::env::var_os("AFFINE_OVERVIEW_MENU_SHOT_DIR").map(PathBuf::from);
        if let Some(ref dir) = shot_dir {
            std::fs::create_dir_all(dir).expect("create overview menu shot dir");
        }
        let locale = Locale::En;
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        let palette = crate::palette_for(ThemeMode::Light);
        let inspect_icon = |shell: &ExplorerShell, id: &str| {
            let b = shell.bounds(id);
            shell.update(|_, window, _| {
                window
                    .rendered_scene()
                    .monochrome_sprites
                    .iter()
                    .filter(|s| {
                        let sb = s.bounds;
                        sb.origin.x.0 >= b.x
                            && sb.origin.x.0 < b.x + 32.0
                            && sb.origin.y.0 >= b.y
                            && sb.origin.y.0 + sb.size.height.0 <= b.bottom()
                    })
                    // Equal-order monochrome sprites sort by atlas tile_id, not x.
                    // Pick the leftmost sprite to hit the leading icon instead of a text glyph.
                    .min_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0))
                    .map(|s| (s.bounds.origin.x.0, s.bounds.size.width.0, s.color))
            })
        };

        // Collections row menu: unfavorited -> "Add to favorites", all 5 items have aligned 20px icons.
        shell.click("desktop.explorer.nav.collections");
        shell.click("desktop.explorer.overview.more.col-rust-core");
        let fav_text = shell.update(|_, window, _| {
            window.frame_snapshot().elements["desktop.explorer.overview.menu.favorite"]
                .text
                .clone()
        });
        assert_eq!(
            fav_text.as_deref(),
            Some(Key::ShellWorkbenchAddToFavourites.t(locale))
        );
        let col_items = [
            "desktop.explorer.overview.menu.favorite",
            "desktop.explorer.overview.menu.new_page",
            "desktop.explorer.overview.menu.tab",
            "desktop.explorer.overview.menu.split",
            "desktop.explorer.overview.menu.delete",
        ];
        let base_bounds = shell.bounds(col_items[0]);
        let (base_icon_x, base_icon_w, _) = inspect_icon(&shell, col_items[0]).expect("fav icon");
        assert!((base_icon_w - 20.0).abs() <= 0.5);
        for id in &col_items {
            let b = shell.bounds(id);
            assert_eq!(
                (b.x, b.width, b.height),
                (base_bounds.x, base_bounds.width, base_bounds.height),
                "{id}"
            );
            let (ix, iw, color) = inspect_icon(&shell, id).expect("leading icon");
            assert!((ix - base_icon_x).abs() <= 0.5, "{id}: icon x misaligned");
            assert!((iw - 20.0).abs() <= 0.5, "{id}: icon size != 20");
            if id.ends_with(".delete") {
                assert_eq!(
                    color, palette.icon_primary,
                    "{id}: delete icon must be neutral at rest"
                );
            }
        }
        let col_del = shell.bounds("desktop.explorer.overview.menu.delete");
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(col_del.x + col_del.width / 2.0),
                    px(col_del.y + col_del.height / 2.0),
                ),
                ..Default::default()
            }));
        shell.window.request_frame();
        let (_, _, col_del_hover_color) =
            inspect_icon(&shell, "desktop.explorer.overview.menu.delete")
                .expect("hovered collection delete icon");
        assert_eq!(col_del_hover_color, palette.danger);
        let col_del_hover_soft = shell.update(|_, window, _| {
            window.rendered_scene().quads.iter().any(|quad| {
                let c = quad.bounds.center();
                c.x.0 >= col_del.x
                    && c.x.0 <= col_del.right()
                    && c.y.0 >= col_del.y
                    && c.y.0 <= col_del.bottom()
                    && quad.background == palette.danger_soft.into()
            })
        });
        assert!(col_del_hover_soft);
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(0.0), px(0.0)),
                ..Default::default()
            }));
        shell.window.request_frame();

        // Toggle favorite -> reopen row menu -> "Remove from favorites" with accent star.
        shell.click("desktop.explorer.overview.menu.favorite");
        shell.click("desktop.explorer.overview.more.col-rust-core");
        let fav_text_after = shell.update(|_, window, _| {
            window.frame_snapshot().elements["desktop.explorer.overview.menu.favorite"]
                .text
                .clone()
        });
        assert_eq!(
            fav_text_after.as_deref(),
            Some(Key::ShellWorkbenchRemoveFromFavourites.t(locale))
        );
        let (_, _, fav_color) = inspect_icon(&shell, "desktop.explorer.overview.menu.favorite")
            .expect("favorited icon");
        assert_eq!(fav_color, palette.accent);
        shell.update(|_, window, _| {
            let violations = ui::audit_frame_snapshot(window.frame_snapshot());
            assert!(violations.is_empty(), "{violations:?}");
            if let Some(ref dir) = shot_dir {
                let img = window
                    .render_to_image()
                    .expect("render collection menu png");
                assert_eq!(img.dimensions(), (1280, 800));
                img.save(dir.join("collection-row-menu-favorited.png"))
                    .expect("save collection menu screenshot");
            }
        });
        shell.key("escape");

        // Tag row menu: Delete icon is neutral at rest and switches to danger on hover.
        shell.click("desktop.explorer.nav.tags");
        shell.click("desktop.explorer.overview.more.architecture");
        let (_, tag_del_w, tag_del_color) =
            inspect_icon(&shell, "desktop.explorer.overview.menu.delete").expect("tag delete icon");
        assert!((tag_del_w - 20.0).abs() <= 0.5);
        assert_eq!(tag_del_color, palette.icon_primary);
        let tag_del = shell.bounds("desktop.explorer.overview.menu.delete");
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(tag_del.x + tag_del.width / 2.0),
                    px(tag_del.y + tag_del.height / 2.0),
                ),
                ..Default::default()
            }));
        shell.window.request_frame();
        let (_, _, tag_del_hover_color) =
            inspect_icon(&shell, "desktop.explorer.overview.menu.delete")
                .expect("hovered tag delete icon");
        assert_eq!(tag_del_hover_color, palette.danger);
        let tag_del_hover_soft = shell.update(|_, window, _| {
            window.rendered_scene().quads.iter().any(|quad| {
                let c = quad.bounds.center();
                c.x.0 >= tag_del.x
                    && c.x.0 <= tag_del.right()
                    && c.y.0 >= tag_del.y
                    && c.y.0 <= tag_del.bottom()
                    && quad.background == palette.danger_soft.into()
            })
        });
        assert!(tag_del_hover_soft);
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(0.0), px(0.0)),
                ..Default::default()
            }));
        shell.window.request_frame();
        shell.update(|_, window, _| {
            let violations = ui::audit_frame_snapshot(window.frame_snapshot());
            assert!(violations.is_empty(), "{violations:?}");
            if let Some(ref dir) = shot_dir {
                let img = window.render_to_image().expect("render tag menu png");
                assert_eq!(img.dimensions(), (1280, 800));
                img.save(dir.join("tag-row-menu.png"))
                    .expect("save tag menu screenshot");
            }
        });
    }
}

#[cfg(test)]
mod explorer_interactions {
    use super::*;

    #[test]
    fn explorer_menus_follow_their_triggers_on_the_first_resized_frame() {
        for trigger in ["desktop.explorer.add_tag", "desktop.explorer.new_doc.menu"] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
            state.sidebar.open = true;
            state.sidebar.width = 440.0;
            let shell = ExplorerShell::open(1280, 800, state);
            if trigger == "desktop.explorer.add_tag" {
                shell.shift_click("desktop.list.doc.doc-arch");
                shell.click("desktop.explorer.select_all");
            }
            shell.click(trigger);
            let before = shell.bounds(trigger);
            ui::PlatformWindow::resize(&mut shell.window.clone(), size(px(860.0), px(600.0)));
            shell.window.request_frame();
            let (button, menu) = shell.update(|_, window, _| {
                let snap = window.frame_snapshot();
                (
                    snap.elements[trigger].bounds,
                    snap.elements["desktop.explorer.menu"].bounds,
                )
            });
            assert_ne!(button, before, "{trigger} moved when the window resized");
            assert!(
                menu.y >= button.bottom() + 7.0,
                "{trigger}: {button:?}, {menu:?}"
            );
            if trigger == "desktop.explorer.new_doc.menu" {
                let right = |bounds: ui::SnapshotRect| bounds.x + bounds.width;
                assert!(
                    (right(menu) - right(button)).abs() <= 1.0,
                    "{button:?}, {menu:?}"
                );
            } else {
                assert!((menu.x - button.x).abs() <= 1.0, "{button:?}, {menu:?}");
            }
        }
    }

    #[test]
    fn explorer_row_menu_tracks_visible_rows_and_closes_on_scroll_out() {
        use affine_store::directory::DocMode;

        const MENU: &str = "desktop.explorer.menu";
        for delta in [40.0_f32, 350.0, 650.0, 1400.0] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
            for index in 0..48 {
                state.store.create_doc(
                    format!("Project note {index}"),
                    DocMode::Page,
                    None,
                    1_796_385_600_000 + index,
                );
            }
            let shell = ExplorerShell::open(1280, 800, state);
            let (trigger_id, trigger) = shell.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find_map(|(id, item)| {
                        let offset = item.bounds.y - item.content_mask.y;
                        (ui::harness::local_id_of(id).starts_with("desktop.explorer.doc_menu.")
                            && (245.0..305.0).contains(&offset))
                        .then(|| (id.clone(), item.bounds))
                    })
                    .expect("row trigger a few rows below the scroll viewport top")
            });
            let cursor = point(px(trigger.x + trigger.width / 2.0), px(trigger.center_y()));
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: cursor,
                    ..Default::default()
                }));
            shell.window.request_frame();
            shell.click(&trigger_id);
            let old_menu = shell.bounds(MENU);
            let info = shell.bounds("desktop.explorer.menu.info");
            let stale_click = point(px(info.x + info.width / 2.0), px(info.center_y()));

            let wheel = point(px(560.0), px(350.0));
            if delta == 350.0 {
                save_pinned_frame(&shell, "row-menu-open.png", (1280, 800));
            }
            shell.scroll(wheel, -delta);
            if delta == 350.0 {
                save_pinned_frame(&shell, "row-menu-after-scroll.png", (1280, 800));
            }
            if delta == 40.0 {
                let moved_menu = shell.bounds(MENU);
                let moved_trigger = shell.bounds(&trigger_id);
                assert!((old_menu.y - moved_menu.y - delta).abs() <= 1.0);
                assert!((moved_menu.y - moved_trigger.bottom() - 8.0).abs() <= 1.0);
                shell.click("desktop.explorer.menu.info");
                assert!(shell.contains("desktop.header.dialog"));
                assert!(!shell.contains(MENU));
            } else {
                assert!(
                    !shell.contains(MENU),
                    "orphaned menu after scrolling {delta} px"
                );
                shell.click_at(stale_click);
                assert!(
                    !shell.contains("desktop.header.dialog"),
                    "stale menu hit after {delta} px"
                );
            }
        }
    }

    #[test]
    fn journal_icon_uses_the_date_and_takes_precedence_over_document_mode() {
        use affine_store::directory::DocMode;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
        let mut doc = state
            .store
            .get_doc("doc-board")
            .expect("showcase doc")
            .meta
            .clone();
        for (mode, icon) in [
            (DocMode::Page, crate::DOC_ICON_SVG),
            (DocMode::Edgeless, crate::EDGELESS_ICON_SVG),
        ] {
            doc.default_mode = mode;
            doc.journal_date = None;
            let today = &state.today_date;
            assert_eq!(
                crate::views_extra::docs_explorer::rows::doc_icon(&doc, today),
                icon
            );
            for (date, glyph) in [
                ("2026-12-04", ui_tokens::icons::YESTERDAY),
                ("2026-12-05", ui_tokens::icons::TODAY),
                ("2026-12-06", ui_tokens::icons::TOMORROW),
            ] {
                doc.journal_date = Some(date.into());
                assert_eq!(
                    crate::views_extra::docs_explorer::rows::doc_icon(&doc, today),
                    glyph.svg.as_bytes(),
                );
            }
        }
    }

    #[test]
    fn collection_breadcrumb_and_row_info_follow_the_display_language() {
        for (locale, collection, info) in [
            ("en", "Collections", "View Info"),
            ("zh-Hans", "精选", "查看信息"),
            ("ja", "コレクション", "情報を見る"),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05");
            state.display_language = locale.into();
            let shell = ExplorerShell::open(1280, 800, state);
            let row_menu = shell.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .find(|id| {
                        ui::harness::local_id_of(id).starts_with("desktop.explorer.doc_menu.")
                    })
                    .expect("visible row menu button")
                    .clone()
            });
            let trigger = shell.bounds(&row_menu);
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(trigger.x + trigger.width / 2.0), px(trigger.center_y())),
                    ..Default::default()
                }));
            shell.window.request_frame();
            shell.click(&row_menu);
            let label = |id: &str| {
                shell.update(|_, window, _| window.frame_snapshot().elements[id].text.clone())
            };
            assert_eq!(label("desktop.explorer.menu.info").as_deref(), Some(info));

            shell.key("escape");
            shell.update(|view, _, cx| {
                view.state
                    .navigate_active_pane(DesktopRoute::Collection("col-rust-core".into()));
                cx.notify();
            });
            shell.window.request_frame();
            assert_eq!(
                label("desktop.explorer.breadcrumb.collections").as_deref(),
                Some(collection)
            );
        }
    }

    #[test]
    fn collection_header_places_actions_after_the_breadcrumb_and_returns_to_the_overview() {
        for (theme, label) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let shell = ExplorerShell::open(
                1280,
                800,
                DesktopAppState::seed_showcase(theme, "2026-12-05"),
            );
            let collection = DesktopRoute::Collection("col-rust-core".into());
            shell.update(|view, _, cx| {
                view.state.navigate_active_pane(collection);
                cx.notify();
            });
            shell.window.request_frame();

            let breadcrumb = "desktop.explorer.breadcrumb.collections";
            let edit = "desktop.explorer.collection.edit";
            assert!(shell.bounds(breadcrumb).x < shell.bounds(edit).x);
            let new_doc = shell.bounds("desktop.explorer.new_doc");
            let modes = shell.bounds("desktop.explorer.new_doc.menu");
            assert!(shell.bounds(edit).x < new_doc.x && new_doc.x < modes.x);
            save_pinned_frame(
                &shell,
                &format!("after-collection-breadcrumb-{label}.png"),
                (1280, 800),
            );

            shell.click(breadcrumb);
            assert!(shell.contains("desktop.explorer.group.0"));
            shell.update(|view, _, _| {
                assert_eq!(
                    view.state.split.active().active_route(),
                    &DesktopRoute::AllDocs
                );
            });
        }
    }

    #[test]
    fn tag_search_accepts_word_navigation_and_deletion_shortcuts() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.click("desktop.explorer.nav.tags");
        shell.click("desktop.explorer.group.0");
        shell.click("desktop.explorer.breadcrumb.tag");
        let search_text = || {
            shell.update(|_, window, _| {
                window.frame_snapshot().elements["desktop.explorer.tag_search"]
                    .text
                    .clone()
            })
        };
        for (keys, expected) in [
            (&["alt-backspace"][..], "alpha "),
            (&["ctrl-backspace"][..], "alpha "),
            (&["alt-left", "alt-delete"][..], "alpha "),
            (&["ctrl-left", "ctrl-delete"][..], "alpha "),
            (&["cmd-left", "alt-delete"][..], " beta"),
            (&["home", "cmd-right", "alt-backspace"][..], "alpha "),
        ] {
            shell.key("ctrl-a");
            for key in ["a", "l", "p", "h", "a", "space-> ", "b", "e", "t", "a"] {
                shell.key(key);
            }
            assert_eq!(search_text().as_deref(), Some("alpha beta"));
            for key in keys {
                shell.key(key);
            }
            assert_eq!(search_text().as_deref(), Some(expected), "{keys:?}");
        }
    }

    #[test]
    fn all_docs_list_drag_handle_keeps_alignment_drags_to_sidebar_and_hides_in_select() {
        const ROW: &str = "desktop.list.doc.doc-arch";
        const HANDLE: &str = "desktop.explorer.drag_handle.doc-arch";
        const FAV_HEADER: &str = "desktop.sidebar.sec.favorites";

        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );

        let header_x = shell
            .update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find(|(id, _)| {
                        ui::harness::local_id_of(id).starts_with("desktop.explorer.group_header.")
                    })
                    .map(|(_, el)| el.bounds.x)
            })
            .expect("group header");
        let row_bounds = shell.bounds(ROW);
        assert_eq!(row_bounds.x, header_x);

        // Hover the row so the six-dot drag handle becomes visible and interactive in the left gutter.
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(row_bounds.x + row_bounds.width / 2.0),
                    px(row_bounds.y + row_bounds.height / 2.0),
                ),
                ..Default::default()
            }));
        shell.window.request_frame();

        let handle_bounds = shell.bounds(HANDLE);
        assert!(handle_bounds.width >= 24.0 && handle_bounds.height >= 32.0);
        assert!((row_bounds.x - (handle_bounds.x + handle_bounds.width)).abs() <= 0.5);
        shell.update(|_, window, _| {
            let violations = ui::audit_frame_snapshot(window.frame_snapshot());
            assert!(violations.is_empty(), "{violations:?}");
        });

        // Dragging from the drag handle onto the Favorites sidebar section favorites the doc.
        let from = point(
            px(handle_bounds.x + handle_bounds.width / 2.0),
            px(handle_bounds.y + handle_bounds.height / 2.0),
        );
        let fav_bounds = shell.bounds(FAV_HEADER);
        let to = point(
            px(fav_bounds.x + fav_bounds.width / 2.0),
            px(fav_bounds.y + fav_bounds.height / 2.0),
        );
        shell
            .window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        shell.window.request_frame();
        shell
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        shell.window.request_frame();
        shell.update(|view, _, _| {
            assert!(
                view.state
                    .store
                    .get_doc("doc-arch")
                    .is_some_and(|doc| doc.meta.is_favorite)
            );
        });

        // Select mode hides the drag handle while keeping row alignment invariant.
        shell.shift_click(ROW);
        assert!(!shell.contains(HANDLE));
        assert_eq!(shell.bounds(ROW).x, header_x);
        shell.key("escape");
        assert!(shell.contains(HANDLE));
        assert_eq!(shell.bounds(ROW).x, header_x);

        // Clicking the drag handle without dragging opens the document like clicking the row.
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(row_bounds.x + row_bounds.width / 2.0),
                    px(row_bounds.y + row_bounds.height / 2.0),
                ),
                ..Default::default()
            }));
        shell.window.request_frame();
        shell.click(HANDLE);
        shell.update(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Doc("doc-arch".into())
            );
        });
    }
}

#[cfg(test)]
mod pinned_bar {
    use super::*;

    #[test]
    fn pinned_bar_keeps_pin_order_lists_unpinned_options_and_skips_deleted_collections() {
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
        );
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.add_option.col-whiteboards");
        shell.click("desktop.explorer.pinned.add");
        assert!(!shell.contains("desktop.explorer.pinned.add_option.col-whiteboards"));
        shell.click("desktop.explorer.pinned.add_option.col-rust-core");

        let x = |id: &str| {
            shell
                .bounds(&format!("desktop.explorer.pinned.item.{id}"))
                .x
        };
        assert!(x("col-whiteboards") < x("col-rust-core"));

        shell.update(|view, _, cx| {
            assert!(view.state.store.delete_collection("col-whiteboards"));
            cx.notify();
        });
        shell.window.request_frame();
        assert!(!shell.contains("desktop.explorer.pinned.item.col-whiteboards"));
        assert!(shell.contains("desktop.explorer.pinned.item.col-rust-core"));
    }
}

#[test]
fn filter_menus_follow_their_button_through_resizes_and_keep_it_for_the_next_menu() {
    use ui::PlatformWindow as _;

    const MENU: &str = "desktop.explorer.filters.menu";
    let mut shell = ExplorerShell::open(
        1024,
        768,
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03"),
    );
    // A menu opens 4 px below its button, at the start edge of the button. The bounds of the
    // button exclude a border of at most 1 px.
    let assert_below = |shell: &ExplorerShell, trigger: &str, context: &str| {
        let (menu, button) = (shell.bounds(MENU), shell.bounds(trigger));
        assert!(
            (menu.x - button.x).abs() <= 1.0,
            "{context}: {menu:?} {button:?}"
        );
        let gap = menu.y - (button.y + button.height);
        assert!((3.0..=5.0).contains(&gap), "{context}: {menu:?} {button:?}");
    };
    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");
    assert_below(&shell, "desktop.explorer.filters.add_filter", "add filter");
    // `Add Filter Rule` lists `Tags` at index 2.
    shell.click("desktop.explorer.filters.menu.item.2");
    let method = "desktop.explorer.filters.filter.method.0";
    shell.click(method);
    assert_below(&shell, method, "method");
    for (step, (width, height, sidebar)) in [(1600.0, 900.0, true), (1100.0, 720.0, false)]
        .into_iter()
        .enumerate()
    {
        shell.window.resize(size(px(width), px(height)));
        shell.update(|view, _, cx| {
            view.state.sidebar.open = sidebar;
            cx.notify();
        });
        shell.window.request_frame();
        shell.window.request_frame();
        assert_below(&shell, method, &format!("resize {step}"));
    }
    // The value menu that a method row opens keeps the method button as its anchor.
    shell.click("desktop.explorer.filters.menu.item.0");
    if shell.contains(MENU) {
        assert_below(&shell, method, "next menu");
    }
    shell.key("escape");
    assert!(!shell.contains(MENU));
}

#[cfg(test)]
mod people_filters {
    use super::{DesktopAppState, ExplorerShell, ThemeMode};

    const DOCS: [&str; 2] = ["doc-arch", "doc-sync"];

    fn people_filter_state() -> DesktopAppState {
        use affine_store::workspace_db::WorkspaceDbTableName;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let store = &mut state.store;
        store.workspaces[store.active_workspace_idx].kind = crate::WorkspaceKind::Cloud;
        for (id, creator, updater) in [(DOCS[0], "lin", "mei"), (DOCS[1], "mei", "lin")] {
            store
                .directory
                .db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::DocProperties,
                    &serde_json::json!({"id": id, "createdBy": creator, "updatedBy": updater}),
                )
                .unwrap();
        }
        store.touch_meta();
        store.set_member_labels([
            ("lin".into(), "Lin Chen".into()),
            ("mei".into(), "Mei Zhou".into()),
        ]);
        state
    }

    fn member_option(shell: &ExplorerShell, menu: &str, label: &str) -> Option<String> {
        let prefix = format!("{menu}.item.");
        shell.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .iter()
                .find(|(id, element)| {
                    ui::harness::local_id_of(id).starts_with(&prefix)
                        && element.text.as_deref() == Some(label)
                })
                .map(|(id, _)| id.clone())
        })
    }

    #[test]
    fn people_filters_search_select_and_clear_created_and_updated_documents() {
        const MENU: &str = "desktop.explorer.filters.menu";
        const VALUE: &str = "desktop.explorer.filters.filter.value.0";
        let shell = ExplorerShell::open(1280, 800, people_filter_state());
        let option = |label: &str| member_option(&shell, MENU, label);
        let summary = || {
            shell.update(|_, window, _| {
                window.frame_snapshot().elements[VALUE]
                    .text
                    .clone()
                    .unwrap()
            })
        };
        let shown = |label, step, docs: &[&str]| {
            for doc in DOCS {
                assert_eq!(
                    shell.contains(&format!("desktop.list.doc.{doc}")),
                    docs.contains(&doc),
                    "{label}, {step}: {doc}"
                );
            }
        };
        for (label, first, second) in [
            ("Created by", DOCS[0], DOCS[1]),
            ("Last edited by", DOCS[1], DOCS[0]),
        ] {
            shell.click("desktop.explorer.pinned.add");
            shell.click("desktop.explorer.pinned.filter");
            shell.click(&option(label).expect("author filter"));
            assert!(shell.contains(&format!("{MENU}.search")));
            for key in ["m", "e", "i"] {
                shell.key(key);
            }
            assert!(option("Lin Chen").is_none());
            assert!(option("Mei Zhou").is_some());
            shell.key("down");
            shell.key("enter");
            assert_eq!(summary(), "Mei Zhou");
            shown(label, "keyboard selection", &[second]);

            shell.key("ctrl-a");
            shell.key("backspace");
            shell.click(&option("Lin Chen").expect("second member"));
            assert_eq!(summary(), "Mei Zhou, Lin Chen");
            shown(label, "multi-select", &DOCS);
            shell.click(&option("Mei Zhou").expect("selected member"));
            assert_eq!(summary(), "Lin Chen");
            shown(label, "deselection", &[first]);
            shell.click(&format!("{MENU}.clear"));
            assert_eq!(summary(), "Empty");
            shown(label, "clear", &[]);
            shell.key("escape");
            assert!(!shell.contains(MENU));
            shell.click("desktop.explorer.filters.cancel");
            shown(label, "cancel", &DOCS);
        }
    }

    #[test]
    fn same_name_members_filter_documents_by_distinct_ids() {
        use affine_store::workspace_db::WorkspaceDbTableName;

        let mut state = people_filter_state();
        let store = &mut state.store;
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({"id": DOCS[1], "createdBy": "lin-work", "updatedBy": "lin"}),
            )
            .unwrap();
        store.touch_meta();
        store.set_member_labels([("lin-work".into(), "Lin Chen".into())]);
        let shell = ExplorerShell::open(1280, 800, state);
        const MENU: &str = "desktop.explorer.filters.menu";
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        shell.click(&member_option(&shell, MENU, "Created by").unwrap());
        for key in ["l", "i", "n"] {
            shell.key(key);
        }
        let members = shell.update(|_, window, _| {
            let mut rows: Vec<_> = window
                .frame_snapshot()
                .elements
                .iter()
                .filter(|(id, element)| {
                    ui::harness::local_id_of(id).starts_with(&format!("{MENU}.item."))
                        && element.text.as_deref() == Some("Lin Chen")
                })
                .map(|(id, _)| id.clone())
                .collect();
            rows.sort();
            rows
        });
        assert_eq!(members.len(), 2);
        for (index, member) in members.iter().enumerate() {
            shell.click(member);
            for (doc_index, doc) in DOCS.iter().enumerate() {
                assert_eq!(
                    shell.contains(&format!("desktop.list.doc.{doc}")),
                    doc_index == index
                );
            }
            shell.click(member);
        }
    }

    #[test]
    fn collection_editor_searches_members_and_previews_matching_documents() {
        const MENU: &str = "desktop.collection_editor.menu";
        const VALUE: &str = "desktop.collection_editor.filter.value.0";
        let shell = ExplorerShell::open(1280, 800, people_filter_state());
        for (label, matching) in [("Created by", DOCS[0]), ("Last edited by", DOCS[1])] {
            shell.update(|view, _, cx| {
                assert!(
                    view.state
                        .open_collection_editor("col-rust-core", Some(true))
                );
                let editor = view.state.collection_editor.as_mut().unwrap();
                editor.value.filters.clear();
                editor.value.allow_list.clear();
                cx.notify();
            });
            shell.window.request_frame();
            shell.click("desktop.collection_editor.add_filter");
            shell.click(&member_option(&shell, MENU, label).expect("author filter"));
            assert!(shell.contains(&format!("{MENU}.search")));
            for key in ["l", "i", "n"] {
                shell.key(key);
            }
            assert!(member_option(&shell, MENU, "Mei Zhou").is_none());
            shell.key("down");
            shell.key("enter");
            shell.update(|view, window, _| {
                let editor = view.state.collection_editor.as_ref().unwrap();
                assert_eq!(
                    window.frame_snapshot().elements[VALUE].text.as_deref(),
                    Some("Lin Chen")
                );
                let ids = view.state.store.filtered_doc_ids(&editor.value);
                assert_eq!(ids, [matching]);
            });
            shell.click(&format!("{MENU}.clear"));
            assert!(shell.contains("desktop.collection_editor.preview.no_results"));
            shell.key("escape");
            assert!(!shell.contains(MENU));
            shell.click("desktop.collection_editor.cancel");
        }
    }

    #[test]
    fn display_menu_orders_tags_first_with_extended_properties_and_renders_across_views() {
        let (mut state, status_id, _) = super::seed_with_custom_properties(ThemeMode::Light);
        assert!(state.store.set_doc_is_template("doc-sync", true));
        assert!(state.store.set_doc_edgeless_color_theme("doc-sync", "dark"));
        let shell = ExplorerShell::open(1280, 800, state);

        // Open Display menu and verify JS 0.27.5 property order:
        // Group 1 (SystemPropertyTypes): tags, createdBy, updatedBy, updatedAt, createdAt,
        // edgelessTheme, pageWidth, template.
        // Group 2 (workspace properties): docPrimaryMode, journal, custom properties.
        shell.click("desktop.explorer.display");
        assert!(shell.contains("desktop.explorer.menu"));

        let ordered_ids = [
            "desktop.explorer.display.prop.system:tags",
            "desktop.explorer.display.prop.system:createdBy",
            "desktop.explorer.display.prop.system:updatedBy",
            "desktop.explorer.display.prop.system:updatedAt",
            "desktop.explorer.display.prop.system:createdAt",
            "desktop.explorer.display.prop.system:edgelessTheme",
            "desktop.explorer.display.prop.system:pageWidth",
            "desktop.explorer.display.prop.system:template",
            "desktop.explorer.display.prop.system:docPrimaryMode",
            "desktop.explorer.display.prop.system:journal",
        ];
        let mut prev: Option<(f32, f32)> = None;
        for id in ordered_ids {
            assert!(shell.contains(id), "missing display property pill {id}");
            let b = shell.bounds(id);
            if let Some((px, py)) = prev {
                let ordered = b.y > py + 1.0 || ((b.y - py).abs() <= 1.0 && b.x > px);
                assert!(
                    ordered,
                    "expected {id} ({b:?}) after previous pill ({px}, {py})"
                );
            }
            prev = Some((b.x, b.y));
        }
        let custom_pill = format!("desktop.explorer.display.prop.property:{status_id}");
        assert!(shell.contains(&custom_pill));
        let journal_b = shell.bounds("desktop.explorer.display.prop.system:journal");
        let custom_b = shell.bounds(&custom_pill);
        assert!(
            custom_b.y > journal_b.y + 1.0
                || ((custom_b.y - journal_b.y).abs() <= 1.0 && custom_b.x > journal_b.x),
            "expected custom property ({custom_b:?}) after Journal ({journal_b:?})"
        );

        // Close Display menu and verify List, Grid, and Masonry each manage their own
        // DisplayPreference: toggling Template and Edgeless theme on/off shows and hides
        // the rendered badges independently in every view.
        shell.key("escape");
        assert!(!shell.contains("desktop.explorer.menu"));

        let badge_text = |id: &str| {
            shell.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .and_then(|element| element.text.clone())
            })
        };

        for view_btn in [
            "desktop.explorer.list",
            "desktop.explorer.grid",
            "desktop.explorer.masonry",
        ] {
            shell.click(view_btn);
            assert!(shell.contains("desktop.list.doc.doc-sync"), "{view_btn}");
            assert!(
                !shell.contains("desktop.list.doc.doc-sync.badge.template")
                    && !shell.contains("desktop.list.doc.doc-sync.badge.edgeless_theme"),
                "{view_btn} before toggle should hide Template/Edgeless theme badges"
            );

            shell.click("desktop.explorer.display");
            for prop in [
                "desktop.explorer.display.prop.system:template",
                "desktop.explorer.display.prop.system:edgelessTheme",
                "desktop.explorer.display.prop.system:updatedBy",
            ] {
                shell.click(prop);
            }
            shell.key("escape");

            assert_eq!(
                badge_text("desktop.list.doc.doc-sync.badge.template").as_deref(),
                Some("Template"),
                "{view_btn} should render Template badge on doc-sync"
            );
            assert_eq!(
                badge_text("desktop.list.doc.doc-sync.badge.edgeless_theme").as_deref(),
                Some("Dark"),
                "{view_btn} should render Dark Edgeless theme badge on doc-sync"
            );
            assert!(
                !shell.contains("desktop.list.doc.doc-arch.badge.template"),
                "{view_btn} non-template doc-arch should not render Template badge"
            );
            assert_eq!(
                badge_text("desktop.list.doc.doc-arch.badge.edgeless_theme").as_deref(),
                Some("Auto"),
                "{view_btn} default-theme doc-arch should render Auto Edgeless theme badge"
            );

            shell.click("desktop.explorer.display");
            for prop in [
                "desktop.explorer.display.prop.system:template",
                "desktop.explorer.display.prop.system:edgelessTheme",
            ] {
                shell.click(prop);
            }
            shell.key("escape");

            assert!(
                !shell.contains("desktop.list.doc.doc-sync.badge.template")
                    && !shell.contains("desktop.list.doc.doc-sync.badge.edgeless_theme"),
                "{view_btn} after disabling should remove Template/Edgeless theme badges"
            );
        }
    }

    #[test]
    fn explorer_cache_and_narrow_viewport_handle_local_cloud_members_and_direct_property_writes() {
        use affine_client::domain::EdgelessThemeValue;
        use affine_store::workspace_db::{
            CollectionFilter, WorkspaceCollection, WorkspaceDbTableName,
        };
        use ui_i18n::Locale;

        use crate::views_extra::{
            doc_order::DocOrder,
            docs_explorer::cache::{ExplorerOrderLru, RevSet},
        };

        // 1. Local workspace: createdBy/updatedBy are None (no "Local user"), created_label has
        // no "Created " prefix, and set_doc_is_template / set_doc_edgeless_color_theme take effect.
        let (mut state, status_id, reviewed_id) =
            super::seed_with_custom_properties(ThemeMode::Light);
        assert!(state.store.set_doc_is_template("doc-sync", true));
        assert!(state.store.set_doc_edgeless_color_theme("doc-sync", "dark"));
        {
            let mut lru = ExplorerOrderLru::default();
            let ids = state.store.views().visible.clone();
            let empty = RevSet::default();
            let cached = lru.resolve(
                &state.store,
                None,
                ids,
                DocOrder::Updated,
                false,
                None,
                &empty,
                false,
                &empty,
                "2026-12-03",
                ThemeMode::Light,
                Locale::En,
                "en",
            );
            let doc = &state.store.get_doc("doc-sync").unwrap().meta;
            let row = cached.row_display(doc, &state.store, ThemeMode::Light, Locale::En);
            assert_eq!(row.created_by, None);
            assert_eq!(row.updated_by, None);
            assert!(
                row.created_label
                    .as_deref()
                    .is_some_and(|label| !label.starts_with("Created ")),
                "unexpected created_label: {:?}",
                row.created_label
            );
            let meta = cached.builtin_props.doc("doc-sync");
            assert!(meta.is_template);
            assert_eq!(meta.edgeless_theme, EdgelessThemeValue::Dark);
        }

        // 2. Narrow 520x800 viewport with extended properties + custom text/checkbox (doc-arch has
        // unset checkbox so it renders no empty checkbox pill): 0 frame-audit violations.
        let narrow = ExplorerShell::open(520, 800, state);
        for view_btn in [
            "desktop.explorer.list",
            "desktop.explorer.grid",
            "desktop.explorer.masonry",
        ] {
            narrow.click(view_btn);
            narrow.click("desktop.explorer.display");
            for prop in [
                "desktop.explorer.display.prop.system:edgelessTheme",
                "desktop.explorer.display.prop.system:template",
                "desktop.explorer.display.prop.system:updatedBy",
                &format!("desktop.explorer.display.prop.property:{status_id}"),
                &format!("desktop.explorer.display.prop.property:{reviewed_id}"),
            ] {
                narrow.click(prop);
            }
            narrow.key("escape");
            narrow.update(|_, window, _| {
                let violations: Vec<_> = ui::audit_frame_snapshot(window.frame_snapshot())
                    .into_iter()
                    .filter(|v| v.rule != "text-truncation")
                    .collect();
                assert!(
                    violations.is_empty(),
                    "narrow 520x800 {view_btn} violations: {violations:?}"
                );
            });
        }

        // 3. Cloud workspace: createdBy/updatedBy start as Unknown user, refresh automatically on
        // set_workspace_member_labels, invalidate on direct db$docProperties writes, and match
        // Filter evaluation from the exact same PropertySource.
        let mut cloud_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let store = &mut cloud_state.store;
        let ws_id = store.active_workspace().id.clone();
        store.workspaces[store.active_workspace_idx].kind = crate::WorkspaceKind::Cloud;
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({"id": "doc-sync", "createdBy": "lin", "updatedBy": "mei"}),
            )
            .unwrap();
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({
                    "id": "doc-arch",
                    "createdBy": "  lin  ",
                    "edgelessColorTheme": "light",
                }),
            )
            .unwrap();
        let mut lru = ExplorerOrderLru::default();
        let empty = RevSet::default();
        let mut resolve_doc = |store: &crate::doc_store::DesktopDocStore, doc_id: &str| {
            let ids = store.views().visible.clone();
            let cached = lru.resolve(
                store,
                None,
                ids,
                DocOrder::Updated,
                false,
                None,
                &empty,
                false,
                &empty,
                "2026-12-03",
                ThemeMode::Light,
                Locale::En,
                "en",
            );
            let doc = &store.get_doc(doc_id).unwrap().meta;
            let row = cached.row_display(doc, store, ThemeMode::Light, Locale::En);
            let builtin = cached.builtin_props.doc(doc_id);
            (
                row,
                builtin.is_template,
                builtin.edgeless_theme,
                builtin.created_by.map(str::to_owned),
            )
        };
        let (row_unknown, _, _, _) = resolve_doc(store, "doc-sync");
        assert_eq!(row_unknown.created_by.as_deref(), Some("Unknown user"));
        assert_eq!(row_unknown.updated_by.as_deref(), Some("Unknown user"));

        assert!(store.set_workspace_member_labels(
            &ws_id,
            [
                ("lin".into(), "Lin Chen".into()),
                ("mei".into(), "Mei Zhou".into()),
            ],
        ));
        let (row_named, _, _, _) = resolve_doc(store, "doc-sync");
        assert_eq!(row_named.created_by.as_deref(), Some("Lin Chen"));
        assert_eq!(row_named.updated_by.as_deref(), Some("Mei Zhou"));
        // Untrimmed ID "  lin  " on doc-arch must not match member "lin" in either Display or Filter.
        let (arch_row, _, arch_theme, arch_creator) = resolve_doc(store, "doc-arch");
        assert_eq!(arch_creator.as_deref(), Some("  lin  "));
        assert_eq!(arch_row.created_by.as_deref(), Some("Unknown user"));
        assert_eq!(arch_theme, EdgelessThemeValue::Light);

        // Direct db$docProperties write (without touch_meta) must invalidate ExplorerOrderCache.
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({
                    "id": "doc-sync",
                    "createdBy": "mei",
                    "updatedBy": "lin",
                    "isTemplate": true,
                    "edgelessColorTheme": "dark",
                }),
            )
            .unwrap();
        let (row_updated, is_tpl, theme_updated, creator_updated) = resolve_doc(store, "doc-sync");
        assert_eq!(creator_updated.as_deref(), Some("mei"));
        assert_eq!(row_updated.created_by.as_deref(), Some("Mei Zhou"));
        assert_eq!(row_updated.updated_by.as_deref(), Some("Lin Chen"));
        assert!(is_tpl);
        assert_eq!(theme_updated, EdgelessThemeValue::Dark);

        // Single-source Filter <-> Display consistency: Filter rules agree 1:1 with Explorer display.
        let filter_hits = |kind: &str, key: &str, method: &str, value: &str| {
            let collection = WorkspaceCollection {
                id: "col-consistency".into(),
                name: "Consistency".into(),
                allow_list: Vec::new(),
                filters: vec![CollectionFilter {
                    kind: kind.into(),
                    key: key.into(),
                    method: method.into(),
                    value: Some(value.into()),
                }],
            };
            store.filtered_doc_ids(&collection)
        };
        assert_eq!(
            filter_hits("system", "createdBy", "include", "mei"),
            ["doc-sync"]
        );
        assert!(filter_hits("system", "createdBy", "include", "lin").is_empty());
        assert_eq!(
            filter_hits("property", "template", "is", "true"),
            ["doc-sync"]
        );
        assert_eq!(
            filter_hits("property", "edgelessTheme", "is", "dark"),
            ["doc-sync"]
        );
        assert_eq!(
            filter_hits("property", "edgelessTheme", "is", "light"),
            ["doc-arch"]
        );
    }
}
