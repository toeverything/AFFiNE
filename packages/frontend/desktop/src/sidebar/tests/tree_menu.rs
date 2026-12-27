use super::*;

#[test]
fn sidebar_tree_menus_match_navigation_panel_order() {
    use crate::{DesktopRoute, doc_store::WorkspaceKind};

    // Navigation panel sources: tree/node.tsx:342-390 and nodes/{folder/index.tsx:
    // 652-739, doc/operations.tsx:152-265, tag/operations.tsx:88-151,
    // collection/operations.tsx:113-199}.
    let cases: &[(_, &[&str])] = &[
        (
            TreeTarget::Folder("f-eng".into()),
            &[
                "rename",
                "create_subfolder",
                "add_docs",
                "add_others",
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
            TreeTarget::Group {
                route: DesktopRoute::Tag("rust".into()),
                in_favorites: false,
            },
            &["rename", "open_tab", "open_split", "favorite", "delete"],
        ),
        (
            TreeTarget::Group {
                route: DesktopRoute::Collection("col-rust-core".into()),
                in_favorites: false,
            },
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
                        assert_eq!(gap, if index + 2 == rows.len() { 16.0 } else { 4.0 });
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
            assert!(store.sync_folder_links(
                "f-eng",
                kind,
                &std::collections::BTreeSet::from([target.to_owned()]),
            ));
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

#[test]
fn sidebar_delete_folder_emits_notification_card() {
    let app = TestShell::new();
    app.frame();
    let expected_name = app.shell(|view, _, _| {
        view.state
            .store
            .folder_rows
            .iter()
            .find(|row| row.folder_type == "folder" && row.id == "f-eng")
            .map(|row| row.data.clone())
            .expect("showcase folder f-eng")
    });
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.delete_folder");
    app.shell(|view, _, cx| {
        assert!(
            !view
                .state
                .store
                .folder_rows
                .iter()
                .any(|row| row.id == "f-eng")
        );
        let entries = view.notification_state().entries(
            crate::motion::now_ms(cx),
            crate::motion::MotionPolicy::INSTANT,
        );
        assert_eq!(
            entries[0].notification.title.as_ref(),
            format!("Delete {expected_name}")
        );
        assert_eq!(
            entries[0].notification.message.as_deref(),
            Some("Delete the folder will not delete any docs, tags, or collections.")
        );
    });
}

#[test]
fn sidebar_folder_add_docs_and_add_others_pickers_reconcile_links() {
    use affine_client::organize::LinkKind;

    let app = TestShell::new();
    app.frame();

    // Open folder menu -> Add docs -> toggle draft without mutating store -> Cancel leaves store intact.
    let before_docs =
        app.shell(|view, _, _| view.state.store.folder_link_targets("f-eng", LinkKind::Doc));
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    app.shell(|view, window, cx| {
        assert!(view.has_open_shell_overlay());
        assert!(view.tab_input_needs_protection(cx));
        let snap = window.frame_snapshot();
        assert!(snap.elements.contains_key("desktop.sidebar.link_picker"));
        assert!(snap.elements["desktop.sidebar.link_picker.search"].focused);
        assert_eq!(
            snap.elements["desktop.sidebar.link_picker.count"]
                .text
                .as_deref(),
            Some(before_docs.len().to_string().as_str())
        );
    });
    app.click("desktop.sidebar.link_picker.clear");
    app.shell(|view, window, _| {
        assert_eq!(
            window.frame_snapshot().elements["desktop.sidebar.link_picker.count"]
                .text
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            view.state.store.folder_link_targets("f-eng", LinkKind::Doc),
            before_docs
        );
    });
    app.click("desktop.sidebar.link_picker.cancel");
    app.shell(|view, _, _| {
        assert!(!view.has_open_shell_overlay());
        assert_eq!(
            view.state.store.folder_link_targets("f-eng", LinkKind::Doc),
            before_docs
        );
    });

    // Re-open Add docs, select a doc already linked in another folder (f-desktop), and Confirm:
    // the doc becomes linked in f-eng without losing its link in f-desktop.
    let f_desktop_before = app.shell(|view, _, _| {
        view.state
            .store
            .folder_link_targets("f-desktop", LinkKind::Doc)
    });
    let target_doc = f_desktop_before
        .iter()
        .find(|id| !before_docs.contains(*id))
        .cloned()
        .expect("doc in f-desktop not in f-eng");
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    let target_item_id = app.shell(|view, window, _| {
        let title = view
            .state
            .store
            .get_doc(&target_doc)
            .expect("target doc")
            .meta
            .title
            .clone();
        window
            .frame_snapshot()
            .elements
            .values()
            .find(|el| {
                el.id.starts_with("desktop.sidebar.link_picker.item.")
                    && el.text.as_deref() == Some(title.as_str())
            })
            .map(|el| el.id.clone())
            .expect("picker row for target doc")
    });
    app.click(&target_item_id);
    app.click("desktop.sidebar.link_picker.confirm");
    app.shell(|view, _, _| {
        assert!(!view.has_open_shell_overlay());
        assert!(
            view.state
                .store
                .folder_link_targets("f-eng", LinkKind::Doc)
                .contains(&target_doc)
        );
        assert_eq!(
            view.state
                .store
                .folder_link_targets("f-desktop", LinkKind::Doc),
            f_desktop_before
        );
    });

    // Open Add others submenu -> Add tags / Add collections -> Confirm reconciles links.
    for (menu_item, kind) in [
        ("desktop.sidebar.tree_menu.add_tags", LinkKind::Tag),
        (
            "desktop.sidebar.tree_menu.add_collections",
            LinkKind::Collection,
        ),
    ] {
        app.hover("desktop.sidebar.folder.f-eng");
        app.click("desktop.sidebar.node.more");
        app.click("desktop.sidebar.tree_menu.add_others");
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_others_menu"));
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_tags"));
            assert!(elements.contains_key("desktop.sidebar.tree_menu.add_collections"));
        });
        app.click(menu_item);
        app.click("desktop.sidebar.link_picker.item.0");
        app.click("desktop.sidebar.link_picker.confirm");
        app.shell(|view, _, _| {
            assert!(
                !view
                    .state
                    .store
                    .folder_link_targets("f-eng", kind)
                    .is_empty(),
                "{kind:?} link should be added on confirm"
            );
        });
    }

    // Lifecycle guard: deleting the target folder while the picker is open closes the modal.
    app.hover("desktop.sidebar.folder.f-eng");
    app.click("desktop.sidebar.node.more");
    app.click("desktop.sidebar.tree_menu.add_docs");
    app.shell(|view, _, cx| {
        assert!(view.state.sidebar.has_link_picker_modal());
        view.state.store.delete_folder_subtree("f-eng");
        cx.notify();
    });
    app.frame();
    app.frame();
    app.shell(|view, _, _| {
        assert!(!view.state.sidebar.has_link_picker_modal());
    });
}

#[test]
fn sidebar_tree_menu_flips_up_and_scrolls_in_a_short_viewport() {
    use super::{Popup, TreeMenu, TreeTarget};

    for height in [220, 340] {
        let app = TestShell::at_size(1280, height, false);
        let origin = height as f32 - 8.0;
        app.shell(|view, _, cx| {
            let id = view.state.store.favorite_docs()[0].id.clone();
            let target = TreeTarget::Doc {
                id,
                folder_id: Some("folder".into()),
                path: None,
            };
            view.state.sidebar.popup = Some(Popup::Tree(TreeMenu::new(
                target,
                point(px(180.0), px(origin)),
                &view.state,
            )));
            cx.notify();
        });
        app.frame();
        let menu = app.shell(|_, window, _| {
            let frame = window.frame_snapshot();
            let menu = frame.elements["desktop.sidebar.tree_menu"].bounds;
            assert!(menu.y >= 0.0 && menu.y < origin);
            assert!(menu.y + menu.height <= height as f32);
            if height == 340 {
                assert_eq!(menu.y + menu.height, origin);
            }
            menu
        });
        if height == 220 {
            let position = point(px(menu.x + 20.0), px(menu.y + 40.0));
            app.move_pointer(position);
            app.window
                .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                    position,
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-500.0))),
                    ..Default::default()
                }));
            app.frame();
            app.shell(|_, window, _| {
                let trash = window.frame_snapshot().elements[TRASH].bounds;
                assert!(
                    trash.y >= menu.y && trash.y + trash.height <= menu.y + menu.height,
                    "trash {trash:?} must scroll into the menu {menu:?}",
                );
            });
        }
    }
}

#[test]
fn sidebar_tree_menu_and_add_others_submenu_run_their_last_row_in_a_short_window() {
    let app = TestShell::at_size(1280, 200, false);
    let open = |target: TreeTarget| {
        app.shell(|view, _, cx| {
            let menu = TreeMenu::new(target, point(px(180.0), px(100.0)), &view.state);
            view.state.sidebar.popup = Some(Popup::Tree(menu));
            cx.notify();
        });
        app.frame();
        let position = app.center("desktop.sidebar.tree_menu");
        app.move_pointer(position);
        app.window
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-1000.0))),
                ..Default::default()
            }));
        app.frame();
    };
    let assert_inside = |row: &str, panel: &str| {
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let (row, panel) = (elements[row].bounds, elements[panel].bounds);
            assert!(
                panel.y >= 0.0
                    && row.y >= panel.y
                    && row.bottom() <= panel.bottom()
                    && panel.bottom() <= 200.0,
                "{row:?} {panel:?}"
            );
        });
    };

    open(TreeTarget::Folder("f-eng".into()));
    let delete = "desktop.sidebar.tree_menu.delete_folder";
    assert_inside(delete, "desktop.sidebar.tree_menu");
    app.click("desktop.sidebar.tree_menu.add_others");
    let last = "desktop.sidebar.tree_menu.add_collections";
    assert_inside(last, "desktop.sidebar.tree_menu.add_others_menu");
    app.click(last);
    app.shell(|view, _, _| assert!(view.state.sidebar.has_link_picker_modal()));
    app.click("desktop.sidebar.link_picker.cancel");

    open(TreeTarget::Folder("f-eng".into()));
    app.click(delete);
    app.shell(|view, _, _| {
        assert!(
            !matches!(&view.state.sidebar.popup, Some(Popup::Tree(menu)) if menu.confirm.is_none())
        );
    });
}

#[test]
fn sidebar_group_context_menus_open_their_routes() {
    use super::SidebarSection;
    use crate::DesktopRoute;
    for (section, command) in [
        (SidebarSection::Collections, OPEN_TAB),
        (SidebarSection::Collections, OPEN_SPLIT),
        (SidebarSection::Tags, OPEN_TAB),
        (SidebarSection::Tags, OPEN_SPLIT),
    ] {
        let app = TestShell::new();
        let (node, route, tabs) = app.shell(|view, _, cx| {
            view.state.sidebar.expanded_sections = [section].into();
            cx.notify();
            let store = &view.state.store;
            let (node, route) = if section == SidebarSection::Collections {
                let id = store.collections[0].id.clone();
                (
                    format!("desktop.sidebar.col.{id}"),
                    DesktopRoute::Collection(id),
                )
            } else {
                let id = store.views().tags[0].definition.id.clone();
                (format!("desktop.sidebar.tag.{id}"), DesktopRoute::Tag(id))
            };
            (node, route, view.state.split.panes[0].tabs.len())
        });
        app.frame();
        app.right_click(&node);
        if section == SidebarSection::Collections {
            app.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(!elements.contains_key("desktop.sidebar.tree_menu.open"));
                assert!(elements.contains_key("desktop.sidebar.tree_menu.add_docs"));
            });
        }
        app.click(command);
        app.shell(|view, _, _| {
            let split = &view.state.split;
            assert_eq!(split.active().active_route(), &route);
            assert_eq!(split.is_split(), command == OPEN_SPLIT);
            assert_eq!(
                split.panes[0].tabs.len(),
                tabs + usize::from(command == OPEN_TAB)
            );
        });
    }
}
