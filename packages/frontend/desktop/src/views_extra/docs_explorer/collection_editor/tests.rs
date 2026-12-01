use std::rc::Rc;

use affine_store::workspace_db::{CollectionFilter, WorkspaceCollection};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use crate::{
    DesktopAppState, DesktopRoute, DesktopShellView, doc_store::LocalUpdates,
    register_desktop_fonts,
};

const RUST: &str = "col-rust-core";

/// A shell of the first local workspace that writes to `storage`.
struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
    platform: Rc<HeadlessPlatform>,
}

impl Shell {
    fn open(storage: &Rc<LocalUpdates>, (width, height): (u32, u32)) -> Self {
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-03", 123)
                .expect("local workspace");
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let storage = storage.clone();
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
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = DesktopShellView::new(state, cx);
                        view.bind_local_workspaces(sessions, storage, 123, cx);
                        view
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        let shell = Self {
            app,
            handle,
            window,
            platform,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    fn contains(&self, id: &str) -> bool {
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn text(&self, id: &str) -> Option<String> {
        self.shell(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    }

    fn press(&self, id: &str, button: MouseButton) {
        let position = self.shell(|_, window, _| {
            let area = window.frame_snapshot().elements[id].bounds;
            point(
                px(area.x + area.width / 2.0),
                px(area.y + area.height / 2.0),
            )
        });
        self.press_at(position, button);
    }

    fn press_at(&self, position: ui::Point<ui::Pixels>, button: MouseButton) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
        for down in [true, false] {
            self.window.dispatch_input(if down {
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button,
                    modifiers: Default::default(),
                    click_count: 1,
                    ..Default::default()
                })
            } else {
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button,
                    modifiers: Default::default(),
                    click_count: 1,
                })
            });
        }
        self.frame();
    }

    fn click(&self, id: &str) {
        self.press(id, MouseButton::Left);
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("valid key"), cx);
                })
                .expect("desktop window");
        });
        self.frame();
    }

    fn collection(&self) -> WorkspaceCollection {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .collection_record(RUST)
                .expect("collection")
        })
    }

    fn members(&self) -> Vec<String> {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .docs_for_collection(RUST)
                .iter()
                .map(|doc| doc.id.clone())
                .collect()
        })
    }

    fn editor_open(&self) -> bool {
        self.shell(|shell, _, _| shell.state.collection_editor.is_some())
    }
}

fn filter(key: &str, method: &str, value: Option<&str>) -> CollectionFilter {
    CollectionFilter {
        kind: "system".into(),
        key: key.into(),
        method: method.into(),
        value: value.map(Into::into),
    }
}

#[test]
fn collection_editor_opens_in_the_mode_of_each_entry_and_closes_only_on_cancel() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (1280, 800));
    let before = app.collection();
    // (open the editor, mode switch that is on)
    let entries: [(&dyn Fn(&Shell), &str); 2] = [
        (
            &|app| {
                app.press(&format!("desktop.sidebar.col.{RUST}"), MouseButton::Right);
                app.click("desktop.sidebar.tree_menu.edit_collection");
            },
            "desktop.collection_editor.mode.rules",
        ),
        (
            &|app| {
                app.shell(|shell, _, cx| {
                    shell
                        .state
                        .navigate_active_pane(DesktopRoute::Collection(RUST.into()));
                    cx.notify();
                });
                app.frame();
                app.click("desktop.explorer.collection.edit");
            },
            "desktop.collection_editor.mode.rules",
        ),
    ];
    for (index, (open, mode)) in entries.into_iter().enumerate() {
        open(&app);
        assert!(app.contains("desktop.collection_editor"), "entry {index}");
        assert!(
            app.shell(|_, window, _| window.frame_snapshot().elements[mode].focused),
            "entry {index}: {mode}"
        );
        app.click("desktop.collection_editor.mode.pages");
        app.click(&format!("desktop.collection_editor.doc.{}", "doc-board"));
        // As the persistent web modal, Escape and the backdrop keep the dialog and the draft.
        app.key("escape");
        // The dialog covers the middle of the backdrop.
        app.press_at(point(px(8.0), px(8.0)), MouseButton::Left);
        let draft = app.shell(|shell, _, _| {
            shell
                .state
                .collection_editor
                .as_ref()
                .map(|editor| editor.value.allow_list.clone())
        });
        assert_eq!(draft, Some(vec!["doc-board".to_owned()]), "entry {index}");
        app.click("desktop.collection_editor.cancel");
        assert!(!app.editor_open(), "entry {index}");
        assert_eq!(app.collection(), before, "entry {index}");
    }
}

#[test]
fn collection_editor_saves_docs_and_rules_that_survive_a_cold_reopen() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (1280, 800));
    assert_eq!(app.members(), ["doc-arch", "doc-sync"]);

    // `Docs` mode: add a document to the allow list.
    app.shell(|shell, _, cx| {
        assert!(shell.state.open_collection_editor(RUST, Some(false)));
        cx.notify();
    });
    app.frame();
    app.click("desktop.collection_editor.doc.doc-board");
    assert_eq!(
        app.text("desktop.collection_editor.selected").as_deref(),
        Some("1")
    );
    app.click("desktop.collection_editor.save");
    assert!(!app.editor_open());
    assert_eq!(app.collection().allow_list, ["doc-board"]);
    assert!(app.members().contains(&"doc-board".to_owned()));

    // `Rules` mode: replace the tag rule with `Tags` and `Doc mode` conditions.
    app.shell(|shell, _, cx| {
        assert!(shell.state.open_collection_editor(RUST, None));
        cx.notify();
    });
    app.frame();
    app.click("desktop.collection_editor.filter.remove.0");
    app.click("desktop.collection_editor.add_filter");
    app.click("desktop.collection_editor.menu.item.2");
    app.click("desktop.collection_editor.filter.method.0");
    // `contains one of`
    app.click("desktop.collection_editor.menu.item.1");
    app.click("desktop.collection_editor.filter.value.0");
    let tags = app.shell(|shell, _, _| shell.state.store.all_tags_with_counts());
    let design = tags
        .iter()
        .position(|(tag, _, _)| tag == "design")
        .expect("design tag");
    app.click(&format!("desktop.collection_editor.menu.item.{design}"));
    app.key("escape");
    assert!(app.editor_open(), "the first Escape closes the menu");
    app.click("desktop.collection_editor.add_filter");
    // `Doc mode` opens its value menu with `Page` and `Edgeless`.
    app.click("desktop.collection_editor.menu.item.6");
    app.click("desktop.collection_editor.menu.item.1");
    app.click("desktop.collection_editor.add_filter");
    // `Shared` opens its value menu with `True` and `False`.
    app.click("desktop.collection_editor.menu.item.1");
    app.click("desktop.collection_editor.menu.item.1");
    assert_eq!(
        app.text("desktop.collection_editor.count").as_deref(),
        Some("Selected 1, filtered 1")
    );
    app.click("desktop.collection_editor.save");
    let expected = WorkspaceCollection {
        id: RUST.into(),
        name: "Rust Native Core".into(),
        allow_list: vec!["doc-board".into()],
        filters: vec![
            filter("tags", "include-any-of", Some("design")),
            filter("docPrimaryMode", "is", Some("edgeless")),
            filter("shared", "is", Some("false")),
        ],
    };
    assert_eq!(app.collection(), expected);
    assert_eq!(app.members(), ["doc-board"]);
    app.shell(|shell, _, _| shell.save_local_workspaces());
    drop(app);

    let reopened = Shell::open(&storage, (1280, 800));
    assert_eq!(reopened.collection(), expected);
    assert_eq!(reopened.members(), ["doc-board"]);
}

#[test]
fn collection_editor_reset_restores_the_rules_and_a_narrow_window_contains_the_dialog() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (768, 600));
    app.shell(|shell, _, cx| {
        assert!(shell.state.open_collection_editor(RUST, Some(true)));
        cx.notify();
    });
    app.frame();
    let init = app.collection();
    app.click("desktop.collection_editor.filter.remove.0");
    assert_eq!(
        app.text("desktop.collection_editor.count").as_deref(),
        Some("Selected 0, filtered 0")
    );
    assert!(app.contains("desktop.collection_editor.preview.no_rules"));
    app.click("desktop.collection_editor.reset");
    assert_eq!(
        app.shell(|shell, _, _| shell.state.collection_editor.clone())
            .map(|editor| editor.value),
        Some(init)
    );
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        let card = elements["desktop.collection_editor"].bounds;
        assert!(card.x >= 0.0 && card.x + card.width <= 768.0);
        assert!(card.y >= 0.0 && card.y + card.height <= 600.0);
        for id in [
            "desktop.collection_editor.save",
            "desktop.collection_editor.cancel",
            "desktop.collection_editor.reset",
        ] {
            let button = elements[id].bounds;
            assert!(
                button.x >= card.x
                    && button.x + button.width <= card.x + card.width
                    && button.y + button.height <= card.y + card.height,
                "{id}: {button:?} in {card:?}"
            );
        }
    });
}

impl Shell {
    fn open_editor(&self, rules: Option<bool>) {
        self.shell(|shell, _, cx| {
            assert!(shell.state.open_collection_editor(RUST, rules));
            cx.notify();
        });
        self.frame();
    }

    fn bounds(&self, id: &str) -> ui::harness::SnapshotRect {
        self.shell(|_, window, _| window.frame_snapshot().elements[id].bounds)
    }

    fn menu_open(&self) -> bool {
        self.contains("desktop.collection_editor.menu")
    }
}

#[test]
fn collection_editor_reset_rebuilds_the_condition_fields_that_the_preview_and_save_read() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (1280, 800));
    app.open_editor(Some(true));
    let offline = vec![filter("title", "match", Some("Offline"))];
    app.shell(|shell, _, cx| {
        let editor = shell.state.collection_editor.as_mut().expect("editor");
        editor.init.filters = offline.clone();
        editor.value.filters = offline.clone();
        cx.notify();
    });
    app.frame();
    let field = "desktop.collection_editor.filter.text.0";
    let preview = |app: &Shell| {
        app.shell(|shell, _, _| {
            let state = &shell.state;
            let editor = state.collection_editor.as_ref().expect("editor");
            state.store.filtered_doc_ids(&editor.value)
        })
    };
    assert_eq!(app.text(field).as_deref(), Some("Offline"));
    assert_eq!(preview(&app), ["doc-sync"]);

    app.click(field);
    app.key("ctrl-a");
    for key in ["a", "r", "c", "h", "i", "t", "e", "c", "t", "u", "r", "e"] {
        app.key(key);
    }
    assert_eq!(app.text(field).as_deref(), Some("architecture"));
    assert_eq!(preview(&app), ["doc-arch"]);

    app.click("desktop.collection_editor.reset");
    // The field, the preview, and the saved rules show the same value.
    assert_eq!(app.text(field).as_deref(), Some("Offline"));
    assert_eq!(preview(&app), ["doc-sync"]);
    assert_eq!(
        app.text("desktop.collection_editor.count").as_deref(),
        Some("Selected 0, filtered 1")
    );
    app.click("desktop.collection_editor.save");
    assert!(!app.editor_open());
    assert_eq!(app.collection().filters, offline);
}

#[test]
fn collection_editor_tag_menu_scrolls_by_wheel_and_keys_in_a_short_window() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (768, 600));
    let tags = app.shell(|shell, _, _| {
        let store = &mut shell.state.store;
        let mut next = 0;
        while store.all_tags_with_counts().len() < 29 {
            next += 1;
            assert!(store.create_tag(&format!("label {next:02}")));
        }
        store.all_tags_with_counts()
    });
    assert_eq!(tags.len(), 29);
    app.open_editor(Some(true));
    app.click("desktop.collection_editor.filter.remove.0");
    app.click("desktop.collection_editor.add_filter");
    // `Tags`, then `contains all`, then the tag menu.
    app.click("desktop.collection_editor.menu.item.2");
    app.click("desktop.collection_editor.filter.method.0");
    app.click("desktop.collection_editor.menu.item.0");
    app.click("desktop.collection_editor.filter.value.0");
    let last = "desktop.collection_editor.menu.item.28";
    let rows = app.bounds("desktop.collection_editor.menu.rows");
    let menu = app.bounds("desktop.collection_editor.menu");
    assert!(menu.y >= 0.0 && menu.y + menu.height <= 600.0, "{menu:?}");
    assert!(
        app.bounds(last).y >= rows.y + rows.height,
        "the last tag starts hidden"
    );

    // The wheel scrolls the last tag into the rows.
    app.window
        .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
            position: point(px(rows.x + 20.0), px(rows.y + 20.0)),
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-800.0))),
            ..Default::default()
        }));
    app.frame();
    let shown = app.bounds(last);
    assert!(
        shown.y >= rows.y && shown.y + shown.height <= rows.y + rows.height,
        "{shown:?} in {rows:?}"
    );
    app.click(last);
    let value = |app: &Shell| {
        app.shell(|shell, _, _| {
            shell
                .state
                .collection_editor
                .as_ref()
                .expect("editor")
                .value
                .filters[0]
                .value
                .clone()
        })
    };
    assert_eq!(value(&app), Some(tags[28].0.clone()));

    // Up before any row reaches the last row, and Enter toggles it like a click.
    app.key("escape");
    assert!(!app.menu_open() && app.editor_open());
    app.click("desktop.collection_editor.filter.value.0");
    app.key("up");
    let shown = app.bounds(last);
    let rows = app.bounds("desktop.collection_editor.menu.rows");
    assert!(
        shown.y >= rows.y && shown.y + shown.height <= rows.y + rows.height && shown.y < 600.0,
        "{shown:?} in {rows:?}"
    );
    app.key("enter");
    assert_eq!(value(&app), Some(String::new()));
    assert!(app.menu_open(), "the tag menu stays open");
}

#[test]
fn collection_editor_add_filter_menu_takes_arrow_keys_enter_and_escape() {
    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (1280, 800));
    app.open_editor(Some(true));
    let count = |app: &Shell| {
        app.shell(|shell, _, _| {
            shell
                .state
                .collection_editor
                .as_ref()
                .expect("editor")
                .value
                .filters
                .len()
        })
    };
    let before = count(&app);
    app.click("desktop.collection_editor.add_filter");
    app.key("escape");
    assert!(!app.menu_open() && app.editor_open());
    assert_eq!(count(&app), before);

    // `Favourited`, `Shared`, then `Tags`: `is not empty` has no value menu.
    app.click("desktop.collection_editor.add_filter");
    app.key("down");
    app.key("down");
    app.key("down");
    app.key("enter");
    assert!(!app.menu_open());
    assert_eq!(count(&app), before + 1);
    assert_eq!(
        app.shell(|shell, _, _| shell.state.collection_editor.clone())
            .map(|editor| editor.value.filters[before].clone()),
        Some(filter("tags", "is-not-empty", None))
    );
}

#[test]
fn collection_date_filters_read_document_times_in_the_local_zone() {
    use affine_client::domain::LocalCalendar;

    use super::LocalZone;

    let storage = Rc::new(LocalUpdates::default());
    let app = Shell::open(&storage, (1280, 800));
    // (zone, 23:30 and 00:30 local time on 2026-12-03 and 2026-12-04)
    for (tz, before, after) in [
        ("Asia/Tokyo", 1_796_308_200_000, 1_796_311_800_000),
        ("America/Los_Angeles", 1_796_369_400_000, 1_796_373_000_000),
    ] {
        for (updated, method, value, expected) in [
            (after, "after", "2026-12-04", true),
            (before, "after", "2026-12-04", false),
            (before, "before", "2026-12-03", true),
            (after, "before", "2026-12-03", false),
            (after, "between", "2026-12-04,2026-12-04", true),
            (before, "between", "2026-12-04,2026-12-04", false),
        ] {
            let matched = app.shell(|shell, _, _| {
                let store = &mut shell.state.store;
                let zone = LocalZone::from_tz(Some(tz));
                store.set_calendar(
                    "2026-12-04",
                    LocalCalendar::new(move |ms| zone.offset_minutes(ms)),
                );
                store
                    .docs
                    .get_mut("doc-sync")
                    .expect("doc")
                    .meta
                    .updated_at_ms = updated;
                store.touch_meta();
                let record = WorkspaceCollection {
                    filters: vec![filter("updatedAt", method, Some(value))],
                    ..store.collection_record(RUST).expect("collection")
                };
                store
                    .filtered_doc_ids(&record)
                    .contains(&"doc-sync".to_owned())
            });
            assert_eq!(matched, expected, "{tz} {updated} {method} {value}");
        }
    }
}

#[test]
fn collection_editor_lists_build_again_only_when_a_revision_that_they_read_changes() {
    use affine_client::WorkspaceSession;
    use affine_store::directory::DocMode;

    use super::EditorView;
    use crate::doc_store::DesktopDocStore;

    let mut store = DesktopDocStore::seed_showcase("2026-12-03");
    let now = 1_900_000_000_000;
    let memo = store.create_doc("Cache memo", DocMode::Page, None, now);
    let state = store
        .create_custom_property(&memo, "Review state", "text")
        .expect("property");
    // A saved collection that filters by the property keeps the property tables current.
    assert!(store.create_collection("Review"));
    let mut record = store
        .collections
        .iter()
        .find(|collection| collection.name == "Review")
        .and_then(|collection| store.collection_record(&collection.id))
        .expect("collection");
    record.filters = vec![CollectionFilter {
        kind: "property".into(),
        key: state.clone(),
        method: "is".into(),
        value: Some("ready".into()),
    }];
    assert!(store.update_collection(record.clone()));

    let mut view = EditorView::default();
    let mut today = "2026-12-03".to_owned();
    let mut search = String::new();
    type Edit = fn(&mut DesktopDocStore, &mut WorkspaceCollection, &mut String, &mut String);
    // (step, edit, list builds, the filters match the memo)
    let steps: [(&str, Edit, u64, bool); 7] = [
        ("first frame", |_, _, _, _| {}, 2, false),
        ("warm frame", |_, _, _, _| {}, 0, false),
        (
            "draft filter",
            |_, record, _, _| record.filters.push(filter("title", "match", Some("Cache"))),
            1,
            false,
        ),
        (
            "search",
            |_, _, _, search| *search = "cache".into(),
            1,
            false,
        ),
        (
            "rename",
            |store, _, _, _| {
                let memo = store.visible_docs()[0].id.clone();
                assert!(store.rename_doc(&memo, "Cache memo 2", 1_900_000_000_001));
            },
            2,
            false,
        ),
        (
            "table write without a store command",
            |store, record, _, _| {
                let memo = store.visible_docs()[0].id.clone();
                let written = WorkspaceSession::set_custom_property_value_in(
                    store.directory.db_mut(),
                    &memo,
                    &record.filters[0].key,
                    "ready",
                )
                .expect("write");
                assert!(written.is_some());
            },
            2,
            true,
        ),
        (
            "local date",
            |_, _, today, _| *today = "2026-12-04".into(),
            1,
            true,
        ),
    ];
    for (step, edit, builds, matched) in steps {
        edit(&mut store, &mut record, &mut today, &mut search);
        let before = view.builds;
        let filtered = view.rules_match(&store, &record, &today);
        let pages = view.page_match(&store, &search);
        assert_eq!(view.builds - before, builds, "{step}");
        assert_eq!(filtered.contains(&memo), matched, "{step}");
        assert_eq!(
            &*filtered,
            store.filtered_doc_ids(&record).as_slice(),
            "{step}"
        );
        assert_eq!(
            &*pages,
            super::pages_mode::page_doc_ids(&store, &search).as_slice(),
            "{step}"
        );
    }
}

#[test]
fn draft_property_filter_reuses_five_frames_and_refreshes_after_a_table_write() {
    use affine_client::WorkspaceSession;
    use affine_store::directory::DocMode;

    use super::EditorView;
    use crate::doc_store::DesktopDocStore;

    let today = "2026-12-03";
    let mut store = DesktopDocStore::seed_showcase(today);
    let memo = store.create_doc("Cache memo", DocMode::Page, None, 1_900_000_000_000);
    let property = store
        .create_custom_property(&memo, "Review state", "text")
        .expect("property");
    let record = WorkspaceCollection {
        filters: vec![CollectionFilter {
            kind: "property".into(),
            key: property.clone(),
            method: "is".into(),
            value: Some("ready".into()),
        }],
        ..store.collection_record(RUST).expect("collection")
    };
    let mut view = EditorView::default();
    let first = view.rules_match(&store, &record, today);
    assert!(first.is_empty());
    for _ in 0..5 {
        assert!(Rc::ptr_eq(
            &first,
            &view.rules_match(&store, &record, today)
        ));
    }
    assert_eq!(view.builds, 1);

    WorkspaceSession::set_custom_property_value_in(
        store.directory.db_mut(),
        &memo,
        &property,
        "ready",
    )
    .expect("table update")
    .expect("changed value");
    assert_eq!(&*view.rules_match(&store, &record, today), &[memo]);
    assert_eq!(view.builds, 2);
}

#[test]
fn empty_preview_window_matches_variable_rows_at_the_boundary_and_end() {
    use ui_kit::VirtualList;

    use super::{ROW_HEIGHT, row_window, rules_mode::EMPTY_HEIGHT};

    for allowed in [0, 1, 1024] {
        let mut heights = vec![ROW_HEIGHT; allowed + 2];
        heights[0] = EMPTY_HEIGHT;
        let reference = VirtualList::variable(heights);
        let fixed = VirtualList::fixed(allowed + 1, ROW_HEIGHT);
        assert_eq!(
            reference.total_height(),
            EMPTY_HEIGHT + fixed.total_height()
        );
        for height in [0.0, 16.0, 200.0, 580.0] {
            let max_offset = (reference.total_height() - height).max(0.0);
            for offset in [0.0, 32.0, 551.5, 552.0, 552.5, max_offset] {
                let offset = offset.min(max_offset);
                let expected = reference.window(height, offset, 6.0 * ROW_HEIGHT);
                assert_eq!(
                    row_window(&fixed, EMPTY_HEIGHT, height, offset),
                    (expected.visible_range, expected.leading_spacer),
                    "allowed={allowed}, height={height}, offset={offset}"
                );
            }
        }
    }
}
