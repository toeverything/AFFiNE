use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, PlatformInputHandler, PlatformWindow, Point, Window,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{Popup, SidebarSection, TreeMenu, TreeTarget};
use crate::{
    DesktopAppState, DesktopShellView, LocalDocStore, doc_store::LocalUpdates,
    register_desktop_fonts,
};

mod add_buttons;
mod document_menu;
mod document_rows;
#[cfg(test)]
mod fixed_entries;
mod layout;
mod line_toasts;
mod link_modifiers;
mod name_input;
mod notifications;
mod others_and_footer;
mod resize_clearance;
mod tree_menu;

use ids::*;
#[cfg(test)]
mod ids {
    //! The element IDs of the tree menu rows, the same in every display language.
    pub(super) const OPEN_TAB: &str = "desktop.sidebar.tree_menu.open_tab";
    pub(super) const OPEN_SPLIT: &str = "desktop.sidebar.tree_menu.open_split";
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
