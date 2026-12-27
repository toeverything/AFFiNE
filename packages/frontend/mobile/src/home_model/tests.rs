use super::*;
use crate::showcase::seed_showcase_state;
use affine_client::{HostKind, WorkspaceSession};
use affine_store::workspace_db::FolderRow;
use affine_store::workspace_db::{
    FavoriteKind, FavoritePosition, FavoriteRef, NavigationEdit, UserdataTableName,
    WorkspaceCollection, WorkspaceDb, WorkspaceTag,
};
use ui_tokens::ThemeMode;

#[test]
fn home_add_rows_follow_expansion_and_write_permissions() {
    for (section_open, folder_open, writable, favorite_add, folder_add) in [
        (true, true, true, true, true),
        (false, true, true, false, true),
        (true, false, true, true, false),
        (true, true, false, false, false),
    ] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.active_workspace_mut().catalog_read_only = !writable;
        if !section_open {
            state.toggle_home_section(HomeSection::Favorites);
        }
        if !folder_open {
            state.toggle_home_folder("f-eng");
        }
        let model = home_model(&mut state);
        let contains = |id| model.rows.iter().any(|row| row.id == id);
        assert_eq!(contains("mobile.home.section.favorites.add"), favorite_add);
        assert_eq!(contains("mobile.home.folder.f-eng.add"), folder_add);
    }
}

#[test]
fn recent_cards_order_unique_workspace_tags_and_count_only_valid_tags() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    ws.tags = ["a", "b", "c"].map(|id| (id.into(), id.into())).to_vec();
    ws.docs_mut().retain(|doc| doc.id == "doc-arch");
    for (ids, expected, more) in [
        (&["deleted", "c", "c"][..], &["c"][..], false),
        (&["b", "a", "b"][..], &["a", "b"][..], false),
        (&["c", "a", "b", "a"][..], &["a", "b"][..], true),
    ] {
        state
            .active_workspace_mut()
            .doc_mut("doc-arch")
            .unwrap()
            .tags = ids.iter().map(|id| (*id).into()).collect();
        let model = home_model(&mut state);
        let card = &model.recent[0];
        assert_eq!(
            card.tags
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(card.has_more_tags, more);
    }
}

#[test]
fn organize_keeps_mixed_sibling_order_and_root_document_placements() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let workspace = state.active_workspace_mut();
    let row = |id: &str, parent: Option<&str>, kind: &str, data: &str, index: &str| FolderRow {
        id: id.to_owned(),
        parent_id: parent.map(str::to_owned),
        folder_type: kind.to_owned(),
        data: data.to_owned(),
        index: index.to_owned(),
    };
    workspace.folder_rows = vec![
        row("parent", None, "folder", "Parent", "a1"),
        row("root-link", None, "doc", "doc-journal", "a0"),
        row("child", Some("parent"), "folder", "Child", "a1"),
        row("doc-a", Some("parent"), "doc", "doc-arch", "a0"),
        row("nested-doc", Some("child"), "doc", "doc-arch", "a0"),
        row("doc-b", Some("parent"), "doc", "doc-sync", "a2"),
    ];
    workspace.folder_revision += 1;
    let model = home_model(&mut state);
    let visible: Vec<_> = model
        .rows
        .iter()
        .filter(|row| {
            matches!(
                row.action,
                HomeRowAction::Folder(..) | HomeRowAction::OpenDoc(..)
            )
        })
        .filter_map(|row| {
            row.id
                .strip_prefix("mobile.home.folder.")
                .or_else(|| row.id.strip_prefix("mobile.home.placement."))
                .map(|id| (id, row.depth))
        })
        .collect();
    assert_eq!(
        visible,
        [
            ("root-link", 0),
            ("parent", 0),
            ("doc-a", 1),
            ("child", 1),
            ("nested-doc", 2),
            ("doc-b", 1)
        ]
    );
}

#[test]
fn favorites_projects_all_remote_types_in_order_and_invalidates_on_reorder() {
    let session = WorkspaceSession::new(
        "favorites-test",
        "tester",
        410,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        100,
    )
    .unwrap();
    let mut bridge = crate::MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    crate::show_session_workspace(&mut state, bridge.session());
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Quarterly Plan", None, 200)
        .unwrap();
    let folder = bridge
        .create_folder(&mut state, None, "Travel Notes", 210)
        .unwrap();
    for edit in [
        NavigationEdit::CreateTag(WorkspaceTag {
            id: "urgent".into(),
            name: "Urgent".into(),
            color: "#345678".into(),
        }),
        NavigationEdit::CreateCollection(WorkspaceCollection {
            id: "budget".into(),
            name: "Budget".into(),
            allow_list: vec![doc.id.as_str().into()],
            filters: Vec::new(),
        }),
    ] {
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .edit_navigation(&edit, 220)
            .unwrap();
    }
    let targets = [
        FavoriteRef::new(FavoriteKind::Doc, doc.id.as_str()),
        FavoriteRef::new(FavoriteKind::Folder, &folder),
        FavoriteRef::new(FavoriteKind::Collection, "budget"),
        FavoriteRef::new(FavoriteKind::Tag, "urgent"),
    ];
    let mut peer = WorkspaceDb::new("favorites-test", "tester", 411);
    for target in &targets {
        let update = peer
            .place_favorite(target, FavoritePosition::Last)
            .unwrap()
            .unwrap();
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .load_userdata_table(UserdataTableName::Favorite, &update)
            .unwrap();
    }
    assert!(bridge.sync_into_state(&mut state, 300));
    let favorite_rows = |model: &HomeModel| {
        model
            .rows
            .iter()
            .filter(|row| row.id.starts_with("mobile.home.fav."))
            .map(|row| row.title.clone())
            .collect::<Vec<_>>()
    };
    let model = home_model(&mut state);
    assert_eq!(
        favorite_rows(&model),
        ["Quarterly Plan", "Travel Notes", "Budget", "Urgent"]
    );
    let update = peer
        .place_favorite(&targets[3], FavoritePosition::First)
        .unwrap()
        .unwrap();
    bridge
        .session()
        .directory()
        .lock_directory()
        .db_mut()
        .load_userdata_table(UserdataTableName::Favorite, &update)
        .unwrap();
    assert!(
        bridge.sync_into_state(&mut state, 310),
        "reordering must repaint"
    );
    let model = home_model(&mut state);
    assert_eq!(
        favorite_rows(&model),
        ["Urgent", "Quarterly Plan", "Travel Notes", "Budget"]
    );
    let folder_row = model
        .rows
        .iter()
        .find(|row| row.title == "Travel Notes")
        .unwrap();
    assert!(activate_home_row(&mut state, folder_row));
    assert!(home_model(&mut state).rows.iter().any(|row| {
        matches!(&row.action, HomeRowAction::Add(HomeAdd::Folder(id)) if id == &folder)
    }));
}

#[test]
fn home_doc_icon_maps_modes_and_journal_dates_and_invalidates_on_day_rollover() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let mut doc = state.doc_by_id("doc-sync").unwrap().clone();
    for (mode, journal_date, expected_icon, expected_def) in [
        (DocMode::Page, None, HomeDocIcon::Page, icons::PAGE),
        (
            DocMode::Edgeless,
            None,
            HomeDocIcon::Edgeless,
            icons::EDGELESS,
        ),
        (
            DocMode::Page,
            Some("2026-11-24"),
            HomeDocIcon::Yesterday,
            icons::YESTERDAY,
        ),
        (
            DocMode::Edgeless,
            Some("2026-11-25"),
            HomeDocIcon::Today,
            icons::TODAY,
        ),
        (
            DocMode::Page,
            Some("2026-11-26"),
            HomeDocIcon::Tomorrow,
            icons::TOMORROW,
        ),
    ] {
        doc.primary_mode = mode;
        doc.journal_date = journal_date.map(str::to_owned);
        let icon = HomeDocIcon::from_doc(&doc, &state.today_date);
        assert_eq!(icon, expected_icon, "{mode:?} / {journal_date:?}");
        assert_eq!(icon.icon_def(), expected_def, "{mode:?} / {journal_date:?}");
        let linked = HomeDocIcon::from_linked_doc(&doc, &state.today_date);
        let (expected_linked, expected_linked_def) = match (mode, journal_date) {
            (DocMode::Page, None) => (HomeDocIcon::LinkedPage, icons::LINKED_PAGE),
            (DocMode::Edgeless, None) => (HomeDocIcon::LinkedEdgeless, icons::LINKED_EDGELESS),
            _ => (expected_icon, expected_def),
        };
        assert_eq!(
            linked, expected_linked,
            "linked {mode:?} / {journal_date:?}"
        );
        assert_eq!(
            linked.icon_def(),
            expected_linked_def,
            "linked {mode:?} / {journal_date:?}"
        );
    }

    {
        let ws = state.active_workspace_mut();
        ws.doc_mut("doc-journal").unwrap().is_favorite = true;
        ws.folder_rows.push(FolderRow {
            id: "l-journal-roll".into(),
            parent_id: Some("f-eng".into()),
            data: "doc-journal".into(),
            folder_type: "doc".into(),
            index: "a3".into(),
        });
        ws.folder_revision += 1;
    }
    let icon_for = |model: &HomeModel, id: &str| {
        model
            .rows
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| match &row.action {
                HomeRowAction::OpenDoc(_, _, icon, _) => Some(*icon),
                _ => None,
            })
    };
    for (today, expected) in [
        ("2026-11-24", HomeDocIcon::Tomorrow),
        ("2026-11-25", HomeDocIcon::Today),
        ("2026-11-26", HomeDocIcon::Yesterday),
    ] {
        state.today_date = today.into();
        let model = home_model(&mut state);
        assert_eq!(
            icon_for(&model, "mobile.home.fav.doc-journal"),
            Some(expected),
            "favorite journal icon when today={today}"
        );
        assert_eq!(
            icon_for(&model, "mobile.home.placement.l-journal-roll"),
            Some(expected),
            "organize journal icon when today={today}"
        );
    }
}

#[test]
fn tree_rows_distinguish_doc_modes_journals_and_tag_colors() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    ws.docs_mut()[0].primary_mode = DocMode::Edgeless;
    ws.docs_mut()[2].is_favorite = true;
    ws.folder_rows.push(FolderRow {
        id: "l-journal-eng".into(),
        parent_id: Some("f-eng".into()),
        data: "doc-journal".into(),
        folder_type: "doc".into(),
        index: "a2".into(),
    });
    ws.folder_revision += 1;
    let model = home_model(&mut state);
    let row_icon = |id: &str| {
        model
            .rows
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| match &row.action {
                HomeRowAction::OpenDoc(_, _, icon, _) => Some(*icon),
                _ => None,
            })
    };
    assert_eq!(
        row_icon("mobile.home.fav.doc-arch"),
        Some(HomeDocIcon::Edgeless)
    );
    assert_eq!(
        row_icon("mobile.home.fav.doc-sync"),
        Some(HomeDocIcon::Page)
    );
    assert_eq!(
        row_icon("mobile.home.placement.l-journal-eng"),
        Some(HomeDocIcon::Today)
    );
    let rust_color = model.rows.iter().find_map(|row| match &row.action {
        HomeRowAction::Tag(id, color) if id == "rust" => color.as_deref(),
        _ => None,
    });
    assert_eq!(rust_color, Some("var(--affine-palette-line-red)"));
}

#[test]
fn localized_home_copy_covers_empty_and_loading_states() {
    for locale in [Locale::ZhHans, Locale::Ar] {
        let mut state = seed_showcase_state(locale, ThemeMode::Dark, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.collections.clear();
        ws.tags.clear();
        ws.folder_rows.clear();
        ws.folder_revision += 1;
        for doc in ws.docs_mut() {
            doc.is_favorite = false;
            doc.body_preview.clear();
        }
        assert!(!Key::MobileHomeQuickSearch.t(locale).is_ascii());
        assert!(!HomeSection::Recent.title(locale).is_ascii());
        for (resolved, expected) in [
            (true, Key::MobileHomeNoFolders.t(locale)),
            (false, Key::MobileHomeLoadingFolders.t(locale)),
        ] {
            state.active_workspace_mut().folders_resolved = resolved;
            let model = home_model(&mut state);
            assert!(model.rows.iter().all(|row| match &row.action {
                HomeRowAction::Add(action) => row.title == action.key().t(locale),
                _ => !row.title.is_ascii(),
            }));
            assert!(model.rows.iter().any(|row| row.title == expected));
            assert!(
                model
                    .recent
                    .iter()
                    .all(|doc| doc.body_preview == Key::MobileHomeEmptyDoc.t(locale))
            );
            assert_eq!(
                model
                    .rows
                    .iter()
                    .any(|row| row.id == "mobile.home.section.organize.empty"),
                resolved
            );
        }
    }
}

#[test]
fn home_add_uses_the_js_labels_for_each_action() {
    for (locale, labels) in [
        (Locale::En, ["New doc", "New doc", "New linked doc"]),
        (Locale::ZhTw, ["新頁面", "新建文件", "添加連結文件"]),
        (Locale::ZhHk, ["新頁面", "新建文件", "添加連結文件"]),
        (Locale::ZhHans, ["新建文档", "新建文档", "添加链接文档"]),
    ] {
        for (action, expected) in [
            HomeAdd::Favorite,
            HomeAdd::Folder("folder".into()),
            HomeAdd::LinkedDoc("doc".into()),
        ]
        .into_iter()
        .zip(labels)
        {
            assert_eq!(action.key().t(locale), expected);
        }
    }
}

#[test]
fn home_row_geometry_uses_section_and_document_heights() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    // The collapsed Recent section has a 25 px title and 32 px bottom padding.
    state.toggle_home_section(HomeSection::Recent);
    let model = home_model(&mut state);
    let geometry = HomeGeometry::new(200.0, 0.0, &model);
    let title_center = |section: HomeSection| section.top_padding() + RECENT_HEADER_H / 2.0;
    let recent = TOP_H + title_center(HomeSection::Recent);
    let favorites = geometry.row_top(&model, 0) + title_center(HomeSection::Favorites);
    assert_eq!(favorites - recent, 57.0);
    let organize = model
        .rows
        .iter()
        .position(|row| row.id == HomeSection::Organize.id())
        .unwrap();
    let last_favorite_bottom =
        geometry.row_top(&model, organize - 1) + model.rows[organize - 1].height();
    assert_eq!(
        geometry.row_top(&model, organize) + title_center(HomeSection::Organize)
            - last_favorite_bottom,
        44.5
    );
    for (section, open, closed) in [
        (HomeSection::Favorites, 33.0, 25.0),
        (HomeSection::Organize, 65.0, 57.0),
        (HomeSection::Collections, 65.0, 57.0),
        (HomeSection::Tags, 65.0, 57.0),
    ] {
        for expected in [open, closed] {
            let model = home_model(&mut state);
            let geometry = HomeGeometry::new(200.0, 0.0, &model);
            let index = model
                .rows
                .iter()
                .position(|row| row.id == section.id())
                .unwrap();
            assert_eq!(model.rows[index].height(), expected);
            if index + 1 < model.rows.len() {
                assert_eq!(
                    geometry.row_top(&model, index + 1) - geometry.row_top(&model, index),
                    expected
                );
            }
            state.toggle_home_section(section);
        }
    }
    let model = home_model(&mut state);
    assert!(
        model
            .rows
            .iter()
            .filter(|row| !matches!(row.action, HomeRowAction::Section(..)))
            .all(|row| row.height() == 48.0)
    );
}

#[test]
fn document_disclosure_is_scoped_to_the_row_and_stops_cycles() {
    use blocksuite_playground_doc::refs::{DocRefEdge, OutboundRefKind};
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let workspace = state.active_workspace_mut();
    for (source, target) in [("doc-arch", "doc-sync"), ("doc-sync", "doc-arch")] {
        let doc = workspace.doc_mut(source).unwrap();
        doc.outgoing_edges = vec![DocRefEdge {
            source_doc_id: source.into(),
            target_doc_id: target.into(),
            source_block_id: "ref".into(),
            kind: OutboundRefKind::InlineMention,
        }];
    }
    let model = home_model(&mut state);
    let favorite = model
        .rows
        .iter()
        .find(|row| row.id == "mobile.home.fav.doc-arch")
        .unwrap();
    assert_eq!(favorite.disclosure(), Some(false));
    assert!(state.toggle_home_disclosure(favorite));
    let expanded = home_model(&mut state);
    let linked = expanded
        .rows
        .iter()
        .find(|row| row.id.ends_with("/doc-doc-sync"))
        .unwrap();
    assert!(linked.depth > favorite.depth);
    assert!(
        expanded
            .rows
            .iter()
            .any(|row| row.id == "mobile.home.fav.doc-arch.add")
    );
    assert!(state.toggle_home_disclosure(linked));
    let expanded = home_model(&mut state);
    let cycle = expanded
        .rows
        .iter()
        .find(|row| row.id.ends_with("/doc-doc-sync/doc-doc-arch"))
        .unwrap();
    assert_eq!(cycle.disclosure(), None);
    assert!(!state.toggle_home_disclosure(cycle));
    assert!(expanded.rows.iter().filter(|row| {
        matches!(&row.action, HomeRowAction::OpenDoc(id, Origin::Placement { .. }, ..) if id == "doc-arch")
    }).all(|row| row.disclosure() == Some(false)));
    state
        .active_workspace_mut()
        .set_doc_role("doc-arch", crate::state::DocRole::Reader);
    let readonly = home_model(&mut state);
    assert!(
        !readonly
            .rows
            .iter()
            .any(|row| row.id == "mobile.home.fav.doc-arch.add")
    );
    assert!(
        readonly
            .rows
            .iter()
            .any(|row| row.id.ends_with("/doc-doc-sync"))
    );
}

#[test]
fn home_disclosure_reuses_other_branches_and_does_no_scroll_derivation() {
    use blocksuite_playground_doc::refs::{DocRefEdge, OutboundRefKind};
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    let prototype = ws.doc("doc-arch").unwrap().clone();
    let chain = |index| format!("scale-{index:04}");
    let edge = |source: String, target: String| DocRefEdge {
        source_doc_id: source,
        target_doc_id: target,
        source_block_id: "ref".into(),
        kind: OutboundRefKind::InlineMention,
    };
    ws.doc_mut("doc-arch").unwrap().outgoing_edges = vec![edge("doc-arch".into(), chain(0))];
    ws.docs_mut().extend((0..1000).map(|index| MobileDocRecord {
        id: chain(index),
        outgoing_edges: vec![edge(chain(index), chain(index + 1))],
        ..prototype.clone()
    }));
    let before = home_model(&mut state);
    let root = before
        .rows
        .iter()
        .find(|row| row.id == "mobile.home.fav.doc-arch")
        .unwrap();
    let stable = before
        .rows
        .iter()
        .find(|row| row.id == HomeSection::Organize.id())
        .unwrap();
    let builds = state.work_stats().home_builds;
    assert!(state.toggle_home_disclosure(root));
    let mut path = root.id.clone();
    for index in 0..24 {
        path.push_str(&format!("/doc-{}", chain(index)));
        let model = home_model(&mut state);
        let row = model.rows.iter().find(|row| row.id == path).unwrap();
        assert!(state.toggle_home_disclosure(row));
    }
    let after = home_model(&mut state);
    assert!(Arc::ptr_eq(
        stable,
        after.rows.iter().find(|row| row.id == stable.id).unwrap()
    ));
    for scroll in [0.0, 300.0, 900.0, 30_000.0] {
        state.home_scroll_y = scroll;
        let model = home_model(&mut state);
        let geometry = HomeGeometry::new(600.0, scroll, &model);
        assert!(geometry.tree_window(&model).visible_range.len() < 25);
        assert!(Arc::ptr_eq(&after, &model));
    }
    assert_eq!(state.work_stats().home_builds, builds);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn persisted_home_expansions_are_scoped_pruned_and_discarded() {
    let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
    let dir = std::env::temp_dir().join(format!("affine-home-expansion-{nonce}"));
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.active_workspace_mut().scope.server_endpoint = "https://app.affine.pro".into();
    state.active_workspace_mut().scope.account_id = "test-account".into();
    let original_scope = state.active_workspace().scope.clone();
    state.home.bind_expansion_dir(&original_scope, dir.clone());
    let model = home_model(&mut state);
    let doc = model
        .rows
        .iter()
        .find(|row| row.id == "mobile.home.fav.doc-arch")
        .unwrap();
    assert!(state.toggle_home_disclosure(doc));
    state.home.expansion.overrides.extend([
        ("mobile.home.fav.doc-arch/doc-deleted".into(), 2),
        ("mobile.home.folder.deleted".into(), 3),
    ]);
    state.persist_home_expansion();
    assert_eq!(state.home.expansion.overrides.len(), 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    for (account, expected) in [
        (original_scope.account_id.as_str(), true),
        ("other-account", false),
    ] {
        let mut restored = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        restored.active_workspace_mut().scope.server_endpoint =
            original_scope.server_endpoint.clone();
        restored.active_workspace_mut().scope.account_id = account.to_owned();
        let scope = restored.active_workspace().scope.clone();
        restored.home.bind_expansion_dir(&scope, dir.clone());
        let model = home_model(&mut restored);
        assert_eq!(
            model
                .rows
                .iter()
                .find(|row| row.id == doc.id)
                .unwrap()
                .disclosure(),
            Some(expected),
        );
    }
    let account = affine_store::AccountScope {
        origin: affine_store::CanonicalOrigin::parse(&original_scope.server_endpoint).unwrap(),
        user_id: original_scope.account_id.clone(),
    };
    let offscreen_scope = affine_client::Scope::new(
        &account.user_id,
        account.origin.as_str(),
        "another-workspace",
    );
    state.home.switch_workspace(&offscreen_scope);
    state.active_workspace_mut().scope = offscreen_scope;
    state.toggle_home_section(HomeSection::Recent);
    state.persist_home_expansion();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);

    state
        .home
        .discard_expansions(&account, Some(&original_scope.workspace_id));
    assert!(
        state
            .home
            .expansion
            .collapsed_sections
            .contains(&HomeSection::Recent)
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    state.home.discard_expansions(&account, None);
    assert!(state.home.expansion.collapsed_sections.is_empty());
    std::fs::remove_dir(dir).unwrap();
}
