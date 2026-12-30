mod database_backlink_pickers;
mod database_backlinks;
mod explorer_menus;
mod inspector_outline;
mod journal_panel;
mod line_toasts;
mod outline_rail;
mod properties_focus;
mod properties_sections;
mod trash_and_tags;
mod virtual_rows;

use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    PlatformInput, PlatformInputHandler, PlatformWindow, Point, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{
    outline_rail::HIDDEN_MAX_PANE_WIDTH,
    scroll::{DocRowKey, RowGeometry, RowLayout, RowStyle, grid_columns},
};
use crate::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(width: u32) -> Self {
        Self::with_state(
            width,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
        )
    }

    fn with_state(width: u32, state: DesktopAppState) -> Self {
        let platform = HeadlessPlatform::new(width, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(800.0)),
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

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn position(&self, id: &str) -> Point<Pixels> {
        let b = self.bounds(id);
        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(self.position(id));
        self.window.request_frame();
    }

    fn right_click(&self, id: &str) {
        self.press(id, MouseButton::Right, Modifiers::default());
    }

    fn press(&self, id: &str, button: MouseButton, modifiers: Modifiers) {
        let position = self.position(id);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    fn input<T>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> T) -> T {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text input");
        let out = f(&mut handler);
        window.set_input_handler(handler);
        self.window.request_frame();
        out
    }

    fn scroll(&self, x: f32, y: f32, delta: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(x), px(y)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.window.request_frame();
    }

    fn hover(&self, id: &str) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: self.position(id),
                ..Default::default()
            }));
        self.window.request_frame();
    }

    fn bounds(&self, id: &str) -> ui::SnapshotRect {
        self.update(|_, window, _| window.frame_snapshot().elements[id].bounds)
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("valid test key"), cx);
                })
                .expect("desktop window");
        });
        self.window.request_frame();
    }

    fn contains(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn route(&self) -> DesktopRoute {
        self.update(|shell, _, _| shell.state.split.active().active_route().clone())
    }

    fn root_update(&self) -> Vec<u8> {
        self.update(|shell, _, _| {
            shell
                .state
                .store
                .directory
                .db()
                .root()
                .encode_update_v1()
                .unwrap()
        })
    }
}

#[test]
fn explorer_overview_links_return_from_collection_and_tag_details() {
    let app = Shell::new(1280);
    let scenarios = [
        (
            "desktop.explorer.nav.collections",
            [
                (DesktopRoute::Collection("col-rust-core".into()), "doc-sync"),
                (
                    DesktopRoute::Collection("col-whiteboards".into()),
                    "doc-board",
                ),
            ],
        ),
        (
            "desktop.explorer.nav.tags",
            [
                (DesktopRoute::Tag("rust".into()), "doc-sync"),
                (DesktopRoute::Tag("architecture".into()), "doc-board"),
            ],
        ),
    ];
    for (nav, [first, second]) in scenarios {
        app.click("desktop.sidebar.all_docs");
        app.click(nav);
        assert_eq!(app.route(), DesktopRoute::AllDocs);
        app.click("desktop.explorer.group.0");
        assert_eq!(app.route(), first.0);
        assert!(app.contains(&format!("desktop.list.doc.{}", first.1)));

        app.click("desktop.explorer.nav.docs");
        assert_eq!(app.route(), DesktopRoute::AllDocs);
        assert!(app.contains("desktop.list.doc.doc-sync"));
        app.click(nav);
        assert_eq!(app.route(), DesktopRoute::AllDocs);
        assert!(!app.contains(&format!("desktop.list.doc.{}", first.1)));
        assert!(app.contains("desktop.explorer.group.0"));
        app.click("desktop.explorer.group.1");
        assert_eq!(app.route(), second.0);
        assert!(app.contains(&format!("desktop.list.doc.{}", second.1)));
        assert!(!app.contains(&format!("desktop.list.doc.{}", first.1)));

        app.click(nav);
        assert_eq!(app.route(), DesktopRoute::AllDocs);
        assert!(app.contains("desktop.explorer.group.1"));
    }
}

#[test]
fn trash_confirmation_blocks_shortcuts_and_escape_leaves_the_trash_unchanged() {
    let app = Shell::new(1280);
    app.scroll(120.0, 500.0, -1000.0);
    app.click("desktop.sidebar.trash");
    assert_eq!(app.route(), DesktopRoute::Trash);
    let id = app.update(|shell, _, _| shell.state.store.trashed_docs()[0].id.clone());
    let before = app.root_update();
    // The web trash has no `Empty Trash` button. The select mode deletes many documents.
    assert!(!app.contains("desktop.trash.empty"));
    let row_delete = format!("desktop.trash.delete.{id}");
    let select = format!("desktop.trash.select.{id}");
    for clicks in [
        vec![row_delete.as_str()],
        vec![select.as_str(), "desktop.trash.delete_selected"],
    ] {
        for button in clicks {
            app.click(button);
        }
        assert!(app.contains("desktop.trash.confirm"));
        for key in ["ctrl-k", "cmd-k", "ctrl-n", "ctrl-enter"] {
            app.key(key);
            assert!(app.contains("desktop.trash.confirm"), "{key}");
            app.update(|shell, _, _| assert!(!shell.state.quick_search.open, "{key}"));
        }
        app.key("escape");
        assert!(!app.contains("desktop.trash.confirm"));
        assert_eq!(app.route(), DesktopRoute::Trash);
        assert_eq!(app.root_update(), before);
        assert!(app.contains(&format!("desktop.trash.row.{id}")));
    }
    let is_mac = app.update(|_, _, cx| cx.platform_info().is_mac());
    app.key(if is_mac { "cmd-k" } else { "ctrl-k" });
    app.update(|shell, _, _| assert!(shell.state.quick_search.open));
}

#[test]
fn trash_select_mode_after_clear_ignores_bar_actions_and_toggles_documents_on_title_click() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    assert!(state.trash_doc("doc-sync"));
    state.navigate_active_pane(DesktopRoute::Trash);
    let app = Shell::with_state(1280, state);
    let ids = app.update(|shell, _, _| {
        let docs = shell.state.store.trashed_docs();
        docs.iter().map(|doc| doc.id.clone()).collect::<Vec<_>>()
    });
    assert_eq!(ids.len(), 2);
    let text = |id: &str| {
        app.update(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    };
    let before = app.root_update();

    app.click(&format!("desktop.trash.select.{}", ids[0]));
    for label in ["Select all", "Clear"] {
        assert_eq!(text("desktop.trash.select_all").as_deref(), Some(label));
        app.click("desktop.trash.select_all");
    }
    // `Clear` keeps the select mode with no documents.
    assert_eq!(
        text("desktop.trash.select_all").as_deref(),
        Some("Select all")
    );
    for button in [
        "desktop.trash.delete_selected",
        "desktop.trash.restore_selected",
    ] {
        app.click(button);
        assert!(!app.contains("desktop.trash.confirm"), "{button}");
        assert!(app.contains("desktop.trash.select_done"), "{button}");
        assert_eq!(app.root_update(), before, "{button}");
    }

    app.click(&format!("desktop.trash.open.{}", ids[1]));
    assert_eq!(app.route(), DesktopRoute::Trash);
    assert!(app.contains("desktop.trash.select_done"));
    app.click("desktop.trash.delete_selected");
    assert_eq!(
        text("desktop.trash.confirm.title").as_deref(),
        Some("Delete permanently?")
    );
    assert_eq!(
        text("desktop.trash.confirm.description").as_deref(),
        Some("Once deleted, you can't undo this action. Do you confirm?")
    );
    assert_eq!(
        text("desktop.trash.confirm.delete").as_deref(),
        Some("Delete")
    );
    app.click("desktop.trash.confirm.delete");
    app.update(|shell, _, _| {
        assert!(shell.state.store.get_doc(&ids[1]).is_none());
        assert!(shell.state.store.get_doc(&ids[0]).is_some());
    });
}

#[test]
fn explorer_row_menu_offers_split_only_at_or_above_640_pixels() {
    for (width, split) in [(639, false), (640, true)] {
        let app = Shell::new(width);
        app.update(|shell, _, cx| {
            shell.state.navigate_active_pane(DesktopRoute::AllDocs);
            cx.notify();
        });
        app.window.request_frame();
        app.right_click("desktop.list.doc.doc-sync");
        assert!(app.contains("desktop.explorer.menu"));
        assert_eq!(app.contains("desktop.explorer.menu.split"), split);
    }
}
