use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton, WindowBounds,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::Shell;
use crate::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocInspectorTab, register_desktop_fonts,
};

const TRASHED: &str = "doc-legacy-draft";

fn mod_key(platform: bool, alt: bool, shift: bool) -> Modifiers {
    Modifiers {
        platform,
        alt,
        shift,
        ..Modifiers::default()
    }
}

fn trash_shell(width: u32) -> Shell {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.navigate_active_pane(DesktopRoute::Trash);
    Shell::with_state(width, state)
}

pub(super) fn inspector_shell(doc: &str) -> Shell {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(doc);
    state.inspector_tab = Some(DocInspectorTab::Info);
    Shell::with_state(1280, state)
}

impl Shell {
    pub(super) fn with_size(width: u32, height: u32, state: DesktopAppState) -> Self {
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
        }
    }

    pub(super) fn evidence(&self, file: &str) {
        let Some(dir) = std::env::var_os("DESKTOP_25E_EVIDENCE") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = self.update(|_, window, _| window.render_to_image().unwrap());
        image.save(dir.join(file)).unwrap();
    }

    /// Tabs of the first pane, which holds the app tabs.
    fn tab_count(&self) -> usize {
        self.update(|shell, _, _| shell.state.split.panes[0].tabs.len())
    }

    fn pane_count(&self) -> usize {
        self.update(|shell, _, _| shell.state.split.panes.len())
    }

    /// Read-only state of the editor in the active pane.
    fn active_editor_readonly(&self) -> Option<bool> {
        self.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            shell
                .editor_host()
                .pane_entity(pane)
                .map(|editor| editor.read(cx).page_readonly())
        })
    }

    fn trashed(&self, id: &str) -> Option<bool> {
        self.update(|shell, _, _| shell.state.store.get_doc(id).map(|e| e.meta.trashed))
    }

    pub(super) fn doc_tags(&self, id: &str) -> Vec<String> {
        self.update(|shell, _, _| {
            let store = &shell.state.store;
            store.get_doc(id).map_or_else(Vec::new, |entry| {
                entry.meta.tags.iter().map(|t| store.tag_label(t)).collect()
            })
        })
    }

    pub(super) fn set_query(&self, previous: &str, query: &str) {
        let len = previous.encode_utf16().count();
        self.input(|input| input.replace_text_in_range(Some(0..len), query));
    }
}

#[test]
fn trash_row_opens_a_read_only_preview_in_the_pane_split_or_tab_that_its_modifiers_choose() {
    let (none, alt) = (Modifiers::default(), mod_key(false, true, false));
    let cmd = mod_key(true, false, false);
    for (w, btn, mods, panes, tab) in [
        (1280, MouseButton::Left, none, 1, false),
        (1280, MouseButton::Left, alt, 2, false),
        (639, MouseButton::Left, alt, 1, false),
        (1280, MouseButton::Left, cmd, 1, true),
        (1280, MouseButton::Middle, none, 1, true),
    ] {
        let app = trash_shell(w);
        let tabs = app.tab_count();
        let case = format!("{w} {btn:?} {mods:?}");
        assert!(app.contains("desktop.trash.row.doc-legacy-draft"), "{case}");
        app.press("desktop.trash.open.doc-legacy-draft", btn, mods);
        assert_eq!(app.pane_count(), panes, "{case}");
        assert_eq!(app.tab_count(), tabs + usize::from(tab), "{case}");
        if tab {
            assert_eq!(app.route(), DesktopRoute::Trash, "{case}");
            app.update(|shell, _, cx| {
                shell.state.split.panes[0].select_tab(tabs);
                shell.state.split.sync_app_tab();
                cx.notify();
            });
            app.window.request_frame();
        }
        assert_eq!(app.route(), DesktopRoute::Doc(TRASHED.into()), "{case}");
        assert!(app.contains("desktop.trash.footer"), "{case}");
        assert_eq!(app.active_editor_readonly(), Some(true), "{case}");
        assert_eq!(app.trashed(TRASHED), Some(true), "{case}");
    }
}

#[test]
fn trash_footer_restores_the_open_document_or_deletes_it_after_confirmation() {
    for delete in [false, true] {
        let app = trash_shell(1280);
        app.click(&format!("desktop.trash.open.{TRASHED}"));
        let footer = app.bounds("desktop.trash.footer");
        assert_eq!(footer.height, 65.0);
        assert_eq!(footer.y + footer.height, 800.0);

        if !delete {
            app.click("desktop.trash.footer.restore");
            assert_eq!(app.trashed(TRASHED), Some(false));
            assert!(!app.contains("desktop.trash.footer"));
            assert_eq!(app.route(), DesktopRoute::Doc(TRASHED.into()));
            assert_eq!(app.active_editor_readonly(), Some(false));
            continue;
        }

        let before = app.root_update();
        app.click("desktop.trash.footer.delete");
        assert!(app.contains("desktop.trash.confirm"));
        app.key("escape");
        assert!(!app.contains("desktop.trash.confirm"));
        assert_eq!(app.root_update(), before);
        assert_eq!(app.route(), DesktopRoute::Doc(TRASHED.into()));

        app.click("desktop.trash.footer.delete");
        app.click("desktop.trash.confirm.delete");
        assert_eq!(app.trashed(TRASHED), None);
        assert_eq!(app.route(), DesktopRoute::AllDocs);
        assert!(!app.contains("desktop.trash.footer"));
        assert!(!app.contains("desktop.trash.confirm"));
    }
}

#[test]
fn trash_footer_icon_buttons_fit_inside_narrow_split_panes_and_open_delete_confirmation() {
    let open = format!("desktop.trash.open.{TRASHED}");
    for width in [700, 768] {
        let app = trash_shell(width);
        app.press(&open, MouseButton::Left, mod_key(false, true, false));
        assert_eq!(app.pane_count(), 2, "{width}");
        assert_eq!(app.route(), DesktopRoute::Doc(TRASHED.into()), "{width}");

        let footer = app.bounds("desktop.trash.footer");
        assert!(footer.x + footer.width <= width as f32 + 0.5, "{width}");
        let restore = app.bounds("desktop.trash.footer.restore");
        let delete = app.bounds("desktop.trash.footer.delete");
        for (id, button) in [
            ("desktop.trash.footer.restore", restore),
            ("desktop.trash.footer.delete", delete),
        ] {
            assert!(
                button.x >= footer.x && button.x + button.width <= footer.x + footer.width,
                "{width} {id} {button:?} outside {footer:?}"
            );
            assert!(button.width >= 52.0, "{width} {id} {button:?}");
            assert_eq!(button.height, 36.0, "{width} {id} {button:?}");
        }
        assert!(
            restore.x + restore.width < delete.x,
            "{width} {restore:?} overlaps {delete:?}"
        );

        app.click("desktop.trash.footer.delete");
        assert!(app.contains("desktop.trash.confirm"), "{width}");
        app.key("escape");
        assert!(!app.contains("desktop.trash.confirm"), "{width}");
    }
}

#[test]
fn inspector_tag_picker_filters_creates_and_toggles_tags_with_pointer_keyboard_and_ime() {
    const DOC: &str = "doc-sync";
    const RUST: &str = "desktop.inspector.tag.option.rust";
    let app = inspector_shell(DOC);
    assert_eq!(app.doc_tags(DOC), ["rust", "release"]);
    app.click("desktop.inspector.tag.add");
    assert!(app.contains("desktop.inspector.tag.input"));
    assert!(!app.is_highlighted("desktop.inspector.tag.option.architecture"));

    // (query, shows Create, offered tags, hidden tags)
    let cases: [(&str, bool, &[&str], &[&str]); 4] = [
        ("ARCH", true, &["architecture"], &["design"]),
        ("  design ", false, &["design"], &["architecture"]),
        ("rust", false, &["rust"], &["release"]),
        (
            "",
            false,
            &["architecture", "design", "journal", "rust", "release"],
            &[],
        ),
    ];
    let mut previous = String::new();
    for (query, create, offered, hidden) in cases {
        app.set_query(&previous, query);
        previous = query.to_owned();
        assert_eq!(
            app.contains("desktop.inspector.tag.create"),
            create,
            "{query:?}"
        );
        for tag in offered {
            assert!(
                app.contains(&format!("desktop.inspector.tag.option.{tag}")),
                "{query:?} {tag}"
            );
        }
        for tag in hidden {
            assert!(
                !app.contains(&format!("desktop.inspector.tag.option.{tag}")),
                "{query:?} {tag}"
            );
        }
    }

    app.set_query(&previous, "rust");
    assert!(!app.is_highlighted(RUST));
    app.key("enter");
    assert_eq!(app.doc_tags(DOC), ["rust", "release"]);
    app.key("up");
    assert!(app.is_highlighted(RUST));
    app.key("enter");
    assert_eq!(app.doc_tags(DOC), ["release"]);
    app.click(RUST);
    assert_eq!(app.doc_tags(DOC), ["release", "rust"]);
    app.hover(RUST);
    assert!(app.is_highlighted(RUST));
    app.click(RUST);
    assert_eq!(app.doc_tags(DOC), ["release"]);
    app.click(RUST);
    assert_eq!(app.doc_tags(DOC), ["release", "rust"]);

    app.set_query("", " Roadmap ");
    assert!(!app.is_highlighted("desktop.inspector.tag.create"));
    app.key("down");
    app.key("enter");
    assert_eq!(app.doc_tags(DOC), ["release", "rust", "Roadmap"]);
    assert!(app.contains("desktop.inspector.tag.input"));
    assert!(!app.contains("desktop.inspector.tag.create"));

    app.set_query("", "a");
    app.key("down");
    app.key("down");
    app.key("enter");
    assert_eq!(
        app.doc_tags(DOC),
        ["release", "rust", "Roadmap", "architecture"]
    );

    app.input(|input| input.replace_and_mark_text_in_range(None, "路", None));
    app.input(|input| assert_eq!(input.marked_text_range(), Some(0..1)));
    app.key("escape");
    assert!(app.contains("desktop.inspector.tag.input"));
    app.input(|input| {
        assert_eq!(input.marked_text_range(), None);
        assert_eq!(input.text_for_range(0..10, &mut None).as_deref(), Some(""));
    });
    app.key("escape");
    assert!(!app.contains("desktop.inspector.tag.input"));
    assert_eq!(
        app.doc_tags(DOC),
        ["release", "rust", "Roadmap", "architecture"]
    );
}

#[test]
fn backlinks_collapse_and_open_in_the_pane_peek_or_tab_that_their_modifiers_choose() {
    const DOC: &str = "doc-sync";
    const SOURCE: &str = "doc-arch";
    // (modifiers, active route, peek target, new tab)
    let cases = [
        (Modifiers::default(), SOURCE, None, false),
        (mod_key(false, false, true), DOC, Some(SOURCE), false),
        (mod_key(true, false, false), SOURCE, None, true),
        (
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
            SOURCE,
            None,
            true,
        ),
    ];
    for (modifiers, route, peek, new_tab) in cases {
        let app = inspector_shell(DOC);
        let tabs = app.tab_count();
        let header = "desktop.inspector.links.backlink";
        let row = format!("desktop.inspector.backlink.{SOURCE}");
        app.collapse_properties_section("desktop.inspector");
        app.click("desktop.inspector.links.outgoing");
        app.key("shift-tab");
        assert!(app.is_highlighted(header));
        app.key("space");
        assert!(!app.contains(&row));
        app.key("enter");
        assert!(app.contains(&row));
        app.key("space");
        assert!(!app.contains(&row));
        app.click(header);
        assert!(app.contains(&row));
        app.press(&row, MouseButton::Left, modifiers);
        assert_eq!(
            app.route(),
            DesktopRoute::Doc(route.into()),
            "{modifiers:?}"
        );
        assert_eq!(
            app.update(|shell, _, _| shell.state.peek_view.doc_id.clone()),
            peek.map(str::to_owned),
            "{modifiers:?}"
        );
        assert_eq!(
            app.tab_count(),
            tabs + usize::from(new_tab),
            "{modifiers:?}"
        );
    }
}

impl Shell {
    pub(super) fn open_page_information(&self) {
        self.click("desktop.topbar.more");
        self.click("desktop.header.menu.doc_info");
        assert!(self.contains("desktop.header.dialog"));
    }

    pub(super) fn is_highlighted(&self, id: &str) -> bool {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .is_some_and(|row| row.focused)
        })
    }
}

#[test]
fn page_information_edits_tags_and_closes_on_escape_or_link_navigation() {
    let app = inspector_shell("doc-sync");
    app.open_page_information();
    app.click("desktop.header.info.tag.add");
    assert!(!app.contains("desktop.inspector.tag.input"));
    app.set_query("", "Roadmapp");
    app.key("backspace");
    for shortcut in ["ctrl-k", "cmd-k"] {
        app.key(shortcut);
        app.update(|shell, _, _| assert!(!shell.state.quick_search.open, "{shortcut}"));
    }
    app.key("down");
    app.key("enter");
    assert_eq!(app.doc_tags("doc-sync"), ["rust", "release", "Roadmap"]);

    app.input(|input| input.replace_and_mark_text_in_range(None, "路", None));
    app.key("escape");
    assert!(app.contains("desktop.header.info.tag.input"));
    app.input(|input| assert_eq!(input.marked_text_range(), None));
    app.key("escape");
    assert!(!app.contains("desktop.header.info.tag.input"));
    assert!(app.contains("desktop.header.dialog"));
    app.key("escape");
    assert!(!app.contains("desktop.header.dialog"));

    for (kind, target) in [("backlink", "doc-arch"), ("outgoing", "doc-sync")] {
        app.open_page_information();
        app.collapse_hidden_properties("desktop.header.info");
        let id = format!("desktop.header.info.{kind}.{target}");
        let header = format!("desktop.header.info.links.{kind}");
        app.click(&header);
        assert!(!app.contains(&id));
        app.key("space");
        assert!(app.contains(&id));
        app.click("desktop.header.info.tag.add");
        app.click(&id);
        assert!(!app.contains("desktop.header.dialog"), "{id}");
        assert_eq!(app.route(), DesktopRoute::Doc(target.into()), "{id}");
    }
}

#[test]
fn tag_candidates_scroll_into_view_on_arrow_keys_and_enter_selects_the_highlighted_tag() {
    const DOC: &str = "doc-sync";
    const LIST: &str = "desktop.header.info.tag.list";
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(DOC);
    state.store.docs.get_mut(DOC).unwrap().meta.tags = vec!["release".into()];
    state.store.touch_meta();
    for index in 0..12 {
        assert!(state.store.create_tag(&format!("Candidate {index:02}")));
    }
    let options: Vec<_> = state
        .store
        .all_tags_with_counts()
        .into_iter()
        .map(|(id, _, _)| {
            let label = state.store.tag_label(&id);
            (format!("desktop.header.info.tag.option.{id}"), label)
        })
        .collect();
    assert!(options.len() >= 12);

    let app = Shell::with_state(1280, state);
    app.open_page_information();
    app.click("desktop.header.info.tag.add");
    let viewport = app.bounds(LIST);
    assert!(viewport.height < options.len() as f32 * 28.0);
    let first = &options.first().unwrap().0;
    let last = &options.last().unwrap().0;
    assert!(app.contains(first));
    assert!(!app.contains(last));

    app.scroll(viewport.x + 8.0, viewport.center_y(), -1000.0);
    assert!(app.contains(last));
    assert!(!app.contains(first));
    let check_highlight = |id: &str| {
        assert!(app.is_highlighted(id), "{id}");
        let bounds = app.bounds(id);
        assert!(
            bounds.y >= viewport.y && bounds.bottom() <= viewport.bottom(),
            "{id}"
        );
    };

    for (id, _) in &options {
        app.key("down");
        check_highlight(id);
    }
    for (id, _) in options.iter().rev().skip(1) {
        app.key("up");
        check_highlight(id);
    }
    app.key("enter");
    assert_eq!(
        app.doc_tags(DOC).last(),
        options.first().map(|(_, label)| label)
    );
}

#[test]
fn tag_input_moves_and_removes_attached_tags_only_with_an_empty_query() {
    const DOC: &str = "doc-sync";
    const RUST: &str = "desktop.inspector.tag.attached.rust";
    const RELEASE: &str = "desktop.inspector.tag.attached.release";
    let app = inspector_shell(DOC);
    app.click("desktop.inspector.tag.add");
    app.key("backspace");
    assert_eq!(app.doc_tags(DOC), ["rust"]);
    app.set_query("", "release");
    app.key("down");
    app.key("enter");
    assert_eq!(app.doc_tags(DOC), ["rust", "release"]);

    for (key, focused) in [
        ("left", RELEASE),
        ("left", RUST),
        ("right", RELEASE),
        ("left", RUST),
    ] {
        app.key(key);
        assert!(app.is_highlighted(focused), "{key} {focused}");
    }
    app.key("backspace");
    assert_eq!(app.doc_tags(DOC), ["release"]);

    app.key("left");
    assert!(app.is_highlighted(RELEASE));
    app.key("down");
    assert!(!app.is_highlighted(RELEASE));
    app.key("left");
    app.set_query("", "ab");
    assert!(!app.is_highlighted(RELEASE));
    for key in ["left", "backspace"] {
        app.key(key);
        assert_eq!(app.doc_tags(DOC), ["release"]);
    }
    app.input(|input| assert_eq!(input.text_for_range(0..1, &mut None).as_deref(), Some("b")));

    app.set_query("b", "");
    app.input(|input| input.replace_and_mark_text_in_range(None, "路线", None));
    for key in ["left", "right", "backspace"] {
        app.key(key);
        assert_eq!(app.doc_tags(DOC), ["release"], "{key}");
    }
    app.input(|input| {
        // The host IME applies Backspace to the preedit.
        assert_eq!(input.marked_text_range(), Some(0..2));
        input.replace_and_mark_text_in_range(None, "路", None);
        assert_eq!(input.marked_text_range(), Some(0..1));
    });
    assert_eq!(app.doc_tags(DOC), ["release"]);
}

#[test]
fn copying_a_tag_query_preserves_the_candidate_highlight() {
    const DOC: &str = "doc-sync";
    const MATCH: &str = "desktop.header.info.tag.option.architecture";
    for (select_all, copy) in [("cmd-a", "cmd-c"), ("ctrl-a", "ctrl-c")] {
        let app = Shell::new(1280);
        app.update(|shell, _, cx| {
            shell.state.open_doc_in_active_pane(DOC);
            cx.notify();
        });
        app.window.request_frame();
        app.open_page_information();
        app.click("desktop.header.info.tag.add");
        app.set_query("", "a");
        app.key(select_all);
        app.key("down");
        app.key("down");
        assert!(app.is_highlighted(MATCH));
        app.key(copy);
        assert!(app.is_highlighted(MATCH), "{copy}");
        assert_eq!(
            app.app
                .update(|app| app.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("a")
        );
        app.key("enter");
        assert_eq!(app.doc_tags(DOC), ["rust", "release", "architecture"]);
    }
}

#[test]
fn trash_footer_buttons_focus_activate_by_keyboard_and_show_tooltips_inside_narrow_windows() {
    const RESTORE: &str = "desktop.trash.footer.restore";
    const DELETE: &str = "desktop.trash.footer.delete";
    let open = format!("desktop.trash.open.{TRASHED}");
    let open_preview = |width, modifiers, click_body| {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::Trash);
        let app = Shell::with_size(width, 800, state);
        app.press(&open, MouseButton::Left, modifiers);
        assert_eq!(app.route(), DesktopRoute::Doc(TRASHED.into()));
        assert_eq!(app.active_editor_readonly(), Some(true));
        if click_body {
            app.click("page.block.p-init-doc-legacy-draft");
            assert!(app.update(|shell, window, cx| {
                shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .is_some_and(|editor| editor.read(cx).editor_input_is_focused(window))
            }));
        }
        app
    };
    let assert_tooltip_visible = |app: &Shell, button_id: &str, tooltip_id: &str, label: &str| {
        assert!(app.contains(tooltip_id), "{tooltip_id}");
        let (button, tooltip, text) = app.update(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let tip = &elements[tooltip_id];
            (elements[button_id].bounds, tip.bounds, tip.text.clone())
        });
        assert_eq!(text.as_deref(), Some(label), "{tooltip_id}");
        assert!(
            tooltip.x >= 0.0 && tooltip.x + tooltip.width <= app.bounds("desktop.shell.root").width,
            "{tooltip_id} {tooltip:?} outside window width"
        );
        assert!(
            tooltip.y >= 0.0 && tooltip.bottom() <= button.y,
            "{tooltip_id} {tooltip:?} should sit above {button:?}"
        );
    };

    let alt = mod_key(false, true, false);
    for (width, modifiers, panes) in [(1280, Modifiers::default(), 1), (700, alt, 2)] {
        for click_body in [false, true] {
            for key in ["enter", "space"] {
                let app = open_preview(width, modifiers, click_body);
                assert_eq!(app.pane_count(), panes);
                app.key("tab");
                assert!(app.is_highlighted(RESTORE), "{width} {click_body} Tab");
                assert_tooltip_visible(
                    &app,
                    RESTORE,
                    "desktop.trash.footer.restore.tooltip",
                    "Restore it",
                );
                app.key("tab");
                assert!(app.is_highlighted(DELETE), "{width} {click_body} Tab");
                app.key("shift-tab");
                assert!(
                    app.is_highlighted(RESTORE),
                    "{width} {click_body} Shift+Tab"
                );
                app.key(key);
                assert_eq!(app.trashed(TRASHED), Some(false), "restore {key}");
                assert!(!app.contains("desktop.trash.footer"), "restore {key}");
                assert_eq!(app.active_editor_readonly(), Some(false), "restore {key}");

                let app = open_preview(width, modifiers, click_body);
                let before = app.root_update();
                app.key("shift-tab");
                assert!(app.is_highlighted(DELETE), "{width} {click_body} Shift+Tab");
                assert_tooltip_visible(
                    &app,
                    DELETE,
                    "desktop.trash.footer.delete.tooltip",
                    "Delete permanently",
                );
                app.key(key);
                assert!(app.contains("desktop.trash.confirm"), "delete {key}");
                app.key("escape");
                assert!(!app.contains("desktop.trash.confirm"), "escape {key}");
                assert_eq!(app.root_update(), before, "escape {key}");
                assert_eq!(app.trashed(TRASHED), Some(true), "escape {key}");
                assert_eq!(
                    app.route(),
                    DesktopRoute::Doc(TRASHED.into()),
                    "escape {key}"
                );
            }
        }
    }

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        state.navigate_active_pane(DesktopRoute::Trash);
        let app = Shell::with_size(700, 800, state);
        app.press(&open, MouseButton::Left, mod_key(false, true, false));
        app.key("tab");
        assert!(app.is_highlighted(RESTORE));
        app.key("tab");
        assert!(app.is_highlighted(DELETE));
        assert_tooltip_visible(
            &app,
            "desktop.trash.footer.delete",
            "desktop.trash.footer.delete.tooltip",
            "Delete permanently",
        );
        app.evidence(&format!("after-r2-700x800-trash-footer-focus-{tag}.png"));

        for (button_id, tooltip_id, label) in [
            (
                "desktop.trash.footer.restore",
                "desktop.trash.footer.restore.tooltip",
                "Restore it",
            ),
            (
                "desktop.trash.footer.delete",
                "desktop.trash.footer.delete.tooltip",
                "Delete permanently",
            ),
        ] {
            app.hover(button_id);
            assert_tooltip_visible(&app, button_id, tooltip_id, label);
        }
        app.evidence(&format!("after-r2-700x800-trash-footer-hover-{tag}.png"));
    }
}

#[test]
fn page_information_tag_candidates_stay_fully_visible_across_short_windows() {
    const DOC: &str = "doc-sync";
    for (width, height) in [(640, 400), (700, 480), (800, 320)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        for index in 0..28 {
            assert!(state.store.create_tag(&format!("Match {index:02}")));
        }
        let mut options = vec![(
            "desktop.header.info.tag.create".to_owned(),
            "Match".to_owned(),
        )];
        options.extend(
            state
                .store
                .all_tags_with_counts()
                .into_iter()
                .filter(|(id, _, _)| state.store.tag_label(id).to_lowercase().contains("match"))
                .map(|(id, _, _)| {
                    let label = state.store.tag_label(&id);
                    (format!("desktop.header.info.tag.option.{id}"), label)
                }),
        );
        assert_eq!(options.len(), 29, "{width}x{height}");

        let app = Shell::with_size(width, height, state);
        app.open_page_information();
        app.click("desktop.header.info.tag.add");
        app.set_query("", "Match");

        let assert_fully_visible = |step: &str, id: &str| {
            assert!(app.is_highlighted(id), "{width}x{height} {step} {id}");
            let (bounds, mask, dialog) = app.update(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let row = &elements[id];
                let dialog = elements["desktop.header.dialog"].bounds;
                (row.bounds, row.content_mask, dialog)
            });
            let vis_top = bounds.y.max(mask.y).max(dialog.y);
            let vis_bottom = bounds.bottom().min(mask.bottom()).min(dialog.bottom());
            let visible_height = (vis_bottom - vis_top).max(0.0);
            assert!(
                (visible_height - 28.0).abs() < 0.5,
                "{width}x{height} {step} {id}: visible_height={visible_height}, bounds={bounds:?}, mask={mask:?}, dialog={dialog:?}"
            );
        };

        assert!(!app.is_highlighted(&options[0].0));
        app.key("down");
        assert_fully_visible("down-0", &options[0].0);
        for step in 1..=26 {
            app.key("down");
            assert_fully_visible(&format!("down-{step}"), &options[step].0);
        }
        if (width, height) == (640, 400) {
            app.evidence("after-640x400-page-info-down26.png");
        }
        for step in (0..26).rev() {
            app.key("up");
            assert_fully_visible(&format!("up-{step}"), &options[step].0);
        }
        for step in 1..=26 {
            app.key("down");
            assert_fully_visible(&format!("select-down-{step}"), &options[step].0);
        }
        app.key("enter");
        assert_eq!(
            app.doc_tags(DOC).last().map(String::as_str),
            Some(options[26].1.as_str()),
            "{width}x{height}"
        );
    }
}

#[test]
fn link_sections_show_counts_and_hide_empty_groups_in_both_properties_views() {
    for (doc, expected) in [
        (
            "doc-arch",
            [Some("Outgoing links · 2"), Some("Backlinks · 2")],
        ),
        ("doc-board", [None, Some("Backlinks · 1")]),
        ("doc-journal-today", [Some("Outgoing links · 1"), None]),
    ] {
        let app = inspector_shell(doc);
        app.open_page_information();
        for prefix in ["desktop.inspector", "desktop.header.info"] {
            for (kind, text) in ["outgoing", "backlink"].into_iter().zip(expected) {
                let id = format!("{prefix}.links.{kind}");
                let actual = app.update(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(&id)
                        .map(|row| row.text.clone().unwrap())
                });
                assert_eq!(actual.as_deref(), text, "{doc} {id}");
            }
        }
    }
}
