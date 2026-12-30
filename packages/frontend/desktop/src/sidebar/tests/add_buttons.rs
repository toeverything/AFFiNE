//! The `+` buttons of sidebar tree rows: the rows that they expand and their tooltips.

use super::*;

#[test]
fn collection_creation_expands_only_the_source_row() {
    use std::collections::BTreeSet;

    use affine_client::organize::LinkKind;
    use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

    use crate::sidebar_tree::{FavoriteExpansion, TreeGroup};

    #[derive(Clone, Copy, Debug)]
    enum Source {
        Favorite,
        Collection,
        FolderLink,
    }

    const COLLECTION: &str = "col-rust-core";
    let group = TreeGroup::Collection(COLLECTION.into());
    let favorite = FavoriteRef::new(FavoriteKind::Collection, COLLECTION);
    let favorite_group = FavoriteExpansion::Group(favorite.clone());

    for source in [Source::Favorite, Source::Collection, Source::FolderLink] {
        for (from_menu, was_expanded) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let app = TestShell::new();
            let case = format!("{source:?} menu={from_menu} other expanded={was_expanded}");
            let (row, mut groups, mut favorites) = app.shell(|view, _, cx| {
                let state = &mut view.state;
                assert!(state.store.toggle_favorite_target(&favorite));
                state.sidebar.expanded_sections = [
                    SidebarSection::Favorites,
                    SidebarSection::Folders,
                    SidebarSection::Collections,
                ]
                .into();
                if was_expanded {
                    if !matches!(source, Source::Collection) {
                        state.sidebar.expanded_groups.insert(group.clone());
                    }
                    if !matches!(source, Source::Favorite) {
                        state
                            .sidebar
                            .expanded_favorites
                            .insert(favorite_group.clone());
                    }
                }
                let row = match source {
                    Source::Favorite => format!("desktop.sidebar.fav_group.{COLLECTION}"),
                    Source::Collection => format!("desktop.sidebar.col.{COLLECTION}"),
                    Source::FolderLink => {
                        assert!(state.store.sync_folder_links(
                            "f-eng",
                            LinkKind::Collection,
                            &BTreeSet::from([COLLECTION.to_owned()]),
                        ));
                        let link = state
                            .store
                            .folder_rows
                            .iter()
                            .find(|row| {
                                row.parent_id.as_deref() == Some("f-eng")
                                    && row.folder_type == LinkKind::Collection.as_str()
                                    && row.data == COLLECTION
                            })
                            .expect("folder link");
                        format!("desktop.sidebar.fgroup.{}", link.id)
                    }
                };
                cx.notify();
                (
                    row,
                    state.sidebar.expanded_groups.clone(),
                    state.sidebar.expanded_favorites.clone(),
                )
            });
            match source {
                Source::Favorite => {
                    favorites.insert(favorite_group.clone());
                }
                Source::Collection => {
                    groups.insert(group.clone());
                }
                Source::FolderLink => {}
            }
            app.frame();
            app.hover(&row);
            if from_menu {
                app.click("desktop.sidebar.node.more");
                app.click("desktop.sidebar.tree_menu.add_docs");
            } else {
                app.click("desktop.sidebar.node.add");
            }
            app.click("desktop.sidebar.collection_create.confirm");
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new document");
                assert!(
                    view.state
                        .store
                        .collection_record(COLLECTION)
                        .unwrap()
                        .allow_list
                        .iter()
                        .any(|id| id == doc),
                    "{case}"
                );
                assert_eq!(view.state.sidebar.expanded_groups, groups, "{case}");
                assert_eq!(view.state.sidebar.expanded_favorites, favorites, "{case}");
            });
        }
    }
}

#[test]
fn tag_add_button_expands_only_the_source_row() {
    use std::collections::BTreeSet;

    use affine_client::organize::LinkKind;
    use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

    use crate::sidebar_tree::{FavoriteExpansion, TreeGroup};

    #[derive(Clone, Copy, Debug)]
    enum Source {
        Favorite,
        Tag,
        FolderLink,
    }

    const TAG: &str = "rust";
    let group = TreeGroup::Tag(TAG.into());
    let favorite = FavoriteRef::new(FavoriteKind::Tag, TAG);
    let favorite_group = FavoriteExpansion::Group(favorite.clone());

    for source in [Source::Favorite, Source::Tag, Source::FolderLink] {
        for was_expanded in [false, true] {
            let app = TestShell::new();
            let case = format!("{source:?} other expanded={was_expanded}");
            let (row, mut groups, mut favorites) = app.shell(|view, _, cx| {
                let state = &mut view.state;
                assert!(state.store.toggle_favorite_target(&favorite));
                state.sidebar.expanded_sections = [
                    SidebarSection::Favorites,
                    SidebarSection::Folders,
                    SidebarSection::Tags,
                ]
                .into();
                if was_expanded {
                    if !matches!(source, Source::Tag) {
                        state.sidebar.expanded_groups.insert(group.clone());
                    }
                    if !matches!(source, Source::Favorite) {
                        state
                            .sidebar
                            .expanded_favorites
                            .insert(favorite_group.clone());
                    }
                }
                let row = match source {
                    Source::Favorite => format!("desktop.sidebar.fav_group.{TAG}"),
                    Source::Tag => format!("desktop.sidebar.tag.{TAG}"),
                    Source::FolderLink => {
                        assert!(state.store.sync_folder_links(
                            "f-eng",
                            LinkKind::Tag,
                            &BTreeSet::from([TAG.to_owned()]),
                        ));
                        let link = state
                            .store
                            .folder_rows
                            .iter()
                            .find(|row| {
                                row.parent_id.as_deref() == Some("f-eng")
                                    && row.folder_type == LinkKind::Tag.as_str()
                                    && row.data == TAG
                            })
                            .expect("folder link");
                        format!("desktop.sidebar.fgroup.{}", link.id)
                    }
                };
                cx.notify();
                (
                    row,
                    state.sidebar.expanded_groups.clone(),
                    state.sidebar.expanded_favorites.clone(),
                )
            });
            match source {
                Source::Favorite => {
                    favorites.insert(favorite_group.clone());
                }
                Source::Tag => {
                    groups.insert(group.clone());
                }
                Source::FolderLink => {}
            }
            app.frame();
            app.hover(&row);
            app.click("desktop.sidebar.node.add");
            app.shell(|view, _, _| {
                let doc = view
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new document");
                let tags = &view.state.store.get_doc(doc).unwrap().meta.tags;
                assert_eq!(tags, &[TAG], "{case}");
                assert_eq!(view.state.sidebar.expanded_groups, groups, "{case}");
                assert_eq!(view.state.sidebar.expanded_favorites, favorites, "{case}");
            });
        }
    }
}

#[test]
fn row_add_buttons_use_localized_tooltips_and_respect_read_only() {
    const ADD: &str = "desktop.sidebar.node.add";
    const NEW_DOC: &str = "新規ドキュメント";

    // `collection-add-tooltip`, `tag-add-tooltip`, `organize-add-tooltip`, and
    // `doc-add-tooltip` of `0.27.5` in `ja`.
    let rows = [
        (
            SidebarSection::Collections,
            "desktop.sidebar.col.col-rust-core",
            NEW_DOC,
        ),
        (SidebarSection::Tags, "desktop.sidebar.tag.rust", NEW_DOC),
        (
            SidebarSection::Folders,
            "desktop.sidebar.folder.f-eng",
            NEW_DOC,
        ),
        (
            SidebarSection::Folders,
            "desktop.sidebar.fdoc.f-specs.doc-board",
            "新しいリンクされた文書",
        ),
    ];
    for (section, row, label) in rows {
        for readonly in [false, true] {
            let case = format!("{row} readonly={readonly}");
            let app = TestShell::new();
            app.shell(|view, _, cx| {
                view.state.display_language = "ja".into();
                view.state.sidebar.expanded_sections = [section].into();
                let store = &mut view.state.store;
                store.set_workspace_frozen(readonly.then(|| store.active_workspace().id.clone()));
                assert_eq!(view.is_workspace_readonly(), readonly);
                cx.notify();
            });
            app.frame();
            app.shell(|_, window, _| assert!(!window.frame_snapshot().elements.contains_key(ADD)));
            app.hover(row);
            app.shell(|_, window, _| {
                let rows = &window.frame_snapshot().elements;
                let add = &rows[ADD];
                let more = &rows["desktop.sidebar.node.more"];
                assert_eq!(add.text.as_deref(), Some(label), "{case}");
                assert_eq!(add.bounds.width, more.bounds.width, "{case}");
                assert_eq!(add.bounds.height, more.bounds.height, "{case}");
                assert_eq!(add.interactive, !readonly, "{case}");
                assert!(more.interactive, "{case}");
            });
            app.hover(ADD);
            app.platform
                .advance_clock(std::time::Duration::from_millis(600));
            app.frame();
            app.shell(|_, window, _| {
                let rows = &window.frame_snapshot().elements;
                let tooltip = rows.get("desktop.sidebar.node.add.tooltip");
                if readonly {
                    assert!(tooltip.is_none(), "{case}");
                } else {
                    let tooltip = tooltip.expect("add tooltip");
                    assert_eq!(tooltip.text.as_deref(), Some(label), "{case}");
                    let add = rows[ADD].bounds;
                    assert_eq!(
                        tooltip.bounds.y + tooltip.bounds.height,
                        add.y - 5.0,
                        "{case}"
                    );
                }
            });
            if readonly {
                let docs = app.shell(|view, _, _| view.state.store.views().visible.len());
                app.click(ADD);
                app.shell(|view, _, _| {
                    assert!(view.state.sidebar.confirm_modal().is_none(), "{case}");
                    assert_eq!(view.state.store.views().visible.len(), docs, "{case}");
                });
            }
        }
    }
}

#[test]
fn collection_add_tooltip_resets_on_row_change_dialog_and_read_only() {
    use std::time::Duration;

    const ADD: &str = "desktop.sidebar.node.add";
    const TIP: &str = "desktop.sidebar.node.add.tooltip";
    let app = TestShell::new();
    app.shell(|view, _, cx| {
        view.state.sidebar.expanded_sections = [SidebarSection::Collections].into();
        cx.notify();
    });
    app.frame();
    let hover_add = |collection: &str| {
        app.hover(&format!("desktop.sidebar.col.{collection}"));
        app.hover(ADD);
    };
    let advance = |ms| {
        app.platform.advance_clock(Duration::from_millis(ms));
        app.frame();
    };
    let tip_visible =
        || app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(TIP));

    hover_add("col-rust-core");
    advance(499);
    assert!(!tip_visible(), "first row waits 500 ms");
    hover_add("col-whiteboards");
    advance(499);
    assert!(!tip_visible(), "second row starts its own delay");
    advance(1);
    assert!(tip_visible(), "second row reaches 500 ms");

    app.click(ADD);
    assert!(
        !tip_visible(),
        "confirmation hides the tooltip in its first frame"
    );
    app.click("desktop.sidebar.collection_create.cancel");
    hover_add("col-whiteboards");
    advance(499);
    assert!(!tip_visible(), "cancelling confirmation restarts the delay");
    advance(1);
    assert!(tip_visible());

    app.shell(|view, _, cx| {
        let store = &mut view.state.store;
        store.set_workspace_frozen(Some(store.active_workspace().id.clone()));
        cx.notify();
    });
    app.frame();
    assert!(
        !tip_visible(),
        "switching to read-only hides the active tooltip"
    );
}

#[test]
fn sidebar_tag_add_button_creates_opens_and_persists_the_tagged_page() {
    use super::SidebarSection;
    use crate::sidebar_tree::TreeGroup;

    let app = TestShell::new();
    let tag = app.shell(|view, _, cx| {
        view.state.sidebar.expanded_sections = [SidebarSection::Tags].into();
        assert!(view.state.store.create_tag("Sidebar test"));
        cx.notify();
        view.state
            .store
            .views()
            .tags
            .iter()
            .find(|tag| tag.definition.name == "Sidebar test")
            .expect("new tag")
            .definition
            .id
            .clone()
    });
    app.frame();
    let row = format!("desktop.sidebar.tag.{tag}");
    app.hover(&row);
    app.click("desktop.sidebar.node.add");
    let id = app.shell(|view, _, _| {
        assert!(
            view.state
                .sidebar
                .expanded_groups
                .contains(&TreeGroup::Tag(tag.clone()))
        );
        view.state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("open page")
            .to_owned()
    });
    assert_eq!(
        app.reopen()
            .store
            .get_doc(&id)
            .expect("saved page")
            .meta
            .tags,
        [tag]
    );
}

#[test]
fn sidebar_empty_section_actions_create_folders_and_collections() {
    use super::SidebarSection;

    for (section, button) in [
        (SidebarSection::Folders, "desktop.sidebar.empty.new_folder"),
        (
            SidebarSection::Collections,
            "desktop.sidebar.empty.new_collection",
        ),
    ] {
        let app = TestShell::new();
        app.shell(|view, _, cx| {
            view.state.switch_workspace(1);
            if section == SidebarSection::Collections {
                let ids: Vec<_> = view
                    .state
                    .store
                    .collections
                    .iter()
                    .map(|col| col.id.clone())
                    .collect();
                for id in ids {
                    assert!(view.state.store.delete_collection(&id));
                }
            }
            view.state.sidebar.expanded_sections = [section].into();
            cx.notify();
        });
        app.frame();
        app.click(button);
        if section == SidebarSection::Folders {
            assert!(app.name_is_open());
            app.shell(|view, _, _| {
                let folder = view
                    .state
                    .store
                    .folder_rows
                    .iter()
                    .find(|row| row.data == "New folder")
                    .expect("new folder");
                assert!(view.state.sidebar.expanded_folders.contains(&folder.id));
            });
        } else {
            name_input::assert_collection_prompt_open(&app);
        }
        app.input(|handler| handler.replace_text_in_range(None, "Sidebar test"));
        app.key("enter");
        if section == SidebarSection::Folders {
            app.shell(|view, _, _| {
                assert!(view.state.sidebar.expanded_sections.contains(&section));
                assert!(
                    view.state
                        .store
                        .folder_rows
                        .iter()
                        .any(|row| row.data == "Sidebar test")
                );
            });
        } else {
            name_input::assert_collection_created_and_opened(&app, "Sidebar test");
        }
    }
}

#[test]
fn section_header_add_buttons_show_anchored_tooltips_and_respect_readonly() {
    use std::time::Duration;

    const TIP: &str = "desktop.sidebar.section.add.tooltip";
    const CASES: [(&str, &str, &str); 4] = [
        (
            "desktop.sidebar.sec.favorites",
            "desktop.sidebar.sec.favorites.add",
            "New doc",
        ),
        (
            "desktop.sidebar.sec.folders",
            "desktop.sidebar.sec.folders.add",
            "New folder",
        ),
        (
            "desktop.sidebar.sec.tags",
            "desktop.sidebar.sec.tags.add",
            "New tag",
        ),
        (
            "desktop.sidebar.sec.collections",
            "desktop.sidebar.sec.collections.add",
            "New collection",
        ),
    ];

    for readonly in [false, true] {
        let app = TestShell::new();
        app.shell(|view, _, cx| {
            view.state.sidebar.expanded_sections.clear();
            let store = &mut view.state.store;
            store.set_workspace_frozen(readonly.then(|| store.active_workspace().id.clone()));
            assert_eq!(view.is_workspace_readonly(), readonly);
            cx.notify();
        });
        app.frame();

        for (row, add_id, expected_label) in CASES {
            app.hover(row);
            app.hover(add_id);
            app.platform.advance_clock(Duration::from_millis(600));
            app.frame();
            app.shell(|_, window, _| {
                let els = &window.frame_snapshot().elements;
                let btn = els[add_id].bounds;
                let tip = els.get(TIP);
                if readonly {
                    assert!(
                        tip.is_none(),
                        "readonly must not show section add tooltip for {add_id}"
                    );
                } else {
                    let tip =
                        tip.unwrap_or_else(|| panic!("missing section add tooltip for {add_id}"));
                    assert_eq!(tip.text.as_deref(), Some(expected_label), "{add_id}");
                    let tb = tip.bounds;
                    assert!(
                        tb.y + tb.height <= btn.y - 4.0,
                        "{add_id}: tooltip {tb:?} must sit >=4px above button {btn:?}"
                    );
                    assert!(
                        tb.x >= -0.5 && tb.y >= -0.5,
                        "{add_id}: tooltip {tb:?} must stay inside viewport"
                    );
                }
            });
            app.hover("desktop.sidebar.all_docs");
        }
    }
}

#[test]
fn fast_click_section_add_button_cancels_pending_tooltip() {
    use std::time::Duration;

    const TIP: &str = "desktop.sidebar.section.add.tooltip";
    const ADD: &str = "desktop.sidebar.sec.folders.add";

    let app = TestShell::new();
    app.frame();
    app.hover("desktop.sidebar.sec.folders");
    app.hover(ADD);
    app.platform.advance_clock(Duration::from_millis(100));
    app.frame();
    app.click(ADD);
    assert!(app.name_is_open());
    app.platform.advance_clock(Duration::from_millis(600));
    app.frame();
    app.shell(|_, window, _| {
        assert!(
            !window.frame_snapshot().elements.contains_key(TIP),
            "pending section add tooltip must not appear after fast click opens inline input"
        );
    });
}
