//! Integration tests for the localized sidebar tree menus, docs explorer filters,
//! save-as-collection prompts, and topbar header menus.

use affine_desktop::{
    DesktopAppState, DesktopShellView, register_desktop_fonts, sqlite_loader::SqliteLazyBacking,
};
use affine_i18n::Key;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Point, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn open(language: &str) -> Self {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.display_language = language.to_owned();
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

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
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

    fn right_click(&self, id: &str) {
        let (modifiers, position) = (Modifiers::default(), self.center(id));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position,
                modifiers,
                click_count: 1,
            }));
        self.frame();
    }
}

#[test]
fn non_english_locales_render_localized_tree_menu_filters_save_dialog_and_header_menu() {
    for code in ["zh-Hans", "ja", "ar"] {
        let locale = Locale::parse_exact(code).expect("canonical locale");
        let en = Locale::En;

        let shell = Shell::open(code);

        // 1. Sidebar folder tree menu (`Add tags` / `Add collections`).
        shell.right_click("desktop.sidebar.folder.f-specs");
        assert_eq!(
            shell.text("desktop.sidebar.tree_menu.add_tags").as_deref(),
            Some(Key::ShellWorkbenchAddTags.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::ShellWorkbenchAddTags.t(locale),
            Key::ShellWorkbenchAddTags.t(en),
            "{code}"
        );
        assert_eq!(
            shell
                .text("desktop.sidebar.tree_menu.add_collections")
                .as_deref(),
            Some(Key::ShellWorkbenchAddCollections.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::ShellWorkbenchAddCollections.t(locale),
            Key::ShellWorkbenchAddCollections.t(en),
            "{code}"
        );

        // 2. Topbar `...` header menu (Lock / Template / Default mode / TOC / Info) and Page info dialog.
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.rename").as_deref(),
            Some(Key::ShellWorkbenchRename.t(locale)),
            "{code}"
        );
        assert_eq!(
            shell.text("desktop.header.menu.switch_mode").as_deref(),
            Some(Key::DocHeaderMenuDefaultToEdgeless.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::DocHeaderMenuDefaultToEdgeless.t(locale),
            Key::DocHeaderMenuDefaultToEdgeless.t(en),
            "{code}"
        );
        assert_eq!(
            shell.text("desktop.header.menu.lock_page").as_deref(),
            Some(Key::DocHeaderMenuLockPage.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::DocHeaderMenuLockPage.t(locale),
            Key::DocHeaderMenuLockPage.t(en),
            "{code}"
        );
        assert_eq!(
            shell.text("desktop.header.menu.template").as_deref(),
            Some(Key::DocHeaderMenuSaveAsTemplate.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::DocHeaderMenuSaveAsTemplate.t(locale),
            Key::DocHeaderMenuSaveAsTemplate.t(en),
            "{code}"
        );
        assert_eq!(
            shell.text("desktop.header.menu.toc").as_deref(),
            Some(Key::DocHeaderMenuViewToc.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::DocHeaderMenuViewToc.t(locale),
            Key::DocHeaderMenuViewToc.t(en),
            "{code}"
        );

        // Toggle template & lock and verify updated localized menu copy.
        shell.click("desktop.header.menu.template");
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.template").as_deref(),
            Some(Key::DocHeaderMenuRemoveFromTemplates.t(locale)),
            "{code}"
        );
        shell.click("desktop.header.menu.lock_page");
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.lock_page").as_deref(),
            Some(Key::DocHeaderMenuUnlockPage.t(locale)),
            "{code}"
        );
        shell.click("desktop.header.menu.doc_info");
        assert_eq!(
            shell.text("desktop.header.dialog").as_deref(),
            Some(Key::DocHeaderMenuPageInformation.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::DocHeaderMenuPageInformation.t(locale),
            Key::DocHeaderMenuPageInformation.t(en),
            "{code}"
        );
        shell.window.simulate_click(point(px(10.0), px(10.0)));
        shell.frame();

        // 3. All Docs filter bar: localized field names, operators, and choice values.
        shell.click("desktop.sidebar.all_docs");
        shell.click("desktop.explorer.pinned.add");
        shell.click("desktop.explorer.pinned.filter");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.1")
                .as_deref(),
            Some(Key::ShellWorkbenchTags.t(locale)),
            "{code}"
        );
        // Select `Tags` (index 1) and open its method menu.
        shell.click("desktop.explorer.filters.menu.item.1");
        assert_eq!(
            shell.text("desktop.explorer.filters.filter.0").as_deref(),
            Some(Key::ShellWorkbenchTags.t(locale)),
            "{code}"
        );
        shell.click("desktop.explorer.filters.filter.method.0");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.2")
                .as_deref(),
            Some(Key::ShellFilterOpDoesNotContainAll.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::ShellFilterOpDoesNotContainAll.t(locale),
            Key::ShellFilterOpDoesNotContainAll.t(en),
            "{code}"
        );
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.3")
                .as_deref(),
            Some(Key::ShellFilterOpDoesNotContainOneOf.t(locale)),
            "{code}"
        );
        // Choose `does not contain all` (index 2).
        shell.click("desktop.explorer.filters.menu.item.2");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.filter.method.0")
                .as_deref(),
            Some(Key::ShellFilterOpDoesNotContainAll.t(locale)),
            "{code}"
        );

        // 4. Save-as-Collection modal: localized title and read-only error message.
        shell.click("desktop.explorer.filters.save");
        assert_eq!(
            shell.text("desktop.explorer.save_filters").as_deref(),
            Some(Key::ShellFilterSaveAsNewCollection.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::ShellFilterSaveAsNewCollection.t(locale),
            Key::ShellFilterSaveAsNewCollection.t(en),
            "{code}"
        );

        shell.update(|view, _, cx| {
            view.state.store.sqlite_backing =
                Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
            cx.notify();
        });
        shell.frame();
        assert_eq!(
            shell.text("desktop.explorer.save_filters.error").as_deref(),
            Some(Key::ShellFilterWorkspaceReadonly.t(locale)),
            "{code}"
        );
        assert_ne!(
            Key::ShellFilterWorkspaceReadonly.t(locale),
            Key::ShellFilterWorkspaceReadonly.t(en),
            "{code}"
        );
    }

    // 5. Danish topbar menu renders localized Export label (`Eksportér`).
    let da_shell = Shell::open("da");
    da_shell.click("desktop.topbar.more");
    assert_eq!(
        da_shell.text("desktop.header.menu.export").as_deref(),
        Some("Eksportér")
    );
}
