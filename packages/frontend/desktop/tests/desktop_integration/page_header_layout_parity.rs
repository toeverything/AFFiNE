//! Layout of the document icon, title, properties table, and body against the JS `0.27.5` page.

use std::{cell::RefCell, rc::Rc};

use affine_desktop::{
    DesktopAppState, DesktopDocStore, DesktopShellView, DocInspectorTab,
    doc_store::{ExplorerIconData, PageWidth},
    register_desktop_fonts,
};
use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
use playground::SelectionEndpointAnchor;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    ScrollDelta, ScrollEvent, SnapshotRect, Window, WindowBounds, WindowHandle, WindowOptions,
    audit_frame_snapshot, point, px, size,
};
use ui_tokens::ThemeMode;

const TITLE: &str = "page.title_block";
const FIRST: &str = "page.block.h1-1";
/// Top margin of the first body block, a heading.
const FIRST_MARGIN: f32 = 18.0;
const TOGGLE: &str = "desktop.page_header.properties_toggle";
const ADD_ICON: &str = "desktop.page_header.add_icon";
const ICON: &str = "desktop.page_header.icon";
const TODAY: &str = "2026-12-07";

struct Shell {
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    doc: String,
}

impl Shell {
    fn open(width: u32, setup: impl FnOnce(&mut DesktopAppState, &str)) -> Self {
        Self::open_at(width, 800, setup)
    }

    fn open_at(width: u32, height: u32, setup: impl FnOnce(&mut DesktopAppState, &str)) -> Self {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        Self::open_state_at(width, height, state, setup)
    }

    fn open_with_tags(
        width: u32,
        height: u32,
        tags: impl IntoIterator<Item = String>,
        setup: impl FnOnce(&mut DesktopAppState, &str),
    ) -> Self {
        let mut store = DesktopDocStore::seed_showcase(TODAY);
        for tag in tags {
            store
                .directory
                .db_mut()
                .edit_navigation(
                    &NavigationEdit::CreateTag(WorkspaceTag {
                        id: tag.clone(),
                        name: tag,
                        color: "var(--affine-tag-blue)".into(),
                    }),
                    42,
                )
                .expect("seed tag");
        }
        let state = DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, TODAY);
        Self::open_state_at(width, height, state, setup)
    }

    fn open_state_at(
        width: u32,
        height: u32,
        mut state: DesktopAppState,
        setup: impl FnOnce(&mut DesktopAppState, &str),
    ) -> Self {
        let doc = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active document")
            .to_owned();
        setup(&mut state, &doc);
        let platform = HeadlessPlatform::new(width, height, 1.0);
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
                            size(px(width as f32), px(height as f32)),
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
            doc,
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

    fn find(&self, id: &str) -> Option<SnapshotRect> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id).map(|el| el.bounds))
    }

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .and_then(|el| el.text.clone())
        })
    }

    fn bounds(&self, id: &str) -> SnapshotRect {
        self.find(id)
            .unwrap_or_else(|| panic!("missing element {id}"))
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(center(self.bounds(id)));
        self.draw();
    }

    fn input(&self, input: PlatformInput) {
        self.window.dispatch_input(input);
        self.draw();
    }

    fn editor(&self) -> ui::Entity<playground::PlaygroundView> {
        self.update(|shell, _, _| {
            shell
                .editor_host()
                .pane_entity(shell.state().split.active().id)
                .expect("active editor")
        })
    }

    fn selection(&self) -> Option<DocumentSelection> {
        let editor = self.editor();
        self.update(|_, _, cx| editor.read(cx).document_selection().cloned())
    }

    /// Window position of a caret in the first body paragraph.
    fn caret(&self, offset: u64) -> Point<Pixels> {
        let editor = self.editor();
        self.update(|_, window, cx| {
            let anchor = SelectionEndpointAnchor::Doc(DocPoint::new("p-1", offset));
            let rect = editor
                .read(cx)
                .caret_rect_for_anchor(&anchor, window)
                .expect("body caret");
            point(px(rect.x), px(rect.y + rect.height / 2.0))
        })
    }

    fn toggle_lock(&self) {
        self.update(|shell, _, cx| {
            let pane = shell.state.split.active();
            let (pane, tab) = (pane.id, pane.active_tab().id);
            shell.toggle_pane_lock(pane, tab, &self.doc);
            cx.notify();
        });
        self.draw();
    }
}

fn center(rect: SnapshotRect) -> Point<Pixels> {
    point(
        px(rect.x + rect.width / 2.0),
        px(rect.y + rect.height / 2.0),
    )
}

fn bottom(rect: SnapshotRect) -> f32 {
    rect.y + rect.height
}

#[test]
fn icon_title_table_and_body_keep_the_web_order_and_distances_at_each_page_width() {
    for (width, page_width) in [
        (1280, PageWidth::Standard),
        (1280, PageWidth::Full),
        (820, PageWidth::Standard),
    ] {
        for (has_icon, icon_id, icon_height) in [(false, ADD_ICON, 28.0), (true, ICON, 64.0)] {
            let case = format!("{width} px, {page_width:?}, icon {has_icon}");
            let shell = Shell::open(width, |state, doc| {
                state.store.set_doc_page_width(doc, page_width);
                if has_icon {
                    state
                        .store
                        .set_doc_icon(doc, Some(&ExplorerIconData::emoji("🚀")));
                }
            });
            let (icon, title) = (shell.bounds(icon_id), shell.bounds(TITLE));
            let pane = shell.bounds("page.editor_surface");
            assert_eq!(icon.height, icon_height, "{case}");
            assert_eq!(icon.y - pane.y, 38.0, "{case}: page top padding");
            assert_eq!(title.y - bottom(icon), 8.0, "{case}: icon to title");
            let toggle = shell.bounds(TOGGLE);
            assert_eq!(toggle.y - bottom(title), 38.0, "{case}: title to table");
            for rect in [icon, toggle] {
                assert_eq!(rect.x, title.x, "{case}: column start");
            }
            assert_eq!(toggle.width, title.width, "{case}: column width");
            let closed = shell.bounds(FIRST).y;
            // The 64.5 px web table on the pixel grid, then the heading margin.
            assert_eq!(
                closed - toggle.y,
                65.0 + FIRST_MARGIN,
                "{case}: table to body"
            );

            shell.click(TOGGLE);
            let mut last = bottom(shell.bounds("desktop.page_header.properties.section"));
            for id in ["tags", "createdAt", "updatedAt"] {
                let row = shell.bounds(&format!("desktop.page_header.prop.{id}"));
                assert_eq!((row.y - last, row.height), (8.0, 30.0), "{case}: {id}");
                last = bottom(row);
            }
            let more = shell.bounds("desktop.page_header.properties.more");
            assert_eq!((more.y - last, more.height), (8.0, 30.0), "{case}");
            // The divider with its margins, the bottom padding, and the heading margin.
            let body = shell.bounds(FIRST).y - bottom(more);
            assert_eq!(
                body,
                17.0 + 18.0 + FIRST_MARGIN,
                "{case}: open table to body"
            );
            assert_eq!(shell.bounds(TITLE), title, "{case}: the title stays");
            let violations =
                shell.update(|_, window, _| audit_frame_snapshot(&window.frame_snapshot()));
            assert!(violations.is_empty(), "{case}: {violations:?}");

            shell.click(TOGGLE);
            assert_eq!(shell.bounds(FIRST).y, closed, "{case}: closed again");
        }
    }
}

#[test]
fn wrapped_tags_move_the_body_by_the_measured_table_height() {
    let tags: Vec<String> = (0..24).map(|index| format!("Long label {index}")).collect();
    let shell = Shell::open_with_tags(1280, 800, tags.clone(), |_, _| {});
    shell.click(TOGGLE);
    let before = (
        shell.bounds("desktop.page_header.prop.tags").height,
        shell.bounds(FIRST).y,
    );
    shell.update(|shell_view, _, cx| {
        let entry = shell_view
            .state
            .store
            .docs
            .get_mut(&shell.doc)
            .expect("document");
        entry.meta.tags = tags;
        cx.notify();
    });
    shell.draw();
    shell.draw();
    let after = shell.bounds("desktop.page_header.prop.tags").height;
    assert!(after > before.0 + 22.0, "tags wrap: {after}");
    let moved = shell.bounds(FIRST).y - before.1;
    assert!((moved - (after - before.0)).abs() <= 1.0, "moved {moved}");
}

#[test]
fn locking_a_page_with_the_table_out_of_the_viewport_moves_the_body_as_on_screen() {
    let tags: Vec<String> = (0..24).map(|index| format!("Project {index:02}")).collect();
    let shell = Shell::open_with_tags(890, 400, tags.clone(), |state, doc| {
        state
            .store
            .set_doc_icon(doc, Some(&ExplorerIconData::emoji("📘")));
        let entry = state.store.docs.get_mut(doc).expect("document");
        entry.meta.tags = tags;
    });
    shell.click(TOGGLE);
    let editor = shell.editor();
    // The first body block y and the page height.
    let layout = || {
        for _ in 0..3 {
            shell.draw();
        }
        shell.update(|_, _, cx| {
            let layout = editor.read(cx).flow_layout().expect("page layout");
            (layout.blocks[1].y, layout.height)
        })
    };
    let editable = layout();
    shell.toggle_lock();
    let locked = layout();
    assert_ne!(
        editable, locked,
        "the remove buttons change how the tags wrap"
    );
    shell.toggle_lock();
    assert_eq!(layout(), editable);

    let last = shell.update(|_, _, cx| {
        let layout = editor.read(cx).flow_layout().expect("page layout");
        layout.blocks.last().expect("last block").block_id.clone()
    });
    assert!(shell.update(|_, _, cx| editor.update(cx, |view, cx| view.scroll_to_block(&last, cx))));
    let scrolled = layout();
    assert_eq!(scrolled, editable);
    assert!(
        shell.find("desktop.page_header.prop.tags.value").is_none(),
        "table out of view"
    );
    shell.toggle_lock();
    assert_eq!(layout(), locked);
    shell.toggle_lock();
    assert_eq!(layout(), editable);
}

#[test]
fn presses_in_the_slots_keep_the_caret_and_presses_on_the_title_and_body_move_it() {
    let shell = Shell::open(1280, |_, _| {});
    shell.click(TOGGLE);
    let body = DocumentSelection::caret(DocPoint::new("p-1", 8));
    shell.window.simulate_click(shell.caret(8));
    shell.draw();
    assert_eq!(shell.selection(), Some(body.clone()));
    for id in [
        "desktop.page_header.prop.createdAt",
        "desktop.page_header.properties.section",
        TOGGLE,
    ] {
        shell.click(id);
        assert_eq!(shell.selection(), Some(body.clone()), "{id}");
    }
    shell.click(TITLE);
    let title = shell.selection().expect("title caret");
    assert_ne!(title.focus.block_id, "p-1");
}

#[test]
fn a_text_drag_crosses_the_open_table_and_ends_on_it() {
    let shell = Shell::open(1280, |_, _| {});
    shell.click(TOGGLE);
    let start = shell.caret(8);
    shell.input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: start,
        click_count: 1,
        ..Default::default()
    }));
    let title = center(shell.bounds(TITLE));
    let table = center(shell.bounds("desktop.page_header.prop.createdAt"));
    for position in [table, title, table] {
        shell.input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }));
        let selection = shell.selection().expect("drag selection");
        assert_eq!(selection.anchor.block_id, "p-1");
        if position == title {
            assert_ne!(
                selection.focus.block_id, "p-1",
                "the drag reaches the title"
            );
        }
    }
    shell.input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: table,
        click_count: 1,
        ..Default::default()
    }));
    let released = shell.selection();
    shell.input(PlatformInput::MouseMove(MouseMoveEvent {
        position: title,
        ..Default::default()
    }));
    assert_eq!(shell.selection(), released, "the release ended the drag");
}

#[test]
fn slots_scroll_with_the_title_also_when_the_pointer_is_on_the_table() {
    let shell = Shell::open_at(1280, 900, |_, _| {});
    shell.click(TOGGLE);
    shell.click("desktop.page_header.properties.more");
    let ids = ["desktop.page_header.prop.createdAt", FIRST];
    let before = ids.map(|id| shell.bounds(id).y);
    shell.input(PlatformInput::Scroll(ScrollEvent {
        position: center(shell.bounds(ids[0])),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        ..Default::default()
    }));
    let editor = shell.editor();
    let offset = shell.update(|_, _, cx| editor.read(cx).scroll_offset());
    assert!(offset > 0.0, "the page scrolls");
    for (id, before) in ids.into_iter().zip(before) {
        assert_eq!(shell.bounds(id).y, before - offset, "{id}");
    }
}

#[test]
fn a_locked_page_hides_every_edit_control_and_keeps_the_layout_of_a_page_with_an_icon() {
    let shell = Shell::open(1280, |state, doc| {
        state
            .store
            .set_doc_icon(doc, Some(&ExplorerIconData::emoji("🚀")));
    });
    shell.click(TOGGLE);
    shell.click("desktop.page_header.properties.more");
    let (title, body) = (shell.bounds(TITLE), shell.bounds(ICON));
    shell.toggle_lock();
    assert_eq!((shell.bounds(TITLE), shell.bounds(ICON)), (title, body));
    for id in ["add_tag", "tag.remove.rust", "properties.add", "add_icon"] {
        assert!(
            shell.find(&format!("desktop.page_header.{id}")).is_none(),
            "{id}"
        );
    }
    let state = |shell: &Shell| {
        shell.update(|view, _, _| {
            let store = &view.state.store;
            (
                store.doc_is_template(&shell.doc),
                store.effective_page_full_width(&shell.doc),
                store.get_doc(&shell.doc).map(|doc| doc.meta.default_mode),
            )
        })
    };
    let before = state(&shell);
    for id in [
        "prop.template.value",
        "prop.width.full",
        "prop.doc_mode.edgeless",
        "prop.tags.value",
        "icon",
    ] {
        shell.click(&format!("desktop.page_header.{id}"));
    }
    assert_eq!(state(&shell), before);
    assert!(shell.find("desktop.page_header.icon_picker").is_none());
    assert!(shell.find("desktop.page_header.tag_picker").is_none());

    // A locked page without an icon starts with the title at the page top padding.
    shell.update(|view, _, cx| {
        assert!(view.state.store.set_doc_icon(&shell.doc, None));
        cx.notify();
    });
    shell.draw();
    let pane = shell.bounds("page.editor_surface");
    assert_eq!(shell.bounds(TITLE).y - pane.y, 38.0);
}

#[test]
fn template_and_mode_rows_edit_the_document_and_config_opens_the_properties_sidebar() {
    let shell = Shell::open(1280, |_, _| {});
    shell.click(TOGGLE);
    shell.click("desktop.page_header.properties.more");
    shell.click("desktop.page_header.prop.doc_mode.edgeless");
    shell.click("desktop.page_header.prop.template.value");
    shell.update(|view, _, _| {
        let store = &view.state.store;
        assert!(store.doc_is_template(&shell.doc));
        let mode = store
            .get_doc(&shell.doc)
            .map(|doc| doc.meta.default_mode.as_str());
        assert_eq!(mode, Some("edgeless"));
    });
    // The banner takes its place above the editor, not in the page column.
    let banner = shell.bounds("desktop.page_header.template_banner");
    assert_eq!(bottom(banner), shell.bounds("page.editor_surface").y);

    shell.click("desktop.page_header.properties.config");
    shell.update(|view, _, _| {
        assert_eq!(view.state.inspector_tab, Some(DocInspectorTab::Info));
    });
}

#[test]
fn journal_checkbox_and_date_have_separate_hit_targets_and_respect_lock() {
    const CHECKBOX: &str = "desktop.page_header.prop.journal.checkbox";
    const DATE: &str = "desktop.page_header.prop.journal.date";
    const VALUE: &str = "desktop.page_header.prop.journal.value";
    const CALENDAR: &str = "desktop.page_header.custom.menu.date";
    let shell = Shell::open(1280, |_, _| {});
    shell.click(TOGGLE);
    shell.click("desktop.page_header.properties.more");
    let journal_date = |shell: &Shell| {
        shell.update(|view, _, _| {
            view.state
                .store
                .get_doc(&shell.doc)
                .and_then(|doc| doc.meta.journal_date.clone())
        })
    };
    assert_eq!(journal_date(&shell), None);

    assert_eq!(shell.bounds(VALUE).height, 30.0);
    shell.click(VALUE);
    assert_eq!(journal_date(&shell), None);
    shell.click(CHECKBOX);
    assert_eq!(journal_date(&shell).as_deref(), Some(TODAY));
    assert_eq!(shell.bounds(VALUE).height, 30.0);
    shell.click(VALUE);
    assert_eq!(journal_date(&shell).as_deref(), Some(TODAY));
    assert!(shell.find(CALENDAR).is_none());
    shell.click(DATE);
    assert_eq!(journal_date(&shell).as_deref(), Some(TODAY));
    assert!(shell.find(CALENDAR).is_some());
    shell.input(PlatformInput::KeyDown(ui::KeyDownEvent {
        keystroke: ui::Keystroke::parse("escape").expect("Escape"),
        is_held: false,
        prefer_character_input: false,
    }));
    assert!(shell.find(CALENDAR).is_none());

    shell.toggle_lock();
    shell.click(CHECKBOX);
    shell.click(DATE);
    assert_eq!(journal_date(&shell).as_deref(), Some(TODAY));
    assert!(shell.find(CALENDAR).is_none());

    shell.toggle_lock();
    shell.click(CHECKBOX);
    assert_eq!(journal_date(&shell), None);
}

#[test]
fn page_header_and_lock_pill_localize_in_zh_hans_and_restore_en() {
    let shell = Shell::open(1280, |state, doc| {
        assert!(state.store.set_doc_is_template(doc, true));
    });
    assert_eq!(shell.text(ADD_ICON).as_deref(), Some("Add icon"));
    assert_eq!(shell.text(TOGGLE).as_deref(), Some("Info"));
    assert_eq!(
        shell.text("desktop.page_header.use_template").as_deref(),
        Some("Use this template")
    );

    shell.click(TOGGLE);
    assert_eq!(
        shell.text("desktop.page_header.properties.more").as_deref(),
        Some("6 more properties")
    );
    shell.click("desktop.page_header.properties.more");
    assert_eq!(
        shell.text("desktop.page_header.properties.more").as_deref(),
        Some("hide 6 properties")
    );
    assert_eq!(
        shell.text("desktop.page_header.properties.add").as_deref(),
        Some("Add property")
    );
    assert_eq!(
        shell.text("desktop.page_header.add_tag").as_deref(),
        Some("+ Tag")
    );

    // Switch live to zh-Hans and lock the pane.
    shell.update(|view, _, cx| {
        view.state.display_language = "zh-Hans".into();
        cx.notify();
    });
    shell.draw();
    shell.toggle_lock();
    assert_eq!(shell.text(TOGGLE).as_deref(), Some("信息"));
    assert_eq!(
        shell.text("desktop.page_header.use_template").as_deref(),
        Some("使用此模板")
    );
    assert_eq!(
        shell.text("desktop.page_header.properties.more").as_deref(),
        Some("隐藏了 6 个属性")
    );
    assert_eq!(
        shell.text("desktop.topbar.lock_toggle").as_deref(),
        Some("已锁定")
    );

    // Unlock and switch back to en.
    shell.toggle_lock();
    shell.update(|view, _, cx| {
        view.state.display_language = "en".into();
        cx.notify();
    });
    shell.draw();
    assert_eq!(shell.text(ADD_ICON).as_deref(), Some("Add icon"));
    assert_eq!(shell.text(TOGGLE).as_deref(), Some("Info"));
    assert_eq!(
        shell.text("desktop.page_header.properties.more").as_deref(),
        Some("hide 6 properties")
    );
}
