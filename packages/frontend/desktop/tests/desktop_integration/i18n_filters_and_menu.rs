//! Integration and table-driven tests for 23-locale desktop i18n coverage across sidebar tree
//! menus, docs explorer filters, save-as-collection prompts, and topbar header menus.

use affine_desktop::{
    DesktopAppState, DesktopShellView, i18n, register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Point, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const ALL_23_LOCALES: &[&str] = &[
    "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
    "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
];

const ALL_FILTER_METHODS: &[&str] = &[
    "is",
    "is-not",
    "after",
    "before",
    "between",
    "last-3-days",
    "last-7-days",
    "last-15-days",
    "last-30-days",
    "this-week",
    "this-month",
    "this-quarter",
    "this-year",
    "include-all",
    "include-any-of",
    "not-include-all",
    "not-include-any-of",
    "is-not-empty",
    "is-empty",
    "match",
];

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
fn all_23_locales_populate_tree_filter_and_header_menu_tables_without_typo() {
    for &code in ALL_23_LOCALES {
        let locale = i18n::Locale::parse_exact(code).expect("canonical locale");
        let t = i18n::workbench_for(locale);
        let f = i18n::filters_for(locale);
        let hm = i18n::header_menu_for(locale);

        for value in [
            t.add_tags,
            t.add_collections,
            i18n::tree_menu_label("Add tags", t),
            i18n::tree_menu_label("Add collections", t),
            f.save_as_new_collection,
            f.collection_name_placeholder,
            f.collection_create_tips,
            f.save_collection_failed,
            f.workspace_readonly,
            f.op_after,
            f.op_before,
            f.op_between,
            f.op_last_3_days,
            f.op_last_7_days,
            f.op_last_15_days,
            f.op_last_30_days,
            f.op_this_week,
            f.op_this_month,
            f.op_this_quarter,
            f.op_this_year,
            f.op_contains_all,
            f.op_contains_one_of,
            f.op_does_not_contain_all,
            f.op_does_not_contain_one_of,
            f.op_is_not_empty,
            f.op_is_empty,
            f.op_contains,
            hm.default_to_edgeless,
            hm.default_to_page,
            hm.save_as_template,
            hm.remove_from_templates,
            hm.lock_page,
            hm.unlock_page,
            hm.history,
            hm.view_toc,
            hm.view_all_frames,
            hm.page_information,
        ] {
            assert!(!value.is_empty(), "empty translation in {code}");
            assert!(
                !value.contains("does not contains"),
                "grammar typo leaked in {code}: {value:?}"
            );
        }

        for &method in ALL_FILTER_METHODS {
            let label = i18n::filter_method_label(locale, method);
            assert!(!label.is_empty(), "empty method {method} in {code}");
            assert_ne!(label, "unknown", "unmapped method {method} in {code}");
        }
    }

    let en = i18n::filters_for(i18n::Locale::En);
    assert_eq!(en.op_does_not_contain_all, "does not contain all");
    assert_eq!(en.op_does_not_contain_one_of, "does not contain one of");

    for (code, expected_folder) in [
        ("pl", "Nowy folder"),
        ("uk", "Нова папка"),
        ("it", "Nuova cartella"),
        ("ca", "Nova carpeta"),
        ("nb-NO", "Ny mappe"),
        ("sv-SE", "Ny mapp"),
        ("ar", "مجلد جديد"),
        ("fa", "پوشه جدید"),
        ("tr", "Yeni klasör"),
        ("hi", "नया फ़ोल्डर"),
        ("kk", "Жаңа бума"),
        ("ur", "نیا فولڈر"),
    ] {
        assert_eq!(
            i18n::workbench(code).create_folder_default,
            expected_folder,
            "create_folder_default {code}"
        );
    }
    assert_eq!(i18n::workbench("nb-NO").favourited, "Favorittmerket");
}

#[test]
fn non_english_locales_render_localized_tree_menu_filters_save_dialog_and_header_menu() {
    for code in ["zh-Hans", "ja", "ar"] {
        let locale = i18n::Locale::parse_exact(code).expect("canonical locale");
        let en_t = i18n::workbench_for(i18n::Locale::En);
        let en_f = i18n::filters_for(i18n::Locale::En);
        let en_hm = i18n::header_menu_for(i18n::Locale::En);
        let t = i18n::workbench_for(locale);
        let f = i18n::filters_for(locale);
        let hm = i18n::header_menu_for(locale);

        let shell = Shell::open(code);

        // 1. Sidebar folder tree menu (`Add tags` / `Add collections`).
        shell.right_click("desktop.sidebar.folder.f-specs");
        assert_eq!(
            shell.text("Add tags").as_deref(),
            Some(t.add_tags),
            "{code}"
        );
        assert_ne!(t.add_tags, en_t.add_tags, "{code}");
        assert_eq!(
            shell.text("Add collections").as_deref(),
            Some(t.add_collections),
            "{code}"
        );
        assert_ne!(t.add_collections, en_t.add_collections, "{code}");

        // 2. Topbar `...` header menu (Lock / Template / Default mode / TOC / Info) and Page info dialog.
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.rename").as_deref(),
            Some(t.rename),
            "{code}"
        );
        assert_eq!(
            shell.text("desktop.header.menu.switch_mode").as_deref(),
            Some(hm.default_to_edgeless),
            "{code}"
        );
        assert_ne!(hm.default_to_edgeless, en_hm.default_to_edgeless, "{code}");
        assert_eq!(
            shell.text("desktop.header.menu.lock_page").as_deref(),
            Some(hm.lock_page),
            "{code}"
        );
        assert_ne!(hm.lock_page, en_hm.lock_page, "{code}");
        assert_eq!(
            shell.text("desktop.header.menu.template").as_deref(),
            Some(hm.save_as_template),
            "{code}"
        );
        assert_ne!(hm.save_as_template, en_hm.save_as_template, "{code}");
        assert_eq!(
            shell.text("desktop.header.menu.toc").as_deref(),
            Some(hm.view_toc),
            "{code}"
        );
        assert_ne!(hm.view_toc, en_hm.view_toc, "{code}");

        // Toggle template & lock and verify updated localized menu copy.
        shell.click("desktop.header.menu.template");
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.template").as_deref(),
            Some(hm.remove_from_templates),
            "{code}"
        );
        shell.click("desktop.header.menu.lock_page");
        shell.click("desktop.topbar.more");
        assert_eq!(
            shell.text("desktop.header.menu.lock_page").as_deref(),
            Some(hm.unlock_page),
            "{code}"
        );
        shell.click("desktop.header.menu.doc_info");
        assert_eq!(
            shell.text("desktop.header.dialog").as_deref(),
            Some(hm.page_information),
            "{code}"
        );
        assert_ne!(hm.page_information, en_hm.page_information, "{code}");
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
            Some(t.tags),
            "{code}"
        );
        // Select `Tags` (index 1) and open its method menu.
        shell.click("desktop.explorer.filters.menu.item.1");
        assert_eq!(
            shell.text("desktop.explorer.filters.filter.0").as_deref(),
            Some(t.tags),
            "{code}"
        );
        shell.click("desktop.explorer.filters.filter.method.0");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.2")
                .as_deref(),
            Some(f.op_does_not_contain_all),
            "{code}"
        );
        assert_ne!(
            f.op_does_not_contain_all, en_f.op_does_not_contain_all,
            "{code}"
        );
        assert_eq!(
            shell
                .text("desktop.explorer.filters.menu.item.3")
                .as_deref(),
            Some(f.op_does_not_contain_one_of),
            "{code}"
        );
        // Choose `does not contain all` (index 2).
        shell.click("desktop.explorer.filters.menu.item.2");
        assert_eq!(
            shell
                .text("desktop.explorer.filters.filter.method.0")
                .as_deref(),
            Some(f.op_does_not_contain_all),
            "{code}"
        );

        // 4. Save-as-Collection modal: localized title and read-only error message.
        shell.click("desktop.explorer.filters.save");
        assert_eq!(
            shell.text("desktop.explorer.save_filters").as_deref(),
            Some(f.save_as_new_collection),
            "{code}"
        );
        assert_ne!(
            f.save_as_new_collection, en_f.save_as_new_collection,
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
            Some(f.workspace_readonly),
            "{code}"
        );
        assert_ne!(f.workspace_readonly, en_f.workspace_readonly, "{code}");
    }

    // 5. Danish topbar menu renders localized Export label (`Eksportér`).
    let da_shell = Shell::open("da");
    da_shell.click("desktop.topbar.more");
    assert_eq!(
        da_shell.text("desktop.header.menu.export").as_deref(),
        Some("Eksportér")
    );
}
