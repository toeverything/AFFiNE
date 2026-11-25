//! The cells of the database rows of `Doc Info` through the shell: each of the eight shown
//! column types writes the document of its database, and a document that takes no edit keeps
//! its cells.

use std::{cell::RefCell, rc::Rc};

use affine_client::AccessibilityRole;
use affine_mobile::{
    Locale, MobileA11yAction, MobileAppState, MobileSheet, MobileShellView, register_mobile_fonts,
    seed_showcase_database_backlink, seed_showcase_state, state::DocRole,
};
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue},
    session::PageDocSession,
};
use ui::{
    Application, ApplicationHandle, Bounds, EntityInputHandler, HeadlessPlatform, WindowBounds,
    WindowHandle, WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const CELL: &str = "mobile.sheet.doc_info.database.0.cell.";

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window: WindowHandle<MobileShellView>,
    headless: ui::HeadlessWindow,
}

impl Shell {
    fn launch(state: MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let handle = out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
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
        shell.headless.request_frame();
        shell
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
    ) -> R {
        let result = self
            .app
            .update(|cx| self.window.update(cx, |view, _, cx| f(view, cx)))
            .expect("update the shell");
        self.platform.run_until_parked();
        self.headless.request_frame();
        result
    }

    fn activate(&self, id: &str) -> bool {
        self.update(|view, cx| view.perform_a11y_action(id, MobileA11yAction::Activate, cx))
    }

    fn node(&self, id: &str) -> Option<(AccessibilityRole, String)> {
        self.headless.request_frame();
        self.update(|view, _| {
            view.published_a11y_tree()
                .nodes
                .get(id)
                .map(|node| (node.role, node.name.clone()))
        })
    }

    fn type_text(&self, text: &str) {
        self.app
            .update(|cx| {
                self.window.update(cx, |view, window, cx| {
                    let len = view.text_length_utf16(window, cx).unwrap_or(0);
                    view.replace_text_in_range(Some(0..len), text, window, cx);
                })
            })
            .expect("type");
        self.headless.request_frame();
    }

    fn press(&self, name: &'static str) {
        self.headless
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse(name).expect("keystroke"),
                is_held: false,
                prefer_character_input: false,
            }));
        self.platform.run_until_parked();
        self.headless.request_frame();
    }

    /// The bounds of the element that the frame snapshot records as `id`.
    fn bounds(&self, id: &str) -> (f32, f32, f32, f32) {
        self.headless.request_frame();
        self.app
            .update(|cx| {
                self.window.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap
                        .elements
                        .get(id)
                        .unwrap_or_else(|| panic!("element `{id}` missing from the snapshot"));
                    (el.bounds.x, el.bounds.y, el.bounds.width, el.bounds.height)
                })
            })
            .expect("snapshot")
    }

    fn click_at(&self, x: f32, y: f32) {
        self.headless.simulate_click(point(px(x), px(y)));
        self.platform.run_until_parked();
        self.headless.request_frame();
    }

    /// The value that the stored state of `doc-sync` holds in column `column` of the linked row.
    fn stored(&self, column: &str) -> DatabaseCellValue {
        let update = self
            .update(|view, _| view.state.active_workspace().doc_crdt_updates()["doc-sync"].clone());
        let mut page = PageDocSession::new("doc-sync", 1).expect("session");
        page.apply_remote_update_v1(&update).expect("apply");
        let snapshot = page.read_page_snapshot().expect("snapshot");
        let BlockContent::Database(data) = &snapshot.block("db-roadmap").expect("database").content
        else {
            panic!("db-roadmap is no database");
        };
        data.cell("row-linked", column)
            .cloned()
            .unwrap_or(DatabaseCellValue::Null)
    }
}

fn doc_info_with_database_row() -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").expect("database");
    state.open_document("doc-arch", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    state
}

#[test]
fn doc_info_database_cells_of_every_shown_type_write_the_database_document() {
    let shell = Shell::launch(doc_info_with_database_row());
    assert!(shell.activate("mobile.sheet.doc_info.database.0"));
    let cell = |column: &str| format!("{CELL}{column}");

    // A checkbox flips at a tap.
    assert_eq!(shell.stored("col-done").as_bool(), Some(true));
    assert!(shell.activate(&cell("col-done")));
    assert_eq!(shell.stored("col-done").as_bool(), Some(false));

    // `rich-text`, `number`, and `link` values edit in the field of their row:
    // `(column, typed text, stored text or number, key that ends the edit)`.
    for (column, typed, expected, key) in [
        (
            "col-notes",
            "Ship the docs\npanel",
            "Ship the docs panel",
            "enter",
        ),
        ("col-estimate", "abc", "3", "enter"),
        ("col-estimate", "5.5", "5.5", "enter"),
        (
            "col-url",
            "  https://example.com  ",
            "https://example.com",
            "enter",
        ),
        ("col-url", "Dropped", "https://example.com", "escape"),
    ] {
        assert!(shell.activate(&cell(column)), "{column}");
        let (role, _) = shell
            .node("mobile.sheet.doc_info.property_field")
            .expect("field");
        assert_eq!(role, AccessibilityRole::TextField);
        shell.type_text(typed);
        shell.press(key);
        let stored = shell.stored(column);
        let text = match column {
            "col-estimate" => stored.as_f64().map(|n| n.to_string()),
            _ => stored.as_str().map(str::to_owned),
        };
        assert_eq!(text.as_deref(), Some(expected), "{column} {typed:?}");
        assert!(shell.node("mobile.sheet.doc_info.property_field").is_none());
    }

    // A `date` value takes a day of its calendar at the local midnight of that day.
    assert!(shell.activate(&cell("col-due")));
    assert_eq!(
        shell
            .node("mobile.sheet.doc_info.date.month")
            .map(|n| n.1)
            .as_deref(),
        Some("Dec 2026")
    );
    assert!(shell.activate("mobile.sheet.doc_info.date.day.2026-12-20"));
    assert_eq!(shell.stored("col-due").as_i64(), Some(1_797_724_800_000));
    assert!(shell.node("mobile.sheet.doc_info.date.month").is_none());

    // A `select` sets an option and closes its list, and picks the selected one off again.
    assert!(shell.activate(&cell("col-status")));
    let option = format!("{CELL}col-status.option.opt-done");
    assert_eq!(shell.node(&option).map(|n| n.1).as_deref(), Some("Done"));
    assert!(shell.activate(&option));
    assert_eq!(shell.stored("col-status").as_str(), Some("opt-done"));
    assert!(shell.node(&option).is_none());
    assert!(shell.activate(&cell("col-status")));
    assert!(shell.activate(&option));
    assert_eq!(shell.stored("col-status"), DatabaseCellValue::Null);

    // A `multi-select` adds or removes an option and keeps its list open.
    assert!(shell.activate(&cell("col-tags")));
    assert!(shell.activate(&format!("{CELL}col-tags.option.opt-ui")));
    assert_eq!(shell.stored("col-tags").as_string_list(), ["opt-rust"]);
    assert!(
        shell
            .node(&format!("{CELL}col-tags.option.opt-ui"))
            .is_some()
    );
    assert!(shell.activate(&cell("col-tags")));

    // A tap anywhere within the 44 px row height of the progress track (including vertical
    // offsets above and below the 8 px track) sets the percent at its point, while a tap on
    // the gap after the track or on the percent writes nothing.
    let (x, y, width, height) = shell.bounds(&cell("col-progress"));
    // The track ends 14 px padding, a 36 px percent, and an 8 px gap before the row end.
    let track_end = x + width - 14.0 - 36.0 - 8.0;
    let mut percent = 0;
    for (tap_x, tap_y, expected_range) in [
        (track_end - 96.0 * 0.25, y + height / 2.0, 74..=76),
        (track_end - 96.0 * 0.75, y + height / 2.0 - 12.0, 24..=26),
        (track_end - 96.0 * 0.50, y + height / 2.0 + 12.0, 49..=51),
    ] {
        shell.click_at(tap_x, tap_y);
        percent = shell.stored("col-progress").as_i64().expect("percent");
        assert!(
            expected_range.contains(&percent),
            "({tap_x}, {tap_y}) -> {percent}, expected {expected_range:?}"
        );
    }
    for (tap_x, tap_y) in [
        (track_end + 4.0, y + height / 2.0),
        (track_end + 8.0 + 18.0, y + height / 2.0),
        (track_end + 4.0, y + height / 2.0 - 12.0),
        (track_end + 8.0 + 18.0, y + height / 2.0 + 12.0),
    ] {
        shell.click_at(tap_x, tap_y);
        assert_eq!(
            shell.stored("col-progress").as_i64(),
            Some(percent),
            "({tap_x}, {tap_y})"
        );
    }
    assert_eq!(
        shell.node(&cell("col-progress")).map(|n| n.1),
        Some(format!("Progress: {percent}%"))
    );
}

#[test]
fn doc_info_database_cells_take_no_edit_in_a_trashed_target_or_a_read_only_row_document() {
    for blocked in ["trashed target", "reader of the row document"] {
        let mut state = doc_info_with_database_row();
        match blocked {
            "trashed target" => {
                state
                    .active_workspace_mut()
                    .doc_mut("doc-arch")
                    .expect("doc")
                    .trashed = true;
            }
            _ => state
                .active_workspace_mut()
                .set_doc_role("doc-sync", DocRole::Reader),
        }
        let shell = Shell::launch(state);
        assert!(shell.activate("mobile.sheet.doc_info.database.0"));
        for column in ["col-done", "col-notes", "col-status"] {
            assert!(
                !shell.activate(&format!("{CELL}{column}")),
                "{blocked} {column}"
            );
        }
        assert_eq!(shell.stored("col-done").as_bool(), Some(true), "{blocked}");
        assert!(shell.node("mobile.sheet.doc_info.property_field").is_none());
    }
}
