use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, PlatformInputHandler, PlatformWindow, Point, Window,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use crate::{
    DesktopAppState, DesktopShellView, LocalDocStore, doc_store::LocalUpdates,
    register_desktop_fonts,
};
use ids::*;
#[cfg(test)]
mod ids {
    //! The element IDs of the tree menu rows, the same in every display language.
    pub(super) const OPEN_TAB: &str = "desktop.sidebar.tree_menu.open_tab";
    pub(super) const OPEN_SPLIT: &str = "desktop.sidebar.tree_menu.open_split";
    pub(super) const NEW_DOC: &str = "desktop.sidebar.tree_menu.new_doc";
    pub(super) const ADD_LINKED_DOC: &str = "desktop.sidebar.tree_menu.add_linked_doc";
    pub(super) const FAVORITE: &str = "desktop.sidebar.tree_menu.favorite";
    pub(super) const DUPLICATE: &str = "desktop.sidebar.tree_menu.duplicate";
    pub(super) const TRASH: &str = "desktop.sidebar.tree_menu.trash";
}

#[derive(Default)]
struct TestStorage {
    updates: LocalUpdates,
    tabs: RefCell<BTreeMap<String, String>>,
}

impl LocalDocStore for TestStorage {
    fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
        self.updates.push_update(workspace, doc, update);
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.updates.delete_doc(workspace_id, doc_id);
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        self.updates.set_route(workspace_id, doc_id);
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        self.tabs
            .borrow_mut()
            .insert(workspace_id.to_owned(), tabs.to_owned());
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.tabs.borrow().get(workspace_id).cloned()
    }
}

struct TestShell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
    platform: Rc<HeadlessPlatform>,
    storage: Rc<TestStorage>,
}

impl TestShell {
    fn new() -> Self {
        Self::at_width(1280, false)
    }

    fn at_width(width: u32, web_chrome: bool) -> Self {
        Self::at_size(width, 800, web_chrome)
    }

    fn at_size(width: u32, height: u32, web_chrome: bool) -> Self {
        let storage = Rc::new(TestStorage::default());
        let (mut state, sessions) = DesktopAppState::open_local(
            &storage.updates.0.borrow(),
            ThemeMode::Light,
            "2026-12-02",
            123,
        )
        .expect("local workspace");
        state.web_chrome = web_chrome;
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
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = DesktopShellView::new(state, cx);
                        view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                        view
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        let shell = Self {
            app,
            handle,
            window,
            platform,
            storage,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    fn center(&self, id: &str) -> Point<Pixels> {
        self.shell(|_, window, _| {
            let area = window.frame_snapshot().elements[id].bounds;
            point(
                px(area.x + area.width / 2.0),
                px(area.y + area.height / 2.0),
            )
        })
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(self.center(id));
        self.frame();
    }

    fn press(&self, id: &str, button: MouseButton, modifiers: Modifiers) {
        let position = self.center(id);
        self.move_pointer(position);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button,
                modifiers,
                click_count: 1,
            }));
        self.frame();
    }

    fn save_evidence(&self, file: &str) {
        let Some(dir) = std::env::var_os("AFFINE_SIDEBAR_NAV_EVIDENCE_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = self.shell(|_, window, _| window.render_to_image().unwrap());
        image.save(dir.join(file)).unwrap();
    }

    fn hover(&self, id: &str) {
        self.move_pointer(self.center(id));
    }

    fn move_pointer(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
        self.frame();
    }

    fn right_click(&self, id: &str) {
        let position = self.center(id);
        self.hover(id);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Right,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Right,
                modifiers: Default::default(),
                click_count: 1,
            }));
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("keystroke"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    fn input<T>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> T) -> T {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("sidebar name input");
        let out = f(&mut handler);
        window.set_input_handler(handler);
        self.frame();
        out
    }

    fn open_tag_input(&self) {
        self.hover("desktop.sidebar.sec.tags");
        self.click("desktop.sidebar.sec.tags.add");
    }

    fn name_is_open(&self) -> bool {
        self.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar.rename")
        })
    }

    fn reopen(&self) -> DesktopAppState {
        self.shell(|view, _, _| view.save_local_workspaces());
        DesktopAppState::open_local(
            &self.storage.updates.0.borrow(),
            ThemeMode::Light,
            "2026-12-02",
            321,
        )
        .expect("cold reopen of the persisted workspace")
        .0
    }
}

#[test]
fn sidebar_new_tag_saves_caret_insertions_and_clipboard_edits() {
    let app = TestShell::new();
    app.open_tag_input();
    for key in [
        "a", "b", "left", "shift-x", "ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v", "enter",
    ] {
        app.key(key);
    }
    assert!(!app.name_is_open());
    let reopened = app.reopen();
    assert!(
        reopened
            .store
            .tag_colors
            .keys()
            .any(|id| reopened.store.tag_label(id) == "aXb")
    );
}

#[test]
fn sidebar_new_tag_handles_ime_before_submitting() {
    let app = TestShell::new();
    app.open_tag_input();
    app.key("a");
    app.input(|handler| handler.replace_and_mark_text_in_range(None, "zhong", Some(5..5)));
    app.key("escape");
    assert!(app.name_is_open());
    app.input(|handler| {
        assert_eq!(handler.marked_text_range(), None);
        assert_eq!(
            handler.text_for_range(0..10, &mut None).as_deref(),
            Some("a")
        );
        handler.replace_and_mark_text_in_range(None, "中文", Some(2..2));
    });
    app.key("enter");
    assert!(app.name_is_open());
    app.input(|handler| {
        assert_eq!(handler.marked_text_range(), Some(1..3));
        handler.replace_text_in_range(None, "中文");
    });
    app.key("enter");
    assert!(!app.name_is_open());
    let reopened = app.reopen();
    assert!(
        reopened
            .store
            .tag_colors
            .keys()
            .any(|id| reopened.store.tag_label(id) == "a中文")
    );
}

#[test]
fn sidebar_document_rename_accepts_platform_text_after_right_click() {
    let app = TestShell::new();
    let doc_id = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
    app.right_click(&format!("desktop.sidebar.fav.{doc_id}"));
    app.click("desktop.sidebar.tree_menu.rename");
    app.input(|handler| handler.replace_text_in_range(None, "中文标题"));
    app.key("enter");
    assert!(!app.name_is_open());
    assert_eq!(
        app.reopen()
            .store
            .get_doc(&doc_id)
            .expect("persisted document")
            .meta
            .title,
        "中文标题",
    );
}

#[test]
fn web_sidebar_starts_at_the_top_and_has_one_collapse_control() {
    let app = TestShell::at_width(1280, true);
    app.shell(|_, window, _| {
        let frame = window.frame_snapshot();
        assert_eq!(frame.elements["desktop.sidebar"].bounds.y, 0.0);
        assert!(
            frame.elements["desktop.sidebar.workspace_switcher"]
                .bounds
                .y
                < 52.0
        );
        assert!(!frame.elements.contains_key("desktop.sidebar.collapse"));
        assert!(!frame.elements.contains_key("desktop.topbar.sidebar_toggle"));
    });
    app.click("desktop.sidebar.switch");
    app.shell(|shell, _, _| assert!(!shell.state.sidebar.open));
    app.click("desktop.topbar.sidebar_toggle");
    app.shell(|shell, _, _| assert!(shell.state.sidebar.open));
}

#[test]
fn favorite_folder_documents_expand_linked_rows_independently() {
    use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

    let app = TestShell::new();
    app.shell(|view, _, cx| {
        for id in ["f-desktop", "f-eng"] {
            assert!(
                view.state
                    .store
                    .toggle_favorite_target(&FavoriteRef::new(FavoriteKind::Folder, id))
            );
        }
        view.state.sidebar.set_show_linked_doc_in_sidebar(true);
        cx.notify();
    });
    app.frame();

    let parent = "desktop.sidebar.fav_folder.f-eng";
    let nested = "desktop.sidebar.fav_folder.f-eng.f-desktop";
    let top = "desktop.sidebar.fav_folder.f-desktop";
    let next = "desktop.sidebar.fav.doc-arch";
    let bounds = |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements[id].bounds);
    let click_doc_arrow = |folder: &str, depth: f32| {
        let row = bounds(folder);
        app.window.simulate_click(point(
            px(row.x + 16.0 + depth * 20.0),
            px(row.y + 32.0 + row.height / 2.0),
        ));
        app.frame();
    };

    app.click(parent);
    app.click(nested);
    click_doc_arrow(nested, 2.0);
    app.click(top);
    assert_eq!(bounds(next).y - bounds(top).y, 96.0);

    let assert_linked_rows = |nested_open: bool, top_open: bool| {
        app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            for (folder_path, expanded) in
                [("f-eng/f-desktop", nested_open), ("f-desktop", top_open)]
            {
                let path = format!("fav-fdoc/{folder_path}:link-arch-1/doc-arch");
                assert!(
                    frame
                        .elements
                        .contains_key(&format!("desktop.sidebar.fav_doc.{path}"))
                );
                for doc in ["doc-sync", "doc-board"] {
                    let id = format!("desktop.sidebar.linked_doc.{path}/{doc}");
                    assert_eq!(frame.elements.contains_key(&id), expanded, "{id}");
                }
            }
        });
    };
    assert_linked_rows(true, false);
    for (folder, depth, nested_open, top_open) in [
        (top, 1.0, true, true),
        (nested, 2.0, false, true),
        (nested, 2.0, true, true),
        (top, 1.0, true, false),
    ] {
        click_doc_arrow(folder, depth);
        assert_linked_rows(nested_open, top_open);
    }
}

#[test]
fn sidebar_menus_anchor_below_their_triggers_and_dismiss_in_each_layout() {
    for (width, web_chrome) in [(1280, false), (1280, true), (390, true)] {
        let app = TestShell::at_width(width, web_chrome);
        app.shell(|view, _, cx| {
            view.state.editor_settings.ask_new_doc_mode = true;
            cx.notify();
        });
        app.frame();
        for (trigger, panel) in [
            (
                "desktop.sidebar.workspace_switcher",
                "desktop.sidebar.workspace_menu",
            ),
            (
                "desktop.sidebar.new_doc_options",
                "desktop.sidebar.new_doc_menu",
            ),
        ] {
            if !app.shell(|view, _, _| view.state.sidebar.open) {
                app.click("desktop.topbar.sidebar_toggle");
            }
            let bounds = |id: &str| {
                app.shell(|_, window, _| window.frame_snapshot().elements.get(id).map(|e| e.bounds))
            };
            app.click(trigger);
            assert_eq!(
                bounds(panel).unwrap().y,
                bounds(trigger).unwrap().bottom() + 4.0,
                "{width}px, web={web_chrome}, {panel}"
            );
            app.click(trigger);
            assert!(
                bounds(panel).is_none(),
                "pressing the trigger again closes its menu"
            );
            app.click(trigger);
            assert!(bounds(panel).is_some());
            app.window
                .simulate_click(point(px(width as f32 - 8.0), px(24.0)));
            app.frame();
            assert!(bounds(panel).is_none(), "clicking outside closes the menu");
        }
    }
}

#[test]
fn collapsed_sidebar_floats_without_moving_the_pane_and_closes_after_navigation() {
    // Web chrome collapses with the sidebar switch and expands with the pane header switch. The
    // native app tab strip keeps one switch for both.
    for (web, top, collapse, toggle) in [
        (
            true,
            52.0,
            "desktop.sidebar.switch",
            "desktop.topbar.sidebar_toggle",
        ),
        (
            false,
            92.0,
            "desktop.sidebar.collapse",
            "desktop.sidebar.collapse",
        ),
    ] {
        let app = TestShell::at_width(1280, web);
        let bounds = |id: &str| {
            app.shell(|_, window, _| window.frame_snapshot().elements.get(id).map(|el| el.bounds))
        };
        let floating = "desktop.sidebar.floating";
        app.click(collapse);
        let pane = bounds("desktop.pane.0");
        app.hover(toggle);
        assert!(bounds(floating).is_none(), "the collapse suppresses hover");
        app.move_pointer(point(px(100.0), px(20.0)));
        app.hover(toggle);
        let panel = bounds(floating).expect("floating sidebar");
        assert_eq!(
            (panel.x, panel.y, panel.width, panel.height),
            (4.0, top, 248.0, 792.0 - top)
        );
        assert_eq!(bounds("desktop.pane.0"), pane);
        assert!(bounds("desktop.sidebar.switch").is_none());

        app.move_pointer(point(px(268.0), px(200.0)));
        assert!(
            bounds(floating).is_some(),
            "the 20px margin keeps the panel open"
        );
        app.move_pointer(point(px(269.0), px(200.0)));
        assert!(bounds(floating).is_none());
        app.move_pointer(point(px(6.0), px(140.0)));
        assert!(bounds(floating).is_some(), "the left edge opens the panel");
        let doc = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
        app.click(&format!("desktop.sidebar.fav.{doc}"));
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route().doc_id(),
                Some(doc.as_str())
            );
        });

        app.hover(toggle);
        assert!(bounds(floating).is_some());
        app.click("desktop.sidebar.all_docs");
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route(),
                &crate::split_view::DesktopRoute::AllDocs
            );
        });

        app.hover(toggle);
        app.click(toggle);
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| assert!(view.state.sidebar.open));
    }
}

#[test]
fn floating_sidebar_keeps_popups_open_and_yields_to_modals_and_narrow_windows() {
    let app = TestShell::at_width(1280, true);
    let has =
        |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));
    let floating = "desktop.sidebar.floating";
    let toggle = "desktop.topbar.sidebar_toggle";
    let switcher = "desktop.sidebar.workspace_switcher";
    app.click("desktop.sidebar.switch");
    app.move_pointer(point(px(100.0), px(20.0)));
    app.hover(toggle);
    app.click(switcher);
    app.move_pointer(point(px(500.0), px(200.0)));
    assert!(has(floating) && has("desktop.sidebar.workspace_menu"));
    app.click(switcher);
    app.move_pointer(point(px(500.0), px(200.0)));
    assert!(!has(floating));

    for (trigger, modal) in [
        ("desktop.sidebar.quick_search", "desktop.qs.modal"),
        ("desktop.sidebar.settings", "desktop.settings.modal"),
    ] {
        app.hover(toggle);
        app.click(trigger);
        assert!(has(modal) && !has(floating));
        app.key("escape");
    }

    app.hover(toggle);
    assert!(has(floating));
    let mut window = app.window.clone();
    window.resize(size(px(767.0), px(800.0)));
    app.frame();
    assert!(!has(floating));
    app.hover(toggle);
    app.move_pointer(point(px(6.0), px(140.0)));
    assert!(!has(floating));
}

#[cfg(test)]
mod document_menu {
    use super::*;

    #[test]
    fn sidebar_doc_menu_runs_document_commands() {
        use crate::DesktopRoute;

        for command in [FAVORITE, OPEN_TAB, OPEN_SPLIT, DUPLICATE, ADD_LINKED_DOC] {
            let app = TestShell::new();
            let (id, tabs, count, refs) = app.shell(|view, _, _| {
                let state = view.state();
                let doc = state.store.favorite_docs()[0];
                (
                    doc.id.clone(),
                    state.split.panes[0].tabs.len(),
                    state.store.docs.len(),
                    doc.outgoing_refs.clone(),
                )
            });
            let sibling = if command == ADD_LINKED_DOC {
                let sibling = app.shell(|view, _, cx| {
                    let pane = view.state.split.active().id;
                    view.state.open_doc_in_split_with_mode(
                        id.clone(),
                        crate::split_view::DocViewMode::Page,
                    );
                    cx.notify();
                    pane
                });
                app.frame();
                Some(sibling)
            } else {
                None
            };
            app.hover(&format!("desktop.sidebar.fav.{id}"));
            app.click("desktop.sidebar.node.more");
            app.click(command);
            let state = app.reopen();
            let doc = state.store.get_doc(&id).expect("source document");
            match command {
                FAVORITE => assert!(!doc.meta.is_favorite),
                DUPLICATE => {
                    assert_eq!(state.store.docs.len(), count + 1);
                    assert!(state.store.docs.values().any(|copy| {
                        copy.meta.id != id
                            && copy.meta.title == format!("Copy of {}", doc.meta.title)
                    }));
                }
                ADD_LINKED_DOC => {
                    use blocksuite_playground_doc::read::BlockContent;

                    assert_eq!(state.store.docs.len(), count + 1);
                    let child = app.shell(|view, _, _| {
                        view.state
                            .split
                            .active()
                            .active_route()
                            .doc_id()
                            .expect("new page is open")
                            .to_owned()
                    });
                    assert_ne!(id, child);
                    assert!(!refs.contains(&child));
                    app.shell(|view, _, cx| {
                        let editor = view
                            .editor_host()
                            .pane_entity(sibling.expect("sibling pane"))
                            .expect("mounted parent editor");
                        let snapshot = editor.read(cx).page_snapshot().expect("parent snapshot");
                        assert!(
                            blocksuite_playground_doc::refs::extract_outbound_doc_refs(snapshot)
                                .iter()
                                .any(|edge| edge.target_doc_id == child)
                        );
                    });
                    assert!(
                        doc.meta.outgoing_refs.contains(&child),
                        "persisted links: {:?}",
                        doc.meta.outgoing_refs
                    );
                    let page = state.store.get_doc(&child).expect("saved page");
                    assert!(!page.meta.trashed);
                    let root = page.snapshot.root.as_ref().expect("page root");
                    assert!(
                        matches!(&root.content, BlockContent::Page { title } if title.plain.is_empty())
                    );
                }
                OPEN_TAB => app.shell(|view, _, _| {
                    let pane = &view.state().split.panes[0];
                    assert_eq!(pane.tabs.len(), tabs + 1);
                    assert_eq!(pane.active_route(), &DesktopRoute::Doc(id.clone()));
                }),
                OPEN_SPLIT => app.shell(|view, _, _| {
                    let split = &view.state().split;
                    assert!(split.is_split());
                    assert_eq!(
                        split.active().active_route(),
                        &DesktopRoute::Doc(id.clone())
                    );
                }),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn sidebar_doc_dialogs_target_a_document_outside_the_active_pane() {
        let app = TestShell::new();
        let (id, route) = app.shell(|view, _, _| {
            let route = view.state.split.active().active_route();
            let doc = view
                .state
                .store
                .favorite_docs()
                .into_iter()
                .find(|doc| route.doc_id() != Some(doc.id.as_str()))
                .expect("favorite outside the active pane");
            (doc.id.clone(), route.clone())
        });
        let row = format!("desktop.sidebar.fav.{id}");
        let has =
            |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));

        app.right_click(&row);
        app.click("desktop.sidebar.tree_menu.view_info");
        assert!(has("desktop.header.dialog"));
        assert!(has("desktop.header.info.tag.add"));
        app.key("escape");
        assert!(!has("desktop.header.dialog"));

        for action in ["Cancel", "Escape", "Backdrop", "Confirm"] {
            app.right_click(&row);
            app.click(TRASH);
            assert!(has("desktop.header.dialog"));
            let trashed = || {
                app.shell(|view, _, _| {
                    view.state
                        .store
                        .get_doc(&id)
                        .expect("document")
                        .meta
                        .trashed
                })
            };
            assert!(!trashed());
            match action {
                "Cancel" => app.click("desktop.header.trash.cancel"),
                "Escape" => app.key("escape"),
                "Backdrop" => {
                    app.window.simulate_click(point(px(40.0), px(96.0)));
                    app.frame();
                }
                "Confirm" => app.click("desktop.header.trash.confirm"),
                _ => unreachable!(),
            }
            assert!(!has("desktop.header.dialog"));
            assert_eq!(trashed(), action == "Confirm");
            app.shell(|view, _, _| assert_eq!(view.state.split.active().active_route(), &route));
        }
        assert!(
            app.reopen()
                .store
                .get_doc(&id)
                .expect("saved document")
                .meta
                .trashed
        );
    }

    #[test]
    fn sidebar_doc_menu_split_follows_viewport_width() {
        for (width, split) in [(320, false), (390, false), (639, false), (640, true)] {
            let app = TestShell::at_width(width, false);
            if !app.shell(|view, _, _| view.state.sidebar.open) {
                app.click("desktop.topbar.sidebar_toggle");
            }
            let id = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
            app.right_click(&format!("desktop.sidebar.fav.{id}"));
            app.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                assert!(frame.elements.contains_key(OPEN_TAB));
                assert_eq!(frame.elements.contains_key(OPEN_SPLIT), split);
                let menu = frame.elements["desktop.sidebar.tree_menu"].bounds;
                assert!(menu.x >= 0.0 && menu.x + menu.width <= width as f32);
            });
        }
    }
}

#[test]
fn sidebar_tree_menu_flips_up_and_scrolls_in_a_short_viewport() {
    use super::{Popup, TreeMenu, TreeTarget};

    for height in [220, 340] {
        let app = TestShell::at_size(1280, height, false);
        let origin = height as f32 - 8.0;
        app.shell(|view, _, cx| {
            let id = view.state.store.favorite_docs()[0].id.clone();
            let target = TreeTarget::Doc {
                id,
                folder_id: Some("folder".into()),
                path: None,
            };
            view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                target,
                point(px(180.0), px(origin)),
                &view.state,
            )));
            cx.notify();
        });
        app.frame();
        let menu = app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            let menu = frame.elements["desktop.sidebar.tree_menu"].bounds;
            assert!(menu.y >= 0.0 && menu.y < origin);
            assert!(menu.y + menu.height <= height as f32);
            if height == 340 {
                assert_eq!(menu.y + menu.height, origin);
            }
            menu
        });
        if height == 220 {
            let position = point(px(menu.x + 20.0), px(menu.y + 40.0));
            app.move_pointer(position);
            app.window
                .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                    position,
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-500.0))),
                    ..Default::default()
                }));
            app.frame();
            app.shell(|_, window, _| {
                let trash = window.frame_snapshot().elements[TRASH].bounds;
                assert!(
                    trash.y >= menu.y && trash.y + trash.height <= menu.y + menu.height,
                    "trash {trash:?} must scroll into the menu {menu:?}",
                );
            });
        }
    }
}

#[test]
fn sidebar_tag_actions_create_open_and_persist_tagged_pages() {
    use super::SidebarSection;
    use crate::sidebar_tree::TreeGroup;

    for action in ["desktop.sidebar.node.add", NEW_DOC] {
        let app = TestShell::new();
        let tag = app.shell(|view, _, cx| {
            view.state.sidebar.expanded_sections = [SidebarSection::Tags].into();
            assert!(view.state.store.create_tag("Sidebar test"));
            cx.notify();
            view.state
                .store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == "Sidebar test")
                .expect("new tag")
                .definition
                .id
                .clone()
        });
        app.frame();
        let row = format!("desktop.sidebar.tag.{tag}");
        app.hover(&row);
        if action == NEW_DOC {
            app.click("desktop.sidebar.node.more");
        }
        app.click(action);
        let id = app.shell(|view, _, _| {
            assert!(
                view.state
                    .sidebar
                    .expanded_groups
                    .contains(&TreeGroup::Tag(tag.clone()))
            );
            view.state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("open page")
                .to_owned()
        });
        assert_eq!(
            app.reopen()
                .store
                .get_doc(&id)
                .expect("saved page")
                .meta
                .tags,
            [tag]
        );
    }
}

#[test]
fn sidebar_empty_section_actions_create_folders_and_collections() {
    use super::SidebarSection;

    for (section, button) in [
        (SidebarSection::Folders, "desktop.sidebar.empty.new_folder"),
        (
            SidebarSection::Collections,
            "desktop.sidebar.empty.new_collection",
        ),
    ] {
        let app = TestShell::new();
        app.shell(|view, _, cx| {
            view.state.switch_workspace(1);
            if section == SidebarSection::Collections {
                let ids: Vec<_> = view
                    .state
                    .store
                    .collections
                    .iter()
                    .map(|col| col.id.clone())
                    .collect();
                for id in ids {
                    assert!(view.state.store.delete_collection(&id));
                }
            }
            view.state.sidebar.expanded_sections = [section].into();
            cx.notify();
        });
        app.frame();
        app.click(button);
        assert!(app.name_is_open());
        if section == SidebarSection::Folders {
            app.shell(|view, _, _| {
                let folder = view
                    .state
                    .store
                    .folder_rows
                    .iter()
                    .find(|row| row.data == "New Folder")
                    .expect("new folder");
                assert!(view.state.sidebar.expanded_folders.contains(&folder.id));
            });
        }
        app.input(|handler| handler.replace_text_in_range(None, "Sidebar test"));
        app.key("enter");
        app.shell(|view, _, _| {
            assert!(view.state.sidebar.expanded_sections.contains(&section));
            match section {
                SidebarSection::Folders => assert!(
                    view.state
                        .store
                        .folder_rows
                        .iter()
                        .any(|row| row.data == "Sidebar test")
                ),
                SidebarSection::Collections => assert!(
                    view.state
                        .store
                        .collections
                        .iter()
                        .any(|row| row.name == "Sidebar test")
                ),
                _ => unreachable!(),
            }
        });
    }
}

#[test]
fn sidebar_group_context_menus_open_their_routes() {
    use super::SidebarSection;
    use crate::DesktopRoute;
    for (section, command) in [
        (SidebarSection::Collections, OPEN_TAB),
        (SidebarSection::Collections, OPEN_SPLIT),
        (SidebarSection::Tags, OPEN_TAB),
        (SidebarSection::Tags, OPEN_SPLIT),
    ] {
        let app = TestShell::new();
        let (node, route, tabs) = app.shell(|view, _, cx| {
            view.state.sidebar.expanded_sections = [section].into();
            cx.notify();
            let store = &view.state.store;
            let (node, route) = if section == SidebarSection::Collections {
                let id = store.collections[0].id.clone();
                (
                    format!("desktop.sidebar.col.{id}"),
                    DesktopRoute::Collection(id),
                )
            } else {
                let id = store.views().tags[0].definition.id.clone();
                (format!("desktop.sidebar.tag.{id}"), DesktopRoute::Tag(id))
            };
            (node, route, view.state.split.panes[0].tabs.len())
        });
        app.frame();
        app.right_click(&node);
        if section == SidebarSection::Collections {
            app.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(!elements.contains_key("desktop.sidebar.tree_menu.open"));
                assert!(elements.contains_key("desktop.sidebar.tree_menu.add_docs"));
            });
        }
        app.click(command);
        app.shell(|view, _, _| {
            let split = &view.state.split;
            assert_eq!(split.active().active_route(), &route);
            assert_eq!(split.is_split(), command == OPEN_SPLIT);
            assert_eq!(
                split.panes[0].tabs.len(),
                tabs + usize::from(command == OPEN_TAB)
            );
        });
    }
}

#[cfg(test)]
mod link_modifiers {
    use super::*;

    #[test]
    fn native_desktop_plain_navigation_preserves_tab_id_and_back_history() {
        use crate::DesktopRoute;

        let app = TestShell::new();
        let (initial_tab_id, initial_doc, other_doc) = app.shell(|view, _, _| {
            assert!(!view.state.web_chrome);
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            let initial_doc = pane
                .active_route()
                .doc_id()
                .expect("initial doc")
                .to_owned();
            let other_doc = view
                .state
                .store
                .favorite_docs()
                .into_iter()
                .find(|doc| doc.id != initial_doc)
                .expect("other favorite doc")
                .id
                .clone();
            (pane.active_tab().id, initial_doc, other_doc)
        });

        // 1. Plain click on sidebar document row navigates in place and keeps tab_id + Back history.
        app.save_evidence("before-sidebar.png");
        app.click(&format!("desktop.sidebar.fav.{other_doc}"));
        app.save_evidence("after-sidebar-plain-click.png");
        app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
            assert!(pane.can_go_back());
        });
        app.click("desktop.topbar.nav_back");
        app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(initial_doc.clone()));
        });

        // 2. Direct open_doc_in_active_pane (used by lists/references) navigates in place.
        app.click("desktop.sidebar.all_docs");
        app.shell(|view, _, cx| {
            view.state.open_doc_in_active_pane(&other_doc);
            cx.notify();
        });
        app.frame();
        app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
            assert!(pane.can_go_back());
        });
        app.click("desktop.topbar.nav_back");
        app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::AllDocs);
        });

        // 3. New document creation navigates active tab in place with Back history.
        app.click("desktop.sidebar.new_page");
        let created_doc = app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert!(pane.can_go_back());
            pane.active_route()
                .doc_id()
                .expect("created document")
                .to_owned()
        });
        assert_ne!(created_doc, other_doc);
        app.click("desktop.topbar.nav_back");
        app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), 1);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::AllDocs);
        });

        // 4. Right split pane (active_pane == 1) also navigates in place in both chrome modes.
        for web_chrome in [false, true] {
            let split_tab_id = app.shell(|view, _, cx| {
                view.state.web_chrome = web_chrome;
                view.state.open_doc_in_split(&initial_doc);
                let pane = view.state.split.active();
                let id = pane.active_tab().id;
                view.state.open_doc_in_active_pane(&other_doc);
                cx.notify();
                id
            });
            app.frame();
            app.shell(|view, _, _| {
                let split = &view.state.split;
                assert_eq!(split.active_pane, 1);
                let right = split.active();
                assert_eq!(right.tabs.len(), 1);
                assert_eq!(right.active_tab().id, split_tab_id);
                assert_eq!(right.active_route(), &DesktopRoute::Doc(other_doc.clone()));
                assert!(right.can_go_back());
                assert!(view.state.split.close_pane(1));
            });
        }

        // 5. Cross-mode in-place navigation restores DocViewMode on Back / Forward and keeps tab_id.
        app.shell(|view, _, cx| {
            use crate::DocViewMode;
            use affine_store::directory::DocMode;

            view.state.web_chrome = false;
            view.state.open_doc_in_active_pane(&initial_doc);
            assert_eq!(view.state.split.active().active_mode(), DocViewMode::Page);
            assert!(
                view.state
                    .store
                    .set_doc_default_mode(&other_doc, DocMode::Edgeless)
            );
            view.state.open_doc_in_active_pane(&other_doc);
            let pane = view.state.split.active();
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
            assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
            assert_eq!(pane.active_tab().id, initial_tab_id);
            cx.notify();
        });
        app.frame();
        app.click("desktop.topbar.nav_back");
        app.shell(|view, _, _| {
            use crate::DocViewMode;
            let pane = view.state.split.active();
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(initial_doc.clone()));
            assert_eq!(pane.active_mode(), DocViewMode::Page);
        });
        app.click("desktop.topbar.nav_forward");
        app.shell(|view, _, _| {
            use crate::DocViewMode;
            let pane = view.state.split.active();
            assert_eq!(pane.active_tab().id, initial_tab_id);
            assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
            assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
            assert!(view.state.go_back());
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Doc(initial_doc.clone())
            );
            assert_eq!(view.state.split.active().active_mode(), DocViewMode::Page);
            assert!(view.state.go_forward());
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Doc(other_doc.clone())
            );
            assert_eq!(
                view.state.split.active().active_mode(),
                DocViewMode::Edgeless
            );
        });
    }

    #[test]
    fn sidebar_tree_rows_handle_modifiers_and_middle_click_pairing() {
        use crate::DesktopRoute;

        #[derive(Clone, Copy)]
        enum TargetKind {
            Doc,
            Collection,
            Tag,
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Outcome {
            InPlace,
            Peek,
            NewTab,
            Split,
        }

        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let platform = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };

        let cases = [
            (
                1280,
                TargetKind::Doc,
                MouseButton::Left,
                Modifiers::default(),
                Outcome::InPlace,
            ),
            (
                1280,
                TargetKind::Doc,
                MouseButton::Left,
                shift,
                Outcome::Peek,
            ),
            (
                1280,
                TargetKind::Doc,
                MouseButton::Left,
                platform,
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Doc,
                MouseButton::Left,
                control,
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Doc,
                MouseButton::Middle,
                Modifiers::default(),
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Doc,
                MouseButton::Left,
                alt,
                Outcome::Split,
            ),
            (640, TargetKind::Doc, MouseButton::Left, alt, Outcome::Split),
            (
                639,
                TargetKind::Doc,
                MouseButton::Left,
                alt,
                Outcome::InPlace,
            ),
            (
                1280,
                TargetKind::Collection,
                MouseButton::Left,
                Modifiers::default(),
                Outcome::InPlace,
            ),
            (
                1280,
                TargetKind::Collection,
                MouseButton::Left,
                platform,
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Collection,
                MouseButton::Middle,
                Modifiers::default(),
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Collection,
                MouseButton::Left,
                alt,
                Outcome::Split,
            ),
            (
                639,
                TargetKind::Collection,
                MouseButton::Left,
                alt,
                Outcome::InPlace,
            ),
            (
                1280,
                TargetKind::Tag,
                MouseButton::Left,
                Modifiers::default(),
                Outcome::InPlace,
            ),
            (
                1280,
                TargetKind::Tag,
                MouseButton::Left,
                platform,
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Tag,
                MouseButton::Left,
                control,
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Tag,
                MouseButton::Middle,
                Modifiers::default(),
                Outcome::NewTab,
            ),
            (
                1280,
                TargetKind::Tag,
                MouseButton::Left,
                alt,
                Outcome::Split,
            ),
            (
                639,
                TargetKind::Tag,
                MouseButton::Left,
                alt,
                Outcome::InPlace,
            ),
        ];

        for (width, kind, button, modifiers, outcome) in cases {
            let app = TestShell::at_width(width, false);
            app.shell(|view, _, cx| {
                if matches!(kind, TargetKind::Tag) {
                    view.state.sidebar.expanded_sections = [crate::SidebarSection::Tags].into();
                }
                view.state.sidebar.open = true;
                cx.notify();
            });
            app.frame();
            let (row_id, expected_route, initial_route, initial_tab_id, doc_id, expected_doc_mode) =
                app.shell(|view, _, _| {
                    let pane = &view.state.split.panes[0];
                    let initial_route = pane.active_route().clone();
                    let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
                    let initial_tab_id = pane.active_tab().id;
                    let doc = view
                        .state
                        .store
                        .favorite_docs()
                        .into_iter()
                        .find(|doc| doc.id != initial_doc)
                        .expect("other favorite doc")
                        .id
                        .clone();
                    let expected_doc_mode = view.state.openable_doc_mode(&doc);
                    let col = view.state.store.collections[0].id.clone();
                    let tag = view.state.store.views().tags[0].definition.id.clone();
                    match kind {
                        TargetKind::Doc => (
                            format!("desktop.sidebar.fav.{doc}"),
                            DesktopRoute::Doc(doc.clone()),
                            initial_route,
                            initial_tab_id,
                            doc,
                            expected_doc_mode,
                        ),
                        TargetKind::Collection => (
                            format!("desktop.sidebar.col.{col}"),
                            DesktopRoute::Collection(col),
                            initial_route,
                            initial_tab_id,
                            doc,
                            None,
                        ),
                        TargetKind::Tag => (
                            format!("desktop.sidebar.tag.{tag}"),
                            DesktopRoute::Tag(tag),
                            initial_route,
                            initial_tab_id,
                            doc,
                            None,
                        ),
                    }
                });

            let focus_handle = (outcome == Outcome::NewTab).then(|| {
                app.shell(|view, window, cx| {
                    use ui::Focusable;
                    let handle = view.focus_handle(cx);
                    window.focus(&handle, cx);
                    handle
                })
            });
            app.press(&row_id, button, modifiers);
            if width == 1280
                && matches!(kind, TargetKind::Doc)
                && button == MouseButton::Left
                && modifiers == platform
            {
                app.save_evidence("after-sidebar-cmd-click.png");
            }
            if width == 1280
                && matches!(kind, TargetKind::Doc)
                && button == MouseButton::Left
                && modifiers == alt
            {
                app.save_evidence("after-sidebar-alt-click.png");
            }

            let case = format!("{width} {button:?} {modifiers:?}");
            app.shell(|view, window, cx| {
                let split = &view.state.split;
                let pane0 = &split.panes[0];
                match outcome {
                    Outcome::InPlace => {
                        assert_eq!(pane0.tabs.len(), 1, "{case}");
                        assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                        assert_eq!(split.panes.len(), 1, "{case}");
                        assert_eq!(pane0.active_route(), &expected_route, "{case}");
                        assert!(!view.state.peek_view.is_open(), "{case}");
                        assert!(pane0.can_go_back(), "{case}");
                    }
                    Outcome::Peek => {
                        assert_eq!(pane0.tabs.len(), 1, "{case}");
                        assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                        assert_eq!(split.panes.len(), 1, "{case}");
                        assert_eq!(pane0.active_route(), &initial_route, "{case}");
                        assert_eq!(
                            view.state.peek_view.doc_id.as_deref(),
                            Some(doc_id.as_str())
                        );
                    }
                    Outcome::NewTab => {
                        assert_eq!(pane0.tabs.len(), 2, "{case}");
                        assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                        assert_eq!(split.panes.len(), 1, "{case}");
                        assert_eq!(split.active_pane, 0, "{case}");
                        assert_eq!(pane0.active_route(), &initial_route, "{case}");
                        assert_eq!(pane0.tabs[1].route, expected_route, "{case}");
                        assert_ne!(pane0.tabs[1].id, initial_tab_id, "{case}");
                        if let Some(mode) = expected_doc_mode {
                            assert_eq!(pane0.tabs[1].mode, mode, "{case}");
                        }
                        assert!(!view.state.peek_view.is_open(), "{case}");
                        assert_eq!(window.focused(cx).as_ref(), focus_handle.as_ref(), "{case}");
                    }
                    Outcome::Split => {
                        assert_eq!(pane0.tabs.len(), 1, "{case}");
                        assert_eq!(split.panes.len(), 2, "{case}");
                        assert_eq!(split.active_pane, 1, "{case}");
                        assert_eq!(split.panes[1].active_route(), &expected_route, "{case}");
                        assert!(!view.state.peek_view.is_open(), "{case}");
                    }
                }
            });
            if outcome == Outcome::NewTab {
                let ws_id = app.shell(|view, _, _| view.state.store.active_workspace().id.clone());
                let saved_tabs = app
                    .storage
                    .tabs(&ws_id)
                    .expect("background tab persisted immediately");
                let mut restored = DesktopAppState::open_local(
                    &app.storage.updates.0.borrow(),
                    ThemeMode::Light,
                    "2026-12-02",
                    321,
                )
                .expect("persisted workspace")
                .0;
                restored.restore_saved_tabs(|id| (id == ws_id).then(|| saved_tabs.clone()));
                let restored0 = &restored.split.panes[0];
                assert_eq!(restored0.tabs.len(), 2, "{case}");
                assert_eq!(restored0.active_tab().route, initial_route, "{case}");
                assert_eq!(restored0.tabs[1].route, expected_route, "{case}");
            }
        }

        // Background tabs preserve active_pane != 0 and window focus while updating panes[0].
        let app = TestShell::new();
        let (fav_row, fav_route, right_route, pane0_tab_id, focus_handle) =
            app.shell(|view, window, cx| {
                let initial_route = view.state.split.panes[0].active_route().clone();
                let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
                let other_doc = view
                    .state
                    .store
                    .favorite_docs()
                    .into_iter()
                    .find(|doc| doc.id != initial_doc)
                    .expect("other favorite doc")
                    .id
                    .clone();
                view.state.open_doc_in_split(&other_doc);
                let pane0_tab_id = view.state.split.panes[0].active_tab().id;
                let right_route = view.state.split.panes[1].active_route().clone();
                let focus_handle = {
                    use ui::Focusable;
                    let handle = view.focus_handle(cx);
                    window.focus(&handle, cx);
                    handle
                };
                cx.notify();
                (
                    format!("desktop.sidebar.fav.{other_doc}"),
                    DesktopRoute::Doc(other_doc),
                    right_route,
                    pane0_tab_id,
                    focus_handle,
                )
            });
        app.frame();
        app.press(&fav_row, MouseButton::Middle, Modifiers::default());
        app.shell(|view, window, cx| {
            let split = &view.state.split;
            assert_eq!(split.panes.len(), 2);
            assert_eq!(split.active_pane, 1);
            assert_eq!(split.panes[1].active_route(), &right_route);
            assert_eq!(split.panes[0].tabs.len(), 2);
            assert_eq!(split.panes[0].active_tab().id, pane0_tab_id);
            assert_eq!(split.panes[0].tabs[1].route, fav_route);
            assert_eq!(window.focused(cx).as_ref(), Some(&focus_handle));
        });

        // Middle-button press on a row followed by pointer exit and release cancels auxclick.
        let app = TestShell::new();
        let (fav_row, col_row, initial_route, initial_tab_id) = app.shell(|view, _, _| {
            let pane = &view.state.split.panes[0];
            let initial_route = pane.active_route().clone();
            let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
            let doc = view
                .state
                .store
                .favorite_docs()
                .into_iter()
                .find(|doc| doc.id != initial_doc)
                .expect("other favorite doc")
                .id
                .clone();
            let col = view.state.store.collections[0].id.clone();
            (
                format!("desktop.sidebar.fav.{doc}"),
                format!("desktop.sidebar.col.{col}"),
                initial_route,
                pane.active_tab().id,
            )
        });
        let outside = point(px(900.0), px(400.0));
        for row in [fav_row, col_row] {
            let pos = app.center(&row);
            app.move_pointer(pos);
            app.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    position: pos,
                    button: MouseButton::Middle,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            app.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: outside,
                    pressed_button: Some(MouseButton::Middle),
                    modifiers: Modifiers::default(),
                }));
            app.frame();
            app.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    position: outside,
                    button: MouseButton::Middle,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }));
            app.frame();
            app.shell(|view, _, _| {
                let split = &view.state.split;
                assert_eq!(split.panes.len(), 1);
                assert_eq!(split.panes[0].tabs.len(), 1);
                assert_eq!(split.panes[0].active_tab().id, initial_tab_id);
                assert_eq!(split.panes[0].active_route(), &initial_route);
            });
        }
    }
}

#[cfg(test)]
mod others_and_footer {
    use super::*;

    #[test]
    fn sidebar_others_scrolls_import_below_trash_into_view_above_settings_divider() {
        use crate::SidebarSection;

        for (width, height) in [(1280, 800), (1280, 720), (390, 720)] {
            let app = TestShell::at_size(width, height, false);
            if !app.shell(|view, _, _| view.state.sidebar.open) {
                app.click("desktop.topbar.sidebar_toggle");
            }
            app.shell(|view, _, cx| {
                view.state.editor_settings.ask_new_doc_mode = true;
                cx.notify();
            });
            app.frame();
            app.click("desktop.sidebar.new_doc_options");
            app.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(elements.contains_key("desktop.sidebar.menu_new_page"));
                assert!(elements.contains_key("desktop.sidebar.new_edgeless"));
                assert!(!elements.contains_key("desktop.sidebar.menu_import"));
            });
            app.click("desktop.sidebar.new_doc_options");

            // Scroll to bottom with Others expanded: Import sits directly below Trash, with >= 8px
            // bottom clearance inside the scrollable tree, while Settings lives in the top menu
            // right below Journals (signed out).
            app.shell(|view, _, cx| {
                view.state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Others);
                let max_scroll = view.sidebar_rows().max_scroll();
                view.state.sidebar.scroll_y = max_scroll;
                cx.notify();
            });
            app.frame();
            app.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let trash = elements["desktop.sidebar.trash"].bounds;
                let import = elements["desktop.sidebar.import"].bounds;
                let all_docs = elements["desktop.sidebar.all_docs"].bounds;
                let journals = elements["desktop.sidebar.journals"].bounds;
                let settings = elements["desktop.sidebar.settings"].bounds;
                let scroll = elements["desktop.sidebar.scroll"].bounds;
                for row in [trash, import] {
                    assert!(
                        row.y >= scroll.y && row.bottom() <= scroll.bottom(),
                        "{row:?}"
                    );
                }
                assert!(import.y > trash.y);
                assert_eq!(import.y, trash.y + trash.height + 2.0);
                assert!(import.y + import.height <= scroll.bottom() - 8.0 + 0.5);
                assert!(journals.y > all_docs.y);
                assert!(settings.y > journals.y);
                assert!(settings.bottom() <= scroll.y);
                assert!(!elements.contains_key("desktop.notifications.trigger"));
            });

            // Clicking Import in Others opens the Import dialog (and closes narrow drawer).
            app.click("desktop.sidebar.import");
            app.shell(|view, window, _| {
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.header.import")
                );
                assert_eq!(view.state.sidebar.open, width >= 700);
            });
        }
    }

    #[test]
    fn sidebar_saves_evidence_when_requested() {
        use crate::{SidebarSection, sidebar_tree::TreeGroup};

        let Some(dir) = std::env::var_os("AFFINE_34E1_EVIDENCE_DIR") else {
            return;
        };
        let phase = std::env::var("AFFINE_34E1_EVIDENCE_PHASE").unwrap_or_else(|_| "after".into());
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create evidence dir");
        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let storage = Rc::new(TestStorage::default());
            let (state, sessions) =
                DesktopAppState::open_local(&storage.updates.0.borrow(), theme, "2026-12-02", 123)
                    .expect("local workspace");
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
                            let mut view = DesktopShellView::new(state, cx);
                            view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                            view
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state
                            .sidebar
                            .expanded_sections
                            .remove(&SidebarSection::Others);
                        for tag in view.state.store.views().tags.iter() {
                            view.state
                                .sidebar
                                .expanded_groups
                                .insert(TreeGroup::Tag(tag.definition.id.clone()));
                        }
                        cx.notify();
                    })
                    .expect("desktop shell");
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let max_scroll = view.sidebar_rows().max_scroll();
                        view.state.sidebar.scroll_y = max_scroll;
                        cx.notify();
                    })
                    .expect("desktop shell");
            });
            window.request_frame();
            platform.run_until_parked();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("desktop shell")
            });
            image
                .save(dir.join(format!("{phase}-sidebar-bottom-{tag}.png")))
                .expect("save sidebar bottom evidence");

            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state
                            .sidebar
                            .expanded_sections
                            .insert(SidebarSection::Others);
                        view.state.sidebar.expanded_groups.clear();
                        view.state.sidebar.scroll_y = 0.0;
                        cx.notify();
                    })
                    .expect("desktop shell");
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let max_scroll = view.sidebar_rows().max_scroll();
                        view.state.sidebar.scroll_y = max_scroll;
                        cx.notify();
                    })
                    .expect("desktop shell");
            });
            window.request_frame();
            platform.run_until_parked();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().expect("render"))
                    .expect("desktop shell")
            });
            image
                .save(dir.join(format!("{phase}-sidebar-others-{tag}.png")))
                .expect("save sidebar others evidence");
        }
    }

    #[test]
    fn custom_doc_icon_renders_in_sidebar_tab_and_all_docs() {
        use crate::{DesktopRoute, doc_store::ExplorerIconData};

        let app = TestShell::new();
        let doc_id = app.shell(|view, _, cx| {
            let id = view.state().store.favorite_docs()[0].id.clone();
            assert!(
                view.state
                    .store
                    .set_doc_icon(&id, Some(&ExplorerIconData::emoji("🚀")))
            );
            view.state
                .navigate_active_pane(DesktopRoute::Doc(id.clone()));
            cx.notify();
            id
        });
        app.frame();
        app.shell(|view, window, _| {
            let snap = window.frame_snapshot();
            assert!(
                snap.elements
                    .contains_key(&format!("desktop.sidebar.fav.{doc_id}"))
            );
            assert!(snap.elements.contains_key("desktop.app_tabs.tab.0"));
            assert_eq!(
                view.state().store.doc_icon(&doc_id),
                Some(ExplorerIconData::emoji("🚀"))
            );
        });

        app.shell(|view, _, cx| {
            view.state.navigate_active_pane(DesktopRoute::AllDocs);
            cx.notify();
        });
        app.frame();
        app.shell(|view, window, _| {
            let snap = window.frame_snapshot();
            assert!(
                snap.elements
                    .contains_key(&format!("desktop.list.doc.{doc_id}"))
            );
            assert_eq!(
                view.state().store.doc_icon(&doc_id),
                Some(ExplorerIconData::emoji("🚀"))
            );
        });
    }

    #[test]
    fn sidebar_top_order_and_user_info_match_v027_layout() {
        use affine_client::{
            AccountAccess,
            remote::{
                AccountProfile, Notification, NotificationDocMode, NotificationKind,
                NotificationLevel, NotificationTarget, NotificationsPort, Page, PageQuery,
                RemoteFuture,
            },
        };
        use affine_store::AccountScope;

        struct StubNotifications(Vec<Notification>);
        impl NotificationsPort for StubNotifications {
            fn list_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a PageQuery,
            ) -> RemoteFuture<'a, Page<Notification>> {
                let items = self.0.clone();
                Box::pin(async move {
                    let total_count = items.len() as u32;
                    Ok(Page {
                        items,
                        start_cursor: None,
                        end_cursor: None,
                        has_next_page: false,
                        total_count,
                    })
                })
            }
            fn read_notification<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
            fn read_all_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
        }

        let app = TestShell::at_width(1280, true);
        // Signed-out layout: WorkspaceSwitcher + UserInfo on top row, Search below,
        // then All docs -> Journals -> Settings (no Notifications).
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let ws = elements["desktop.sidebar.workspace_switcher"].bounds;
            let user = elements["sidebar-user-info"].bounds;
            let search = elements["desktop.sidebar.quick_search"].bounds;
            let all_docs = elements["desktop.sidebar.all_docs"].bounds;
            let journals = elements["desktop.sidebar.journals"].bounds;
            let settings = elements["desktop.sidebar.settings"].bounds;
            let scroll = elements["desktop.sidebar.scroll"].bounds;
            assert!(user.x >= ws.right() - 0.5);
            assert!((user.y - ws.y).abs() <= 4.0);
            assert!(search.y >= ws.bottom());
            assert!(all_docs.y >= search.bottom());
            assert!(journals.y > all_docs.y);
            assert!(settings.y > journals.y);
            assert!(settings.bottom() <= scroll.y);
            assert!(!elements.contains_key("desktop.notifications.trigger"));
        });

        // Signed-in layout with notifications port: Notifications sits between Journals and Settings,
        // and clicking it opens the popover anchored right of the sidebar aligned with the trigger.
        let scope = AccountScope {
            origin: "https://app.affine.pro".parse().expect("origin"),
            user_id: "lin".to_owned(),
        };
        app.shell(|view, _, cx| {
            view.cloud.active_scope = Some(scope.clone());
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .profile = Some(AccountProfile {
                id: "lin".to_owned(),
                email: Some("lin@example.com".to_owned()),
                name: Some("Lin Chen".to_owned()),
                avatar_url: None,
            });
            view.attach_collab_ports(
                crate::cloud::DesktopCollabPorts {
                    notifications: Some(Box::new(StubNotifications(vec![Notification {
                        id: "n-1".to_owned(),
                        kind: NotificationKind::Mention,
                        level: NotificationLevel::Default,
                        read: false,
                        created_at_ms: 1_765_000_000_000,
                        updated_at_ms: 1_765_000_000_000,
                        target: NotificationTarget {
                            workspace_id: Some("ws-1".to_owned()),
                            workspace_name: Some("Product Design".to_owned()),
                            doc_id: Some("doc-1".to_owned()),
                            doc_title: Some("Release Spec".to_owned()),
                            doc_mode: Some(NotificationDocMode::Page),
                            ..Default::default()
                        },
                    }]))),
                    ..Default::default()
                },
                cx,
            );
            cx.notify();
        });
        app.frame();
        app.platform.run_until_parked();
        app.frame();
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let all_docs = elements["desktop.sidebar.all_docs"].bounds;
            let journals = elements["desktop.sidebar.journals"].bounds;
            let notif = elements["desktop.notifications.trigger"].bounds;
            let settings = elements["desktop.sidebar.settings"].bounds;
            let scroll = elements["desktop.sidebar.scroll"].bounds;
            assert!(all_docs.y < journals.y);
            assert!(journals.y < notif.y);
            assert!(notif.y < settings.y);
            assert!(settings.bottom() <= scroll.y);
        });

        app.click("desktop.notifications.trigger");
        app.platform.run_until_parked();
        app.frame();
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            let sidebar = snap.elements["desktop.sidebar"].bounds;
            let trigger = snap.elements["desktop.notifications.trigger"].bounds;
            let popover = snap.elements["desktop.notifications"].bounds;
            assert!(
                popover.x >= sidebar.right() + 7.5,
                "popover {popover:?} must anchor right of sidebar {sidebar:?}"
            );
            assert!(
                (popover.y - trigger.y).abs() <= 2.0,
                "popover {popover:?} must align vertically with trigger {trigger:?}"
            );
            assert!(
                snap.elements
                    .contains_key("desktop.notifications.entry.n-1")
            );
            let violations = ui::audit_frame_snapshot(snap);
            assert!(violations.is_empty(), "{violations:?}");
        });

        app.key("escape");
        app.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.notifications")
            );
        });

        // Clicking signed-in UserInfo avatar opens the account menu and Escape closes it.
        app.click("sidebar-user-info");
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            assert!(snap.elements.contains_key("sidebar-user-menu"));
            let violations = ui::audit_frame_snapshot(snap);
            assert!(violations.is_empty(), "{violations:?}");
        });
        app.key("escape");
        app.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("sidebar-user-menu")
            );
        });
    }

    #[test]
    fn notifications_popover_busy_read_inline_retry_and_empty_header() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use affine_client::{
            AccountAccess,
            remote::{
                AccountProfile, Notification, NotificationDocMode, NotificationKind,
                NotificationLevel, NotificationTarget, NotificationsPort, Page, PageQuery,
                RemoteFuture,
            },
        };
        use affine_store::AccountScope;

        struct CountingNotifications {
            items: Vec<Notification>,
            list_calls: Arc<AtomicUsize>,
            read_calls: Arc<AtomicUsize>,
        }
        impl NotificationsPort for CountingNotifications {
            fn list_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a PageQuery,
            ) -> RemoteFuture<'a, Page<Notification>> {
                self.list_calls.fetch_add(1, Ordering::SeqCst);
                let items = self.items.clone();
                Box::pin(async move {
                    let total_count = items.len() as u32;
                    Ok(Page {
                        items,
                        start_cursor: None,
                        end_cursor: None,
                        has_next_page: false,
                        total_count,
                    })
                })
            }
            fn read_notification<'a>(
                &'a mut self,
                _: &'a AccountScope,
                id: &'a str,
            ) -> RemoteFuture<'a, bool> {
                self.read_calls.fetch_add(1, Ordering::SeqCst);
                if let Some(entry) = self.items.iter_mut().find(|n| n.id == id) {
                    entry.read = true;
                }
                Box::pin(async { Ok(true) })
            }
            fn read_all_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
        }

        let list_calls = Arc::new(AtomicUsize::new(0));
        let read_calls = Arc::new(AtomicUsize::new(0));
        let app = TestShell::at_width(1280, true);
        let scope = AccountScope {
            origin: "https://app.affine.pro".parse().expect("origin"),
            user_id: "lin".to_owned(),
        };
        let initial_route = app.shell(|view, _, cx| {
            view.cloud.active_scope = Some(scope.clone());
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .profile = Some(AccountProfile {
                id: "lin".to_owned(),
                email: Some("lin@example.com".to_owned()),
                name: Some("Lin Chen".to_owned()),
                avatar_url: None,
            });
            view.attach_collab_ports(
                crate::cloud::DesktopCollabPorts {
                    notifications: Some(Box::new(CountingNotifications {
                        items: vec![Notification {
                            id: "n-busy".to_owned(),
                            kind: NotificationKind::Mention,
                            level: NotificationLevel::Default,
                            read: false,
                            created_at_ms: 1_765_000_000_000,
                            updated_at_ms: 1_765_000_000_000,
                            target: NotificationTarget {
                                workspace_id: Some("ws-1".to_owned()),
                                workspace_name: Some("Product Design".to_owned()),
                                doc_id: Some("doc-1".to_owned()),
                                doc_title: Some("Release Spec".to_owned()),
                                doc_mode: Some(NotificationDocMode::Page),
                                ..Default::default()
                            },
                        }],
                        list_calls: Arc::clone(&list_calls),
                        read_calls: Arc::clone(&read_calls),
                    })),
                    ..Default::default()
                },
                cx,
            );
            cx.notify();
            view.state().split.active().active_route().clone()
        });
        app.frame();
        app.platform.run_until_parked();
        app.frame();

        app.click("desktop.notifications.trigger");
        app.platform.run_until_parked();
        app.frame();

        // The bulk action belongs to the menu. A busy inbox ignores a hovered row action.
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.notifications.actions"));
            assert!(!elements.contains_key("desktop.notifications.read_all"));
        });
        let read_button_point = app.shell(|view, window, cx| {
            view.cloud.notifications.busy = true;
            cx.notify();
            let entry =
                window.frame_snapshot().elements["desktop.notifications.entry.n-busy"].bounds;
            point(px(entry.right() - 20.0), px(entry.bottom() - 18.0))
        });
        app.move_pointer(read_button_point);
        app.window.simulate_click(read_button_point);
        app.platform.run_until_parked();
        app.frame();

        // Popover stays open, route does not change, and no read request fires while busy.
        app.shell(|view, window, _| {
            assert!(view.cloud.notifications.visible);
            assert_eq!(view.state().split.active().active_route(), &initial_route);
            assert_eq!(read_calls.load(Ordering::SeqCst), 0);
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.notifications")
            );
        });

        // Once not busy, clicking the exact same button marks the entry read without navigating.
        app.shell(|view, _, cx| {
            view.cloud.notifications.busy = false;
            cx.notify();
        });
        app.frame();
        app.window.simulate_click(read_button_point);
        app.platform.run_until_parked();
        app.frame();
        app.shell(|view, _, _| {
            assert!(view.cloud.notifications.visible);
            assert_eq!(read_calls.load(Ordering::SeqCst), 1);
            assert_eq!(view.cloud.notifications.unread(), 0);
        });

        // A refresh failure beside a visible notification offers an inline retry.
        let list_before_retry = list_calls.load(Ordering::SeqCst);
        app.shell(|view, window, cx| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.notifications.entry.n-busy")
            );
            assert!(!view.cloud.notifications.has_more());
            view.cloud.notifications.entries[0].read = false;
            view.cloud.notifications.error = Some("Background refresh failed".to_owned());
            cx.notify();
        });
        app.frame();
        app.shell(|_, window, _| {
            let violations = ui::audit_frame_snapshot(window.frame_snapshot());
            assert!(violations.is_empty(), "{violations:?}");
        });
        app.click("desktop.notifications.retry");
        app.shell(|view, _, _| {
            assert!(view.cloud.notifications.visible);
            assert!(view.cloud.notifications.error.is_none());
            assert_eq!(list_calls.load(Ordering::SeqCst), list_before_retry + 1);
            assert!(!view.cloud.notifications.entries.is_empty());
        });

        // When the inbox is empty, the header omits `desktop.notifications.actions`.
        app.shell(|view, _, cx| {
            view.cloud.notifications.entries.clear();
            cx.notify();
        });
        app.frame();
        app.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.notifications.actions")
            );
        });
    }
}
