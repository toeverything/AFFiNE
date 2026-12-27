//! The `Add property` menu, the value fields, and the database backlinks of the page header
//! table against `WorkspacePropertiesTable` of JS `0.27.5`.

mod journal;
mod properties;

use std::collections::BTreeMap;

use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use serde_json::json;
use ui::{
    AppContext as _, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, PlatformInput, PlatformInputHandler, PlatformWindow,
    Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;
use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

use crate::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};

const TODAY: &str = "2026-12-07";
const DOC: &str = "doc-sync";
const TOGGLE: &str = "desktop.page_header.properties_toggle";
const MENU: &str = "desktop.page_header.create_property";
const ADD: &str = "desktop.page_header.properties.add";

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn open(setup: impl FnOnce(&mut DesktopAppState)) -> Self {
        Self::open_at_height(800, setup)
    }

    fn open_at_height(height: u32, setup: impl FnOnce(&mut DesktopAppState)) -> Self {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        setup(&mut state);
        state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
        let platform = HeadlessPlatform::new(1280, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let shell = Self {
            app,
            handle,
            window,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        // The second frame lays the page out with the slot heights that the first one measured.
        self.window.request_frame();
        self.window.request_frame();
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn bounds(&self, id: &str) -> Option<ui::SnapshotRect> {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .map(|element| element.bounds)
        })
    }

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .and_then(|element| element.text.clone())
        })
    }

    /// The IDs under `prefix.` that the frame shows, from top to bottom.
    fn children(&self, prefix: &str) -> Vec<String> {
        let mut found: Vec<(f32, String)> = self.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .values()
                .filter_map(|element| {
                    let rest = element.local_id().strip_prefix(prefix)?.strip_prefix('.')?;
                    (!rest.contains('.')).then(|| (element.bounds.y, rest.to_owned()))
                })
                .collect()
        });
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, id)| id).collect()
    }

    fn click(&self, id: &str) {
        let b = self.bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        self.window
            .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        self.frame();
    }

    fn click_xy(&self, x: f32, y: f32) {
        self.window.simulate_click(point(px(x), px(y)));
        self.frame();
    }

    fn drag_move_xy(&self, from: (f32, f32), to: (f32, f32), steps: usize) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
                button: ui::MouseButton::Left,
                position: point(px(from.0), px(from.1)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        let steps = steps.max(2);
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let x = from.0 + (to.0 - from.0) * t;
            let y = from.1 + (to.1 - from.1) * t;
            self.move_drag_xy(x, y);
        }
    }

    fn move_drag_xy(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: Some(ui::MouseButton::Left),
                modifiers: ui::Modifiers::default(),
            }));
        self.frame();
    }

    fn mouse_up_xy(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
                button: ui::MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        self.frame();
    }

    fn drag_row(&self, source_id: &str, target_id: &str, bottom_half: bool) {
        let src = self
            .bounds(&format!("desktop.page_header.prop.{source_id}"))
            .unwrap_or_else(|| panic!("missing source row {source_id}"));
        let dst = self
            .bounds(&format!("desktop.page_header.prop.{target_id}"))
            .unwrap_or_else(|| panic!("missing target row {target_id}"));
        let from = (src.x + 24.0, src.y + src.height / 2.0);
        let to_y = if bottom_half {
            dst.y + dst.height * 0.75
        } else {
            dst.y + dst.height * 0.25
        };
        let to = (dst.x + 24.0, to_y);
        self.drag_move_xy(from, to, 6);
        self.mouse_up_xy(to.0, to.1);
    }

    fn scroll(&self, x: f32, y: f32, dy: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(x), px(y)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.window
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key).expect("key"),
                is_held: false,
                prefer_character_input: false,
            }));
        self.frame();
    }

    fn type_text(&self, text: &str) {
        let mut window = self.window.clone();
        let mut handler: PlatformInputHandler =
            window.take_input_handler().expect("focused text input");
        handler.replace_text_in_range(None, text);
        window.set_input_handler(handler);
        self.frame();
    }

    fn selected_text(&self) -> String {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text input");
        let selection = handler.selected_text_range(false).expect("selection");
        let text = handler
            .text_for_range(selection.range, &mut None)
            .expect("text");
        window.set_input_handler(handler);
        text
    }

    /// Open the table with every property shown.
    fn open_table(&self) {
        self.click(TOGGLE);
        if self.bounds(ADD).is_none() {
            self.click("desktop.page_header.properties.more");
        }
    }

    fn value(&self, id: &str) -> String {
        self.update(|shell, _, _| {
            shell
                .state
                .store
                .custom_property_rows(DOC)
                .into_iter()
                .find(|(row, _)| row.id == id)
                .map(|(_, value)| value)
                .unwrap_or_default()
        })
    }
}

#[test]
fn add_property_menu_orders_types_and_opens_the_new_property_editor() {
    let shell = Shell::open(|_| {});
    shell.open_table();
    shell.click(ADD);
    assert!(shell.bounds(MENU).is_some(), "the menu opens");
    assert_eq!(
        shell.text(&format!("{MENU}.header")).as_deref(),
        Some("TYPE")
    );
    assert_eq!(
        shell.children(MENU),
        [
            "header",
            "tags",
            "text",
            "number",
            "checkbox",
            "date",
            "createdBy",
            "updatedBy",
            "updatedAt",
            "createdAt",
            "docPrimaryMode",
            "journal",
            "edgelessTheme",
            "pageWidth",
            "template",
        ]
    );
    // The workspace has its tags property, so `Tags` reads `Added` and takes no click.
    shell.click(&format!("{MENU}.tags"));
    assert!(shell.bounds(MENU).is_some());

    let before = shell.update(|shell, _, _| shell.state.store.workspace_custom_properties());
    shell.click(&format!("{MENU}.number"));
    assert!(shell.bounds(MENU).is_none());
    let after = shell.update(|shell, _, _| shell.state.store.workspace_custom_properties());
    let added: Vec<_> = after
        .iter()
        .filter(|row| before.iter().all(|old| old.id != row.id))
        .collect();
    assert_eq!(added.len(), 1);
    assert_eq!(
        (added[0].property_type.as_str(), added[0].name.as_deref()),
        ("number", Some("Number"))
    );
    let last = before.iter().filter_map(|row| row.index.as_deref()).max();
    assert!(added[0].index.as_deref() > last, "added after the others");
    assert!(
        shell
            .bounds(&format!("desktop.page_header.prop.{}", added[0].id))
            .is_some()
    );

    let id = &added[0].id;
    let name = format!("desktop.page_header.custom.{id}.edit.name");
    assert!(
        shell.bounds(&name).is_some(),
        "new property opens its editor"
    );
    shell.click(&name);
    shell.key("ctrl-a");
    shell.type_text("Estimate");
    shell.key("enter");
    assert_eq!(
        shell.update(|shell, _, _| shell
            .state
            .store
            .workspace_custom_properties()
            .into_iter()
            .find(|row| row.id == *id)
            .and_then(|row| row.name)),
        Some("Estimate".into()),
    );
    shell.key("escape");

    // Escape closes the menu without a change.
    shell.click(ADD);
    shell.key("escape");
    assert!(shell.bounds(MENU).is_none());
    let unchanged = shell.update(|shell, _, _| shell.state.store.workspace_custom_properties());
    assert_eq!(unchanged.len(), after.len());
}

#[test]
fn add_property_menu_scrolls_to_template_in_a_short_window() {
    let shell = Shell::open_at_height(400, |_| {});
    shell.update(|shell, _, cx| {
        let pane = shell.state.split.active();
        shell.set_properties_table(
            pane.id,
            pane.active_tab().id,
            DOC,
            Some(super::PropertiesTableState {
                section_collapsed: false,
                show_hidden: true,
            }),
        );
        cx.notify();
    });
    shell.frame();
    for _ in 0..8 {
        if shell
            .bounds(ADD)
            .is_some_and(|bounds| bounds.y + bounds.height <= 400.0)
        {
            break;
        }
        shell.scroll(760.0, 350.0, -82.0);
    }
    shell.click(ADD);
    let panel = shell.bounds(MENU).expect("property types");
    assert!(panel.y >= 8.0 && panel.y + panel.height <= 392.0);
    shell.scroll(
        panel.x + panel.width / 2.0,
        panel.y + panel.height / 2.0,
        -560.0,
    );
    let template = format!("{MENU}.template");
    let row = shell.bounds(&template).expect("template after scrolling");
    assert!(
        row.y + row.height <= panel.y + panel.height,
        "template={row:?}, viewport={panel:?}"
    );
    shell.click(&template);
    assert!(shell.bounds(MENU).is_none());
    assert!(shell.update(|shell, _, _| {
        shell
            .state
            .store
            .workspace_custom_properties()
            .iter()
            .any(|row| row.property_type == "template")
    }));
}

#[test]
fn blurring_a_page_header_input_after_a_workspace_switch_cannot_write_to_the_new_workspace() {
    use crate::doc_store::WorkspaceBucket;
    use affine_store::workspace_db::WorkspaceDbTableName;

    let mut other_index = 0;
    let mut id = String::new();
    let shell = Shell::open(|state| {
        let store = &mut state.store;
        id = store
            .create_custom_property(DOC, "Notes", "text")
            .expect("property");
        let definition = store
            .workspace_custom_properties()
            .into_iter()
            .find(|row| row.id == id)
            .expect("definition");
        other_index = store.append_local_workspace("Other".into());
        let mut bucket = WorkspaceBucket::empty_for_workspace(&store.workspaces[other_index].id)
            .expect("second workspace");
        let mut showcase = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        bucket.docs.insert(
            DOC.to_owned(),
            showcase.store.docs.remove(DOC).expect("same id"),
        );
        bucket
            .directory
            .db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocCustomPropertyInfo, &definition)
            .expect("same property id in the other workspace");
        store.workspace_buckets.insert(other_index, bucket);
        let original = store.active_workspace_idx;
        store.switch_workspace(other_index);
        assert!(store.set_custom_property_value(DOC, &id, "Other value"));
        store.switch_workspace(original);
    });
    shell.open_table();
    shell.click(&format!("desktop.page_header.prop.{id}.input"));
    shell.type_text("Draft from the first workspace");
    shell.update(|shell, window, cx| {
        // Keep the outgoing pane and input alive until blur. The incoming workspace has
        // the same document and property IDs, but the draft belongs to the old workspace.
        shell.state.store.switch_workspace(other_index);
        assert!(!shell.is_pane_readonly(
            shell.state.split.active().id,
            shell.state.split.active().active_tab().id,
            DOC
        ));
        window.blur(cx);
    });
    shell.frame();
    assert_eq!(shell.value(&id), "Other value");
}

#[test]
fn text_number_and_date_values_write_on_commit_and_lock_with_the_page() {
    let mut ids = Vec::new();
    let shell = Shell::open(|state| {
        for (name, kind) in [("Notes", "text"), ("Points", "number"), ("Due", "date")] {
            ids.push(
                state
                    .store
                    .create_custom_property(DOC, name, kind)
                    .expect("property"),
            );
        }
    });
    shell.open_table();
    for (id, typed, commit) in [(&ids[0], "Ship it", "escape"), (&ids[1], "42", "enter")] {
        let field = format!("desktop.page_header.prop.{id}.input");
        assert!(shell.bounds(&field).is_some(), "{field}");
        shell.click(&field);
        shell.type_text(typed);
        assert_eq!(shell.value(id), "", "{field}: no write before the commit");
        shell.key(commit);
        assert_eq!(shell.value(id), typed, "{field}");
    }
    let date = format!("desktop.page_header.custom.{}.date", ids[2]);
    shell.click(&date);
    assert_eq!(shell.value(&ids[2]), "");
    shell.click("desktop.page_header.custom.date.24");
    assert_eq!(shell.value(&ids[2]), "2026-12-24");
    assert_eq!(
        shell.text(&date),
        crate::locale_format::calendar_date(ui_i18n::Locale::En, "2026-12-24"),
    );

    // A locked page shows the values without fields.
    shell.update(|shell, _, cx| {
        let pane = shell.state.split.active();
        let (pane, tab) = (pane.id, pane.active_tab().id);
        shell.toggle_pane_lock(pane, tab, DOC);
        cx.notify();
    });
    shell.frame();
    assert!(shell.bounds(&date).is_none(), "{date}");
    for id in &ids {
        let field = format!("desktop.page_header.prop.{id}.input");
        assert!(shell.bounds(&field).is_none(), "{field}");
        assert!(
            shell
                .bounds(&format!("desktop.page_header.prop.{id}.value"))
                .is_some()
        );
    }
}

/// Add a database to `doc` with one row that links to `target`.
fn add_linked_database(state: &mut DesktopAppState, doc: &str, target: &str) {
    let store = &mut state.store;
    let entry = store.docs.get_mut(doc).expect("database document");
    let note = entry.note_id.clone();
    let mut reference = AHashMap::default();
    reference.insert("type".to_owned(), Any::String("LinkedPage".into()));
    reference.insert("pageId".to_owned(), Any::String(target.into()));
    let format = BTreeMap::from([("reference".to_owned(), Any::Object(Box::new(reference)))]);
    let column = |id: &str, kind: &str, name: &str| DatabaseColumnSpec {
        id: id.into(),
        column_type: kind.into(),
        name: name.into(),
        data: json!({}),
    };
    entry
        .try_session_mut()
        .unwrap()
        .structural_edit(100, move |page| {
            page.add_block(
                "db-header",
                BlockSpec::Database(DatabaseSpec {
                    title: "Roadmap".into(),
                    columns: vec![
                        column("col-title", "title", "Title"),
                        column("col-notes", "rich-text", "Notes"),
                        column("col-progress", "progress", "Progress"),
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "view-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({"columns": []}),
                    }],
                    cells: BTreeMap::new(),
                }),
                Some(&note),
                None,
                101,
            )?;
            page.add_block(
                "row-header",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("db-header"),
                None,
                102,
            )?;
            page.inner_mut().text_apply_delta(
                &TypeTarget::Path(TypePath::root("blocks").key("row-header").key("prop:text")),
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(format),
                }],
            )?;
            Ok(())
        })
        .expect("database edit");
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .expect("snapshot");
        entry.set_snapshot(snap);
    }
    entry.revision = entry.try_session_mut().unwrap().revision();
    store.index_doc_links(doc);
}

#[test]
fn database_backlink_info_follows_the_table_only_for_a_linked_document() {
    for (linked, language, label) in [
        (false, "en", ""),
        (true, "en", "Roadmap Properties"),
        (true, "zh-Hans", "Roadmap 属性"),
    ] {
        let shell = Shell::open(|state| {
            state.display_language = language.into();
            if linked {
                add_linked_database(state, "doc-arch", DOC);
            }
        });
        shell.open_table();
        let sections = shell.children("desktop.page_header.database");
        if !linked {
            assert!(sections.is_empty(), "{sections:?}");
            continue;
        }
        assert_eq!(sections.len(), 1, "{sections:?}");
        let header = format!("desktop.page_header.database.{}", sections[0]);
        assert_eq!(shell.text(&header).as_deref(), Some(label));
        let add = shell
            .bounds("desktop.page_header.properties.add")
            .expect("add");
        let section = shell.bounds(&header).expect("section");
        assert!(
            section.y > add.y + add.height,
            "the section follows the table"
        );
        // The section opens its cells as the properties sidebar does.
        let cell = format!("{header}.cell.col-notes");
        assert!(shell.bounds(&cell).is_none());
        shell.click(&header);
        assert!(shell.bounds(&cell).is_some(), "{cell}");
    }
}

#[test]
fn page_header_backlink_refreshes_when_the_source_cell_changes() {
    let shell = Shell::open(|state| add_linked_database(state, "doc-arch", DOC));
    shell.open_table();
    let sections = shell.children("desktop.page_header.database");
    assert_eq!(sections.len(), 1);
    let section = format!("desktop.page_header.database.{}", sections[0]);
    shell.click(&section);
    let progress = format!("{section}.cell.col-progress.progress");
    assert_eq!(shell.text(&progress).as_deref(), Some("0%"));

    shell.update(|shell, _, cx| {
        use crate::doc_store::DatabaseCellEdit;

        let store = &mut shell.state.store;
        let row = store.database_backlinks(DOC).remove(0).row;
        let revision = store.docs["doc-arch"].revision;
        assert!(store.edit_database_backlink_cell(
            &row,
            "col-progress",
            DatabaseCellEdit::Value(DatabaseCellSpec::Integer(73)),
            200,
        ));
        assert_ne!(store.docs["doc-arch"].revision, revision);
        cx.notify();
    });
    shell.frame();
    assert_eq!(shell.text(&progress).as_deref(), Some("73%"));
}
