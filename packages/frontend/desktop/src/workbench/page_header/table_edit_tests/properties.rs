use serde_json::json;

use super::{ADD, DOC, MENU, Shell, TOGGLE};

#[test]
fn last_editor_can_be_added_from_page_and_settings_and_tracks_document_metadata() {
    use affine_store::workspace_db::WorkspaceDbTableName;

    let shell = Shell::open(|_| {});
    shell.open_table();
    shell.click(ADD);
    assert_eq!(
        shell.text(&format!("{MENU}.updatedBy")).as_deref(),
        Some("Last edited by")
    );
    shell.click(&format!("{MENU}.updatedBy"));
    shell.key("escape");

    shell.update(|view, _, cx| {
        view.state.open_settings();
        cx.notify();
    });
    shell.frame();
    shell.click("desktop.settings.properties");
    shell.click("desktop.settings.properties.add");
    shell.click("desktop.settings.properties.create.updatedBy");
    let (id, second) = shell.update(|view, _, cx| {
        let rows = view.state.store.workspace_custom_properties();
        let added: Vec<_> = rows
            .iter()
            .filter(|row| row.property_type == "updatedBy")
            .collect();
        assert_eq!(added.len(), 2);
        assert_ne!(added[0].id, added[1].id);
        assert_eq!(added[0].name.as_deref(), Some("Last edited by 2"));
        assert_eq!(added[1].name.as_deref(), Some("Last edited by"));
        let second = added[0].id.clone();
        let id = added[1].id.clone();
        view.state.close_modal();
        view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
        cx.notify();
        (id, second)
    });
    shell.frame();
    if shell
        .bounds(&format!("desktop.page_header.prop.{id}"))
        .is_none()
    {
        shell.open_table();
    }
    let header = format!("desktop.page_header.prop.{id}.value");
    let sidebar = format!("desktop.inspector.value.{id}");
    let assert_values = |expected| {
        for field in [&header, &sidebar] {
            assert_eq!(shell.text(field).as_deref(), Some(expected), "{field}");
        }
    };
    assert_values("Local user");
    assert_eq!(
        shell
            .text(&format!("desktop.page_header.prop.{second}.value"))
            .as_deref(),
        Some("Local user")
    );

    let table = WorkspaceDbTableName::DocProperties;
    shell.update(|view, _, cx| {
        let store = &mut view.state.store;
        store.workspaces[store.active_workspace_idx].kind = crate::WorkspaceKind::Cloud;
        store
            .directory
            .db_mut()
            .upsert_db_row(table, &json!({"id": DOC, "createdBy": "u-author"}))
            .expect("document metadata");
        store.touch_meta();
        cx.notify();
    });
    shell.frame();
    assert_values("No Record");
    shell.update(|view, _, cx| {
        view.state
            .store
            .directory
            .db_mut()
            .patch_db_row_fields(table, DOC, &[("updatedBy", Some(json!("u-editor")))])
            .expect("synced editor");
        cx.notify();
    });
    shell.frame();
    assert_values("Unknown user");

    for name in ["Lin Wu", "Lin Chen"] {
        shell.update(|view, _, cx| {
            let store = &mut view.state.store;
            let workspace = store.active_workspace().id.clone();
            assert!(
                store.set_workspace_member_labels(&workspace, [("u-editor".into(), name.into())])
            );
            assert_eq!(store.doc_updated_by(DOC).as_deref(), Some("u-editor"));
            cx.notify();
        });
        shell.frame();
        assert_values(name);
    }

    shell.update(|view, _, cx| {
        // A synced field can change without a shell metadata revision.
        view.state
            .store
            .directory
            .db_mut()
            .patch_db_row_fields(table, DOC, &[("updatedBy", Some(json!("u-other")))])
            .expect("another synced editor");
        cx.notify();
    });
    shell.frame();
    assert_values("Unknown user");
    shell.click(&header);
    shell.click(&sidebar);
    assert!(
        shell
            .bounds(&format!("desktop.page_header.prop.{id}.input"))
            .is_none()
    );
    shell.update(|view, _, _| {
        assert!(
            !view
                .state
                .store
                .set_custom_property_value(DOC, &id, "u-editor")
        );
        assert_eq!(
            view.state.store.doc_updated_by(DOC).as_deref(),
            Some("u-other")
        );
    });
}

#[test]
fn new_template_opens_its_editor_and_can_be_renamed_from_both_property_tables() {
    let shell = Shell::open(|_| {});
    shell.open_table();
    shell.click(ADD);
    shell.click(&format!("{MENU}.template"));
    let id = shell.update(|view, _, _| {
        view.state
            .store
            .workspace_custom_properties()
            .into_iter()
            .find(|row| row.property_type == "template")
            .expect("new template property")
            .id
    });
    let header_name = format!("desktop.page_header.custom.{id}.edit.name");
    assert!(
        shell.bounds(&header_name).is_some(),
        "new Template opens its editor"
    );
    shell.click(&header_name);
    shell.key("ctrl-a");
    shell.type_text("Project template");
    shell.key("enter");
    shell.key("escape");

    let trigger = format!("desktop.page_header.prop.{id}.name");
    shell.click(&trigger);
    shell.click(&header_name);
    shell.key("ctrl-a");
    assert_eq!(shell.selected_text(), "Project template");
    shell.click("desktop.page_header.custom.visibility.hide-when-empty");
    shell.key("escape");

    shell.update(|view, _, cx| {
        view.state.inspector_tab = Some(crate::DocInspectorTab::Info);
        cx.notify();
    });
    shell.frame();
    let sidebar_name = format!("desktop.inspector.custom.{id}.edit.name");
    shell.click(&format!("desktop.inspector.custom.{id}.name"));
    shell.click(&sidebar_name);
    shell.key("ctrl-a");
    assert_eq!(shell.selected_text(), "Project template");
    shell.type_text("Page template");
    shell.key("enter");
    shell.key("escape");

    shell.update(|view, _, _| {
        let row = view
            .state
            .store
            .workspace_custom_properties()
            .into_iter()
            .find(|row| row.id == id)
            .expect("template property");
        assert_eq!(row.name.as_deref(), Some("Page template"));
        assert_eq!(row.show.as_deref(), Some("hide-when-empty"));
        assert!(!view.state.store.doc_is_template(DOC));
    });
    shell.click(&format!("desktop.inspector.custom.{id}"));
    assert!(shell.update(|view, _, _| view.state.store.doc_is_template(DOC)));
    shell.click(&trigger);
    shell.click(&header_name);
    shell.key("ctrl-a");
    assert_eq!(shell.selected_text(), "Page template");
    shell.key("escape");

    let sidebar_trigger = format!("desktop.inspector.custom.{id}.name");
    shell.click("desktop.inspector.custom.more");
    shell.click(&sidebar_trigger);
    shell.click("desktop.inspector.custom.visibility.always-hide");
    assert!(shell.bounds(&sidebar_name).is_none());
    assert!(shell.bounds(&sidebar_trigger).is_none());
    shell.click("desktop.inspector.custom.more");
    shell.click(&sidebar_trigger);
    assert!(shell.bounds(&sidebar_name).is_some());
    shell.click("desktop.inspector.custom.visibility.always-show");
    assert!(shell.bounds(&sidebar_name).is_some());
    shell.key("escape");
    assert!(shell.bounds(&sidebar_name).is_none());
}

#[test]
fn property_rename_tracks_row_visibility_across_windows_without_reusing_a_hidden_draft() {
    use affine_store::workspace_db::WorkspaceDbTableName::DocCustomPropertyInfo;

    for (surface, row_prefix, more) in [
        (
            "desktop.page_header",
            "desktop.page_header.prop",
            "desktop.page_header.properties.more",
        ),
        (
            "desktop.inspector",
            "desktop.inspector.custom",
            "desktop.inspector.custom.more",
        ),
    ] {
        let mut id = String::new();
        let shell = Shell::open(|state| {
            id = state
                .store
                .create_custom_property(DOC, "Last editor", "updatedBy")
                .expect("last editor definition");
            if surface == "desktop.inspector" {
                state.inspector_tab = Some(crate::DocInspectorTab::Info);
            }
        });
        if surface == "desktop.page_header" {
            shell.click(TOGGLE);
        }
        let trigger = format!("{row_prefix}.{id}.name");
        let field = format!("{surface}.custom.{id}.edit.name");
        let window_snapshot = |window: &Shell| {
            window.update(|view, _, _| {
                view.state
                    .store
                    .directory
                    .db()
                    .db_table(DocCustomPropertyInfo)
                    .expect("property definitions")
                    .encode_update_v1()
                    .expect("definitions update")
            })
        };
        let merge = |window: &Shell, snapshot: &[u8]| {
            window.update(|view, _, cx| {
                let store = &mut view.state.store;
                store
                    .directory
                    .db_mut()
                    .load_db_table(DocCustomPropertyInfo, snapshot)
                    .expect("merge definitions");
                store.touch_meta();
                cx.notify();
            });
            window.frame();
        };
        let peer = Shell::open(|_| {});
        let change_in_peer = |show, name| {
            peer.update(|view, _, cx| {
                assert!(
                    view.state
                        .store
                        .edit_custom_property(DOC, &id, name, Some(show), false)
                );
                cx.notify();
            });
            merge(&shell, &window_snapshot(&peer));
        };

        if surface == "desktop.inspector" {
            shell.click(more);
        }
        shell.click(&trigger);
        shell.click(&format!("{surface}.custom.visibility.always-hide"));
        assert!(shell.bounds(&trigger).is_none(), "{surface}: local hide");
        assert!(shell.bounds(&field).is_none(), "{surface}: local menu");
        merge(&peer, &window_snapshot(&shell));
        change_in_peer("always-show", None);
        assert!(shell.bounds(&trigger).is_some(), "{surface}: local reopen");
        assert!(shell.bounds(&field).is_none());

        shell.click(&trigger);
        shell.click(&field);
        shell.key("ctrl-a");
        shell.type_text("Discard this draft");
        let edit_focus = shell.update(|_, window, cx| window.focused(cx).expect("rename focus"));
        change_in_peer("always-hide", None);
        assert!(shell.bounds(&trigger).is_none(), "{surface}: peer hide");
        assert!(shell.bounds(&field).is_none(), "{surface}: peer menu");
        assert_ne!(
            shell.update(|_, window, cx| window.focused(cx)),
            Some(edit_focus)
        );
        shell.update(|_, window, cx| window.blur(cx));
        shell.frame();
        assert!(
            shell.update(|view, _, _| {
                view.state
                    .store
                    .workspace_custom_properties()
                    .iter()
                    .any(|row| {
                        row.id == id
                            && row.name.as_deref() == Some("Last editor")
                            && row.show.as_deref() == Some("always-hide")
                    })
            }),
            "{surface}: focus loss wrote the discarded draft"
        );
        shell.key("enter");
        change_in_peer("always-show", None);
        assert!(shell.bounds(&trigger).is_some());
        assert!(
            shell.bounds(&field).is_none(),
            "{surface}: old menu reopened"
        );
        shell.click(&trigger);
        shell.click(&field);
        shell.key("ctrl-a");
        assert_eq!(
            shell.selected_text(),
            "Last editor",
            "{surface}: old draft written"
        );
        shell.key("escape");

        change_in_peer("always-hide", None);
        shell.click(more);
        shell.click(&trigger);
        change_in_peer("always-show", None);
        change_in_peer("always-hide", None);
        assert!(
            shell.bounds(&field).is_some(),
            "{surface}: explicitly shown"
        );
        shell.click(&field);
        shell.key("ctrl-a");
        shell.type_text("Still editable");
        shell.key("enter");
        assert!(shell.update(|view, _, _| {
            view.state
                .store
                .workspace_custom_properties()
                .iter()
                .any(|row| row.id == id && row.name.as_deref() == Some("Still editable"))
        }));
    }
}

const BUILTIN_IDS: [&str; 9] = [
    "tags",
    "docPrimaryMode",
    "journal",
    "template",
    "createdAt",
    "updatedAt",
    "createdBy",
    "edgelessTheme",
    "pageWidth",
];

#[test]
fn builtin_property_rows_open_visibility_menu_switch_states_and_reorder() {
    let shell = Shell::open(|_| {});
    shell.open_table();

    for id in BUILTIN_IDS {
        let trigger = format!("desktop.page_header.prop.{id}.name");
        shell.click(&trigger);
        assert!(
            shell
                .bounds("desktop.page_header.custom.menu.edit")
                .is_some(),
            "{id}: clicking built-in property name must open edit menu"
        );
        for mode in ["always-show", "hide-when-empty", "always-hide"] {
            assert!(
                shell
                    .bounds(&format!("desktop.page_header.custom.visibility.{mode}"))
                    .is_some(),
                "{id}: visibility option {mode} missing"
            );
        }
        let rename_field = format!("desktop.page_header.custom.{id}.edit.name");
        let expect_renameable = !matches!(id, "tags" | "createdAt" | "updatedAt");
        assert_eq!(
            shell.bounds(&rename_field).is_some(),
            expect_renameable,
            "{id}: renameable input mismatch"
        );

        for mode in ["hide-when-empty", "always-show", "always-hide"] {
            shell.click(&format!("desktop.page_header.custom.visibility.{mode}"));
            let stored_show = shell.update(|view, _, _| {
                view.state
                    .store
                    .workspace_custom_properties()
                    .into_iter()
                    .find(|row| row.id == id)
                    .and_then(|row| row.show)
            });
            assert_eq!(
                stored_show.as_deref(),
                Some(mode),
                "{id}: persisted visibility {mode}"
            );
        }
        shell.key("escape");
        assert!(
            shell
                .bounds("desktop.page_header.custom.menu.edit")
                .is_none(),
            "{id}: escape must close menu"
        );
    }

    for id in BUILTIN_IDS {
        let before = shell.children("desktop.page_header.prop");
        let first = before.first().expect("first row").clone();
        let last = before.last().expect("last row").clone();
        if id == first {
            shell.drag_row(id, &last, true);
            let after = shell.children("desktop.page_header.prop");
            assert_eq!(
                after.last().map(String::as_str),
                Some(id),
                "{id}: drag first to bottom"
            );
        } else {
            shell.drag_row(id, &first, false);
            let after = shell.children("desktop.page_header.prop");
            assert_eq!(
                after.first().map(String::as_str),
                Some(id),
                "{id}: drag to top"
            );
        }
    }
}

#[test]
fn adding_builtin_properties_from_page_header_appends_at_bottom_and_opens_menu() {
    const ADDABLE_BUILTINS: [&str; 8] = [
        "createdBy",
        "updatedAt",
        "createdAt",
        "docPrimaryMode",
        "journal",
        "edgelessTheme",
        "pageWidth",
        "template",
    ];

    for kind in ADDABLE_BUILTINS {
        let shell = Shell::open(|_| {});
        shell.open_table();
        let before_ids: Vec<String> = shell
            .update(|view, _, _| view.state.store.workspace_custom_properties())
            .into_iter()
            .map(|row| row.id)
            .collect();
        let prev_max_index = shell
            .update(|view, _, _| view.state.store.workspace_custom_properties())
            .into_iter()
            .filter_map(|row| row.index)
            .max()
            .unwrap_or_else(|| "a0000008".to_owned());

        shell.click(ADD);
        shell.click(&format!("{MENU}.{kind}"));

        let added = shell.update(|view, _, _| {
            view.state
                .store
                .workspace_custom_properties()
                .into_iter()
                .find(|row| !before_ids.contains(&row.id))
                .expect("added property")
        });
        assert_eq!(added.property_type, kind);
        assert!(
            added.index.as_deref() > Some(prev_max_index.as_str()),
            "{kind}: new index {:?} must sort after {prev_max_index}",
            added.index
        );
        let visible_rows = shell.children("desktop.page_header.prop");
        assert_eq!(
            visible_rows.last().map(String::as_str),
            Some(added.id.as_str()),
            "{kind}: newly added row must be at bottom"
        );
        assert!(
            shell
                .bounds("desktop.page_header.custom.menu.edit")
                .is_some(),
            "{kind}: adding must automatically open edit menu"
        );
        for mode in ["always-show", "hide-when-empty", "always-hide"] {
            assert!(
                shell
                    .bounds(&format!("desktop.page_header.custom.visibility.{mode}"))
                    .is_some(),
                "{kind}: auto-opened menu missing {mode}"
            );
        }
        shell.key("escape");
    }
}

#[test]
fn property_drop_sticks_across_a_row_gap_and_clears_outside_the_list() {
    const INDICATOR: &str = "desktop.page_header.properties.drop_indicator";
    for leave_list in [false, true] {
        let shell = Shell::open(|_| {});
        shell.open_table();
        let before = shell.children("desktop.page_header.prop");
        let source = shell.bounds("desktop.page_header.prop.pageWidth").unwrap();
        let tags = shell.bounds("desktop.page_header.prop.tags").unwrap();
        let next = shell
            .bounds("desktop.page_header.prop.docPrimaryMode")
            .unwrap();
        let x = tags.x + 24.0;
        let gap = (tags.bottom() + next.y) / 2.0;
        assert!(tags.bottom() < gap && gap < next.y);
        shell.drag_move_xy(
            (source.x + 24.0, source.y + source.height / 2.0),
            (x, tags.y + tags.height * 0.75),
            6,
        );
        let indicator = shell.bounds(INDICATOR).expect("target indicator");
        shell.move_drag_xy(x, gap);
        assert_eq!(shell.bounds(INDICATOR), Some(indicator));

        if leave_list {
            shell.move_drag_xy(10.0, gap);
            assert!(shell.bounds(INDICATOR).is_none());
            shell.mouse_up_xy(10.0, gap);
            assert_eq!(shell.children("desktop.page_header.prop"), before);
        } else {
            shell.mouse_up_xy(x, gap);
            let after = shell.children("desktop.page_header.prop");
            assert_eq!(after[..3], ["tags", "pageWidth", "docPrimaryMode"]);
        }
        assert!(shell.bounds(INDICATOR).is_none());
    }
}

#[test]
fn property_drop_resolves_release_position_without_a_final_move() {
    const INDICATOR: &str = "desktop.page_header.properties.drop_indicator";
    for (location, insert_at) in [("upper half", Some(0)), ("source", None), ("gap", Some(1))] {
        let shell = Shell::open(|_| {});
        shell.open_table();
        let mut expected = shell.children("desktop.page_header.prop");
        let index = || {
            shell.update(|view, _, _| {
                view.state
                    .store
                    .workspace_custom_properties()
                    .into_iter()
                    .find(|row| row.id == "pageWidth")
                    .map(|row| row.index)
            })
        };
        let source_index = index();
        let source = shell.bounds("desktop.page_header.prop.pageWidth").unwrap();
        let tags = shell.bounds("desktop.page_header.prop.tags").unwrap();
        let next = shell
            .bounds("desktop.page_header.prop.docPrimaryMode")
            .unwrap();
        let from = (source.x + 24.0, source.y + source.height / 2.0);
        let x = tags.x + 24.0;
        let release = match location {
            "upper half" => (x, tags.y + tags.height * 0.25),
            "source" => from,
            "gap" => (x, (tags.bottom() + next.y) / 2.0),
            _ => unreachable!(),
        };
        shell.drag_move_xy(from, (x, tags.y + tags.height * 0.75), 6);
        assert!(shell.bounds(INDICATOR).is_some(), "{location}");
        shell.mouse_up_xy(release.0, release.1);

        if let Some(insert_at) = insert_at {
            let from = expected.iter().position(|id| id == "pageWidth").unwrap();
            let id = expected.remove(from);
            expected.insert(insert_at, id);
        } else {
            assert_eq!(index(), source_index, "releasing on source writes no index");
        }
        assert_eq!(
            shell.children("desktop.page_header.prop"),
            expected,
            "{location}"
        );
        assert!(shell.bounds(INDICATOR).is_none(), "{location}");
    }
}

#[test]
fn builtin_property_menu_keyboard_outside_click_drag_cancel_and_readonly_guards() {
    let shell = Shell::open(|_| {});
    shell.click(TOGGLE);

    // Keyboard arrow navigation + Enter + Escape focus restore.
    shell.click("desktop.page_header.prop.tags.name");
    assert!(
        shell
            .bounds("desktop.page_header.custom.menu.edit")
            .is_some()
    );
    shell.key("down");
    shell.key("down");
    shell.key("enter");
    assert_eq!(
        shell.update(|view, _, _| {
            view.state
                .store
                .workspace_custom_properties()
                .into_iter()
                .find(|row| row.id == "tags")
                .and_then(|row| row.show)
        }),
        Some("hide-when-empty".to_owned())
    );
    shell.key("escape");
    assert!(
        shell
            .bounds("desktop.page_header.custom.menu.edit")
            .is_none()
    );

    // Outside click closes menu.
    shell.click("desktop.page_header.prop.createdAt.name");
    assert!(
        shell
            .bounds("desktop.page_header.custom.menu.edit")
            .is_some()
    );
    shell.click_xy(10.0, 10.0);
    assert!(
        shell
            .bounds("desktop.page_header.custom.menu.edit")
            .is_none()
    );

    // always-hide removes row from collapsed table and closes menu; More reveals it again.
    shell.click("desktop.page_header.prop.createdAt.name");
    shell.click("desktop.page_header.custom.visibility.always-hide");
    assert!(shell.bounds("desktop.page_header.prop.createdAt").is_none());
    assert!(
        shell
            .bounds("desktop.page_header.custom.menu.edit")
            .is_none()
    );
    shell.click("desktop.page_header.properties.more");
    assert!(shell.bounds("desktop.page_header.prop.createdAt").is_some());

    // Drag indicator appears mid-drag; Escape cancels without reordering.
    let order_before = shell.children("desktop.page_header.prop");
    let src = shell
        .bounds("desktop.page_header.prop.pageWidth")
        .expect("pageWidth");
    let dst = shell.bounds("desktop.page_header.prop.tags").expect("tags");
    shell.drag_move_xy(
        (src.x + 24.0, src.y + src.height / 2.0),
        (dst.x + 24.0, dst.y + dst.height * 0.25),
        6,
    );
    assert!(
        shell
            .bounds("desktop.page_header.properties.drop_indicator")
            .is_some(),
        "drop indicator must appear during drag"
    );
    shell.key("escape");
    shell.mouse_up_xy(dst.x + 24.0, dst.y + dst.height * 0.25);
    assert!(
        shell
            .bounds("desktop.page_header.properties.drop_indicator")
            .is_none()
    );
    assert_eq!(shell.children("desktop.page_header.prop"), order_before);

    // Read-only (locked) document disables name menus and drag reordering.
    let readonly_shell = Shell::open(|_| {});
    readonly_shell.update(|view, _, cx| {
        let pane = view.state.split.active();
        let (pane, tab) = (pane.id, pane.active_tab().id);
        view.toggle_pane_lock(pane, tab, DOC);
        cx.notify();
    });
    readonly_shell.frame();
    readonly_shell.click(TOGGLE);
    assert!(
        readonly_shell
            .bounds("desktop.page_header.prop.tags.name")
            .is_none(),
        "read-only doc must not expose editable property name trigger"
    );
    let ro_before = readonly_shell.children("desktop.page_header.prop");
    readonly_shell.drag_row("updatedAt", "tags", false);
    assert_eq!(
        readonly_shell.children("desktop.page_header.prop"),
        ro_before
    );
}
