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
    shell.update(|view, cx| {
        view.state.sheet_scroll_y = view.state.sheet_extent.max_scroll();
        cx.notify();
    });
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

#[test]
fn doc_info_journal_picker_keeps_same_day_and_clears_only_via_explicit_remove() {
    use affine_client::domain::PropertyKind;
    use affine_mobile::state::MobileDocProperty;

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    state
        .active_workspace_mut()
        .doc_properties
        .push(MobileDocProperty {
            id: "prop-journal".into(),
            name: "Journal".into(),
            kind: PropertyKind::parse("journal"),
            property_type: "journal".into(),
            show: "always-show".into(),
            values: Default::default(),
        });
    state.open_document("doc-arch", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    let shell = Shell::launch(state);

    // Open calendar when journal is empty: clear button is absent.
    assert!(shell.activate("mobile.sheet.doc_info.property.prop-journal"));
    assert!(shell.node("mobile.sheet.doc_info.date.month").is_some());
    assert!(
        shell
            .node("mobile.sheet.doc_info.date.clear_journal")
            .is_none()
    );

    // Select a day -> writes journal date and closes calendar.
    assert!(shell.activate("mobile.sheet.doc_info.date.day.2026-12-11"));
    assert_eq!(
        shell.update(|view, _| view
            .state
            .doc_by_id("doc-arch")
            .unwrap()
            .journal_date
            .clone()),
        Some("2026-12-11".into())
    );
    assert!(shell.node("mobile.sheet.doc_info.date.month").is_none());

    // Re-open calendar -> clear button is shown; tapping the SAME day keeps 2026-12-11.
    assert!(shell.activate("mobile.sheet.doc_info.property.prop-journal"));
    assert!(
        shell
            .node("mobile.sheet.doc_info.date.clear_journal")
            .is_some()
    );
    assert!(shell.activate("mobile.sheet.doc_info.date.day.2026-12-11"));
    assert_eq!(
        shell.update(|view, _| view
            .state
            .doc_by_id("doc-arch")
            .unwrap()
            .journal_date
            .clone()),
        Some("2026-12-11".into())
    );
    assert!(shell.node("mobile.sheet.doc_info.date.month").is_none());

    // Re-open calendar -> tapping a DIFFERENT day switches to 2026-12-15.
    assert!(shell.activate("mobile.sheet.doc_info.property.prop-journal"));
    assert!(shell.activate("mobile.sheet.doc_info.date.day.2026-12-15"));
    assert_eq!(
        shell.update(|view, _| view
            .state
            .doc_by_id("doc-arch")
            .unwrap()
            .journal_date
            .clone()),
        Some("2026-12-15".into())
    );

    // Re-open calendar -> explicit clear button removes the journal mark and closes calendar.
    assert!(shell.activate("mobile.sheet.doc_info.property.prop-journal"));
    assert!(shell.activate("mobile.sheet.doc_info.date.clear_journal"));
    assert_eq!(
        shell.update(|view, _| view
            .state
            .doc_by_id("doc-arch")
            .unwrap()
            .journal_date
            .clone()),
        None
    );
    assert!(shell.node("mobile.sheet.doc_info.date.month").is_none());
}

#[tokio::test]
async fn doc_info_builtin_a11y_activation_does_not_fallback_on_bridge_failure() {
    use affine_client::{HostKind, SqliteWorkspaceStore, domain::PropertyKind};
    use affine_mobile::{
        MobileWorkspaceBridge,
        state::{DocMode, MobileDocProperty},
    };

    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-a11y-bridge-fail-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    // Attach a live bridge for `ws-mobile-rust`, then point the workspace summary ID to a
    // mismatched ID so `can_edit_doc_properties` passes while every bridge write returns `false`.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-mobile-rust")
        .await
        .expect("open store");
    let session = store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9941,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            0,
        )
        .await
        .expect("load session");

    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    bridge.sync_into_state(&mut state, 1);
    let doc_id = bridge
        .create_and_open_document_in_folder(&mut state, "Bridge Fail", None, None, 2)
        .expect("create doc")
        .id
        .as_str()
        .to_string();

    let shell = Shell::launch(state);
    shell.update(|view, _| {
        view.attach_workspace_bridge(bridge, 3)
            .expect("attach workspace bridge");
        assert!(view.workspace_bridge().is_some());
        let ws = view.state.active_workspace_mut();
        for (id, wire) in [
            ("p-mode", "docPrimaryMode"),
            ("p-width", "pageWidth"),
            ("p-theme", "edgelessTheme"),
            ("p-tmpl", "template"),
        ] {
            ws.doc_properties.push(MobileDocProperty {
                id: id.into(),
                name: wire.into(),
                kind: PropertyKind::parse(wire),
                property_type: wire.into(),
                show: "always-show".into(),
                values: Default::default(),
            });
        }
        ws.scope.workspace_id = "ws-mismatch".into();
        ws.summary.id = "ws-mismatch".into();
        view.state.open_document(&doc_id, 4.0);
        view.state.open_sheet(MobileSheet::DocInfo, 4.0);
        view.state.settle_animations(500.0);
    });

    let before_mode = shell.update(|v, _| v.state.doc_by_id(&doc_id).unwrap().primary_mode);
    let before_nodes: Vec<_> = ["p-mode", "p-width", "p-theme", "p-tmpl"]
        .into_iter()
        .map(|id| shell.node(&format!("mobile.sheet.doc_info.property.{id}")))
        .collect();
    let before_tmpl_checked = shell.update(|v, _| {
        v.published_a11y_tree()
            .nodes
            .get("mobile.sheet.doc_info.property.p-tmpl")
            .and_then(|node| node.state.checked)
    });

    for id in ["p-mode", "p-width", "p-theme", "p-tmpl"] {
        assert!(
            !shell.activate(&format!("mobile.sheet.doc_info.property.{id}")),
            "{id} must return false on bridge failure instead of falling back to state-only write"
        );
    }

    assert_eq!(
        shell.update(|v, _| v.state.doc_by_id(&doc_id).unwrap().primary_mode),
        before_mode
    );
    let after_nodes: Vec<_> = ["p-mode", "p-width", "p-theme", "p-tmpl"]
        .into_iter()
        .map(|id| shell.node(&format!("mobile.sheet.doc_info.property.{id}")))
        .collect();
    assert_eq!(after_nodes, before_nodes);
    assert_eq!(
        shell.update(|v, _| {
            v.published_a11y_tree()
                .nodes
                .get("mobile.sheet.doc_info.property.p-tmpl")
                .and_then(|node| node.state.checked)
        }),
        before_tmpl_checked
    );
    assert_eq!(before_mode, DocMode::Page);

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[test]
fn doc_info_tags_delete_confirm_readd_and_visibility_reveals_definition() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    state.open_document("doc-arch", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    let shell = Shell::launch(state);

    // Open implicit tags definition, change visibility, then delete + confirm.
    assert!(shell.activate("mobile.sheet.doc_info.definition.tags"));
    assert!(
        shell
            .node("mobile.sheet.doc_info.edit.hide_empty")
            .is_some()
    );
    assert!(shell.activate("mobile.sheet.doc_info.edit.hide_empty"));
    assert!(shell.activate("mobile.sheet.doc_info.edit.delete"));
    assert!(shell.node("mobile.sheet.doc_info.edit.confirm").is_some());
    assert!(shell.activate("mobile.sheet.doc_info.edit.confirm"));
    assert!(
        shell
            .node("mobile.sheet.doc_info.definition.tags")
            .is_none()
    );

    // Re-add tags via `+ Add property` -> opens definition and reveals it automatically.
    assert!(shell.activate("mobile.sheet.doc_info.add_property"));
    assert!(shell.activate("mobile.sheet.doc_info.add_property.tags"));
    assert!(
        shell
            .node("mobile.sheet.doc_info.definition.tags")
            .is_some()
    );
    assert!(
        shell.node("mobile.sheet.doc_info.edit.delete").is_some(),
        "re-adding tags must open its definition immediately"
    );
}
