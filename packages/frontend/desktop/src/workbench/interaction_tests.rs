use affine_store::directory::DocMode;
use blocksuite_playground_doc::read::BlockContent;
use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, Window, WindowBounds, WindowHandle, WindowOptions,
    point, px, size,
};
use ui_tokens::ThemeMode;

use super::interaction::is_primary_cmd;
use super::{DesktopShellView, page_header};
use crate::{DesktopAppState, DesktopModal, register_desktop_fonts, sidebar::SidebarState};

pub(super) struct Workbench {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
}

impl Workbench {
    pub(super) fn new(width: u32, height: u32) -> Self {
        Self::with_state(
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
            width,
            height,
        )
    }

    pub(super) fn with_state(state: DesktopAppState, width: u32, height: u32) -> Self {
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
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        window.request_frame();
        Self {
            app,
            handle,
            window,
        }
    }

    pub(super) fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    pub(super) fn bounds(&self, id: &str) -> Bounds<Pixels> {
        self.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            let bounds = frame
                .elements
                .get(id)
                .unwrap_or_else(|| panic!("missing snapshot {id}"))
                .bounds;
            Bounds::new(
                point(px(bounds.x), px(bounds.y)),
                size(px(bounds.width), px(bounds.height)),
            )
        })
    }

    pub(super) fn click(&self, id: &str) {
        self.window.simulate_click(self.bounds(id).center());
        self.window.request_frame();
    }

    pub(super) fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("desktop window");
        });
        self.window.request_frame();
    }

    pub(super) fn down(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
    }

    pub(super) fn up(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.window.request_frame();
    }

    pub(super) fn drag(&self, id: &str, x: f32) {
        let from = self.bounds(id).center();
        let to = point(px(x), from.y);
        self.down(from);
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        self.window.request_frame();
        self.up(to);
    }

    pub(super) fn focus_paragraph(&self, selected: bool) {
        self.shell(|shell, window, cx| {
            let pane = shell.state.split.active();
            let editor = shell.editor_host.pane_entity(pane.id).expect("page editor");
            editor.update(cx, |view, cx| {
                let block = view.page_snapshot().expect("page snapshot").root.as_ref()
                    .expect("page root").walk().find(|block| matches!(
                        &block.content, BlockContent::Paragraph { text, .. } if text.plain.len() >= 5
                    )).expect("paragraph").id.clone();
                view.select_document_range(DocumentSelection {
                    anchor: DocPoint::new(&block, 1),
                    focus: DocPoint::new(&block, if selected { 5 } else { 1 }),
                }, window, cx);
            });
        });
        self.window.request_frame();
    }

    fn doc_update(&self, id: &str) -> Vec<u8> {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(id)
                .expect("original page")
                .try_session()
                .unwrap()
                .encode_update_v1()
                .expect("page update")
        })
    }
}

#[test]
fn quick_search_handles_the_first_key_after_focus_moves() {
    let app = Workbench::new(1100, 780);
    let page = app.doc_update("doc-arch");
    let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
    app.key(if is_mac { "cmd-k" } else { "ctrl-k" });
    let dispatch_after_focus_moves = |key| {
        app.shell(|view, window, cx| {
            window.focus(&view.focus_handle, cx);
            assert!(!view.quick_search_focus.is_focused(window));
            let event = ui::KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap().with_simulated_ime(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(view.handle_search_key(&event, window, cx));
        });
    };
    // The next rendered frame would restore focus before dispatch.
    dispatch_after_focus_moves("a");
    app.shell(|view, window, _| {
        assert!(view.quick_search_focus.is_focused(window));
        assert_eq!(view.state.quick_search.query, "a");
    });
    app.key("b");
    app.shell(|view, _, _| assert_eq!(view.state.quick_search.query, "ab"));
    assert_eq!(app.doc_update("doc-arch"), page);

    app.shell(|view, window, cx| window.focus(&view.focus_handle, cx));
    app.key("escape");
    app.shell(|view, _, _| assert!(!view.state.quick_search.open));
}

#[test]
fn command_k_searches_with_a_caret_and_opens_the_link_field_with_selected_text() {
    let app = Workbench::new(1100, 780);
    let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
    let shortcut = if is_mac { "cmd-k" } else { "ctrl-k" };
    app.focus_paragraph(false);
    app.key(shortcut);
    app.shell(|view, window, _| {
        assert!(view.state.quick_search.open);
        assert!(view.quick_search_focus.is_focused(window));
    });
    app.key("escape");
    app.focus_paragraph(true);
    app.key(shortcut);
    app.shell(|view, window, _| {
        assert!(!view.state.quick_search.open);
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("overlay.format_toolbar.link_input")
        );
    });
    app.key("escape");
}

#[test]
fn search_and_settings_own_keyboard_and_pointer_until_dismissed() {
    let app = Workbench::new(1100, 780);
    let original = app.doc_update("doc-arch");
    app.focus_paragraph(false);
    app.click("desktop.sidebar.quick_search");
    app.key("s");
    app.key("y");
    app.key("n");
    app.key("x");
    app.key("backspace");
    app.shell(|view, _, _| assert_eq!(view.state.quick_search.query, "syn"));
    app.key("down");
    app.key("up");
    app.key("enter");
    app.shell(|view, _, _| {
        assert!(!view.state.quick_search.open);
        assert_eq!(
            view.state.split.active().active_route().doc_id(),
            Some("doc-sync")
        );
    });

    app.focus_paragraph(false);
    let focused = app.shell(|_, window, cx| window.focused(cx).expect("editor focus"));
    let sync_before = app.doc_update("doc-sync");
    for (button, card, modal) in [
        ("desktop.sidebar.quick_search", "desktop.qs.modal", None),
        (
            "desktop.sidebar.settings",
            "desktop.settings.modal",
            Some(DesktopModal::Settings),
        ),
    ] {
        app.click(button);
        let bounds = app.bounds(card);
        app.window
            .simulate_click(point(bounds.left() + px(28.0), bounds.top() + px(22.0)));
        app.window.request_frame();
        app.shell(|view, _, _| {
            assert_eq!(view.state.modal, modal);
            assert_eq!(view.state.quick_search.open, modal.is_none());
        });
        app.window
            .simulate_click(point(bounds.center().x, bounds.top() / 2.0));
        app.window.request_frame();
        app.shell(|view, window, _| {
            assert!(focused.is_focused(window));
            assert!(view.state.modal.is_none());
            assert!(!view.state.quick_search.open);
        });
        app.click(button);
        app.key("x");
        app.key("backspace");
        if modal.is_some() {
            app.key("enter");
        }
        app.key("escape");
        app.shell(|view, window, _| {
            assert!(focused.is_focused(window));
            assert!(view.state.modal.is_none());
            assert!(!view.state.quick_search.open);
        });
    }
    assert_eq!(app.doc_update("doc-sync"), sync_before);
    app.key("x");
    assert_ne!(app.doc_update("doc-sync"), sync_before);
    assert_eq!(app.doc_update("doc-arch"), original);
}

#[test]
fn resizing_clamps_at_limits_and_pointer_down_activates_either_split_pane() {
    let app = Workbench::new(1440, 900);
    let original = app.doc_update("doc-arch");
    for (target, expected) in [(350.0, 350.0), (800.0, SidebarState::MAX_WIDTH)] {
        let handle_offset = f32::from(app.bounds("desktop.sidebar.resize").center().x)
            - f32::from(app.bounds("desktop.sidebar").right());
        app.drag("desktop.sidebar.resize", target + handle_offset);
        assert_eq!(app.bounds("desktop.sidebar").size.width, px(expected));
    }
    app.shell(|view, _, cx| {
        view.state.open_doc_in_split("doc-sync");
        cx.notify();
    });
    app.window.request_frame();
    let workbench_w = 1440.0 - SidebarState::MAX_WIDTH;
    for (target, expected) in [
        (1000.0, 1000.0 - SidebarState::MAX_WIDTH),
        (1420.0, workbench_w * 0.75),
    ] {
        app.drag("desktop.split.resize", target);
        assert!((f32::from(app.bounds("desktop.pane.0").size.width) - expected).abs() < 0.5);
    }
    for idx in [0, 1] {
        let pane = app.bounds(&format!("desktop.pane.{idx}"));
        let position = point(pane.center().x, pane.top() + px(200.0));
        app.down(position);
        app.shell(|view, _, _| assert_eq!(view.state.split.active_pane, idx));
        app.up(position);
    }
    assert_eq!(app.doc_update("doc-arch"), original);
}

#[test]
fn workbench_buttons_close_an_inactive_tab_and_confirm_before_moving_the_page_to_trash() {
    let app = Workbench::new(1100, 780);
    app.click("desktop.app_tabs.new");
    let second_tab_id = app.shell(|view, _, _| {
        assert_eq!(view.state.split.active().tabs.len(), 2);
        view.state.split.active().active_tab().id
    });
    let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
    app.key(if is_mac { "cmd-n" } else { "ctrl-n" });
    let new_id = app.shell(|view, _, _| {
        let pane = view.state.split.active();
        assert_eq!(pane.tabs.len(), 2);
        assert_eq!(pane.active_tab().id, second_tab_id);
        assert!(pane.can_go_back());
        pane.active_route().doc_id().expect("new page").to_string()
    });
    app.click("desktop.pane.0.tab.0.close");
    app.shell(|view, _, _| {
        assert_eq!(view.state.split.active().tabs.len(), 1);
        assert_eq!(
            view.state.split.active().active_route().doc_id(),
            Some(new_id.as_str())
        );
    });
    for action in ["cancel", "confirm"] {
        app.click("desktop.topbar.more");
        app.click("desktop.header.menu.trash");
        app.shell(|view, _, _| {
            assert!(
                view.state
                    .store
                    .trashed_docs()
                    .iter()
                    .all(|doc| doc.id != new_id)
            );
        });
        app.click(&format!("desktop.header.trash.{action}"));
    }
    app.shell(|view, _, _| {
        assert!(
            view.state
                .store
                .trashed_docs()
                .iter()
                .any(|doc| doc.id == new_id)
        );
        assert_eq!(
            view.state.split.active().active_route().doc_id(),
            Some(new_id.as_str())
        );
    });
}

#[cfg(test)]
mod header_trash {
    use super::*;

    #[test]
    fn header_trash_keeps_each_pane_on_its_page_read_only_with_the_restore_bar_favorite_and_no_menu()
     {
        use crate::split_view::DesktopRoute;

        let routes = |view: &DesktopShellView| {
            view.state
                .split
                .panes
                .iter()
                .flat_map(|pane| pane.tabs.iter().map(|tab| (tab.id, tab.route.clone())))
                .collect::<Vec<_>>()
        };
        let editor_readonly =
            |view: &DesktopShellView, pane, cx: &mut Context<DesktopShellView>| {
                view.editor_host()
                    .pane_entity(pane)
                    .map(|editor| editor.read(cx).page_readonly())
            };
        let has = |app: &Workbench, id: &str| {
            app.shell(|_, window, _| window.frame_snapshot().record_count(id))
        };
        // The split pane shows another document, then the same document as the first pane.
        for split_doc in ["doc-sync", "doc-arch"] {
            let shared = split_doc == "doc-arch";
            let app = Workbench::new(1440, 900);
            let (tab_0, tab_1) = app.shell(|view, _, cx| {
                let scope = view.state.current_scope();
                view.state.split.active_mut().push_tab(
                    scope,
                    DesktopRoute::Doc("doc-sync".into()),
                    crate::DocViewMode::Page,
                );
                let tab_1 = view.state.split.active().active_tab().id;
                view.state.split.active_mut().select_tab(0);
                let tab_0 = view.state.split.active().active_tab().id;
                view.state.open_doc_in_split(split_doc);
                view.state.split.focus_pane(0);
                cx.notify();
                (tab_0, tab_1)
            });
            app.window.request_frame();
            let before = app.shell(|view, _, _| {
                assert_eq!(
                    view.state.split.panes[0].active_route().doc_id(),
                    Some("doc-arch")
                );
                assert_eq!(
                    view.state.split.panes[1].active_route().doc_id(),
                    Some(split_doc)
                );
                routes(view)
            });
            app.click("desktop.topbar.more");
            app.click("desktop.header.menu.trash");
            app.click("desktop.header.trash.confirm");
            app.shell(|view, _, cx| {
                assert!(view.state.store.get_doc("doc-arch").unwrap().meta.trashed);
                assert_eq!(routes(view), before, "{split_doc}");
                assert_eq!(view.state.split.active_pane, 0);
                for (index, doc) in [(0, "doc-arch"), (1, split_doc)] {
                    let pane = &view.state.split.panes[index];
                    let trashed = doc == "doc-arch";
                    let (pane, tab) = (pane.id, pane.active_tab().id);
                    assert_eq!(
                        view.is_pane_readonly(pane, tab, doc),
                        trashed,
                        "{index} {doc}"
                    );
                    assert_eq!(
                        editor_readonly(view, pane, cx),
                        Some(trashed),
                        "{index} {doc}"
                    );
                }
            });
            assert_eq!(has(&app, "desktop.trash.footer"), 1 + usize::from(shared));
            let favorite = |app: &Workbench| {
                app.shell(|view, _, _| {
                    view.state
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .meta
                        .is_favorite
                })
            };
            let was_favorite = favorite(&app);
            app.click("desktop.topbar.favorite");
            assert_eq!(favorite(&app), !was_favorite, "{split_doc}");
            assert_eq!(has(&app, "desktop.topbar.more"), 0, "{split_doc}");
            assert_eq!(
                has(&app, "desktop.pane.1.topbar.more"),
                usize::from(!shared),
                "{split_doc}"
            );
            app.click("pane.0/desktop.trash.footer.restore");
            app.shell(|view, _, cx| {
                assert!(!view.state.store.get_doc("doc-arch").unwrap().meta.trashed);
                assert_eq!(routes(view), before, "{split_doc}");
                let pane_0 = view.state.split.panes[0].id;
                assert!(!view.is_pane_readonly(pane_0, tab_0, "doc-arch"));
                assert_eq!(editor_readonly(view, pane_0, cx), Some(false));
                assert!(
                    view.state.split.panes[0]
                        .tabs
                        .iter()
                        .any(|tab| tab.id == tab_1)
                );
            });
            assert_eq!(has(&app, "desktop.trash.footer"), 0, "{split_doc}");
            app.click("desktop.topbar.more");
            assert_eq!(has(&app, "desktop.header.menu"), 1, "{split_doc}");
        }
    }
}

#[test]
fn narrow_workbench_drawer_and_centered_modals_fit_the_viewport() {
    for (width, height) in [(560, 800), (390, 844)] {
        let app = Workbench::new(width, height);
        let workbench = app.bounds("desktop.workbench");
        assert_eq!(workbench.size.width, px(width as f32));
        app.click("desktop.topbar.sidebar_toggle");
        let drawer = app.bounds("desktop.sidebar");
        assert!(drawer.right() < workbench.right());

        for (button, card) in [
            ("desktop.sidebar.quick_search", "desktop.qs.modal"),
            ("desktop.sidebar.settings", "desktop.settings.modal"),
        ] {
            app.click(button);
            let bounds = app.bounds(card);
            assert_eq!(bounds.size.width, px(width as f32 - 32.0));
            assert_eq!(bounds.center().x, px(width as f32 / 2.0));
            assert_eq!(bounds.center().y, px(height as f32 / 2.0));
            assert!(bounds.top() >= px(16.0));
            assert!(bounds.bottom() <= px(height as f32 - 16.0));
            app.key("escape");
        }

        app.window
            .simulate_click(point(px(width as f32 - 10.0), px(100.0)));
        app.window.request_frame();
        app.shell(|view, _, _| assert!(!view.state.sidebar.open));
        assert_eq!(app.bounds("desktop.workbench"), workbench);
    }
}

#[test]
fn workbench_shortcuts_and_sidebar_use_the_selected_default_mode() {
    let app = Workbench::new(1280, 800);
    let original = app.shell(|view, _, _| {
        (
            view.state.theme,
            view.state.split.active().active_route().clone(),
            view.state.store.visible_docs().len(),
        )
    });
    let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
    let primary_new_doc = if is_mac { "cmd-n" } else { "ctrl-n" };
    let non_primary_new_doc = if is_mac { "ctrl-n" } else { "cmd-n" };
    for key in [
        non_primary_new_doc,
        "cmd-shift-l",
        "cmd-shift-n",
        "cmd-j",
        "cmd-\\",
    ] {
        app.key(key);
        app.shell(|view, _, _| {
            assert_eq!(view.state.theme, original.0, "{key}");
            assert_eq!(
                view.state.split.active().active_route(),
                &original.1,
                "{key}"
            );
            assert_eq!(view.state.store.visible_docs().len(), original.2, "{key}");
            assert!(!view.state.split.is_split(), "{key}");
        });
    }
    app.shell(|view, window, cx| view.open_settings(window, cx));
    app.window.request_frame();
    app.click("desktop.settings.editor");
    app.click("desktop.settings.mode.trigger");
    app.click("desktop.settings.mode.edgeless");
    app.click("desktop.settings.close");

    for (key, button, mode) in [
        (Some(primary_new_doc), "", DocMode::Edgeless),
        (None, "desktop.sidebar.new_page", DocMode::Edgeless),
        (None, "desktop.sidebar.menu_new_page", DocMode::Page),
    ] {
        let before = app.shell(|view, _, _| view.state.store.visible_docs().len());
        if let Some(key) = key {
            app.key(key);
        } else {
            if mode == DocMode::Page {
                app.shell(|view, window, cx| view.open_settings(window, cx));
                app.window.request_frame();
                app.click("desktop.settings.editor");
                app.click("desktop.settings.mode.trigger");
                app.click("desktop.settings.mode.ask");
                app.click("desktop.settings.close");
                app.click("desktop.sidebar.new_doc_options");
            }
            app.click(button);
        }
        app.shell(|view, _, _| {
            let doc = view.state.split.active().active_route().doc_id().unwrap();
            assert_eq!(view.state.store.visible_docs().len(), before + 1);
            assert_eq!(
                view.state.store.get_doc(doc).unwrap().meta.default_mode,
                mode
            );
        });
    }
}

#[test]
fn floating_sidebar_resizes_and_recovers_hover_after_vertical_exit() {
    let app = Workbench::new(1280, 800);
    let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
    app.key(if is_mac { "cmd-/" } else { "ctrl-/" });
    let top = super::topbar::APP_TABS_HEIGHT + super::topbar::HEADER_HEIGHT;
    let move_to = |x, y, pressed_button| {
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button,
                modifiers: Modifiers::default(),
            }));
        app.window.request_frame();
    };
    move_to(2.0, top - 1.0, None);
    app.shell(|view, _, _| assert!(!view.state.sidebar.hover_floating));
    move_to(2.0, top + 1.0, None);
    app.shell(|view, _, _| assert!(view.state.sidebar.hover_floating));
    let handle = app.bounds("desktop.sidebar.resize").center();
    app.down(handle);
    move_to(800.0, handle.y.into(), Some(MouseButton::Left));
    app.shell(|view, _, _| {
        assert!(view.state.sidebar.hover_floating);
        assert_eq!(view.state.sidebar.width, SidebarState::MAX_WIDTH);
    });
    move_to(4.0, handle.y.into(), Some(MouseButton::Left));
    app.up(point(px(4.0), handle.y));
    app.shell(|view, _, _| {
        assert!(view.state.sidebar.hover_floating);
        assert_eq!(view.state.sidebar.width, SidebarState::MIN_WIDTH);
    });
    move_to(800.0, handle.y.into(), None);
    app.shell(|view, _, _| assert!(!view.state.sidebar.hover_floating));
}

#[test]
fn organize_drag_row_placement_cycle_cancel_and_header_behavior() {
    let app = Workbench::new(1280, 800);
    let (a, b, c) = app.shell(|view, _, cx| {
        let state = &mut view.state;
        state.store.folder_rows.clear();
        state.store.folders_changed();
        let a = state.store.create_folder("Alpha", None);
        let b = state.store.create_folder("Beta", None);
        let c = state.store.create_folder("Gamma", Some(b.clone()));
        state.sidebar.expanded_folders.insert(a.clone());
        state.sidebar.expanded_folders.insert(b.clone());
        state.store.move_doc_to_folder("doc-arch", Some(&a));
        cx.notify();
        (a, b, c)
    });
    app.window.request_frame();
    let drag = |from: &str, to: Point<Pixels>, cancel| {
        app.down(app.bounds(from).center());
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        app.window.request_frame();
        if cancel {
            app.key("escape");
        }
        app.up(to);
    };
    let alpha = format!("desktop.sidebar.folder.{a}");
    let beta = format!("desktop.sidebar.folder.{b}");
    let gamma = format!("desktop.sidebar.folder.{c}");
    let link = format!("desktop.sidebar.fdoc.{a}.doc-arch");
    drag(&link, app.bounds(&beta).center(), true);
    app.shell(|view, _, _| assert_eq!(view.state.store.docs_in_folder(&a)[0].id, "doc-arch"));
    drag(&link, app.bounds(&beta).center(), false);
    app.shell(|view, _, _| {
        assert!(view.state.store.docs_in_folder(&a).is_empty());
        assert_eq!(view.state.store.docs_in_folder(&b)[0].id, "doc-arch");
    });
    drag(&beta, app.bounds(&gamma).center(), false);
    app.shell(|view, _, _| {
        assert_eq!(
            view.state
                .store
                .folder_rows
                .iter()
                .find(|r| r.id == b)
                .unwrap()
                .parent_id,
            None
        )
    });
    for (fraction, before) in [(0.1, true), (0.9, false)] {
        let bounds = app.bounds(&alpha);
        drag(
            &beta,
            point(
                bounds.center().x,
                bounds.top() + bounds.size.height * fraction,
            ),
            false,
        );
        assert_eq!(app.bounds(&beta).top() < app.bounds(&alpha).top(), before);
    }
    let root = app.bounds("desktop.sidebar.sec.folders").center();
    let writes = app.shell(|view, _, _| view.dnd.writes);
    drag(&format!("desktop.sidebar.fdoc.{b}.doc-arch"), root, false);
    app.shell(|view, _, _| {
        assert_eq!(view.state.store.docs_in_folder(&b)[0].id, "doc-arch");
    });
    drag(&gamma, root, false);
    app.shell(|view, _, _| {
        let moved = view
            .state
            .store
            .folder_rows
            .iter()
            .find(|row| row.id == c)
            .unwrap();
        assert_eq!(moved.parent_id.as_deref(), Some(b.as_str()));
        assert_eq!(view.dnd.writes, writes);
    });
}

#[test]
fn local_workspace_reopens_organize_after_cross_folder_drop() {
    use std::rc::Rc;

    use affine_client::organize::FolderDrop;

    use super::peek_lifecycle_tests::MemoryStore;

    let disk = Rc::new(MemoryStore::default());
    let now = 1_764_400_000_000;
    let date = "2026-12-02";
    let open =
        || DesktopAppState::open_local(&disk.0.borrow(), ThemeMode::Light, date, now).unwrap();
    let (state, sessions) = open();
    let (_, app, handle, window) = crate::editor_host::tests::open_test_shell(state, 1280, 800);
    let app = Workbench {
        app,
        handle,
        window,
    };
    let (left, right, link, anchor) = app.shell(|shell, _, cx| {
        shell.bind_local_workspaces(sessions, disk.clone(), now, cx);
        let store = &mut shell.state.store;
        let left = store.create_folder("Left", None);
        let right = store.create_folder("Right", None);
        let anchor = store.create_folder("Anchor", Some(right.clone()));
        store.move_doc_to_folder("doc-sync", Some(&left));
        let link = store
            .folder_rows
            .iter()
            .find(|row| row.parent_id.as_deref() == Some(&left) && row.data == "doc-sync")
            .unwrap()
            .id
            .clone();
        assert!(store.drop_folder_row(&link, FolderDrop::Before(&anchor)));
        shell.flush_persistence();
        (left, right, link, anchor)
    });

    let (restored, _) = open();
    assert!(restored.store.docs_in_folder(&left).is_empty());
    assert_eq!(restored.store.docs_in_folder(&right)[0].id, "doc-sync");
    let rows = &restored.store.folder_rows;
    let moved = rows.iter().find(|row| row.id == link).unwrap();
    let anchor = rows.iter().find(|row| row.id == anchor).unwrap();
    assert_eq!(moved.parent_id.as_deref(), Some(right.as_str()));
    assert!(moved.index < anchor.index);
}

#[tokio::test]
async fn tied_organize_drop_shows_insertion_and_reopens_in_local_workspace_and_sqlite() {
    use std::rc::Rc;

    use affine_client::SqliteWorkspaceStore;
    use affine_store::workspace_db::{FolderRow, WorkspaceDb, WorkspaceDbTableName};

    use crate::dnd::{DropZone, Edge};

    use super::{LocalDocStore, peek_lifecycle_tests::MemoryStore};

    let now = 1_764_400_000_000;
    let date = "2026-12-02";
    let table = WorkspaceDbTableName::Folders;
    let folders = table.local_doc_id();
    let assert_order = |store: &crate::DesktopDocStore, ordered: [&str; 3], strict| {
        let mut rows: Vec<_> = store
            .folder_rows
            .iter()
            .filter(|row| ordered.contains(&row.id.as_str()))
            .collect();
        rows.sort_unstable_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
        assert_eq!(
            rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            ordered
        );
        if strict {
            assert!(rows.windows(2).all(|pair| pair[0].index < pair[1].index));
        } else {
            assert_eq!((&*rows[1].index, &*rows[2].index), ("a1", "a1"));
        }
    };

    for (anchor, fraction, edge) in [("A", 0.9, Edge::After), ("B", 0.1, Edge::Before)] {
        let disk = Rc::new(MemoryStore::default());
        let open =
            || DesktopAppState::open_local(&disk.0.borrow(), ThemeMode::Light, date, now).unwrap();
        let (state, sessions) = open();
        let workspace = state.store.active_workspace().id.clone();
        let (_, app, handle, _) = crate::editor_host::tests::open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, disk.clone(), now, cx);
                    shell.flush_persistence();
                })
                .unwrap();
        });
        for (client, id, index) in [(98, "C", "a0"), (99, "A", "a1"), (100, "B", "a1")] {
            let mut offline = WorkspaceDb::new(&workspace, "user", client);
            let frame = offline
                .upsert_db_row(
                    table,
                    &FolderRow {
                        id: id.into(),
                        parent_id: None,
                        data: id.into(),
                        folder_type: "folder".into(),
                        index: index.into(),
                    },
                )
                .unwrap();
            disk.push_update(&workspace, &folders, frame);
        }

        let (state, sessions) = open();
        let (_, app, handle, window) = crate::editor_host::tests::open_test_shell(state, 1280, 800);
        let app = Workbench {
            app,
            handle,
            window,
        };
        app.shell(|shell, _, cx| {
            shell.bind_local_workspaces(sessions, disk.clone(), now + 1, cx);
            assert_order(&shell.state.store, ["C", "A", "B"], false);
        });
        app.window.request_frame();
        let a = app.bounds("desktop.sidebar.folder.A");
        let b = app.bounds("desktop.sidebar.folder.B");
        assert!(a.top() < b.top());
        let target = app.bounds(&format!("desktop.sidebar.folder.{anchor}"));
        let to = point(
            target.center().x,
            target.top() + target.size.height * fraction,
        );
        app.down(app.bounds("desktop.sidebar.folder.C").center());
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        app.window.request_frame();
        app.shell(|shell, _, _| {
            let target = shell
                .dnd
                .session
                .as_ref()
                .and_then(|drag| drag.target.as_ref());
            assert_eq!(
                target.map(|target| (&target.zone, target.edge)),
                Some((&DropZone::Folder(anchor.into()), edge))
            );
        });
        app.up(to);
        app.shell(|shell, _, _| {
            assert_order(&shell.state.store, ["A", "C", "B"], true);
            shell.flush_persistence();
        });

        let (reopened, _) = open();
        assert_order(&reopened.store, ["A", "C", "B"], true);

        let dir = std::env::temp_dir().join(format!(
            "affine-tied-organize-{}-{anchor}",
            std::process::id()
        ));
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &workspace)
            .await
            .unwrap();
        let documents = disk.0.borrow()[&workspace].clone();
        for doc_id in [&workspace, &folders] {
            for frame in &documents[doc_id] {
                sqlite
                    .storage()
                    .push_update(doc_id, frame, now + 2)
                    .await
                    .unwrap();
            }
        }
        let path = sqlite.storage().path().to_owned();
        sqlite.close().await;
        let (reopened, _) = crate::sqlite_loader::open_sqlite_workspace(path).unwrap();
        assert_order(&reopened, ["A", "C", "B"], true);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod favorite_folder {
    use super::*;

    #[test]
    fn settings_and_mode_shortcuts_respect_modal_focus_and_document_history() {
        use crate::{DesktopRoute, DocViewMode};

        let app = Workbench::new(1280, 800);
        let doc = app.shell(|view, _, _| view.state.split.active().active_route().clone());
        let current_mode = || app.shell(|view, _, _| view.state.split.active().active_mode());
        app.focus_paragraph(false);
        app.key("alt-s");
        assert_eq!(current_mode(), DocViewMode::Edgeless);
        let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
        let settings_shortcut = if is_mac { "cmd-," } else { "ctrl-," };
        app.key(settings_shortcut);
        app.shell(|view, _, _| assert_eq!(view.state.modal, Some(DesktopModal::Settings)));
        app.key("alt-s");
        assert_eq!(current_mode(), DocViewMode::Edgeless);
        app.key("escape");
        app.shell(|view, window, cx| {
            view.state.navigate_active_pane(DesktopRoute::AllDocs);
            window.focus(&view.focus_handle, cx);
            cx.notify();
        });
        app.window.request_frame();
        app.key("alt-s");
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::AllDocs
            );
        });
        app.click("desktop.topbar.nav_back");
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &doc));
        assert_eq!(current_mode(), DocViewMode::Edgeless);
        app.click("edgeless.viewport");
        app.key("alt-s");
        assert_eq!(current_mode(), DocViewMode::Page);
    }

    #[test]
    fn favorite_folder_clicks_expand_only_the_selected_path() {
        use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

        let workbench = Workbench::new(1280, 800);
        workbench.shell(|shell, _, cx| {
            for id in ["f-eng", "f-desktop"] {
                assert!(
                    shell
                        .state
                        .store
                        .toggle_favorite_target(&FavoriteRef::new(FavoriteKind::Folder, id))
                );
            }
            cx.notify();
        });
        workbench.window.request_frame();

        let parent = "desktop.sidebar.fav_folder.f-eng";
        let child = "desktop.sidebar.fav_folder.f-desktop";
        let nested = "desktop.sidebar.fav_folder.f-eng.f-desktop";
        let expanded = |path: &[&str]| {
            use crate::sidebar_tree::FavoriteExpansion;
            workbench.shell(|shell, _, _| {
                shell
                    .state
                    .sidebar
                    .expanded_favorites
                    .contains(&FavoriteExpansion::Folder(
                        path.iter().map(|id| (*id).to_owned()).collect(),
                    ))
            })
        };
        let top_gap = || workbench.bounds(parent).top() - workbench.bounds(child).top();

        workbench.click(parent);
        assert_eq!(top_gap(), px(32.0));
        workbench.click(nested);
        assert!(expanded(&["f-eng", "f-desktop"]));
        assert!(!expanded(&["f-desktop"]));
        assert_eq!(top_gap(), px(32.0));

        workbench.click(child);
        assert!(expanded(&["f-desktop"]));
        assert!(expanded(&["f-eng", "f-desktop"]));
        assert!(top_gap() > px(32.0));
        workbench.click(child);
        assert!(!expanded(&["f-desktop"]));
        assert!(expanded(&["f-eng", "f-desktop"]));
        assert_eq!(top_gap(), px(32.0));
    }
}

#[cfg(test)]
mod web_parity {
    use super::*;

    #[test]
    fn resize_handles_and_split_indicator_leave_neighbor_controls_clickable() {
        let app = Workbench::new(1440, 900);
        app.shell(|view, _, cx| {
            view.state.open_doc_in_split("doc-sync");
            cx.notify();
        });
        app.window.request_frame();
        for id in ["desktop.sidebar.resize", "desktop.split.resize"] {
            let handle = app.bounds(id);
            for x in [handle.left() - px(1.0), handle.right() + px(1.0)] {
                let position = point(x, handle.center().y);
                app.down(position);
                app.shell(|view, _, _| assert!(view.resize.is_none(), "{id} at {x:?}"));
                app.up(position);
            }
        }
        let frame = app.shell(|_, window, _| window.frame_snapshot().clone());
        for prefix in ["desktop.topbar.", "desktop.pane.1.topbar."] {
            let indicator = &frame.elements[&format!("{prefix}split_indicator")];
            assert!(indicator.interactive, "{prefix}");
        }

        // A press on the center or 4 px above the center of a header control reaches it,
        // also where the split indicator lies above the control.
        // At 768 px the inspector floats above the panes, so that case opens no inspector.
        for width in [768, 980, 1100, 1280, 1440] {
            let app = Workbench::new(width, 800);
            let active = app.shell(|view, _, cx| {
                view.state.open_doc_in_split("doc-sync");
                cx.notify();
                view.state.split.active_pane
            });
            for inspector in [false, width >= 980] {
                for pane in [0, 1] {
                    for control in ["title", "mode.edgeless"] {
                        for dy in [0.0, -4.0] {
                            let case = format!("{width} {inspector} {pane} {control} {dy}");
                            app.shell(|view, window, cx| {
                                view.finish_title_edit(false, cx);
                                window.blur(cx);
                                view.state.split.focus_pane(active);
                                view.state.inspector_tab =
                                    inspector.then_some(crate::DocInspectorTab::Info);
                                for pane in &mut view.state.split.panes {
                                    pane.set_mode(crate::DocViewMode::Page);
                                }
                                assert_eq!(view.state.split.panes.len(), 2, "{case}");
                                cx.notify();
                            });
                            app.window.request_frame();
                            let prefix = if pane == 0 {
                                "desktop.topbar."
                            } else {
                                "desktop.pane.1.topbar."
                            };
                            let target = app.bounds(&format!("{prefix}{control}"));
                            let center = target.center();
                            if center.x >= px(width as f32) {
                                continue;
                            }
                            app.shell(|view, _, _| {
                                assert!(view.title_edit.is_none(), "{case}");
                                assert_eq!(
                                    view.state.split.panes[pane].active_mode(),
                                    crate::DocViewMode::Page,
                                    "{case}"
                                );
                            });
                            app.window
                                .simulate_click(point(center.x, center.y + px(dy)));
                            app.window.request_frame();
                            app.shell(|view, _, _| {
                                let reached = match control {
                                    "title" => view.title_edit.is_some(),
                                    "mode.edgeless" => {
                                        view.state.split.panes[pane].active_mode()
                                            == crate::DocViewMode::Edgeless
                                    }
                                    _ => unreachable!("header control"),
                                };
                                assert!(reached, "{case}");
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn alt_s_switches_mode_only_when_it_types_no_non_ascii_character() {
        use crate::DocViewMode;

        let app = Workbench::new(1280, 800);
        let mode = || app.shell(|view, _, _| view.state.split.active().active_mode());
        for (keystroke, switches) in [
            ("alt-s", true),
            ("alt-s->s", true),
            ("alt-s->ß", false),
            ("alt-s->ś", false),
        ] {
            app.shell(|view, _, cx| {
                view.state.split.active_mut().set_mode(DocViewMode::Page);
                cx.notify();
            });
            app.window.request_frame();
            app.focus_paragraph(false);
            app.key(keystroke);
            let expected = if switches {
                DocViewMode::Edgeless
            } else {
                DocViewMode::Page
            };
            assert_eq!(mode(), expected, "{keystroke}");
        }
    }

    #[test]
    fn app_tab_shortcuts_copy_link_toast_and_web_chrome_gating() {
        let app = Workbench::new(1280, 800);
        let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
        let primary = |mac_k: &'static str, win_k: &'static str| if is_mac { mac_k } else { win_k };
        let non_primary =
            |mac_k: &'static str, win_k: &'static str| if is_mac { win_k } else { mac_k };

        // Pure platform CommandOrControl assertions for both macOS and non-macOS branches.
        let mac_cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let linux_ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let both_mods = Modifiers {
            platform: true,
            control: true,
            ..Default::default()
        };
        assert!(super::is_primary_cmd(mac_cmd, true));
        assert!(!super::is_primary_cmd(linux_ctrl, true));
        assert!(!super::is_primary_cmd(both_mods, true));
        assert!(super::is_primary_cmd(linux_ctrl, false));
        assert!(!super::is_primary_cmd(mac_cmd, false));
        assert!(!super::is_primary_cmd(both_mods, false));
        let key_evt = |spec: &'static str| ui::KeyDownEvent {
            keystroke: Keystroke::parse(spec).expect("key"),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("ctrl-w"), true, false),
            None
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("ctrl-t"), true, false),
            None
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("cmd-t"), true, false),
            Some(1)
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("cmd-w"), true, false),
            Some(2)
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("cmd-alt-]"), true, false),
            Some(5)
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("cmd-alt-]"), false, false),
            None
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("ctrl-w"), false, false),
            Some(2)
        );
        assert_eq!(
            DesktopShellView::app_tab_shortcut_action(&key_evt("cmd-w"), false, false),
            None
        );

        // Primary+Shift+C copies doc link and shows toast.
        app.shell(|view, window, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            window.focus(&view.focus_handle, cx);
            cx.notify();
        });
        app.window.request_frame();
        app.key(primary("cmd-shift-c", "ctrl-shift-c"));
        app.shell(|view, window, cx| {
            let clip = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .expect("clipboard link");
            assert!(clip.contains("/doc-sync"), "unexpected link: {clip}");
            let toast = &window.frame_snapshot().elements["desktop.notify.card.0"];
            assert_eq!(toast.text.as_deref(), Some("Copied link to clipboard"));
            assert!(view.state.split.panes[0].tabs.len() >= 1);
        });

        // In editor body focus, non-primary Ctrl+T/W (macOS) or Cmd+T/W (non-Mac) must NOT open/close tabs.
        app.focus_paragraph(false);
        let initial_tabs = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
        app.key(non_primary("cmd-t", "ctrl-t"));
        app.key(non_primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| assert_eq!(view.state.split.panes[0].tabs.len(), initial_tabs));

        // Primary+T opens new AllDocs tab; Ctrl+Tab / (macOS Cmd+Alt+[/]) cycle; Primary+1..9 select; Alt/Shift+1 do NOT switch tabs.
        app.key(primary("cmd-t", "ctrl-t"));
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), initial_tabs + 1);
            assert_eq!(
                view.state.split.active().active_route(),
                &crate::DesktopRoute::AllDocs
            );
        });
        app.key(primary("cmd-1", "ctrl-1"));
        let first_route = app.shell(|view, _, _| view.state.split.panes[0].tabs[0].route.clone());
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &first_route));
        app.key("ctrl-tab");
        app.shell(|view, _, _| assert_ne!(view.state.split.active().active_route(), &first_route));
        app.key("ctrl-shift-tab");
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &first_route));
        if is_mac {
            app.key("cmd-alt-]");
            app.shell(|view, _, _| {
                assert_ne!(view.state.split.active().active_route(), &first_route)
            });
            app.key("cmd-alt-[");
            app.shell(|view, _, _| {
                assert_eq!(view.state.split.active().active_route(), &first_route)
            });
        } else {
            app.key("cmd-alt-]");
            app.shell(|view, _, _| {
                assert_eq!(view.state.split.active().active_route(), &first_route)
            });
        }

        // Primary+9 jumps to last tab; Primary+Alt+1 and Primary+Shift+1 must NOT jump back to tab 1.
        app.key(primary("cmd-9", "ctrl-9"));
        let last_route = app.shell(|view, _, _| view.state.split.active().active_route().clone());
        assert_eq!(last_route, crate::DesktopRoute::AllDocs);
        app.key(primary("cmd-alt-1", "ctrl-alt-1"));
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &last_route));
        app.key(primary("cmd-shift-1", "ctrl-shift-1"));
        app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &last_route));

        // Primary+W priority: PeekView -> split pane -> unpinned tab -> reopen with Primary+Shift+T.
        app.shell(|view, _, cx| {
            view.state.open_peek_view("doc-arch");
            cx.notify();
        });
        app.window.request_frame();
        app.key(primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| assert!(!view.state.peek_view.is_open()));

        app.shell(|view, _, cx| {
            view.state.open_doc_in_split("doc-sync");
            cx.notify();
        });
        app.window.request_frame();
        assert!(app.shell(|view, _, _| view.state.split.is_split()));
        app.key(primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| {
            assert!(!view.state.split.is_split());
            assert_eq!(view.state.split.panes[0].tabs.len(), initial_tabs + 1);
        });

        app.shell(|view, _, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            cx.notify();
        });
        app.window.request_frame();
        let before_close = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
        app.key(primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| assert_eq!(view.state.split.panes[0].tabs.len(), before_close - 1));
        app.key(primary("cmd-shift-t", "ctrl-shift-t"));
        app.shell(|view, _, _| assert_eq!(view.state.split.panes[0].tabs.len(), before_close));

        // Under web_chrome = true, Primary+T and Primary+W do NOT run native tab shortcuts.
        app.shell(|view, _, cx| {
            view.state.web_chrome = true;
            cx.notify();
        });
        app.window.request_frame();
        let tabs_web = app.shell(|view, _, _| view.state.split.panes[0].tabs.len());
        app.key(primary("cmd-t", "ctrl-t"));
        app.key(primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| assert_eq!(view.state.split.panes[0].tabs.len(), tabs_web));
        // Primary+Shift+C still copies link under web_chrome.
        app.key(primary("cmd-shift-c", "ctrl-shift-c"));
        app.shell(|_, window, _| {
            assert_eq!(
                window.frame_snapshot().elements["desktop.notify.card.0"]
                    .text
                    .as_deref(),
                Some("Copied link to clipboard")
            );
        });
    }

    #[test]
    fn app_tab_shortcut_opens_new_tab_from_all_five_focus_contexts() {
        use ui::PlatformWindow;

        for context_name in ["shell", "editor", "title_edit", "quick_search", "settings"] {
            let mut app = Workbench::new(1280, 800);
            let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
            let new_tab = if is_mac { "cmd-t" } else { "ctrl-t" };

            app.shell(|view, window, cx| {
                view.state.open_doc_in_active_pane("doc-sync");
                window.focus(&view.focus_handle, cx);
                cx.notify();
            });
            app.window.request_frame();
            assert_eq!(
                app.shell(|view, _, _| view.state.split.panes[0].tabs.len()),
                1,
                "{context_name}: expected 1 initial tab"
            );

            match context_name {
                "shell" => {}
                "editor" => app.focus_paragraph(false),
                "title_edit" => {
                    app.click("desktop.topbar.title");
                    app.shell(|view, _, _| assert!(view.title_edit.is_some()));
                    app.key(if is_mac { "cmd-a" } else { "ctrl-a" });
                    let mut input = app.window.take_input_handler().expect("title input");
                    input.replace_text_in_range(None, "Edited Title");
                    app.window.set_input_handler(input);
                    app.window.request_frame();
                }
                "quick_search" => {
                    app.shell(|view, window, cx| view.open_search(window, cx));
                    app.window.request_frame();
                    assert!(app.shell(|view, _, _| view.state.quick_search.open));
                }
                "settings" => {
                    app.shell(|view, window, cx| view.open_settings(window, cx));
                    app.window.request_frame();
                    assert!(app.shell(|view, _, _| view.state.modal.is_some()));
                }
                _ => unreachable!(),
            }

            app.key(new_tab);
            app.shell(|view, _, _| {
                assert_eq!(
                    view.state.split.panes[0].tabs.len(),
                    2,
                    "{context_name}: shortcut should open 2nd tab"
                );
                assert_eq!(
                    view.state.split.active().active_route(),
                    &crate::DesktopRoute::AllDocs,
                    "{context_name}: new tab should route to AllDocs"
                );
                assert!(
                    !view.state.quick_search.open,
                    "{context_name}: quick_search closed"
                );
                assert!(view.state.modal.is_none(), "{context_name}: modal closed");
                assert!(
                    view.title_edit.is_none(),
                    "{context_name}: title_edit closed"
                );
                if context_name == "title_edit" {
                    assert_eq!(
                        view.state
                            .store
                            .get_doc("doc-sync")
                            .expect("doc-sync")
                            .meta
                            .title,
                        "Edited Title"
                    );
                }
            });
        }
    }

    #[test]
    fn no_op_app_tab_shortcuts_preserve_title_draft_and_quick_search() {
        use ui::PlatformWindow;

        // 1. TitleEdit with 1 tab & empty closed history: no-op shortcuts preserve draft until Escape.
        let mut app = Workbench::new(1280, 800);
        let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
        let primary = |mac_k: &'static str, win_k: &'static str| if is_mac { mac_k } else { win_k };
        let original_title = app.shell(|view, window, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            window.focus(&view.focus_handle, cx);
            cx.notify();
            view.state
                .store
                .get_doc("doc-sync")
                .expect("doc-sync")
                .meta
                .title
                .clone()
        });
        app.window.request_frame();
        assert_eq!(
            app.shell(|view, _, _| view.state.split.panes[0].tabs.len()),
            1
        );

        let pin_single_tab = |app: &Workbench| {
            app.shell(|view, _, cx| {
                let id = view.state.split.panes[0].tabs[0].id;
                view.state.split.set_app_tab_pinned(id, true);
                cx.notify();
            });
            app.window.request_frame();
        };
        let enter_title_draft = |app: &mut Workbench, draft: &str| {
            app.click("desktop.topbar.title");
            app.shell(|view, _, _| assert!(view.title_edit.is_some()));
            app.key(primary("cmd-a", "ctrl-a"));
            let mut input = app.window.take_input_handler().expect("title input");
            input.replace_text_in_range(None, draft);
            app.window.set_input_handler(input);
            app.window.request_frame();
        };

        enter_title_draft(&mut app, "Unconfirmed draft");
        for noop in [
            primary("cmd-8", "ctrl-8"),
            primary("cmd-shift-t", "ctrl-shift-t"),
            primary("cmd-1", "ctrl-1"),
            primary("cmd-9", "ctrl-9"),
        ] {
            app.key(noop);
            app.shell(|view, _, _| {
                assert_eq!(view.state.split.panes[0].tabs.len(), 1, "{noop}");
                assert!(
                    view.title_edit.is_some(),
                    "{noop} must keep title_edit open"
                );
                assert_eq!(
                    view.state
                        .store
                        .get_doc("doc-sync")
                        .expect("doc-sync")
                        .meta
                        .title,
                    original_title,
                    "{noop} must not commit draft"
                );
            });
        }
        pin_single_tab(&app);
        app.key(primary("cmd-w", "ctrl-w"));
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), 1);
            assert!(view.title_edit.is_some());
            assert_eq!(
                view.state
                    .store
                    .get_doc("doc-sync")
                    .expect("doc-sync")
                    .meta
                    .title,
                original_title
            );
        });
        app.key("escape");
        app.shell(|view, _, _| {
            assert!(view.title_edit.is_none());
            assert_eq!(
                view.state
                    .store
                    .get_doc("doc-sync")
                    .expect("doc-sync")
                    .meta
                    .title,
                original_title
            );
        });

        // Pressing actionable Primary+T commits the draft and opens tab 2.
        enter_title_draft(&mut app, "Confirmed draft");
        app.key(primary("cmd-t", "ctrl-t"));
        app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
            assert!(view.title_edit.is_none());
            assert_eq!(
                view.state
                    .store
                    .get_doc("doc-sync")
                    .expect("doc-sync")
                    .meta
                    .title,
                "Confirmed draft"
            );
        });

        // 2. QuickSearch with 1 tab & empty closed history: no-op shortcuts preserve open modal and query.
        let mut qs_app = Workbench::new(1280, 800);
        let qs_mac = qs_app.shell(|_, _, cx| cx.platform_info().is_mac());
        let qs_primary =
            |mac_k: &'static str, win_k: &'static str| if qs_mac { mac_k } else { win_k };
        qs_app.shell(|view, window, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            view.open_search(window, cx);
        });
        qs_app.window.request_frame();
        let mut qs_input = qs_app.window.take_input_handler().expect("search input");
        qs_input.replace_text_in_range(None, "Unconfirmed draft");
        qs_app.window.set_input_handler(qs_input);
        qs_app.window.request_frame();

        for noop in [
            qs_primary("cmd-8", "ctrl-8"),
            qs_primary("cmd-shift-t", "ctrl-shift-t"),
            qs_primary("cmd-1", "ctrl-1"),
            qs_primary("cmd-9", "ctrl-9"),
        ] {
            qs_app.key(noop);
            qs_app.shell(|view, _, _| {
                assert_eq!(view.state.split.panes[0].tabs.len(), 1, "{noop}");
                assert!(
                    view.state.quick_search.open,
                    "{noop} must keep QuickSearch open"
                );
                assert_eq!(view.state.quick_search.query, "Unconfirmed draft", "{noop}");
            });
        }
        pin_single_tab(&qs_app);
        qs_app.key(qs_primary("cmd-w", "ctrl-w"));
        qs_app.shell(|view, _, _| {
            assert_eq!(view.state.split.panes[0].tabs.len(), 1);
            assert!(view.state.quick_search.open);
            assert_eq!(view.state.quick_search.query, "Unconfirmed draft");
        });
        qs_app.key("escape");
        qs_app.shell(|view, _, _| assert!(!view.state.quick_search.open));

        // Pressing actionable Primary+T dismisses QuickSearch and opens tab 2.
        qs_app.shell(|view, window, cx| view.open_search(window, cx));
        qs_app.window.request_frame();
        qs_app.key(qs_primary("cmd-t", "ctrl-t"));
        qs_app.shell(|view, _, _| {
            assert!(!view.state.quick_search.open);
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
            assert_eq!(
                view.state.split.active().active_route(),
                &crate::DesktopRoute::AllDocs
            );
        });
    }

    #[test]
    fn trash_links_untitled_fallback_links_icons_and_single_line_word_delete() {
        use ui::PlatformWindow;

        let mut app = Workbench::new(1280, 800);
        // and Links preserves Journal/Edgeless/Page icons.
        let untitled_id = app.shell(|view, _, cx| {
            let store = &mut view.state.store;
            let trashed = store.create_doc("   ", DocMode::Page, None, 1_764_320_000_000);
            let linked_empty = store.create_doc("", DocMode::Edgeless, None, 1_764_320_000_000);
            let linked_journal = store.create_doc(
                "Daily Note",
                DocMode::Edgeless,
                Some("2026-12-05".into()),
                1_764_320_000_000,
            );
            let host = store.create_doc("Host Doc", DocMode::Page, None, 1_764_320_000_000);
            store.trash_doc(&trashed, 1_764_320_000_000);
            if let Some(entry) = store.docs.get_mut(&host) {
                entry.meta.outgoing_refs = vec![linked_empty.clone(), linked_journal.clone()];
            }
            view.state.open_doc_in_active_pane(&host);
            view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
            cx.notify();
            (trashed, linked_empty, linked_journal)
        });
        app.window.request_frame();
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            assert_eq!(
                snap.elements[&format!("desktop.inspector.outgoing.{}", untitled_id.1)]
                    .text
                    .as_deref(),
                Some("Untitled")
            );
            assert_eq!(
                snap.elements[&format!("desktop.inspector.outgoing.{}", untitled_id.2)]
                    .text
                    .as_deref(),
                Some("Daily Note")
            );
        });
        app.shell(|view, _, cx| {
            let scope = view.state.current_scope();
            view.state
                .split
                .active_mut()
                .navigate(scope, crate::DesktopRoute::Trash, None);
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|_, window, _| {
            let row =
                &window.frame_snapshot().elements[&format!("desktop.trash.open.{}", untitled_id.0)];
            assert_eq!(row.text.as_deref(), Some("Untitled"));
        });

        // Title edit single-line word deletion: Alt+Backspace and Ctrl+Backspace (when !platform) delete word;
        // Cmd+Backspace deletes to line start.
        app.shell(|view, _, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.topbar.title");
        app.shell(|view, _, _| assert!(view.title_edit.is_some()));
        let set_title = |app: &mut Workbench, text: &str| {
            app.key("cmd-a");
            let mut input = app.window.take_input_handler().expect("title input");
            input.replace_text_in_range(None, text);
            app.window.set_input_handler(input);
            app.window.request_frame();
        };
        set_title(&mut app, "alpha beta");
        app.key("alt-backspace");
        app.shell(|view, _, cx| {
            assert_eq!(view.title_edit.as_ref().expect("edit").text(cx), "alpha ");
        });
        set_title(&mut app, "alpha beta");
        app.key("ctrl-backspace");
        app.shell(|view, _, cx| {
            assert_eq!(view.title_edit.as_ref().expect("edit").text(cx), "alpha ");
        });
        set_title(&mut app, "alpha beta");
        app.key("cmd-backspace");
        app.shell(|view, _, cx| {
            assert_eq!(view.title_edit.as_ref().expect("edit").text(cx), "");
        });
    }

    #[test]
    fn r38d_capture_evidence() {
        let Some(dir) = std::env::var_os("AFFINE_38D_EVIDENCE_DIR") else {
            return;
        };
        let phase = std::env::var("AFFINE_38D_PHASE").unwrap_or_else(|_| "after".into());
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("evidence dir");

        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            // 1. QuickSearch in tag-filter mode with mouse hover onto another row.
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            DesktopShellView::new(
                                DesktopAppState::seed_showcase(theme, "2026-12-02"),
                                cx,
                            )
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform.windows().into_iter().next().expect("window");
            app.update(|cx| {
                handle
                    .update(cx, |view, window, cx| {
                        view.open_search(window, cx);
                        view.enter_tag_filter_mode(window, cx);
                    })
                    .expect("view");
            });
            window.request_frame();
            let row2 = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window
                            .frame_snapshot()
                            .elements
                            .iter()
                            .filter(|(id, _)| id.starts_with("desktop.qs.tag."))
                            .nth(1)
                            .map(|(_, el)| {
                                point(
                                    px(el.bounds.x + el.bounds.width * 0.5),
                                    px(el.bounds.y + el.bounds.height * 0.5),
                                )
                            })
                    })
                    .expect("view")
            });
            if let Some(pos) = row2 {
                window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
                window.request_frame();
            }
            let qs_img = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("view")
            });
            qs_img
                .save(dir.join(format!("{phase}-qs-{tag}.png")))
                .expect("save qs");

            // 2. Settings -> Shortcuts modal.
            let platform2 = HeadlessPlatform::new(1280, 800, 1.0);
            let app2 = Application::with_platform(platform2.clone()).run_embedded(|_| {});
            let handle2 = app2.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            DesktopShellView::new(
                                DesktopAppState::seed_showcase(theme, "2026-12-02"),
                                cx,
                            )
                        })
                    },
                )
                .expect("desktop window")
            });
            let window2 = platform2.windows().into_iter().next().expect("window");
            app2.update(|cx| {
                handle2
                    .update(cx, |view, window, cx| {
                        view.open_settings(window, cx);
                    })
                    .expect("view");
            });
            window2.request_frame();
            let nav_center = app2.update(|cx| {
                handle2
                    .update(cx, |_, window, _| {
                        let b =
                            window.frame_snapshot().elements["desktop.settings.shortcuts"].bounds;
                        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                    })
                    .expect("view")
            });
            window2.simulate_click(nav_center);
            window2.request_frame();
            let settings_img = app2.update(|cx| {
                handle2
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("view")
            });
            settings_img
                .save(dir.join(format!("{phase}-shortcuts-{tag}.png")))
                .expect("save settings");
        }
    }

    #[test]
    fn new_doc_shortcut_uses_platform_primary_modifier_and_respects_gates() {
        let app = Workbench::new(1280, 800);
        let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
        let primary = if is_mac { "cmd-n" } else { "ctrl-n" };
        let non_primary = if is_mac { "ctrl-n" } else { "cmd-n" };

        for key in [
            non_primary,
            "cmd-shift-n",
            "ctrl-shift-n",
            "cmd-alt-n",
            "ctrl-alt-n",
            "cmd-ctrl-n",
        ] {
            let before = app.shell(|view, _, _| {
                (
                    view.state.store.visible_docs().len(),
                    view.state.split.active().active_route().clone(),
                )
            });
            app.key(key);
            app.shell(|view, _, _| {
                assert_eq!(view.state.store.visible_docs().len(), before.0, "{key}");
                assert_eq!(view.state.split.active().active_route(), &before.1, "{key}");
            });
        }

        for mode in [DocMode::Page, DocMode::Edgeless] {
            app.shell(|view, _, cx| {
                view.state.default_doc_mode = mode;
                cx.notify();
            });
            app.window.request_frame();
            let before = app.shell(|view, _, _| view.state.store.visible_docs().len());
            app.key(primary);
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("created doc");
                assert_eq!(view.state.store.visible_docs().len(), before + 1);
                assert_eq!(
                    view.state.store.get_doc(doc).unwrap().meta.default_mode,
                    mode
                );
            });
        }

        let before_held = app.shell(|view, _, _| view.state.store.visible_docs().len());
        app.shell(|view, window, cx| {
            let held = ui::KeyDownEvent {
                keystroke: Keystroke::parse(primary).expect("key"),
                is_held: true,
                prefer_character_input: false,
            };
            view.handle_key_down(&held, window, cx);
            assert!(window.default_prevented());
            assert_eq!(view.state.store.visible_docs().len(), before_held);
        });

        // Settings, Quick Search, collab overlays, and read-only workspaces gate the shortcut.
        app.shell(|view, window, cx| view.open_settings(window, cx));
        app.window.request_frame();
        let before_settings = app.shell(|view, _, _| view.state.store.visible_docs().len());
        app.key(primary);
        app.shell(|view, _, _| {
            assert_eq!(view.state.store.visible_docs().len(), before_settings);
            assert!(matches!(view.state.modal, Some(DesktopModal::Settings)));
        });
        app.key("escape");

        app.shell(|view, window, cx| view.open_search(window, cx));
        app.window.request_frame();
        let before_search = app.shell(|view, _, _| view.state.store.visible_docs().len());
        app.key(primary);
        app.shell(|view, _, _| {
            assert_eq!(view.state.store.visible_docs().len(), before_search);
            assert!(view.state.quick_search.open);
        });
        app.key("escape");

        let before_collab = app.shell(|view, _, _| view.state.store.visible_docs().len());
        app.shell(|view, window, cx| {
            view.cloud.notifications.visible = true;
            view.create_new_doc(window, cx);
            cx.notify();
        });
        app.window.request_frame();
        app.key(primary);
        app.shell(|view, _, _| {
            assert_eq!(view.state.store.visible_docs().len(), before_collab);
            assert!(view.cloud.notifications.visible);
            view.cloud.notifications.visible = false;
        });

        let mut source = crate::DesktopDocStore::seed_showcase("2026-12-02");
        let backup = source.export_quick_workspace_backup(0).unwrap();
        let ro_path =
            std::env::temp_dir().join(format!("interaction-ro-{}.affine", std::process::id()));
        std::fs::write(&ro_path, backup.bytes).unwrap();
        let (ro_store, _) = crate::sqlite_loader::open_sqlite_workspace(&ro_path).unwrap();
        assert!(ro_store.is_readonly_sqlite());
        let ro_state =
            DesktopAppState::from_doc_store_in_memory(ro_store, ThemeMode::Light, "2026-12-02");
        let ro_app = Workbench::with_state(ro_state, 1280, 800);
        let before_ro = ro_app.shell(|view, _, _| view.state.store.visible_docs().len());
        ro_app.key(primary);
        ro_app.shell(|view, _, _| {
            assert_eq!(view.state.store.visible_docs().len(), before_ro);
        });
        drop(ro_app);
        let _ = std::fs::remove_file(&ro_path);
    }

    #[test]
    fn primary_workbench_shortcuts_gate_macos_ctrl_and_non_macos_cmd() {
        for (spec, is_mac, expected) in [
            ("cmd-k", true, true),
            ("ctrl-k", true, false),
            ("ctrl-k", false, true),
            ("cmd-k", false, false),
            ("cmd-,", true, true),
            ("ctrl-,", true, false),
            ("ctrl-,", false, true),
            ("cmd-,", false, false),
            ("cmd-/", true, true),
            ("ctrl-/", true, false),
            ("ctrl-/", false, true),
            ("cmd-/", false, false),
            ("cmd-[", true, true),
            ("ctrl-[", true, false),
            ("ctrl-[", false, true),
            ("cmd-[", false, false),
            ("cmd-]", true, true),
            ("ctrl-]", true, false),
            ("ctrl-]", false, true),
            ("cmd-]", false, false),
            ("cmd-n", true, true),
            ("ctrl-n", true, false),
            ("ctrl-n", false, true),
            ("cmd-n", false, false),
            ("cmd-ctrl-k", true, false),
            ("cmd-shift-k", true, false),
            ("cmd-alt-k", true, false),
            ("ctrl-shift-k", false, false),
            ("ctrl-alt-k", false, false),
        ] {
            let ks = Keystroke::parse(spec).expect("key");
            assert_eq!(
                is_primary_cmd(ks.modifiers, is_mac) && !ks.modifiers.alt && !ks.modifiers.shift,
                expected,
                "spec={spec} is_mac={is_mac}"
            );
        }

        let app = Workbench::new(1280, 800);
        let is_mac = app.shell(|_, _, cx| cx.platform_info().is_mac());
        let primary = |mac_k: &'static str, win_k: &'static str| if is_mac { mac_k } else { win_k };
        let non_primary =
            |mac_k: &'static str, win_k: &'static str| if is_mac { win_k } else { mac_k };

        let sidebar_before = app.shell(|view, _, _| view.state.sidebar.open);
        app.key(non_primary("cmd-k", "ctrl-k"));
        app.shell(|view, _, _| assert!(!view.state.quick_search.open));
        app.key(non_primary("cmd-,", "ctrl-,"));
        app.shell(|view, _, _| assert_eq!(view.state.modal, None));
        app.key(non_primary("cmd-/", "ctrl-/"));
        app.shell(|view, _, _| assert_eq!(view.state.sidebar.open, sidebar_before));

        app.key(primary("cmd-k", "ctrl-k"));
        app.shell(|view, _, _| assert!(view.state.quick_search.open));
        app.key("escape");
        app.key(primary("cmd-,", "ctrl-,"));
        app.shell(|view, _, _| assert_eq!(view.state.modal, Some(DesktopModal::Settings)));
        app.key("escape");
        app.key(primary("cmd-/", "ctrl-/"));
        app.shell(|view, _, _| assert_eq!(view.state.sidebar.open, !sidebar_before));
    }
}

#[cfg(test)]
mod shell_menus {
    use super::*;

    #[test]
    fn split_indicator_moves_views_and_closes_independently_of_app_tabs() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_split("doc-sync");
            state.split.set_split_ratio(0.42);
            let left = state.split.panes[0].id;
            let right = state.split.panes[1].id;
            let tab = state.split.panes[0].active_tab().id;
            let app = Workbench::with_state(state, 1280, 800);
            let panes = || {
                app.shell(|view, _, _| {
                    let layout = &view.state.split;
                    assert_eq!(layout.panes[0].active_tab().id, tab);
                    layout.panes.iter().map(|pane| pane.id).collect::<Vec<_>>()
                })
            };
            let trigger = "desktop.topbar.split_indicator";
            let dots_center = |id| {
                let bounds = app.bounds(id);
                point(bounds.center().x, bounds.top() + px(7.0))
            };
            let click_indicator = |id| {
                app.window.simulate_click(dots_center(id));
                app.window.request_frame();
            };
            let menu_visible = || {
                app.shell(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.split_view.menu")
                })
            };
            click_indicator(trigger);
            assert!(menu_visible());
            save_shell_evidence(&app, theme, "split-menu");
            click_indicator(trigger);
            assert!(!menu_visible(), "the second trigger click closes the menu");
            click_indicator(trigger);
            assert!(menu_visible());
            let center = dots_center(trigger);
            app.window
                .simulate_click(point(center.x - px(60.0), center.y));
            app.window.request_frame();
            assert!(
                !menu_visible(),
                "a click outside the actual trigger closes the menu"
            );
            click_indicator(trigger);
            assert!(menu_visible());
            app.key("escape");
            assert!(!menu_visible());
            click_indicator(trigger);
            app.click("desktop.split_view.move_right");
            assert_eq!(panes(), [right, left]);
            app.shell(|view, _, _| assert!((view.state.split.split_ratio - 0.58).abs() < 0.001));
            let target = app.bounds("desktop.pane.1").center();
            let source = dots_center(trigger);
            app.down(source);
            app.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: target,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }));
            app.window.request_frame();
            app.up(target);
            assert_eq!(panes(), [left, right]);
            click_indicator("desktop.pane.1.topbar.split_indicator");
            app.click("desktop.split_view.keep");
            assert_eq!(panes(), [right]);
        }
    }

    #[test]
    fn sidebar_creation_and_journal_conflict_menu_follow_preferences_and_locale() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            let app = Workbench::with_state(state, 1280, 800);
            save_shell_evidence(&app, theme, "sidebar-single");
            app.shell(|view, _, cx| {
                view.state.editor_settings.display_add_icon = false;
                cx.notify();
            });
            app.window.request_frame();
            app.shell(|_, window, _| {
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .keys()
                        .any(|id| id.ends_with(".add_icon"))
                );
            });
            app.shell(|view, _, cx| {
                view.state.editor_settings.display_add_icon = true;
                view.state.editor_settings.ask_new_doc_mode = true;
                cx.notify();
            });
            app.window.request_frame();
            app.click("desktop.sidebar.new_doc_options");
            app.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                assert!(!frame.elements.contains_key("desktop.sidebar.new_page"));
                for id in ["menu_new_page", "new_edgeless", "new_doc_template"] {
                    assert!(
                        frame
                            .elements
                            .contains_key(&format!("desktop.sidebar.{id}"))
                    );
                }
            });
            save_shell_evidence(&app, theme, "sidebar-ask");
            app.click("desktop.sidebar.new_doc_template");
            app.shell(|_, window, _| {
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.sidebar.new_doc_templates")
                );
            });
            app.key("escape");
            let collection = app.shell(|view, _, cx| {
                view.state
                    .sidebar
                    .expanded_sections
                    .insert(crate::SidebarSection::Collections);
                cx.notify();
                view.state.store.collections[0].id.clone()
            });
            app.window.request_frame();
            open_collection_menu(&app, &collection);
            save_shell_evidence(&app, theme, "collection-menu");
            let before = app.shell(|view, _, _| view.state.store.visible_docs().len());
            app.click("desktop.sidebar.tree_menu.add_docs");
            app.click("desktop.sidebar.collection_create.confirm");
            app.shell(|view, _, _| {
                assert_eq!(view.state.store.visible_docs().len(), before + 1);
                let route = view.state.split.active().active_route();
                let doc = route.doc_id().unwrap();
                let record = view.state.store.collection_record(&collection).unwrap();
                assert!(record.allow_list.iter().any(|id| id == doc));
            });
            app.shell(|view, _, cx| {
                view.state.display_language = "zh-Hans".to_owned();
                view.state.select_journal_date("2026-12-03");
                cx.notify();
            });
            app.window.request_frame();
            save_shell_evidence(&app, theme, "journals-placeholder");
            let duplicate = app.shell(|view, _, cx| {
                let now = view.state.next_timestamp_ms();
                let id = view
                    .state
                    .store
                    .create_doc("第二篇日记", DocMode::Page, None, now);
                assert!(page_header::set_doc_journal_date(
                    &mut view.state.store,
                    &id,
                    Some("2026-12-02"),
                ));
                view.state.select_journal_date("2026-12-02");
                view.state.inspector_tab = Some(crate::DocInspectorTab::Journal);
                cx.notify();
                id
            });
            app.window.request_frame();
            app.click(&format!(
                "desktop.inspector.journal.conflict.edit.{duplicate}"
            ));
            save_shell_evidence(&app, theme, "journals-conflict");
            app.click(&format!(
                "desktop.inspector.journal.conflict.remove_mark.{duplicate}"
            ));
            app.shell(|view, _, _| {
                let doc = view.state.store.get_doc(&duplicate).unwrap();
                assert!(doc.meta.journal_date.is_none());
                assert!(!doc.meta.trashed);
            });
            app.shell(|view, _, cx| {
                view.state.open_doc_in_active_pane("doc-arch");
                cx.notify();
            });
            app.window.request_frame();
            app.click("desktop.inspector.tab.outline");
            save_shell_evidence(&app, theme, "inspector-outline");
        }
    }

    #[test]
    fn stale_journal_conflict_action_preserves_a_rescheduled_journal() {
        let app = Workbench::new(1280, 800);
        let duplicate = app.shell(|view, _, cx| {
            let now = view.state.next_timestamp_ms();
            let id = view
                .state
                .store
                .create_doc("Other journal", DocMode::Page, None, now);
            assert!(page_header::set_doc_journal_date(
                &mut view.state.store,
                &id,
                Some("2026-12-02")
            ));
            let later = view
                .state
                .store
                .create_doc("Later journal", DocMode::Page, None, now);
            assert!(page_header::set_doc_journal_date(
                &mut view.state.store,
                &later,
                Some("2026-12-03")
            ));
            view.state.select_journal_date("2026-12-02");
            view.state.inspector_tab = Some(crate::DocInspectorTab::Journal);
            cx.notify();
            id
        });
        app.window.request_frame();
        app.click(&format!(
            "desktop.inspector.journal.conflict.edit.{duplicate}"
        ));
        let action = app
            .bounds(&format!(
                "desktop.inspector.journal.conflict.remove_mark.{duplicate}"
            ))
            .center();
        app.down(action);
        app.shell(|view, _, _| {
            // Keep the old frame's action available after the store changes.
            assert!(page_header::set_doc_journal_date(
                &mut view.state.store,
                &duplicate,
                Some("2026-12-03")
            ));
        });
        app.up(action);
        app.shell(|view, _, _| {
            let doc = view.state.store.get_doc(&duplicate).unwrap();
            assert_eq!(doc.meta.journal_date.as_deref(), Some("2026-12-03"));
            assert!(!doc.meta.trashed);
        });
    }

    #[test]
    fn collection_creation_retries_a_failed_membership_write_without_leaving_pages() {
        use affine_store::workspace_db::NavigationEdit;

        let app = Workbench::new(1280, 800);
        let (collection, doc_count, route) = app.shell(|view, _, cx| {
            let now = view.state.next_timestamp_ms();
            let store = &mut view.state.store;
            let collection = store.collection_record(&store.collections[0].id).unwrap();
            let db = store.directory.db_mut();
            if db
                .root()
                .collection_allow_list(&collection.id)
                .unwrap()
                .is_none()
            {
                assert!(
                    db.edit_navigation(&NavigationEdit::CreateCollection(collection.clone()), now)
                        .unwrap()
                        .is_some()
                );
            }
            view.state
                .sidebar
                .expanded_sections
                .insert(crate::SidebarSection::Collections);
            cx.notify();
            (
                collection,
                store.docs.len(),
                view.state.split.active().active_route().clone(),
            )
        });
        app.window.request_frame();
        open_collection_menu(&app, &collection.id);
        app.click("desktop.sidebar.tree_menu.add_docs");
        app.shell(|view, _, _| {
            let now = view.state.next_timestamp_ms();
            let store = &mut view.state.store;
            // The root changes before the sidebar projection catches up.
            assert!(
                store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::DeleteCollection(collection.id.clone()),
                        now
                    )
                    .unwrap()
                    .is_some()
            );
            assert!(store.collection_record(&collection.id).is_some());
        });
        for _ in 0..2 {
            app.click("desktop.sidebar.collection_create.confirm");
            app.shell(|view, window, _| {
                assert_eq!(view.state.store.docs.len(), doc_count);
                assert_eq!(view.state.split.active().active_route(), &route);
                let frame = window.frame_snapshot();
                assert_eq!(
                    frame.elements["desktop.sidebar.collection_create.description"]
                        .text
                        .as_deref(),
                    Some("The page could not be added to the collection. Try again.")
                );
            });
        }
        app.shell(|view, _, _| {
            let now = view.state.next_timestamp_ms();
            assert!(
                view.state
                    .store
                    .directory
                    .db_mut()
                    .edit_navigation(&NavigationEdit::CreateCollection(collection.clone()), now)
                    .unwrap()
                    .is_some()
            );
        });
        app.click("desktop.sidebar.collection_create.confirm");
        app.shell(|view, window, _| {
            assert_eq!(view.state.store.docs.len(), doc_count + 1);
            let doc = view.state.split.active().active_route().doc_id().unwrap();
            assert!(
                view.state
                    .store
                    .collection_record(&collection.id)
                    .unwrap()
                    .allow_list
                    .iter()
                    .any(|id| id == doc)
            );
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.sidebar.collection_create")
            );
        });
    }

    #[test]
    fn collection_creation_captures_drawer_escape_and_workbench_shortcuts() {
        let app = Workbench::new(560, 800);
        app.click("desktop.topbar.sidebar_toggle");
        let (collection, tab_count, is_mac) = app.shell(|view, _, cx| {
            view.state.open_doc_in_active_pane("doc-sync");
            view.state
                .sidebar
                .expanded_sections
                .insert(crate::SidebarSection::Collections);
            cx.notify();
            (
                view.state.store.collections[0].id.clone(),
                view.state.split.panes[0].tabs.len(),
                cx.platform_info().is_mac(),
            )
        });
        app.window.request_frame();
        open_collection_menu(&app, &collection);
        app.click("desktop.sidebar.tree_menu.add_docs");
        app.key(if is_mac { "cmd-t" } else { "ctrl-t" });
        app.key(if is_mac {
            "cmd-shift-c"
        } else {
            "ctrl-shift-c"
        });
        app.shell(|view, window, cx| {
            assert_eq!(view.state.split.panes[0].tabs.len(), tab_count);
            assert!(cx.read_from_clipboard().is_none());
            assert!(view.has_open_shell_overlay());
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.sidebar.collection_create")
            );
        });
        app.key("escape");
        app.shell(|view, window, _| {
            assert!(view.state.sidebar.open);
            assert!(!view.state.sidebar.has_confirm_modal());
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.sidebar.collection_create")
            );
        });
        app.key("escape");
        app.shell(|view, _, _| assert!(!view.state.sidebar.open));
    }

    #[test]
    fn sidebar_invite_opens_members_only_for_the_cloud_workspace() {
        let app = Workbench::new(1280, 960);
        let invite = "desktop.sidebar.invite_members";
        app.shell(|view, _, cx| {
            view.state
                .sidebar
                .expanded_sections
                .insert(crate::SidebarSection::Others);
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|_, window, _| assert!(!window.frame_snapshot().elements.contains_key(invite)));

        bind_invite_test_workspace(&app);
        app.window.request_frame();
        app.click(invite);
        app.shell(|view, window, _| {
            assert_eq!(view.state.modal, Some(DesktopModal::Settings));
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.members.summary")
            );
        });
    }

    fn bind_invite_test_workspace(app: &Workbench) {
        use std::sync::{Arc, Mutex};

        use affine_client::{AccountAccess, HostKind, WorkspaceSession};
        use affine_store::AccountScope;

        app.shell(|view, _, cx| {
            let scope = AccountScope {
                origin: "https://example.com".parse().unwrap(),
                user_id: "lin".into(),
            };
            let remote_id = "team-workspace";
            let session = WorkspaceSession::new(
                remote_id,
                "lin",
                1,
                HostKind::Native,
                "demo",
                "https://example.com",
                123,
            )
            .unwrap();
            let store = &mut view.state.store;
            let workspace = &mut store.workspaces[store.active_workspace_idx];
            workspace.kind = crate::WorkspaceKind::Cloud;
            view.cloud.active_scope = Some(scope.clone());
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud.binding = Some(crate::cloud::CloudBinding {
                scope,
                remote_id: remote_id.into(),
                shell_id: workspace.id.clone(),
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                doc_id: None,
                collaborators: Vec::new(),
                #[cfg(target_arch = "wasm32")]
                web_root_revision: None,
                #[cfg(target_arch = "wasm32")]
                web_doc_revisions: Default::default(),
            });
            cx.notify();
        });
    }

    #[test]
    fn mention_invite_rejects_stale_pointer_and_lock_but_opens_offline() {
        use ui::EntityInputHandler;
        const INVITE: &str = "overlay.linked_doc_menu.item.invite_members";
        for (revoke, lock, switch) in [
            (true, false, None),
            (false, true, None),
            (false, true, Some("doc-arch")),
            (false, true, Some("doc-sync")),
            (false, false, None),
        ] {
            let app = Workbench::new(1280, 960);
            bind_invite_test_workspace(&app);
            app.shell(|shell, _, cx| {
                shell.state.open_doc_in_active_pane("doc-arch");
                shell.sync_inline_mention_context(cx);
                let (account, workspace, _, _) = shell.active_cloud_workspace().unwrap();
                let generation = shell.mention_permission_generation(&account, &workspace);
                assert!(generation.is_some());
                shell.sync_mention_invite_permission(generation, true, cx);
                cx.notify();
            });
            app.window.request_frame();
            let editor = app.shell(|shell, window, cx| {
                let editor = shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .unwrap();
                editor.update(cx, |editor, cx| {
                    editor.focus_first_text_block(window, cx);
                    editor.replace_text_in_range(None, "@", window, cx);
                });
                editor
            });
            app.window.request_frame();
            let pos = app.bounds(INVITE).center();
            app.down(pos);
            let (revision, block, original) = app.shell(|shell, _, cx| {
                let source = editor.read(cx);
                let block = source
                    .overlays()
                    .linked_doc_menu()
                    .unwrap()
                    .block_id
                    .clone();
                let text = source
                    .document()
                    .workspace
                    .page("doc-arch")
                    .unwrap()
                    .read_editable_text(&block)
                    .unwrap()
                    .0
                    .plain;
                if revoke {
                    let (account, workspace, _, _) = shell.active_cloud_workspace().unwrap();
                    let generation = shell.mention_permission_generation(&account, &workspace);
                    shell.sync_mention_invite_permission(generation, false, cx);
                }
                if lock {
                    let pane = shell.state.split.active();
                    assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, "doc-arch"));
                }
                if let Some(doc) = switch {
                    let old_tab = shell.state.split.active().active_tab().id;
                    shell.state.open_header_doc_in_new_tab(doc);
                    assert_ne!(shell.state.split.active().active_tab().id, old_tab);
                    cx.notify();
                }
                (editor.read(cx).doc_revision(), block, text)
            });
            if switch.is_some() {
                app.window
                    .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: pos,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }));
            } else {
                app.up(pos);
            }
            app.shell(|shell, _, cx| {
                if revoke || lock {
                    let source = editor.read(cx);
                    assert_eq!(source.doc_revision(), revision);
                    assert!(original.contains('@'));
                    assert_eq!(
                        source
                            .document()
                            .workspace
                            .page("doc-arch")
                            .unwrap()
                            .read_editable_text(&block)
                            .unwrap()
                            .0
                            .plain,
                        original
                    );
                    assert!(shell.state.modal.is_none());
                } else {
                    assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
                }
            });
        }
    }

    #[test]
    fn mention_invite_opens_members_from_main_pane_and_center_peek() {
        use ui::EntityInputHandler;

        const INVITE: &str = "overlay.linked_doc_menu.item.invite_members";
        for peek in [false, true] {
            let app = Workbench::new(1280, 960);
            bind_invite_test_workspace(&app);
            app.shell(|shell, _, cx| {
                if peek {
                    shell.sync_inline_mention_context(cx);
                    let (account, workspace, _, _) = shell.active_cloud_workspace().unwrap();
                    let generation = shell.mention_permission_generation(&account, &workspace);
                    assert!(generation.is_some());
                    shell.sync_mention_invite_permission(generation, true, cx);

                    shell.state.open_peek_view_with_mode(
                        "doc-arch",
                        Some(crate::split_view::DocViewMode::Page),
                    );
                } else {
                    shell.state.open_doc_in_active_pane("doc-arch");
                }
                shell.sync_inline_mention_context(cx);
                cx.notify();
            });
            app.window.request_frame();
            app.shell(|shell, window, cx| {
                let editor = if peek {
                    shell.editor_host().peek_entity()
                } else {
                    shell
                        .editor_host()
                        .pane_entity(shell.state.split.panes[0].id)
                }
                .expect("mounted document editor");
                editor.update(cx, |editor, cx| {
                    editor.focus_first_text_block(window, cx);
                    editor.replace_text_in_range(None, "@", window, cx);
                });
            });
            app.window.request_frame();
            app.shell(|shell, window, cx| {
                if peek {
                    let editor = shell.editor_host().peek_entity().unwrap();
                    assert!(
                        editor
                            .read(cx)
                            .overlays()
                            .linked_doc_menu()
                            .unwrap()
                            .shows_invite_members()
                    );
                } else {
                    assert!(!window.frame_snapshot().elements.contains_key(INVITE));
                }
                let (account, workspace, _, _) = shell.active_cloud_workspace().unwrap();
                let generation = shell.mention_permission_generation(&account, &workspace);
                assert!(generation.is_some());
                shell.sync_mention_invite_permission(generation, true, cx);
            });
            app.window.request_frame();
            app.click(INVITE);
            app.shell(|shell, window, _| {
                assert_eq!(shell.state.modal, Some(DesktopModal::Settings));
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.settings.members.summary")
                );
            });

            app.shell(|shell, window, cx| {
                shell.dismiss_modal(window, cx);
                shell.state.switch_workspace(1);
                let doc =
                    shell
                        .state
                        .store
                        .create_doc("Local invite test", DocMode::Page, None, 100);
                shell.state.open_doc_in_active_pane(&doc);
                shell.sync_inline_mention_context(cx);
                cx.notify();
            });
            app.window.request_frame();
            app.shell(|shell, window, cx| {
                let editor = shell
                    .editor_host()
                    .pane_entity(shell.state.split.panes[0].id)
                    .expect("local document editor");
                editor.update(cx, |editor, cx| {
                    editor.focus_first_text_block(window, cx);
                    editor.replace_text_in_range(None, "@", window, cx);
                    assert!(editor.mention_menu_request().is_some());
                });
            });
            app.window.request_frame();
            app.shell(|_, window, _| {
                assert!(!window.frame_snapshot().elements.contains_key(INVITE));
            });
        }
    }

    fn open_collection_menu(app: &Workbench, collection: &str) {
        let position = app
            .bounds(&format!("desktop.sidebar.col.{collection}"))
            .center();
        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        app.window.request_frame();
    }

    fn save_shell_evidence(app: &Workbench, theme: ThemeMode, name: &str) {
        let Some(directory) = std::env::var_os("AFFINE_SHELL_EVIDENCE_DIR") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).expect("evidence directory");
        let image = app.shell(|_, window, _| window.render_to_image().expect("offscreen render"));
        assert_eq!(image.dimensions(), (1280, 800));
        let theme = if theme == ThemeMode::Light {
            "light"
        } else {
            "dark"
        };
        image
            .save(directory.join(format!("{theme}-{name}.png")))
            .expect("evidence PNG");
    }
}
