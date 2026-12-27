//! The `Docs` tab of the Explorer: the cards start below the header without a folder tree or a
//! trash row, and the `⋯` menu of the header opens the trash, by clicks and by accessibility
//! actions, also when the workspace has no listed document.

use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::{AccessibilityRole, NavTarget};
use affine_i18n::Key;
use affine_mobile::{
    Locale, MobileA11yAction, MobileAppState, MobileRoute, MobileSheet, MobileShellView, MobileTab,
    register_mobile_fonts, seed_showcase_state, validate_accessibility_tree,
};
use ui::{
    Application, ApplicationHandle, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const MORE_BTN: &str = "mobile.explorer.more_btn";
const MENU_TRASH: &str = "mobile.sheet.explorer_menu.trash";
const TRASHED_DOC: &str = "mobile.explorer.doc.14:ws-mobile-rustdoc-trash";

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window: WindowHandle<MobileShellView>,
    headless: ui::HeadlessWindow,
}

impl Shell {
    fn launch(state: MobileAppState) -> Self {
        Self::launch_sized(state, 390, 844)
    }

    fn launch_sized(state: MobileAppState, width: u32, height: u32) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let handle = out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let bounds = Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width as f32), px(height as f32)),
            );
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open headless mobile window");
            *handle.borrow_mut() = Some(window);
        });
        let window = out.borrow_mut().take().expect("window handle initialized");
        let headless = platform.windows().into_iter().next().expect("window");
        let shell = Self {
            platform,
            app,
            window,
            headless,
        };
        shell.settle();
        shell
    }

    /// Run the scheduler past the sheet motion and draw a frame.
    fn settle(&self) {
        self.platform.run_until_parked();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.headless.request_frame();
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.window.update(cx, |view, _, _| f(view)))
            .expect("read the shell")
    }

    fn elements(&self) -> Vec<(String, ui::harness::SnapshotRect)> {
        self.headless.request_frame();
        self.app
            .update(|cx| {
                self.window.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .map(|(id, el)| (id.clone(), el.bounds))
                        .collect()
                })
            })
            .expect("snapshot")
    }

    fn bounds(&self, id: &str) -> ui::harness::SnapshotRect {
        self.elements()
            .into_iter()
            .find(|(key, _)| key == id)
            .unwrap_or_else(|| panic!("element `{id}` missing from the snapshot"))
            .1
    }

    /// Press `id` with a tap, or with the accessibility action `Activate`.
    fn press(&self, id: &str, by_accessibility: bool) {
        if by_accessibility {
            let handled = self
                .app
                .update(|cx| {
                    self.window.update(cx, |view, _, cx| {
                        view.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                    })
                })
                .expect("activate");
            assert!(handled, "accessibility activation of `{id}` was refused");
        } else {
            let b = self.bounds(id);
            self.headless
                .simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
        }
        self.settle();
    }

    fn tree_ids(&self) -> Vec<String> {
        self.headless.request_frame();
        self.read(|view| view.published_a11y_tree().nodes.keys().cloned().collect())
    }

    fn explorer_target(&self) -> NavTarget {
        self.read(|view| {
            view.state
                .active_workspace()
                .history
                .current()
                .map_or(NavTarget::AllDocs, |entry| entry.target.clone())
        })
    }
}

fn docs_tab(trash_every_doc: bool) -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    if trash_every_doc {
        for doc in state.active_workspace_mut().docs_mut() {
            doc.trashed = true;
        }
    }
    state.switch_tab(MobileTab::Explorer, 0.0);
    state
}

#[test]
fn docs_tab_starts_cards_below_header_without_folder_or_trash_rows() {
    let shell = Shell::launch(docs_tab(false));
    let elements = shell.elements();
    let stale: Vec<_> = elements
        .iter()
        .map(|(id, _)| id.as_str())
        .filter(|id| id.starts_with("mobile.explorer.folder.") || *id == "mobile.explorer.trash")
        .collect();
    assert!(
        stale.is_empty(),
        "Docs shows folder or trash rows: {stale:?}"
    );
    let header = shell.bounds("mobile.explorer.header");
    let first_top = elements
        .iter()
        .filter(|(id, _)| id.starts_with("mobile.explorer.doc."))
        .map(|(_, b)| b.y)
        .fold(f32::INFINITY, f32::min);
    assert_eq!(
        first_top,
        header.y + header.height + 12.0,
        "the first card sits 12 px below the header"
    );
    let tree = shell.tree_ids();
    assert!(
        !tree
            .iter()
            .any(|id| id.starts_with("mobile.explorer.folder.") || id == "mobile.explorer.trash"),
        "the accessibility tree keeps folder or trash rows: {tree:?}"
    );
}

#[test]
fn docs_menu_opens_trash_by_tap_and_accessibility_with_and_without_listed_docs() {
    let more_name = Key::MobileShellMoreActions.t(Locale::En);
    let trash_name = Key::MobileShellTrash.t(Locale::En);
    for (trash_every_doc, by_accessibility) in
        [(false, false), (false, true), (true, false), (true, true)]
    {
        let case = format!("empty={trash_every_doc} accessibility={by_accessibility}");
        let shell = Shell::launch(docs_tab(trash_every_doc));
        let tree = shell.read(|view| view.published_a11y_tree().clone());
        assert!(validate_accessibility_tree(&tree).is_empty(), "{case}");
        let more = tree.nodes.get(MORE_BTN).expect("the `⋯` button node");
        assert_eq!(more.role, AccessibilityRole::Button, "{case}");
        assert_eq!(more.name, more_name, "{case}");
        assert_eq!(more.state.expanded, Some(false), "{case}");
        let header = shell.bounds("mobile.explorer.header");
        let button = shell.bounds(MORE_BTN);
        assert_eq!(
            (button.width, button.height, button.x + button.width),
            (44.0, 44.0, header.x + header.width - 6.0),
            "{case}"
        );

        shell.press(MORE_BTN, by_accessibility);
        assert_eq!(
            shell.read(|view| view.state.active_sheet),
            MobileSheet::ExplorerMenu,
            "{case}"
        );
        let tree = shell.read(|view| view.published_a11y_tree().clone());
        assert!(validate_accessibility_tree(&tree).is_empty(), "{case}");
        let dialog = tree.nodes.get("app.sheet.dialog").expect("menu dialog");
        assert_eq!(dialog.name, more_name, "{case}");
        assert!(dialog.children.iter().any(|id| id == MENU_TRASH), "{case}");
        let item = tree.nodes.get(MENU_TRASH).expect("the `Trash` item node");
        assert_eq!(
            (item.role, item.name.as_str()),
            (AccessibilityRole::Button, trash_name),
            "{case}"
        );
        assert!(
            !tree.nodes.contains_key(MORE_BTN),
            "{case}: the modal menu hides the header from the accessibility tree"
        );

        shell.press(MENU_TRASH, by_accessibility);
        assert_eq!(shell.explorer_target(), NavTarget::Trash, "{case}");
        assert_eq!(
            shell.read(|view| (view.state.route.clone(), view.state.active_sheet)),
            (MobileRoute::Explorer, MobileSheet::None),
            "{case}"
        );
        assert!(
            shell.elements().iter().any(|(id, _)| id == TRASHED_DOC),
            "{case}: the trash lists its document"
        );
    }
}

#[test]
fn doc_restored_from_trash_returns_to_docs_cards() {
    let shell = Shell::launch(docs_tab(false));
    assert!(!shell.elements().iter().any(|(id, _)| id == TRASHED_DOC));
    shell.press(MORE_BTN, false);
    shell.press(MENU_TRASH, false);
    shell.press(TRASHED_DOC, false);
    shell.press(
        "mobile.page.trash_restore_btn.14:ws-mobile-rustdoc-trash",
        false,
    );
    assert!(!shell.read(|view| view.state.doc_by_id("doc-trash").unwrap().trashed));
    shell.press("mobile.page.back_btn", false);
    assert_eq!(shell.explorer_target(), NavTarget::Trash);
    assert!(!shell.elements().iter().any(|(id, _)| id == TRASHED_DOC));
    shell.press("mobile.explorer.back_btn", false);
    assert_eq!(shell.explorer_target(), NavTarget::AllDocs);
    assert!(
        shell.elements().iter().any(|(id, _)| id == TRASHED_DOC),
        "the restored document shows among the Docs cards"
    );
}

#[test]
fn narrow_docs_header_keeps_tags_tab_clear_of_menu_button() {
    // (width, locale): the long Japanese and Arabic labels at 320 pt, German and French at 360.
    for (width, locale) in [
        (320, Locale::Ja),
        (320, Locale::Ar),
        (360, Locale::De),
        (360, Locale::Fr),
        (390, Locale::En),
    ] {
        let case = format!("{width} pt {locale:?}");
        let state = || {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
            state.switch_tab(MobileTab::Explorer, 0.0);
            state
        };
        let shell = Shell::launch_sized(state(), width, 844);
        let tags = shell.bounds("mobile.explorer.tab.tags");
        let more = shell.bounds(MORE_BTN);
        let apart = |a: (f32, f32), b: (f32, f32)| a.1 <= b.0 + 0.5 || b.1 <= a.0 + 0.5;
        assert!(
            apart((tags.x, tags.x + tags.width), (more.x, more.x + more.width)),
            "{case}: tab {tags:?} under the menu button {more:?}"
        );
        assert!(
            tags.width >= 30.0,
            "{case}: the short last tab keeps its label: {tags:?}"
        );
        let tree = shell.read(|view| view.published_a11y_tree().clone());
        let (tag_node, more_node) = (
            &tree.nodes["mobile.explorer.tab.tags"].bounds,
            &tree.nodes[MORE_BTN].bounds,
        );
        assert!(
            apart(
                (tag_node.x, tag_node.x + tag_node.width),
                (more_node.x, more_node.x + more_node.width)
            ),
            "{case}: accessibility bounds {tag_node:?} and {more_node:?} overlap"
        );

        shell.press("mobile.explorer.tab.tags", false);
        assert_eq!(
            shell.explorer_target(),
            NavTarget::Tag(String::new()),
            "{case}"
        );
        let shell = Shell::launch_sized(state(), width, 844);
        shell.press(MORE_BTN, false);
        assert_eq!(
            shell.read(|view| view.state.active_sheet),
            MobileSheet::ExplorerMenu,
            "{case}"
        );
    }
}
