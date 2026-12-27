use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{PlatformWindow, point, px};
use ui_tokens::ThemeMode;

use super::{MODAL_ID, Page, settings_cloud_ui_tests::open_cloud_properties, tests::Session};

const ADD: &str = "desktop.settings.properties.add";
const CREATE_MENU: &str = "desktop.settings.properties.menu.create";
const CREATE_TEXT: &str = "desktop.settings.properties.create.text";
const CREATE_TAGS: &str = "desktop.settings.properties.create.tags";
const EDIT_MENU: &str = "desktop.settings.properties.menu.edit";
const EDIT_NAME: &str = "desktop.settings.properties.menu.name";
const DELETE_ITEM: &str = "desktop.settings.properties.menu.delete";
const DELETE_DIALOG: &str = "desktop.settings.properties.delete";
const DELETE_CONFIRM: &str = "desktop.settings.properties.delete.confirm";
const TAGS_MORE: &str = "desktop.settings.properties.item.tags.more";

fn open_properties() -> Session {
    let app = Session::new(1280, 800, ThemeMode::Light);
    app.click(Page::Properties.id());
    app
}

fn has(app: &Session, id: &str) -> bool {
    app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
}

fn definitions(app: &Session) -> Vec<DocCustomPropertyInfoRow> {
    app.shell(|view, _, _| view.state.store.workspace_property_definitions())
}

fn definition(app: &Session, id: &str) -> DocCustomPropertyInfoRow {
    definitions(app)
        .into_iter()
        .find(|row| row.id == id)
        .expect("stored property")
}

fn create_property(app: &Session, kind: &str, name: &str) -> String {
    let before = definitions(app);
    app.click(ADD);
    app.click(&format!("desktop.settings.properties.create.{kind}"));
    let row = definitions(app)
        .into_iter()
        .find(|row| {
            row.is_deleted != Some(true)
                && before
                    .iter()
                    .all(|old| old.id != row.id || old.is_deleted == Some(true))
        })
        .expect("new property");
    assert_eq!(row.property_type, kind);
    assert_eq!(row.name.as_deref(), Some(name));
    assert!(!has(app, CREATE_MENU));
    row.id
}

fn replace_name(app: &Session, current: &str, name: &str) {
    app.click(EDIT_NAME);
    let mut window = app.window.clone();
    let mut input = window.take_input_handler().expect("focused name field");
    assert_eq!(
        input.text_for_range(0..usize::MAX, &mut None).as_deref(),
        Some(current),
    );
    input.replace_text_in_range(Some(0..current.encode_utf16().count()), name);
    window.set_input_handler(input);
    app.run_until_parked();
}

#[test]
fn creates_supported_property_types_and_disables_added_tags() {
    let app = open_properties();
    let before = definitions(&app);
    app.click(ADD);
    app.shell(|_, window, _| {
        let tag = &window.frame_snapshot().elements[CREATE_TAGS];
        assert_eq!(tag.text.as_deref(), Some("Tags Added"));
        assert!(!tag.interactive);
    });
    app.click(CREATE_TAGS);
    assert_eq!(definitions(&app), before);
    assert!(has(&app, CREATE_MENU));
    app.click(CREATE_TEXT);
    assert!(
        definitions(&app)
            .iter()
            .any(|row| { row.name.as_deref() == Some("Text") && row.property_type == "text" })
    );
    let second = create_property(&app, "text", "Text 2");
    let third = create_property(&app, "text", "Text 3");
    assert_ne!(second, third);
    for (kind, name) in [
        ("number", "Number"),
        ("checkbox", "Checkbox"),
        ("date", "Date"),
    ] {
        create_property(&app, kind, name);
    }
    assert_eq!(definitions(&app).len(), before.len() + 6);
}

#[test]
fn property_menus_close_when_scrolled_out_and_reopen_only_on_click() {
    let app = open_properties();
    app.shell(|view, _, cx| {
        for index in 0..30 {
            assert!(
                view.state
                    .store
                    .create_workspace_custom_property(&format!("Property {index}"), "text")
                    .is_some()
            );
        }
        cx.notify();
    });
    app.window.request_frame();

    const SCROLL_PANE: &str = "desktop.settings.scroll";
    let scroll_pane = app.bounds(SCROLL_PANE);
    let scroll = |dy, menu| {
        let position = point(scroll_pane.left() + px(5.0), scroll_pane.center().y);
        if has(&app, menu) {
            assert!(!app.bounds(menu).contains(&position));
        }
        app.window
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        app.run_until_parked();
    };
    for (trigger, menu) in [(ADD, CREATE_MENU), (TAGS_MORE, EDIT_MENU)] {
        app.click(trigger);
        assert!(has(&app, menu), "{trigger} should open its menu");
        scroll(-1800.0, menu);
        assert!(
            !has(&app, trigger) || app.bounds(trigger).bottom() <= scroll_pane.top(),
            "{trigger} should be above the viewport"
        );
        assert!(
            !has(&app, menu),
            "{menu} should close when the trigger scrolls out"
        );
        scroll(1800.0, menu);
        assert!(!has(&app, menu), "{menu} should stay closed");
        app.click(trigger);
        assert!(has(&app, menu), "{trigger} should reopen its menu");
        assert!(app.press_key("escape"));
    }
}

#[test]
fn renames_from_the_row_menu_and_discards_the_focused_input_on_escape() {
    let app = open_properties();
    let id = create_property(&app, "text", "Text");
    let row = format!("desktop.settings.properties.item.{id}");
    let more = format!("{row}.more");

    app.click(&row);
    replace_name(&app, "Text", "Submitted");
    assert!(app.press_key("enter"));
    assert_eq!(definition(&app, &id).name.as_deref(), Some("Submitted"));

    replace_name(&app, "Submitted", "Canceled");
    assert!(app.press_key("escape"));
    assert_eq!(definition(&app, &id).name.as_deref(), Some("Submitted"));
    assert!(has(&app, MODAL_ID));
    assert!(!has(&app, EDIT_MENU));

    app.click(&more);
    replace_name(&app, "Submitted", "");
    assert!(app.press_key("enter"));
    let left = app.bounds(&row);
    app.click_point(point(left.left() + px(12.0), left.center().y));
    assert!(!has(&app, EDIT_MENU));
    assert_eq!(definition(&app, &id).name.as_deref(), Some("Submitted"));

    app.click(&more);
    replace_name(&app, "Submitted", "Outside");
    app.click(Page::Properties.id());
    assert!(!has(&app, EDIT_MENU));
    assert_eq!(definition(&app, &id).name.as_deref(), Some("Outside"));

    app.click(&row);
    replace_name(&app, "Outside", "Switched row");
    let next = "desktop.settings.properties.item.pageWidth.more";
    let menu = app.bounds(EDIT_MENU);
    assert!(!menu.contains(&app.bounds(next).center()));
    app.click(next);
    assert!(has(&app, EDIT_MENU));
    assert_eq!(definition(&app, &id).name.as_deref(), Some("Switched row"));
}

#[test]
fn delete_confirmation_traps_tab_dismisses_on_escape_and_deletes_on_click() {
    let app = open_properties();
    let id = create_property(&app, "text", "Text");
    let more = format!("desktop.settings.properties.item.{id}.more");
    app.click(&more);
    app.click(DELETE_ITEM);
    for (key, focused) in [
        ("tab", "desktop.settings.properties.delete.close"),
        ("tab", "desktop.settings.properties.delete.cancel"),
        ("tab", DELETE_CONFIRM),
        ("shift-tab", "desktop.settings.properties.delete.cancel"),
    ] {
        assert!(app.press_key(key));
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key(DELETE_DIALOG));
            assert!(elements[focused].focused, "{focused} should have focus");
        });
    }

    assert!(app.press_key("escape"));
    assert!(has(&app, MODAL_ID));
    assert!(!has(&app, DELETE_DIALOG));
    assert_eq!(definition(&app, &id).is_deleted, Some(false));

    app.click(&more);
    app.click(DELETE_ITEM);
    app.click(DELETE_CONFIRM);
    assert!(!has(&app, DELETE_DIALOG));
    assert_eq!(definition(&app, &id).is_deleted, Some(true));
    assert!(!has(&app, &more));
}

#[test]
fn switching_workspaces_rejects_stale_create_and_delete_clicks_and_clears_the_overlays() {
    let app = open_properties();
    let (a, b) = app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        let a = store.active_workspace_idx;
        let b = store.append_local_workspace("Another workspace".to_owned());
        for (index, show) in [(a, "hide-when-empty"), (b, "always-hide")] {
            store.switch_workspace(index);
            assert!(store.edit_workspace_custom_property("tags", None, Some(show), false));
        }
        store.switch_workspace(a);
        cx.notify();
        (a, b)
    });
    app.window.request_frame();

    for (opener, overlay, action) in [
        (ADD, CREATE_MENU, CREATE_TEXT),
        (TAGS_MORE, DELETE_DIALOG, DELETE_CONFIRM),
    ] {
        for use_old_frame in [true, false] {
            app.click(opener);
            if overlay == DELETE_DIALOG {
                app.click(DELETE_ITEM);
            }
            let target = app.bounds(action).center();
            app.shell(|view, _, cx| {
                view.state.switch_workspace(b);
                assert!(!view.is_workspace_readonly());
                cx.notify();
            });
            if use_old_frame {
                assert!(has(&app, action));
                app.click_point(target);
            } else {
                app.window.request_frame();
            }
            assert!(!has(&app, overlay), "{overlay}, old click: {use_old_frame}");
            assert!(has(&app, MODAL_ID));
            assert_eq!(definitions(&app).len(), 1);
            let tags = definition(&app, "tags");
            assert_eq!(tags.show.as_deref(), Some("always-hide"));
            assert_ne!(tags.is_deleted, Some(true));

            app.shell(|view, _, cx| {
                view.state.switch_workspace(a);
                cx.notify();
            });
            app.window.request_frame();
            assert_eq!(definitions(&app).len(), 1);
            let tags = definition(&app, "tags");
            assert_eq!(tags.show.as_deref(), Some("hide-when-empty"));
            assert_ne!(tags.is_deleted, Some(true));
        }
    }
}

#[test]
fn property_delete_blocks_stale_clicks_and_moves_focus_when_the_workspace_becomes_readonly() {
    let app = open_cloud_properties();
    let id = app.shell(|view, _, cx| {
        let id = view
            .state
            .store
            .create_workspace_custom_property("Review", "text")
            .expect("writable workspace");
        cx.notify();
        id
    });
    app.window.request_frame();
    let more = format!("desktop.settings.properties.item.{id}.more");
    let cancel = "desktop.settings.properties.delete.cancel";
    let set_readonly = |read_only| {
        app.shell(|view, _, cx| {
            let (scope, remote_id, _, _) = view.active_cloud_workspace().expect("cloud workspace");
            let account = view.cloud.accounts.get_mut(&scope).expect("cloud account");
            let workspace = account.workspaces.iter_mut().find(|ws| ws.id == remote_id);
            workspace.expect("workspace in catalog").read_only = read_only;
            assert_eq!(view.is_workspace_readonly(), read_only);
            assert!(!view.state.store.is_readonly_sqlite());
            cx.notify();
        });
    };
    let before = definitions(&app);

    app.click(&more);
    app.click(DELETE_ITEM);
    let target = app.bounds(DELETE_CONFIRM).center();
    set_readonly(true);
    app.click_point(target);
    assert_eq!(definitions(&app), before);

    set_readonly(false);
    app.window.request_frame();
    app.click(&more);
    app.click(DELETE_ITEM);
    set_readonly(true);
    app.window.request_frame();
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements[cancel].focused);
        assert!(!elements[DELETE_CONFIRM].interactive);
    });
    app.click(DELETE_CONFIRM);
    assert_eq!(definitions(&app), before);
}

#[test]
fn workspace_properties_keep_journal_instances_independent_and_restore_tags() {
    let kinds = [
        "text",
        "number",
        "checkbox",
        "date",
        "createdBy",
        "updatedAt",
        "createdAt",
        "docPrimaryMode",
        "journal",
        "edgelessTheme",
        "pageWidth",
        "template",
    ];
    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let app = Session::new(1280, 800, theme);
        app.click(Page::Properties.id());
        let row = |id: &str| format!("desktop.settings.properties.item.{id}");
        let capture = |scene| {
            if let Some(dir) = std::env::var_os("AFFINE_DESKTOP_SETTINGS_EVIDENCE") {
                app.capture(&std::path::Path::new(&dir).join(format!("{scene}-{tag}.png")));
            }
        };

        app.click(ADD);
        app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            assert_eq!(
                frame.elements[CREATE_TAGS].text.as_deref(),
                Some("Tags Added")
            );
            assert!(!frame.elements[CREATE_TAGS].interactive);
            for kind in kinds {
                let item = &frame.elements[&format!("desktop.settings.properties.create.{kind}")];
                assert!(item.interactive, "{kind}");
                assert!(
                    !item
                        .text
                        .as_deref()
                        .is_some_and(|text| text.ends_with("Added")),
                    "{kind}"
                );
            }
        });
        capture("add-property");
        app.press_key("escape");
        let created = create_property(&app, "journal", "Journal");
        let journal = definition(&app, &created);
        let id = journal.id.as_str();
        assert_ne!(id, "journal");
        assert_eq!(journal.property_type, "journal");
        assert!(journal.index.as_deref().expect("new order") < "a0000001");
        assert!(app.bounds(&row(id)).origin.y < app.bounds(&row("tags")).origin.y);
        assert!(has(&app, &row("journal")));
        capture("journal-properties");

        app.shell(|view, _, cx| {
            assert!(view.state.store.edit_workspace_custom_property(
                "journal",
                None,
                Some("always-show"),
                false,
            ));
            view.state.close_modal();
            view.state
                .navigate_active_pane(crate::DesktopRoute::Doc("doc-sync".into()));
            view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.page_header.properties_toggle");
        let inspector = |id: &str| format!("desktop.inspector.builtin.{id}");
        let page = |id: &str| format!("desktop.page_header.prop.{id}");
        let locations: [fn(&str) -> String; 2] = [inspector, page];
        for location in locations {
            assert!(app.bounds(&location(id)).origin.y < app.bounds(&location("journal")).origin.y);
        }
        app.click(&format!("desktop.inspector.custom.{id}"));
        for key in ["journal", id] {
            assert!(has(&app, &format!("desktop.inspector.custom.{key}.date")));
        }
        capture("journal-sidebar");
        app.click("desktop.page_header.prop.journal.value");
        for key in ["journal", id] {
            assert!(!has(&app, &format!("desktop.inspector.custom.{key}.date")));
        }

        app.shell(|view, _, cx| {
            view.state.open_settings();
            cx.notify();
        });
        app.window.request_frame();
        app.click(Page::Properties.id());
        let more = format!("{}.more", row(id));
        app.click(&more);
        replace_name(&app, "Journal", "Work journal");
        assert!(app.press_key("enter"));
        assert_eq!(definition(&app, id).name.as_deref(), Some("Work journal"));
        assert_eq!(definition(&app, "journal").name, None);
        assert!(app.press_key("escape"));
        app.click(&more);
        app.click(DELETE_ITEM);
        app.click(DELETE_CONFIRM);
        assert_eq!(definition(&app, id).is_deleted, Some(true));
        assert_eq!(definition(&app, "journal").is_deleted, None);
        assert!(has(&app, &row("journal")));

        for kind in ["tags", "journal"] {
            app.shell(|view, _, cx| {
                assert!(
                    view.state
                        .store
                        .edit_workspace_custom_property(kind, None, None, true)
                );
                cx.notify();
            });
            app.window.request_frame();
            assert!(!has(&app, &row(kind)));
        }
        let fresh = create_property(&app, "journal", "Journal");
        assert_ne!(fresh, "journal");
        assert_ne!(fresh, id);
        assert_eq!(definition(&app, "journal").is_deleted, Some(true));
        assert_eq!(create_property(&app, "tags", "Tags"), "tags");
        let restored = definition(&app, "tags");
        assert_eq!(restored.is_deleted, Some(false));
        assert!(restored.index < definition(&app, &fresh).index);
        app.click(ADD);
        app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            assert_eq!(
                frame.elements[CREATE_TAGS].text.as_deref(),
                Some("Tags Added")
            );
            assert!(!frame.elements[CREATE_TAGS].interactive);
        });
    }
}

#[test]
fn author_rows_localize_and_filters_pick_named_members_only() {
    const DOC: &str = "doc-sync";
    const AUTHOR: &str = "opaque-member-187";
    let app = open_properties();
    let id = create_property(&app, "createdBy", "Created by");
    app.click(&format!("desktop.settings.properties.item.{id}.more"));
    replace_name(&app, "Created by", "Document author");
    assert!(app.press_key("enter"));
    assert!(app.press_key("escape"));
    let header = format!("desktop.page_header.prop.{id}.value");
    let sidebar = format!("desktop.inspector.value.{id}");
    let text =
        |key: &str| app.shell(|_, window, _| window.frame_snapshot().elements[key].text.clone());
    let sync_view = |language: &str| {
        app.shell(|view, _, cx| {
            view.state.display_language = language.to_owned();
            view.state.close_modal();
            view.state
                .navigate_active_pane(crate::DesktopRoute::Doc(DOC.into()));
            view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
            cx.notify();
        });
        app.window.request_frame();
    };
    sync_view("en");
    app.click("desktop.page_header.properties_toggle");
    for (locale, expected) in [("en", "Local user"), ("zh-Hans", "本地用户")] {
        app.shell(|view, _, cx| {
            view.state.display_language = locale.to_owned();
            cx.notify();
        });
        app.window.request_frame();
        assert_eq!(text(&header).as_deref(), Some(expected));
        assert_eq!(text(&sidebar).as_deref(), Some(expected));
    }

    let option = |label: &str| {
        app.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .iter()
                .find(|(id, node)| {
                    ui::harness::local_id_of(id).starts_with("desktop.explorer.filters.menu.item.")
                        && node.text.as_deref() == Some(label)
                })
                .map(|(id, _)| id.clone())
        })
    };
    app.shell(|view, _, cx| {
        view.state.display_language = "en".into();
        cx.notify();
    });
    app.window.request_frame();
    app.click("desktop.sidebar.all_docs");
    app.click("desktop.explorer.pinned.add");
    app.click("desktop.explorer.pinned.filter");
    assert!(option("Created by").is_none());
    assert!(option("Document author").is_none());
    assert!(option("Template").is_some());
    assert!(option("Edgeless theme").is_some());
    app.press_key("escape");

    app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        store.workspaces[store.active_workspace_idx].kind = crate::WorkspaceKind::Cloud;
        store
            .directory
            .db_mut()
            .upsert_db_row(
                affine_store::workspace_db::WorkspaceDbTableName::DocProperties,
                &serde_json::json!({"id": DOC, "createdBy": AUTHOR}),
            )
            .expect("author metadata");
        store.touch_meta();
        cx.notify();
    });
    sync_view("en");
    if !has(&app, &header) {
        app.click("desktop.page_header.properties_toggle");
    }
    assert_eq!(text(&header).as_deref(), Some("No Record"));
    assert_eq!(text(&sidebar).as_deref(), Some("No Record"));
    app.shell(|view, _, cx| {
        assert!(
            view.state
                .store
                .set_member_labels([(AUTHOR.into(), "Lin Chen".into())])
        );
        cx.notify();
    });
    app.window.request_frame();
    assert_eq!(text(&header).as_deref(), Some("Lin Chen"));
    assert_eq!(text(&sidebar).as_deref(), Some("Lin Chen"));

    app.click("desktop.sidebar.all_docs");
    if has(&app, "desktop.explorer.pinned.add") && !has(&app, "desktop.explorer.pinned.filter") {
        app.click("desktop.explorer.pinned.add");
    }
    app.click("desktop.explorer.pinned.filter");
    app.click(&option("Document author").expect("creator property"));
    assert!(option(AUTHOR).is_none());
    app.click(&option("Lin Chen").expect("named member"));
    assert_eq!(
        text("desktop.explorer.filters.filter.value.0").as_deref(),
        Some("Lin Chen")
    );
    assert_eq!(
        text("desktop.explorer.filters.filter.method.0").as_deref(),
        Some("contains all")
    );
    app.shell(|view, _, cx| {
        assert!(view.state.store.clear_member_labels());
        cx.notify();
    });
    app.window.request_frame();
    assert_eq!(
        text("desktop.explorer.filters.filter.value.0").as_deref(),
        Some("No Record")
    );
}

#[test]
fn cloud_member_names_are_scoped_to_the_active_workspace() {
    let app = open_cloud_properties();
    app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        assert_eq!(store.active_workspace().kind, crate::WorkspaceKind::Cloud);
        assert_eq!(store.member_display_name("lin"), Some("Lin Chen"));
        let local = store
            .workspaces
            .iter()
            .position(|workspace| workspace.kind == crate::WorkspaceKind::Local)
            .expect("local workspace");
        store.switch_workspace(local);
        assert_eq!(store.member_display_name("lin"), None);
        cx.notify();
    });
}

#[test]
fn both_document_surfaces_persist_typed_theme_and_width_controls() {
    use crate::doc_store::PageWidth;
    const DOC: &str = "doc-sync";
    let app = open_properties();
    let theme = create_property(&app, "edgelessTheme", "Edgeless theme");
    let width = create_property(&app, "pageWidth", "Page width");
    app.shell(|view, _, cx| {
        view.state.close_modal();
        view.state
            .navigate_active_pane(crate::DesktopRoute::Doc(DOC.into()));
        view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
        cx.notify();
    });
    app.window.request_frame();
    app.click("desktop.page_header.properties_toggle");
    let header = |id, choice| format!("desktop.page_header.prop.{id}.{choice}");
    let sidebar = |id, choice| format!("desktop.inspector.custom.{id}.{choice}");
    let assert_values = |theme, width| {
        app.shell(|view, _, _| {
            let store = &view.state.store;
            assert_eq!(store.doc_edgeless_color_theme(DOC).as_deref(), Some(theme));
            assert_eq!(
                store.get_doc(DOC).expect("document").meta.page_width,
                Some(width)
            );
            let table = store
                .directory
                .db()
                .db_table(affine_store::workspace_db::WorkspaceDbTableName::DocProperties)
                .expect("document properties");
            let row = table.get_raw_row(DOC).expect("document row");
            assert_eq!(row["edgelessColorTheme"], theme);
            assert_eq!(row["pageWidth"], width.as_wire());
        })
    };
    app.click(&header(&theme, "dark"));
    app.click(&header(&width, "full"));
    assert_values("dark", PageWidth::Full);
    app.click(&sidebar(&theme, "light"));
    app.click(&sidebar(&width, "standard"));
    assert_values("light", PageWidth::Standard);
    app.click(&header(&theme, "system"));
    assert_values("system", PageWidth::Standard);
}
