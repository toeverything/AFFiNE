use std::time::Duration;

use affine_i18n::Key;
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, FrameSnapshot,
    HeadlessPlatform, HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{Popup, Tab, catalog, template_menu};
use crate::{
    DesktopAppState, DesktopRoute,
    doc_store::{ExplorerIconData, ExplorerIconKind},
    register_desktop_fonts,
    workbench::DesktopShellView,
};

pub(crate) struct ShellHarness {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window: HeadlessWindow,
    handle: WindowHandle<DesktopShellView>,
}

impl ShellHarness {
    pub(crate) fn open(state: DesktopAppState) -> Self {
        Self::open_at(state, 1280)
    }

    fn open_at(state: DesktopAppState, width: u32) -> Self {
        let platform = HeadlessPlatform::new(width, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|app| {
            register_desktop_fonts(app).unwrap();
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().remove(0);
        Self {
            platform,
            app,
            window,
            handle,
        }
    }

    pub(crate) fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|app| self.handle.update(app, f).unwrap())
    }

    pub(crate) fn frame(&self) -> FrameSnapshot {
        self.platform.run_until_parked();
        self.window.request_frame();
        self.platform.run_until_parked();
        self.update(|_, window, _| window.frame_snapshot().clone())
    }

    pub(crate) fn click(&self, id: &str) {
        self.click_with(id, MouseButton::Left, Modifiers::default());
    }

    pub(crate) fn click_with(&self, id: &str, button: MouseButton, modifiers: Modifiers) {
        let frame = self.frame();
        let b = frame
            .elements
            .get(id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .bounds;
        self.click_at(
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)),
            button,
            modifiers,
        );
    }

    pub(crate) fn click_at(
        &self,
        position: Point<Pixels>,
        button: MouseButton,
        modifiers: Modifiers,
    ) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }));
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
        self.platform.advance_clock(Duration::from_millis(200));
        self.platform.run_until_parked();
    }

    pub(crate) fn key(&self, key: &'static str) {
        self.app.update(|app| {
            AnyWindowHandle::from(self.handle)
                .update(app, |_, window, app| {
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), app);
                })
                .unwrap();
        });
        self.platform.run_until_parked();
    }

    fn paste(&self, value: &str) {
        self.app
            .update(|app| app.write_to_clipboard(ui::ClipboardItem::new_string(value.to_owned())));
        self.key("ctrl-v");
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.frame().elements.contains_key(id)
    }

    pub(crate) fn outside(&self) {
        self.click_at(
            point(px(680.0), px(740.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }
}

const DOC: &str = "doc-arch";
const HEADER: &str = "desktop.page_header.icon_picker";
const SIDEBAR: &str = "desktop.sidebar.icon_picker";
const RENAME_ICON: &str = "desktop.sidebar.rename_icon";

fn showcase() -> DesktopAppState {
    DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08")
}

fn affine_icon(name: &str, color: usize) -> ExplorerIconData {
    ExplorerIconData::AffineIcon {
        name: name.to_owned(),
        color: catalog::COLORS[color].to_owned(),
    }
}

fn doc_icon(app: &ShellHarness) -> Option<ExplorerIconData> {
    app.update(|view, _, _| view.state.store.doc_icon(DOC))
}

#[test]
fn icon_search_matches_official_keywords_and_emoji_terms() {
    for (query, name) in [("FoLdEr", "FolderPanel"), ("replay", "BackwardPanel")] {
        assert!(
            catalog::entries(Tab::Icons, query, 0)
                .iter()
                .any(|entry| entry.data("")
                    == ExplorerIconData::AffineIcon {
                        name: name.to_owned(),
                        color: String::new(),
                    }),
            "{query}"
        );
    }
    assert!(catalog::entries(Tab::Icons, "folder unlikely", 0).is_empty());
    assert!(
        catalog::entries(Tab::Emoji, "rocket", 0)
            .iter()
            .any(|entry| entry.data("") == ExplorerIconData::emoji("🚀"))
    );
}

#[test]
fn page_header_picker_syncs_preview_and_keeps_saved_color_on_reopen() {
    let app = ShellHarness::open(showcase());
    app.click("desktop.page_header.add_icon");
    assert!(app.has(&format!("{HEADER}.emoji.0")));
    app.click(&format!("{HEADER}.icons_tab"));
    let swatches = format!("{HEADER}.swatches");
    let color = format!("{HEADER}.color");
    app.click(&color);
    assert!(app.has(&swatches));
    app.click(&color);
    assert!(
        !app.has(&swatches),
        "trigger closes the swatches without reopening"
    );
    app.click(&color);
    app.click(&format!("{HEADER}.search"));
    assert!(!app.has(&swatches));
    app.click(&color);
    app.click(&format!("{HEADER}.swatch.0"));
    app.paste("folder");
    app.click(&format!("{HEADER}.icon.FolderPanelIcon"));
    assert_eq!(doc_icon(&app), Some(affine_icon("FolderPanel", 0)));

    app.click("desktop.page_header.icon");
    assert!(app.has(&color));
    assert!(app.has(&format!("{HEADER}.current")));
    app.update(|view, _, cx| {
        view.state.theme = ThemeMode::Dark;
        view.state.display_language = "zh-Hans".into();
        view.state
            .store
            .set_doc_icon(DOC, Some(&affine_icon("FilePanel", 4)));
        cx.notify();
    });
    let frame = app.frame();
    assert_eq!(
        frame.elements[&format!("{HEADER}.remove")].text.as_deref(),
        Some("移除")
    );
    app.paste("file");
    assert!(app.has(&format!("{HEADER}.current")));
    app.click(&format!("{HEADER}.search"));
    app.key("ctrl-a");
    app.paste("folder");
    app.click(&format!("{HEADER}.icon.FolderPanelIcon"));
    assert_eq!(doc_icon(&app), Some(affine_icon("FolderPanel", 4)));
    app.click("desktop.page_header.icon");
    app.click(&format!("{HEADER}.remove"));
    assert_eq!(doc_icon(&app), None);
}

#[test]
fn emoji_skin_and_recent_are_written_and_recent_order_is_deduplicated() {
    let app = ShellHarness::open(showcase());
    for (step, query, expected) in [(0, "wave", "👋🏽"), (1, "rocket", "🚀"), (2, "wave", "👋🏽")]
    {
        app.click(if step == 0 {
            "desktop.page_header.add_icon"
        } else {
            "desktop.page_header.icon"
        });
        if step != 1 {
            app.click(&format!("{HEADER}.skin"));
            assert!(app.has(&format!("{HEADER}.skin.5")));
            app.click(&format!("{HEADER}.skin.3"));
        }
        app.paste(query);
        app.key("enter");
        assert_eq!(doc_icon(&app), Some(ExplorerIconData::emoji(expected)));
    }
    app.click("desktop.page_header.icon");
    let frame = app.frame();
    for (index, glyph) in ["👋🏽", "🚀"].into_iter().enumerate() {
        assert_eq!(
            frame.elements[&format!("{HEADER}.recent.entry.{index}")]
                .text
                .as_deref(),
            Some(glyph)
        );
    }
    assert!(
        !frame
            .elements
            .contains_key(&format!("{HEADER}.recent.entry.2"))
    );
    app.paste("wave");
    assert!(app.has(&format!("{HEADER}.current")));
}

#[test]
fn sidebar_rename_writes_and_removes_icons_from_each_explorer_target() {
    use crate::SidebarSection;

    for (kind, id, row, section) in [
        (
            ExplorerIconKind::Doc,
            DOC,
            "desktop.sidebar.fav.doc-arch",
            SidebarSection::Favorites,
        ),
        (
            ExplorerIconKind::Folder,
            "f-eng",
            "desktop.sidebar.folder.f-eng",
            SidebarSection::Folders,
        ),
        (
            ExplorerIconKind::Tag,
            "rust",
            "desktop.sidebar.tag.rust",
            SidebarSection::Tags,
        ),
        (
            ExplorerIconKind::Collection,
            "col-rust-core",
            "desktop.sidebar.col.col-rust-core",
            SidebarSection::Collections,
        ),
    ] {
        let mut state = showcase();
        state.sidebar.expanded_sections = [section].into_iter().collect();
        let app = ShellHarness::open(state);
        app.click_with(row, MouseButton::Right, Modifiers::default());
        app.click("desktop.sidebar.tree_menu.rename");
        app.click(RENAME_ICON);
        app.click(&format!("{SIDEBAR}.icons_tab"));
        app.paste("folder");
        app.click(&format!("{SIDEBAR}.icon.FolderPanelIcon"));
        app.update(|shell, _, _| {
            assert_eq!(
                shell.state.store.explorer_icon(kind, id),
                Some(affine_icon("FolderPanel", 5))
            )
        });
        app.click(RENAME_ICON);
        assert!(app.has(&format!("{SIDEBAR}.current")));
        app.click(&format!("{SIDEBAR}.remove"));
        app.update(|shell, _, _| assert!(shell.state.store.explorer_icon(kind, id).is_none()));
    }
}

#[test]
fn sidebar_icon_escape_closes_swatches_then_restores_rename_and_its_focus() {
    for (width, unfocused) in [(1280, false), (1280, true), (680, false), (680, true)] {
        let app = ShellHarness::open_at(showcase(), width);
        if width == 680 {
            app.frame();
            app.update(|shell, _, cx| shell.toggle_sidebar(cx));
            app.frame();
            app.platform.advance_clock(Duration::from_millis(400));
        }
        app.click_with(
            "desktop.sidebar.fav.doc-arch",
            MouseButton::Right,
            Modifiers::default(),
        );
        app.click("desktop.sidebar.tree_menu.rename");
        let previous = app.update(|_, window, cx| window.focused(cx).unwrap());
        app.click(RENAME_ICON);
        app.click(&format!("{SIDEBAR}.icons_tab"));
        app.click(&format!("{SIDEBAR}.color"));
        if unfocused {
            app.update(|_, window, cx| window.blur(cx));
        }
        app.key("escape");
        assert!(app.has(SIDEBAR));
        assert!(!app.has(&format!("{SIDEBAR}.swatches")));
        app.key("escape");
        assert!(!app.has(SIDEBAR));
        assert!(app.has(RENAME_ICON));
        app.update(|_, window, _| assert!(previous.is_focused(window)));
    }
}

#[test]
fn cached_sidebar_choice_cannot_write_to_a_readonly_or_changed_workspace() {
    for switched in [false, true] {
        let app = ShellHarness::open(showcase());
        let pick = app.update(|shell, window, cx| {
            super::SidebarIconPicker::open(
                shell,
                (ExplorerIconKind::Doc, DOC),
                point(px(250.0), px(195.0)),
                window,
                cx,
            );
            let Some(Popup::Icon(active)) = &shell.state.sidebar.popup else {
                panic!("picker missing")
            };
            active.pick_for_test(cx)
        });
        app.update(|shell, _, cx| {
            if switched {
                let other = shell
                    .state
                    .store
                    .append_local_workspace("Other workspace".into());
                shell.state.switch_workspace(other);
            } else {
                shell.state.store.sqlite_backing = Some(readonly_backing());
            }
            cx.notify();
        });
        app.app.update(|cx| {
            AnyWindowHandle::from(app.handle)
                .update(cx, |_, window, cx| {
                    pick(Some(affine_icon("FolderPanel", 2)), window, cx);
                })
                .unwrap()
        });
        if switched {
            app.update(|shell, _, _| shell.state.switch_workspace(0));
        }
        assert!(doc_icon(&app).is_none());
    }
    let mut state = showcase();
    state.store.sqlite_backing = Some(readonly_backing());
    let app = ShellHarness::open(state);
    app.update(|shell, window, cx| {
        super::SidebarIconPicker::open(
            shell,
            (ExplorerIconKind::Doc, DOC),
            point(px(250.0), px(195.0)),
            window,
            cx,
        );
        assert!(shell.state.sidebar.popup.is_none());
    });
}

pub(crate) fn readonly_backing() -> crate::sqlite_loader::SqliteLazyBacking {
    crate::sqlite_loader::SqliteLazyBacking::new("shell-readonly.affine", "shell-readonly", 0)
}

#[test]
fn template_menus_float_close_create_and_respect_readonly_workspaces() {
    use crate::SidebarSection;
    use affine_store::directory::DocMode;

    for from_sidebar in [false, true] {
        let mut state = showcase();
        state.store.set_doc_is_template(DOC, true);
        state.create_new_doc(DocMode::Page);
        state.sidebar.expanded_sections.clear();
        state
            .sidebar
            .expanded_sections
            .insert(SidebarSection::Others);
        let app = ShellHarness::open(state);
        let (trigger, menu, create) = if from_sidebar {
            (
                "desktop.sidebar.templates",
                "desktop.sidebar.template_menu",
                "desktop.sidebar.template.new",
            )
        } else {
            (
                "desktop.page_footer.starter_bar.template",
                "desktop.page_footer.starter_bar.template_menu",
                "desktop.page_footer.starter_bar.new_template",
            )
        };
        let original = app.frame().elements[trigger].bounds;
        app.click(trigger);
        let frame = app.frame();
        assert_eq!(frame.elements[trigger].bounds, original);
        assert_eq!(
            frame.elements[create].text.as_deref(),
            Some("Create new template")
        );
        if from_sidebar {
            assert_eq!(frame.elements[menu].bounds.x, original.right() + 16.0);
            assert_eq!(frame.elements[menu].bounds.bottom(), original.bottom());
        }
        app.key("escape");
        assert!(!app.has(menu));
        app.click(trigger);
        assert!(app.has(menu), "{menu} did not reopen after Escape");
        app.outside();
        assert!(!app.has(menu), "outside click did not close {menu}");
        app.click(trigger);
        if from_sidebar {
            app.update(|view, _, cx| {
                view.state.open_quick_search();
                cx.notify();
            });
            assert!(!app.has(menu));
            app.key("escape");
            assert!(!app.has(menu));
            app.click(trigger);
            app.update(|view, _, cx| {
                view.state
                    .sidebar
                    .expanded_sections
                    .remove(&SidebarSection::Others);
                cx.notify();
            });
            assert!(!app.has(menu));
            app.update(|view, _, cx| {
                view.state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Others);
                cx.notify();
            });
            assert!(!app.has(menu));
            app.click(trigger);
        }
        let before = app.update(|view, _, _| view.state.store.template_docs().len());
        app.click(create);
        app.update(|view, _, _| {
            assert_eq!(view.state.store.template_docs().len(), before + 1);
            assert!(
                view.state
                    .store
                    .doc_is_template(view.state.split.active().active_route().doc_id().unwrap())
            );
        });
        app.update(|view, _, cx| {
            view.state.store.sqlite_backing = Some(readonly_backing());
            template_menu::create_template(view, cx);
            assert_eq!(view.state.store.template_docs().len(), before + 1);
        });
    }
}

#[test]
fn inspector_menus_float_and_journal_marks_the_localized_deleted_template() {
    use crate::{DocInspectorTab, DocViewMode};

    for (tab, trigger, menu) in [
        (
            DocInspectorTab::Outline,
            "desktop.inspector.outline.settings",
            "desktop.inspector.outline.settings_menu",
        ),
        (
            DocInspectorTab::Frame,
            "desktop.inspector.frame.settings",
            "desktop.inspector.frame.settings_menu",
        ),
        (
            DocInspectorTab::Journal,
            "desktop.inspector.journal.template_setting",
            "desktop.inspector.journal.template_menu",
        ),
    ] {
        let mut state = showcase();
        state.open_doc_in_active_pane(if tab == DocInspectorTab::Frame {
            "doc-board"
        } else {
            "doc-sync"
        });
        state.split.active_mut().set_mode(DocViewMode::Page);
        state.inspector_tab = Some(tab);
        state.store.set_doc_is_template(DOC, true);
        if tab == DocInspectorTab::Journal {
            state.display_language = "zh-Hans".into();
            state.store.set_doc_is_template("doc-board", true);
            let mut settings = state.store.template_settings();
            settings.journal_template_id = Some("doc-board".into());
            assert!(state.store.set_template_settings(settings));
            assert!(state.store.trash_doc("doc-board", 1_765_000_000_000));
        }
        let app = ShellHarness::open(state);
        let frame = app.frame();
        let original = frame.elements[trigger].bounds;
        if tab == DocInspectorTab::Journal {
            let deleted = &frame.elements["desktop.inspector.journal.template.deleted"];
            assert_eq!(
                deleted.text.as_deref(),
                Some(Key::ShellMenuDeleted.t(Locale::ZhHans))
            );
            app.update(|_, window, _| {
                assert!(window.rendered_scene().underlines.iter().any(|line| {
                    let b = line.bounds;
                    b.origin.x.0 >= original.x
                        && b.bottom().0 <= original.bottom()
                        && b.origin.y.0 >= original.y
                        && b.right().0 <= deleted.bounds.x
                        && b.size.width.0 > 24.0
                }));
            });
        }
        app.click(trigger);
        let frame = app.frame();
        assert!(frame.elements.contains_key(menu));
        assert_eq!(frame.elements[trigger].bounds, original);
        app.key("escape");
        assert!(!app.has(menu));
        app.click(trigger);
        assert!(app.has(menu));
        app.click_at(
            point(px(52.0), px(390.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert!(!app.has(menu));
    }
}

#[test]
fn explorer_checkbox_replaces_the_card_menu_on_the_right_and_stays_left_in_list() {
    for (mode, card) in [
        ("desktop.explorer.list", false),
        ("desktop.explorer.grid", true),
        ("desktop.explorer.masonry", true),
    ] {
        let mut state = showcase();
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let app = ShellHarness::open(state);
        app.click(mode);
        let row = "desktop.list.doc.doc-arch";
        let more = "desktop.explorer.doc_menu.doc-arch";
        assert!(app.has(more));
        app.click_with(
            row,
            MouseButton::Left,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        let frame = app.frame();
        let bounds = frame.elements[row].bounds;
        let checkbox = frame.elements["desktop.explorer.selected.doc-arch"].bounds;
        if card {
            assert!(checkbox.x > bounds.x + bounds.width * 0.7);
            assert!(!frame.elements.contains_key(more));
        } else {
            assert!(checkbox.x < bounds.x + bounds.width * 0.2);
        }
    }
}

#[test]
fn recent_icons_keep_ten_unique_entries_in_use_order() {
    let app = ShellHarness::open(showcase());
    app.app.update(|cx| {
        let entries = catalog::entries(Tab::Icons, "", 0);
        let first = entries[0].data("");
        let last = entries[10].data("");
        for entry in &entries[..11] {
            super::IconPicker::remember(Some(&entry.data("")), cx);
        }
        super::IconPicker::remember(Some(&first), cx);
        let recent = catalog::recent_entries(Tab::Icons, cx);
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0].data(""), first);
        assert_eq!(recent[1].data(""), last);
        assert_eq!(
            recent
                .iter()
                .filter(|entry| entry.data("") == first)
                .count(),
            1
        );
    });
}

#[test]
fn native_recent_icons_are_shared_with_callout_and_restored_by_a_new_app() {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        try_random_client_id,
    };

    let dir = std::env::temp_dir().join(format!(
        "affine-icon-recents-{}-{:x}",
        std::process::id(),
        try_random_client_id().unwrap(),
    ));
    let open = || {
        let mut state = showcase();
        state.bind_prefs_path(dir.join("preferences.json"));
        state.sidebar.expanded_sections = [crate::SidebarSection::Favorites].into_iter().collect();
        let app = ShellHarness::open(state);
        app.frame();
        app.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            let editor = shell.editor_host().pane_entity(pane).unwrap();
            editor.update(cx, |editor, cx| {
                editor.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut(DOC).unwrap();
                    page.add_block(
                        "recent-test-callout",
                        BlockSpec::Callout {
                            icon: "💡".into(),
                            background_color: None,
                        },
                        Some("note-arch"),
                        Some(0),
                        80,
                    )
                    .unwrap();
                    page.add_block(
                        "recent-test-paragraph",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Recent picker fixture".into(),
                        },
                        Some("recent-test-callout"),
                        None,
                        81,
                    )
                    .unwrap();
                });
            });
        });
        app
    };
    let open_sidebar = |app: &ShellHarness| {
        app.click_with(
            "desktop.sidebar.fav.doc-arch",
            MouseButton::Right,
            Modifiers::default(),
        );
        app.click("desktop.sidebar.tree_menu.rename");
        app.click(RENAME_ICON);
        app.click(&format!("{SIDEBAR}.icons_tab"));
    };
    let check_callout = |app: &ShellHarness| {
        app.click("page.block.recent-test-callout.callout_icon");
        app.click("overlay.callout_icon_picker.tab.Icons");
        assert_eq!(
            app.frame().elements["overlay.callout_icon_picker.recent.0"]
                .text
                .as_deref(),
            Some("FolderPanel")
        );
        app.key("escape");
    };
    {
        let app = open();
        open_sidebar(&app);
        app.paste("folder");
        app.click(&format!("{SIDEBAR}.icon.FolderPanelIcon"));
        assert_eq!(doc_icon(&app), Some(affine_icon("FolderPanel", 5)));
        app.key("escape");
        check_callout(&app);
    }
    {
        let app = open();
        // Open Callout before either desktop picker touches the new application's history.
        check_callout(&app);
        open_sidebar(&app);
        app.click(&format!("{SIDEBAR}.recent.entry.0"));
        assert_eq!(doc_icon(&app), Some(affine_icon("FolderPanel", 5)));
    }
    std::fs::remove_dir_all(dir).unwrap();
}
