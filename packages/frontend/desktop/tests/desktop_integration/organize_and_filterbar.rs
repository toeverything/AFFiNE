//! Collection and tag links of Organize folders, the temporary filter bar of `All Docs`, and the
//! `Escape` key of an open image lightbox in the desktop shell.

use affine_desktop::{
    DesktopAppState, DesktopShellView, register_desktop_fonts, sqlite_loader::SqliteLazyBacking,
};
use affine_store::directory::DocMode;
use blocksuite_editor::overlays::OverlayEvent;
use blocksuite_playground_doc::schema::BlockSpec;
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, PlatformWindow, Point, WindowBounds, WindowHandle, WindowOptions,
    point, px, size,
};
use ui_tokens::ThemeMode;

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(theme: ThemeMode) -> Self {
        Self::open(DesktopAppState::seed_showcase(theme, "2026-12-02"))
    }

    fn open(state: DesktopAppState) -> Self {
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
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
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

    fn frame(&self) {
        self.window.request_frame();
    }

    fn ids(&self, prefix: &str) -> Vec<String> {
        self.update(|_, window, _| {
            let mut ids: Vec<String> = window
                .frame_snapshot()
                .elements
                .values()
                .map(|el| el.local_id())
                .filter(|id| id.starts_with(prefix))
                .map(str::to_owned)
                .collect();
            ids.sort();
            ids
        })
    }

    fn center(&self, id: &str) -> Point<ui::Pixels> {
        let bounds = self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .map(|element| element.bounds)
                .unwrap_or_else(|| panic!("{id} is not mounted"))
        });
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(self.center(id));
        self.frame();
    }

    fn press(&self, id: &str, button: MouseButton, to: Option<Point<ui::Pixels>>) {
        let (modifiers, from) = (Modifiers::default(), self.center(id));
        let to = to.unwrap_or(from);
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: from,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        if to != from {
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: to,
                    pressed_button: Some(button),
                    modifiers,
                }));
            self.frame();
        }
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: to,
                modifiers,
                click_count: 1,
            }));
        self.frame();
    }

    /// Type `text` into the focused text field.
    fn type_text(&self, text: &str) {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text field");
        handler.replace_text_in_range(None, text);
        window.set_input_handler(handler);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    /// The links of `folder` of type `kind`, as `(row ID, target ID)`.
    fn links(&self, folder: &str, kind: &str) -> Vec<(String, String)> {
        self.update(|view, _, _| {
            view.state
                .store
                .folder_rows
                .iter()
                .filter(|row| row.folder_type == kind && row.parent_id.as_deref() == Some(folder))
                .map(|row| (row.id.clone(), row.data.clone()))
                .collect()
        })
    }

    fn route(&self) -> String {
        self.update(|view, _, _| format!("{:?}", view.state.split.active().active_route()))
    }
}

#[test]
fn organize_folder_links_add_open_move_remove_and_hide_deleted_targets() {
    let shell = Shell::new(ThemeMode::Light);
    let collections: Vec<String> = shell.update(|view, _, _| {
        view.state
            .store
            .collections
            .iter()
            .map(|collection| collection.id.clone())
            .collect()
    });
    let collection = collections[0].clone();

    // `Add collections` and `Add tags` link the checked targets from the end of the folder.
    for (menu, kind, item) in [
        ("desktop.sidebar.tree_menu.add_collections", "collection", 0),
        ("desktop.sidebar.tree_menu.add_tags", "tag", 1),
    ] {
        shell.press("desktop.sidebar.folder.f-specs", MouseButton::Right, None);
        shell.click("desktop.sidebar.tree_menu.add_others");
        shell.click(menu);
        shell.click(&format!("desktop.sidebar.link_picker.item.{item}"));
        shell.click("desktop.sidebar.link_picker.confirm");
        assert!(
            shell.ids("desktop.sidebar.link_picker").is_empty(),
            "{menu}"
        );
        assert_eq!(shell.links("f-specs", kind).len(), 1, "{menu}");
    }
    let [(col_link, target)]: [(String, String); 1] =
        shell.links("f-specs", "collection").try_into().unwrap();
    assert_eq!(target, collection);
    let [(tag_link, _)]: [(String, String); 1] = shell.links("f-specs", "tag").try_into().unwrap();
    let rows = shell.ids("desktop.sidebar.fgroup.");
    assert_eq!(
        rows,
        [
            format!("desktop.sidebar.fgroup.{col_link}"),
            format!("desktop.sidebar.fgroup.{tag_link}"),
        ]
    );

    // A click opens the collection.
    shell.click(&format!("desktop.sidebar.fgroup.{col_link}"));
    assert!(shell.route().contains(&collection), "{}", shell.route());

    // A drag moves the link into another folder.
    let folder = shell.center("desktop.sidebar.folder.f-desktop");
    shell.press(
        &format!("desktop.sidebar.fgroup.{col_link}"),
        MouseButton::Left,
        Some(folder),
    );
    assert!(shell.links("f-specs", "collection").is_empty());
    assert_eq!(
        shell.links("f-desktop", "collection"),
        [(col_link.clone(), collection.clone())]
    );

    // `Remove from folder` removes the tag link and keeps the tag.
    shell.press(
        &format!("desktop.sidebar.fgroup.{tag_link}"),
        MouseButton::Right,
        None,
    );
    shell.click("desktop.sidebar.tree_menu.remove_from_folder");
    assert!(shell.links("f-specs", "tag").is_empty());
    assert!(
        shell
            .ids(&format!("desktop.sidebar.fgroup.{tag_link}"))
            .is_empty()
    );

    // A deleted collection hides its link row, and the row stays in the table.
    shell.press(
        &format!("desktop.sidebar.col.{collection}"),
        MouseButton::Right,
        None,
    );
    shell.click("desktop.sidebar.tree_menu.delete");
    assert_eq!(shell.links("f-desktop", "collection").len(), 1);
    assert!(shell.ids("desktop.sidebar.fgroup.").is_empty());
}

#[test]
fn all_docs_filter_bar_filters_cancels_and_saves_a_named_pinned_collection() {
    let shell = Shell::new(ThemeMode::Light);
    shell.click("desktop.sidebar.all_docs");
    let all = shell.ids("desktop.list.doc.");
    let edgeless: Vec<String> = shell.update(|view, _, _| {
        let mut ids: Vec<String> = view
            .state
            .store
            .docs
            .values()
            .filter(|doc| !doc.meta.trashed && doc.meta.default_mode == DocMode::Edgeless)
            .map(|doc| format!("desktop.list.doc.{}", doc.meta.id))
            .collect();
        ids.sort();
        ids
    });
    assert!(!edgeless.is_empty() && edgeless.len() < all.len());

    let filter_edgeless = || {
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        // The `+` button gives way to the bar, and `Add Filter Rule` lists `Doc mode` seventh.
        assert!(shell.ids("desktop.explorer.pinned.add").is_empty());
        shell.click("desktop.explorer.filters.menu.item.6");
        shell.click("desktop.explorer.filters.menu.item.1");
        assert_eq!(shell.ids("desktop.list.doc."), edgeless);
        assert_eq!(shell.ids("desktop.explorer.filters.filter.").len(), 4);
    };

    filter_edgeless();
    shell.click("desktop.explorer.filters.cancel");
    assert!(shell.ids("desktop.explorer.filters").is_empty());
    assert_eq!(shell.ids("desktop.list.doc."), all);

    // `Save` asks for a name and writes nothing until `Save` of the prompt. `Cancel` and
    // `Escape` keep the conditions and the filtered list.
    filter_edgeless();
    let counts = |shell: &Shell| {
        (
            shell.update(|view, _, _| view.state.store.collections.len()),
            shell.ids("desktop.explorer.pinned.item.").len(),
        )
    };
    let before = counts(&shell);
    for close in ["desktop.explorer.save_filters.cancel", "escape"] {
        shell.click("desktop.explorer.filters.save");
        assert!(
            !shell.ids("desktop.explorer.save_filters").is_empty(),
            "{close}"
        );
        if close == "escape" {
            shell.key("escape");
        } else {
            shell.click(close);
        }
        assert!(
            shell.ids("desktop.explorer.save_filters").is_empty(),
            "{close}"
        );
        assert_eq!(counts(&shell), before, "{close}");
        assert_eq!(shell.ids("desktop.explorer.filters.filter.").len(), 4);
        assert_eq!(shell.ids("desktop.list.doc."), edgeless);
    }

    // A blank name keeps the prompt. A name saves one pinned collection with the conditions,
    // selects it, and drops the temporary filters.
    shell.click("desktop.explorer.filters.save");
    shell.click("desktop.explorer.save_filters.confirm");
    assert_eq!(counts(&shell), before);
    shell.type_text("Boards");
    // The name field spans the prompt, so the typed name shows.
    let field = shell.update(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("desktop.explorer.save_filters.name")
            .map(|element| element.bounds)
            .expect("name field")
    });
    assert!(field.width > 300.0, "{field:?}");
    shell.click("desktop.explorer.save_filters.confirm");
    assert!(shell.ids("desktop.explorer.save_filters").is_empty());
    assert_eq!(counts(&shell), (before.0 + 1, before.1 + 1));
    let saved = shell.update(|view, _, _| {
        let collection = view
            .state
            .store
            .collections
            .last()
            .expect("saved collection");
        (collection.name.clone(), collection.id.clone())
    });
    assert_eq!(saved.0, "Boards");
    assert_eq!(
        shell
            .ids(&format!("desktop.explorer.pinned.remove.{}", saved.1))
            .len(),
        1
    );
    assert!(shell.ids("desktop.explorer.filters").is_empty());
    assert_eq!(shell.ids("desktop.list.doc."), edgeless);
}

#[test]
fn all_docs_filter_bar_save_writes_nothing_in_a_read_only_workspace() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.store.sqlite_backing = Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
    let shell = Shell::open(state);
    shell.click("desktop.sidebar.all_docs");
    shell.click("desktop.explorer.pinned.add");
    shell.click("desktop.explorer.pinned.filter");
    shell.click("desktop.explorer.filters.menu.item.6");
    shell.click("desktop.explorer.filters.menu.item.1");
    let before = shell.update(|view, _, _| view.state.store.collections.len());
    shell.click("desktop.explorer.filters.save");
    assert!(shell.ids("desktop.explorer.save_filters").is_empty());
    assert_eq!(
        shell.update(|view, _, _| view.state.store.collections.len()),
        before
    );
    assert_eq!(shell.ids("desktop.explorer.filters.filter.").len(), 4);
}

#[test]
fn escape_closes_the_editor_image_lightbox_before_the_shell() {
    let shell = Shell::new(ThemeMode::Light);
    shell.click("desktop.sidebar.fdoc.f-desktop.doc-arch");
    let route = shell.route();
    let editor = shell.update(|view, _, _| {
        view.editor_host()
            .pane_entity(view.state.split.active().id)
            .expect("pane editor")
    });
    let lightbox =
        || shell.update(|_, _, cx| editor.read(cx).overlays().image_lightbox().is_some());
    shell.update(|_, _, cx| {
        editor.update(cx, |view, cx| {
            view.edit_page(cx, |page| {
                page.add_block(
                    "escape-test-image",
                    BlockSpec::Image {
                        source_id: "escape-test-blob".into(),
                        caption: String::new(),
                        width: 160.0,
                        height: 90.0,
                        xywh: None,
                    },
                    Some("note-arch"),
                    Some(0),
                    0,
                )
            })
            .expect("insert image block");
        });
    });
    shell.frame();
    shell.click("page.block.escape-test-image.image_card");
    shell.update(|_, window, cx| {
        editor.update(cx, |view, cx| {
            view.dispatch_overlay(
                OverlayEvent::OpenImageLightbox("escape-test-image".into()),
                window,
                cx,
            );
        });
    });
    shell.frame();
    assert!(lightbox());
    shell.key("escape");
    assert!(!lightbox());
    assert_eq!(shell.route(), route);
}

#[test]
fn organize_link_picker_rows_read_light_on_the_dark_theme() {
    let shell = Shell::new(ThemeMode::Dark);
    shell.press("desktop.sidebar.folder.f-specs", MouseButton::Right, None);
    shell.click("desktop.sidebar.tree_menu.add_others");
    shell.click("desktop.sidebar.tree_menu.add_tags");
    let row = shell.update(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("desktop.sidebar.link_picker.item.0")
            .map(|element| element.bounds)
            .expect("picker row")
    });
    let image = shell
        .update(|_, window, _| window.render_to_image())
        .expect("frame image");
    // The label starts after the 20 px tag dot and ends before the 20 px check.
    let (x0, x1) = (row.x as u32 + 40, (row.x + row.width) as u32 - 30);
    let (y0, y1) = (row.y as u32 + 4, (row.y + row.height) as u32 - 4);
    let light = (x0..x1)
        .flat_map(|x| (y0..y1).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            u32::from(r) + u32::from(g) + u32::from(b) > 3 * 160
        })
        .count();
    assert!(light > 20, "{light} light label pixels");
}
