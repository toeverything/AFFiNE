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
