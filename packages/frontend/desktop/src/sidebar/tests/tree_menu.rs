use super::*;

#[test]
fn sidebar_tree_menus_match_navigation_panel_order() {
    use crate::{DesktopRoute, doc_store::WorkspaceKind};

    // Navigation panel sources: tree/node.tsx:342-390 and nodes/{folder/index.tsx:
    // 652-739, doc/operations.tsx:152-265, tag/operations.tsx:88-151,
    // collection/operations.tsx:113-199}. The folder has the two rows of index 102 inline.
    let cases: &[(_, &[&str])] = &[
        (
            TreeTarget::Folder("f-eng".into()),
            &[
                "rename",
                "create_subfolder",
                "add_tags",
                "add_collections",
                "favorite",
                "delete_folder",
            ],
        ),
        (
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: None,
                path: None,
            },
            &[
                "rename",
                "view_info",
                "add_linked_doc",
                "duplicate",
                "open_tab",
                "open_split",
                "favorite",
                "trash",
            ],
        ),
        (
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: Some("f-desktop".into()),
                path: None,
            },
            &[
                "rename",
                "view_info",
                "add_linked_doc",
                "duplicate",
                "open_tab",
                "open_split",
                "favorite",
                "remove_from_folder",
                "trash",
            ],
        ),
        (
            TreeTarget::Group(DesktopRoute::Tag("rust".into())),
            &["rename", "open_tab", "open_split", "favorite", "delete"],
        ),
        (
            TreeTarget::Group(DesktopRoute::Collection("col-rust-core".into())),
            &[
                "rename",
                "open_split",
                "open_tab",
                "favorite",
                "add_docs",
                "edit_collection",
                "delete",
            ],
        ),
        (
            TreeTarget::FolderLink {
                link_id: "tag-link".into(),
                route: DesktopRoute::Tag("rust".into()),
            },
            &[
                "rename",
                "open_tab",
                "open_split",
                "favorite",
                "remove_from_folder",
                "delete",
            ],
        ),
        (
            TreeTarget::FolderLink {
                link_id: "collection-link".into(),
                route: DesktopRoute::Collection("col-rust-core".into()),
            },
            &[
                "rename",
                "open_split",
                "open_tab",
                "favorite",
                "add_docs",
                "edit_collection",
                "remove_from_folder",
                "delete",
            ],
        ),
    ];
    let app = TestShell::new();
    for kind in [WorkspaceKind::Local, WorkspaceKind::Cloud] {
        for readonly in [false, true] {
            for (target, expected) in cases {
                app.shell(|view, _, cx| {
                    let store = &mut view.state.store;
                    store.workspaces[store.active_workspace_idx].kind = kind;
                    store.set_workspace_frozen(
                        readonly.then(|| store.active_workspace().id.clone()),
                    );
                    assert_eq!(view.is_workspace_readonly(), readonly);
                    view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                        target.clone(),
                        point(px(120.0), px(120.0)),
                        &view.state,
                    )));
                    cx.notify();
                });
                app.frame();
                app.shell(|_, window, _| {
                    let mut rows: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .values()
                        .filter_map(|row| {
                            let id = row.id.strip_prefix("desktop.sidebar.tree_menu.")?;
                            row.text.as_ref().map(|_| (id, row))
                        })
                        .collect();
                    rows.sort_by(|(_, a), (_, b)| a.bounds.y.total_cmp(&b.bounds.y));
                    let ids: Vec<_> = rows.iter().map(|(id, _)| *id).collect();
                    assert_eq!(ids, *expected, "{kind:?} readonly={readonly}, {target:?}");
                    for (id, row) in &rows {
                        let can_read = matches!(*id, "view_info" | "open_tab" | "open_split");
                        assert_eq!(row.interactive, !readonly || can_read, "{id}");
                    }
                    for (index, pair) in rows.windows(2).enumerate() {
                        let previous = pair[0].1.bounds;
                        let next = pair[1].1.bounds;
                        let gap = next.y - previous.y - previous.height;
                        assert_eq!(gap, if index + 2 == rows.len() { 9.0 } else { 0.0 });
                    }
                });
            }
        }
    }
}

#[test]
fn sidebar_document_trash_uses_the_navigation_panel_confirmation() {
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
            TreeTarget::Doc {
                id: "doc-sync".into(),
                folder_id: None,
                path: None,
            },
            point(px(120.0), px(120.0)),
            &view.state,
        )));
        cx.notify();
    });
    app.frame();
    app.click(TRASH);
    app.shell(|_, window, _| {
        let snapshot = window.frame_snapshot();
        for (id, text) in [
            ("title", "Move to trash"),
            ("confirm", "Delete"),
            ("cancel", "Cancel"),
        ] {
            let row = &snapshot.elements[&format!("desktop.header.trash.{id}")];
            assert_eq!(row.text.as_deref(), Some(text), "{id}");
        }
    });
    app.click("desktop.header.trash.cancel");
    app.click("desktop.topbar.more");
    app.click("desktop.header.menu.trash");
    app.shell(|_, window, _| {
        let title = &window.frame_snapshot().elements["desktop.header.trash.title"];
        assert_eq!(title.text.as_deref(), Some("Delete doc?"));
    });
}

#[test]
fn sidebar_folder_and_collection_add_buttons_and_linked_doc_setting() {
    let app = TestShell::new();
    let collection = app.shell(|view, _, _| view.state.store.collections[0].id.clone());
    app.hover(&format!("desktop.sidebar.col.{collection}"));
    app.click("desktop.sidebar.node.add");
    app.click("desktop.sidebar.collection_create.cancel");

    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.add");
    app.shell(|view, _, cx| {
        let doc = view
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("new folder document");
        assert!(
            view.state
                .store
                .docs_in_folder("f-eng")
                .iter()
                .any(|item| item.id == doc)
        );
        view.state.sidebar.set_show_linked_doc_in_sidebar(false);
        cx.notify();
    });
    app.frame();
    app.hover("desktop.sidebar.fav.doc-arch");
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements.contains_key("desktop.sidebar.node.more"));
        assert!(!elements.contains_key("desktop.sidebar.node.add"));
    });
    app.click("desktop.sidebar.node.more");
    app.shell(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key(ADD_LINKED_DOC)
        );
    });
}

#[test]
fn sidebar_folder_links_have_tag_and_collection_add_buttons() {
    use affine_client::organize::LinkKind;

    for (kind, target) in [
        (LinkKind::Tag, "rust"),
        (LinkKind::Collection, "col-rust-core"),
    ] {
        let app = TestShell::new();
        let link_id = app.shell(|view, _, cx| {
            let store = &mut view.state.store;
            assert!(store.toggle_folder_link("f-eng", kind, target));
            let link = store
                .folder_rows
                .iter()
                .find(|row| {
                    row.parent_id.as_deref() == Some("f-eng")
                        && row.folder_type == kind.as_str()
                        && row.data == target
                })
                .expect("folder link");
            cx.notify();
            link.id.clone()
        });
        app.frame();
        app.hover(&format!("desktop.sidebar.fgroup.{link_id}"));
        app.click("desktop.sidebar.node.add");
        if kind == LinkKind::Collection {
            app.click("desktop.sidebar.collection_create.cancel");
        } else {
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new tagged document");
                assert_eq!(view.state.store.get_doc(doc).unwrap().meta.tags, [target]);
            });
        }
    }
}
