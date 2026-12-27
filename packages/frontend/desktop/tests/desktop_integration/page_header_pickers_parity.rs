use std::{cell::RefCell, rc::Rc};

use affine_desktop::{
    DesktopAppState, DesktopDocStore, DesktopRoute, DesktopShellView,
    doc_store::{EXPLORER_EMOJI_CATALOG, ExplorerIconData},
    register_desktop_fonts,
};
use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
use playground::SelectionEndpointAnchor;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, ClipboardItem, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, Pixels, PlatformInput, PlatformInputHandler,
    PlatformWindow, Point, ScrollDelta, ScrollEvent, SnapshotRect, Window, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const DOC: &str = "doc-arch";
const TODAY: &str = "2026-12-07";
const TOGGLE: &str = "desktop.page_header.properties_toggle";
const TAG_PICKER: &str = "desktop.page_header.tag_picker";
const ICON_PICKER: &str = "desktop.page_header.icon_picker";

struct Shell {
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
}

impl Shell {
    fn open(theme: ThemeMode, tags: &[(&str, &str, &str)]) -> Self {
        let mut store = DesktopDocStore::seed_showcase(TODAY);
        for &(id, name, color) in tags {
            let edit = NavigationEdit::CreateTag(WorkspaceTag {
                id: id.into(),
                name: name.into(),
                color: color.into(),
            });
            store
                .directory
                .db_mut()
                .edit_navigation(&edit, 42)
                .expect("seed tag");
        }
        let mut state = DesktopAppState::from_doc_store_in_memory(store, theme, TODAY);
        state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let handle = Rc::new(RefCell::new(None));
        let out = handle.clone();
        let state = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("register desktop fonts");
            let state = state.borrow_mut().take().expect("shell state");
            *out.borrow_mut() = Some(
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("open shell"),
            );
        });
        let handle = handle.borrow_mut().take().expect("shell handle");
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let shell = Self {
            platform,
            window,
            app,
            handle,
        };
        shell.draw();
        shell
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("update shell"))
    }

    fn draw(&self) {
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn bounds(&self, id: &str) -> Option<SnapshotRect> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id).map(|el| el.bounds))
    }

    fn click_at(&self, point: Point<Pixels>) {
        self.window.simulate_click(point);
        self.draw();
    }

    fn click(&self, id: &str) {
        let bounds = self
            .bounds(id)
            .unwrap_or_else(|| panic!("missing element {id}"));
        self.click_at(center(bounds));
    }

    fn scroll_to_bottom(&self, id: &str) {
        let viewport = self.bounds(id).expect("results viewport");
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: center(viewport),
                delta: ScrollDelta::Lines(point(0.0, -40.0)),
                ..Default::default()
            }));
        self.draw();
    }

    fn key(&self, key: &'static str) {
        self.window
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key).expect("valid keystroke"),
                is_held: false,
                prefer_character_input: false,
            }));
        self.draw();
    }

    fn input<R>(&self, use_handler: impl FnOnce(&mut PlatformInputHandler) -> R) -> R {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text input");
        let result = use_handler(&mut handler);
        window.set_input_handler(handler);
        self.draw();
        result
    }

    fn paste(&self, chord: &'static str, text: &str) {
        self.app
            .update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text.into())));
        self.key(chord);
    }

    fn editor(&self) -> ui::Entity<playground::PlaygroundView> {
        self.update(|shell, _, _| {
            shell
                .editor_host()
                .pane_entity(shell.state().split.active().id)
                .expect("active editor")
        })
    }

    fn select_caret(&self) -> DocumentSelection {
        let selection = DocumentSelection::caret(DocPoint::new("p-1", 2));
        let editor = self.editor();
        self.update(|_, window, cx| {
            editor.update(cx, |view, cx| {
                view.select_document_range(selection.clone(), window, cx)
            });
        });
        self.draw();
        selection
    }

    fn selection(&self) -> Option<DocumentSelection> {
        let editor = self.editor();
        self.update(|_, _, cx| editor.read(cx).document_selection().cloned())
    }

    fn has_tag(&self, id: &str) -> bool {
        self.update(|shell, _, _| {
            shell
                .state()
                .store
                .get_doc(DOC)
                .expect("doc")
                .meta
                .tags
                .iter()
                .any(|tag| tag == id)
        })
    }

    fn icon(&self) -> Option<ExplorerIconData> {
        self.update(|shell, _, _| shell.state().store.doc_icon(DOC))
    }
}

fn center(bounds: SnapshotRect) -> Point<Pixels> {
    point(
        px(bounds.x + bounds.width / 2.0),
        px(bounds.y + bounds.height / 2.0),
    )
}

#[test]
fn the_tags_value_opens_the_picker_and_the_remove_button_only_removes_its_tag() {
    let shell = Shell::open(ThemeMode::Light, &[]);
    let selection = shell.select_caret();
    shell.click(TOGGLE);
    let bounds = |id: &str| {
        shell
            .bounds(&format!("desktop.page_header.{id}"))
            .unwrap_or_else(|| panic!("missing {id}"))
    };
    let value = bounds("prop.tags.value");
    let blank = point(
        px(value.x + value.width - 8.0),
        px(value.y + value.height / 2.0),
    );
    for (case, press) in [
        ("tag text", center(bounds("tag.rust"))),
        ("blank", blank),
        ("add button", center(bounds("add_tag"))),
    ] {
        shell.click_at(press);
        let picker = shell.bounds(TAG_PICKER).expect(case);
        assert!(
            picker.y >= value.y + value.height,
            "{case}: below the value"
        );
        shell.key("escape");
        assert!(shell.bounds(TAG_PICKER).is_none(), "{case}");
        assert_eq!(shell.selection(), Some(selection.clone()), "{case}");
    }
    shell.click("desktop.page_header.tag.remove.rust");
    assert!(!shell.has_tag("rust"));
    assert!(shell.bounds(TAG_PICKER).is_none());
    assert_eq!(shell.selection(), Some(selection));

    let editor = shell.editor();
    let outside = shell.update(|_, window, cx| {
        let rect = editor
            .read(cx)
            .caret_rect_for_anchor(
                &SelectionEndpointAnchor::Doc(DocPoint::new("p-1", 8)),
                window,
            )
            .expect("body caret bounds");
        point(px(rect.x), px(rect.y + rect.height / 2.0))
    });
    shell.click_at(outside);
    assert_eq!(
        shell.selection(),
        Some(DocumentSelection::caret(DocPoint::new("p-1", 8)))
    );
}

#[test]
fn both_pickers_scroll_to_and_click_the_last_result() {
    const LAST_TAG: &str = "zz-last";
    let shell = Shell::open(
        ThemeMode::Light,
        &[
            ("z-1", "Extra one", "#aabbcc"),
            ("z-2", "Extra two", "#aabbcc"),
            (LAST_TAG, "Last label", "#aabbcc"),
        ],
    );
    shell.click(TOGGLE);
    shell.click("desktop.page_header.add_icon");
    assert_eq!(EXPLORER_EMOJI_CATALOG.len(), 72);
    let (emoji, _) = EXPLORER_EMOJI_CATALOG[71];
    shell.scroll_to_bottom(&format!("{ICON_PICKER}.results"));
    shell.click(&format!("{ICON_PICKER}.emoji.71"));
    assert_eq!(shell.icon(), Some(ExplorerIconData::emoji(emoji)));

    shell.click("desktop.page_header.add_tag");
    shell.scroll_to_bottom(&format!("{TAG_PICKER}.results"));
    shell.click(&format!("{TAG_PICKER}.item.{LAST_TAG}"));
    assert!(shell.has_tag(LAST_TAG));
    shell.click(&format!("{TAG_PICKER}.item.{LAST_TAG}"));
    assert!(!shell.has_tag(LAST_TAG));
}

#[test]
fn picker_ime_paste_keyboard_navigation_and_escape_restore_editor_focus() {
    let shell = Shell::open(
        ThemeMode::Light,
        &[
            ("cjk-doc", "中文", "#aabbcc"),
            ("cjk-note", "中英", "#ccbbaa"),
            ("accent", "École", "#123456"),
        ],
    );
    let selection = shell.select_caret();
    shell.click(TOGGLE);
    shell.click("desktop.page_header.add_tag");
    shell.input(|handler| handler.replace_and_mark_text_in_range(None, "中文", Some(2..2)));
    assert!(
        shell
            .bounds(&format!("{TAG_PICKER}.item.cjk-doc"))
            .is_some()
    );
    assert!(
        shell
            .bounds(&format!("{TAG_PICKER}.item.cjk-note"))
            .is_none()
    );
    shell.key("escape");
    assert!(shell.bounds(TAG_PICKER).is_some());
    assert!(
        shell
            .bounds(&format!("{TAG_PICKER}.item.cjk-note"))
            .is_some()
    );

    shell.input(|handler| {
        handler.replace_and_mark_text_in_range(None, "中", Some(1..1));
        handler.replace_text_in_range(None, "中文");
    });
    assert!(
        shell
            .bounds(&format!("{TAG_PICKER}.item.cjk-note"))
            .is_none()
    );
    shell.key("down");
    shell.key("enter");
    assert!(shell.has_tag("cjk-doc"));
    assert!(shell.bounds(TAG_PICKER).is_none());

    shell.click("desktop.page_header.add_tag");
    shell.paste("ctrl-v", "éCoLe");
    assert!(shell.bounds(&format!("{TAG_PICKER}.item.accent")).is_some());
    assert!(shell.bounds(&format!("{TAG_PICKER}.create")).is_none());
    shell.key("enter");
    assert!(shell.has_tag("accent"));

    shell.click("desktop.page_header.add_icon");
    shell.paste("cmd-v", "rocket");
    assert!(shell.bounds(&format!("{ICON_PICKER}.emoji.0")).is_none());
    shell.key("down");
    shell.key("enter");
    assert_eq!(shell.icon(), Some(ExplorerIconData::emoji("🚀")));
    shell.click("desktop.page_header.icon");
    shell.key("escape");
    assert!(shell.bounds(ICON_PICKER).is_none());
    let editor = shell.editor();
    shell.update(|_, window, cx| assert!(editor.read(cx).editor_input_is_focused(window)));
    assert_eq!(shell.selection(), Some(selection));
}

#[test]
fn tag_picker_resolves_theme_tokens_and_preserves_custom_rgb() {
    for (theme, blue) in [
        (ThemeMode::Light, [0x4f, 0x90, 0xff]),
        (ThemeMode::Dark, [0x4f, 0x90, 0xff]),
    ] {
        let shell = Shell::open(
            theme,
            &[
                ("a-token", "Blue token", "--affine-tag-blue"),
                ("b-custom", "Custom RGB", "#345678"),
            ],
        );
        shell.click(TOGGLE);
        shell.click("desktop.page_header.add_tag");
        shell.scroll_to_bottom(&format!("{TAG_PICKER}.results"));
        let token = shell
            .bounds(&format!("{TAG_PICKER}.item.a-token"))
            .expect("token row");
        let custom = shell
            .bounds(&format!("{TAG_PICKER}.item.b-custom"))
            .expect("custom row");
        shell.update(|_, window, _| {
            let image = window.render_to_image().expect("render tag picker");
            for (row, expected) in [(token, blue), (custom, [0x34, 0x56, 0x78])] {
                let [r, g, b, _] = image
                    .get_pixel((row.x + 12.0) as u32, (row.y + row.height / 2.0) as u32)
                    .0;
                for (actual, expected) in [r, g, b].into_iter().zip(expected) {
                    assert!(
                        actual.abs_diff(expected) <= 2,
                        "{theme:?}: got {actual}, expected {expected}"
                    );
                }
            }
        });
    }
}
