//! Sidebar drags of document rows onto Organize folders and tags, and linked document rows
//! below document rows.

use affine_desktop::{DesktopAppState, DesktopShellView, register_desktop_fonts};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, Point, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new() -> Self {
        let platform = HeadlessPlatform::new(1280, 1200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(1200.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                    cx.new(|cx| DesktopShellView::new(state, cx))
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        Self {
            app,
            handle,
            window,
        }
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn row(&self, id: &str) -> Option<ui::SnapshotRect> {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .map(|element| element.bounds)
        })
    }

    fn center(&self, id: &str) -> Point<ui::Pixels> {
        let bounds = self
            .row(id)
            .unwrap_or_else(|| panic!("{id} is not mounted"));
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    }

    /// Click the icon of a tree row, which expands or collapses the row.
    fn toggle(&self, id: &str, depth: f32) {
        let bounds = self
            .row(id)
            .unwrap_or_else(|| panic!("{id} is not mounted"));
        let at = point(
            px(bounds.x + 6.0 + depth * 20.0 + 10.0),
            px(bounds.y + bounds.height / 2.0),
        );
        self.window.simulate_click(at);
        self.window.request_frame();
    }

    fn drag(&self, from: &str, to: Point<ui::Pixels>, cancel: bool) {
        let modifiers = Modifiers::default();
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: self.center(from),
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers,
            }));
        self.window.request_frame();
        if cancel {
            self.app.update(|cx| {
                AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("escape").expect("key"), cx);
                    })
                    .expect("desktop window");
            });
        }
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    fn links(&self, doc: &str) -> Vec<Option<String>> {
        self.update(|view, _, _| {
            view.state
                .store
                .folder_rows
                .iter()
                .filter(|row| row.folder_type == "doc" && row.data == doc)
                .map(|row| row.parent_id.clone())
                .collect()
        })
    }

    fn tags(&self, doc: &str) -> Vec<String> {
        self.update(|view, _, _| {
            view.state
                .store
                .get_doc(doc)
                .expect("doc")
                .meta
                .tags
                .clone()
        })
    }
}

#[test]
fn document_rows_drop_onto_folders_and_tags_and_cancel_without_writes() {
    let app = Shell::new();
    let source = "desktop.sidebar.fav.doc-sync";
    let folder = "desktop.sidebar.folder.f-specs";
    let tag = "desktop.sidebar.tag.design";
    let initial = (app.links("doc-sync"), app.tags("doc-sync"));

    // Escape, a release outside the sidebar, and a drop onto a row that takes no document
    // write nothing.
    for (to, cancel) in [
        (app.center(folder), true),
        (app.center(tag), true),
        (point(px(900.0), px(400.0)), false),
        (app.center("desktop.sidebar.sec.folders"), false),
    ] {
        app.drag(source, to, cancel);
        assert_eq!((app.links("doc-sync"), app.tags("doc-sync")), initial);
    }

    // A favorite document dropped inside a folder gets one link there, also when dropped again.
    for _ in 0..2 {
        app.drag(source, app.center(folder), false);
        let links = app.links("doc-sync");
        assert_eq!(
            links
                .iter()
                .filter(|p| p.as_deref() == Some("f-specs"))
                .count(),
            1
        );
        assert_eq!(links.len(), initial.0.len() + 1);
    }
    assert!(app.row("desktop.sidebar.fdoc.f-specs.doc-sync").is_some());

    // A document dropped onto a tag gets the tag once.
    for _ in 0..2 {
        app.drag(source, app.center(tag), false);
        let tags = app.tags("doc-sync");
        assert_eq!(tags.iter().filter(|t| *t == "design").count(), 1);
        assert_eq!(tags.len(), initial.1.len() + 1);
    }

    // A document link of the Organize tree also tags the document that it links.
    app.drag(
        "desktop.sidebar.fdoc.f-specs.doc-board",
        app.center("desktop.sidebar.tag.release"),
        false,
    );
    assert!(app.tags("doc-board").iter().any(|t| t == "release"));
}

#[test]
fn document_rows_expand_linked_documents_by_path_and_follow_the_setting() {
    let app = Shell::new();
    let arch = "desktop.sidebar.fav.doc-arch";
    let sync = "desktop.sidebar.linked_doc.fav/doc-arch/doc-sync";
    let board = "desktop.sidebar.linked_doc.fav/doc-arch/doc-board";
    let back = "desktop.sidebar.linked_doc.fav/doc-arch/doc-sync/doc-arch";
    let mounted = |ids: &[&str]| {
        ids.iter()
            .map(|id| app.row(id).is_some())
            .collect::<Vec<_>>()
    };

    assert_eq!(mounted(&[sync, board]), [false, false]);
    app.toggle(arch, 0.0);
    assert_eq!(mounted(&[sync, board]), [true, true]);
    assert!(app.row(sync).unwrap().y < app.row(board).unwrap().y);

    // A linked document that links back to an ancestor shows as a leaf.
    app.toggle(sync, 1.0);
    assert!(app.row(back).is_some());
    app.toggle(back, 2.0);
    assert!(
        app.row("desktop.sidebar.linked_doc.fav/doc-arch/doc-sync/doc-arch/doc-sync")
            .is_none()
    );

    // The same document in another section keeps its own expansion state.
    assert!(
        app.row("desktop.sidebar.linked_doc.fdoc:link-arch-1/doc-arch/doc-sync")
            .is_none()
    );

    // With the setting off, document rows show no linked documents and keep their state.
    app.update(|view, _, cx| {
        view.state.sidebar.set_show_linked_doc_in_sidebar(false);
        cx.notify();
    });
    app.window.request_frame();
    assert_eq!(mounted(&[sync, board, back]), [false, false, false]);
    app.update(|view, _, cx| {
        assert!(!view.state.sidebar.show_linked_doc_in_sidebar());
        view.state.sidebar.set_show_linked_doc_in_sidebar(true);
        cx.notify();
    });
    app.window.request_frame();
    assert_eq!(mounted(&[sync, board, back]), [true, true, true]);

    app.toggle(arch, 0.0);
    assert_eq!(mounted(&[sync, board, back]), [false, false, false]);
}
