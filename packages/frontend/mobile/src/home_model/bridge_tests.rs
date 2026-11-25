use super::*;
use crate::showcase::seed_showcase_state;
use affine_client::{HostKind, WorkspaceSession};
use affine_store::workspace_db::{
    FavoriteKind, FavoritePosition, FavoriteRef, UserdataTableName, WorkspaceDb,
};
use ui_tokens::ThemeMode;

#[test]
fn live_home_add_creates_and_opens_with_shared_writes() {
    use blocksuite_playground_doc::refs::extract_outbound_doc_refs;
    for kind in ["favorite", "folder", "linked"] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let mut bridge = crate::MobileWorkspaceBridge::new(
            WorkspaceSession::new(
                state.active_workspace_id(),
                "tester",
                410,
                HostKind::Native,
                "local",
                "https://app.affine.pro",
                100,
            )
            .unwrap(),
        );
        let (parent, pending) = bridge
            .create_and_open_document(&mut state, "Parent", None, 200)
            .unwrap();
        bridge
            .session_mut()
            .enqueue_pending_persist_updates(pending);
        let folder = bridge
            .create_folder(&mut state, None, "Folder", 210)
            .unwrap();
        let first = bridge
            .create_and_open_document_in_folder(&mut state, "First", Some(&folder), None, 220)
            .unwrap();
        let parent_id = parent.id.as_str();
        let action = match kind {
            "favorite" => HomeAdd::Favorite,
            "folder" => HomeAdd::Folder(folder.clone()),
            _ => HomeAdd::LinkedDoc(parent_id.into()),
        };
        state.switch_tab(crate::MobileTab::Home, 0.0);
        assert!(
            bridge.create_home_doc(&mut state, &action, 230).unwrap(),
            "{kind}"
        );
        let id = state.page_doc_id().unwrap();
        assert_ne!(id, parent_id);
        match action {
            HomeAdd::Favorite => assert_eq!(
                bridge.session().favorites()[0].target,
                FavoriteRef::new(FavoriteKind::Doc, id)
            ),
            HomeAdd::Folder(_) => {
                let mut rows: Vec<_> = state
                    .active_workspace()
                    .folder_rows
                    .iter()
                    .filter(|row| row.parent_id.as_deref() == Some(folder.as_str()))
                    .collect();
                rows.sort_by_key(|row| &row.index);
                assert_eq!(rows[0].data, id);
                assert_eq!(rows[1].data, first.id.as_str());
            }
            HomeAdd::LinkedDoc(_) => {
                let page = bridge.session().doc_snapshot(parent_id).unwrap();
                let edges = extract_outbound_doc_refs(&page);
                assert!(
                    edges.iter().any(|edge| edge.target_doc_id == id),
                    "{edges:?}"
                );
            }
        }
        state.active_workspace_mut().catalog_read_only = true;
        assert!(!bridge.create_home_doc(&mut state, &action, 240).unwrap());
    }
}

fn live_home() -> (MobileAppState, crate::MobileWorkspaceBridge) {
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let session = WorkspaceSession::new(
        state.active_workspace_id(),
        "tester",
        410,
        HostKind::Native,
        "local",
        "",
        100,
    )
    .unwrap();
    (state, crate::MobileWorkspaceBridge::new(session))
}

#[test]
fn home_link_creation_keeps_and_opens_the_new_page_without_a_note_or_placement() {
    use blocksuite_playground_doc::session::PageDocSession;
    for scenario in ["parent-without-note", "placement-depth-limit"] {
        let (mut state, mut bridge) = live_home();
        let (parent, pending) = bridge
            .create_and_open_document(&mut state, "Parent", None, 200)
            .unwrap();
        bridge
            .session_mut()
            .enqueue_pending_persist_updates(pending);
        let parent = parent.id.to_string();
        let action = if scenario == "parent-without-note" {
            let mut page = PageDocSession::new(&parent, 411).unwrap();
            page.apply_remote_update_v1(&bridge.session().doc_update_v1(&parent).unwrap())
                .unwrap();
            let deletion = page
                .delete_block_subtree("root", "note-1", 210)
                .unwrap()
                .unwrap();
            bridge
                .session_mut()
                .merge_local_doc_update(&parent, &deletion.update, 210)
                .unwrap();
            HomeAdd::LinkedDoc(parent.clone())
        } else {
            let mut folder = None;
            for depth in 0..affine_client::organize::MAX_FOLDER_DEPTH {
                folder = Some(
                    bridge
                        .create_folder(&mut state, folder.as_deref(), "Folder", 300 + depth as i64)
                        .unwrap(),
                );
            }
            HomeAdd::Folder(folder.unwrap())
        };
        bridge.sync_into_state(&mut state, 400);
        assert!(action.permitted(&state), "{scenario}");
        let parent_bytes = bridge.session().doc_update_v1(&parent).unwrap();
        let original_rows = state.active_workspace().folder_rows.clone();
        assert!(
            bridge.create_home_doc(&mut state, &action, 410).unwrap(),
            "{scenario}"
        );
        let child = state.page_doc_id().unwrap().to_owned();
        assert_ne!(child, parent);
        for _ in 0..2 {
            bridge.sync_into_state(&mut state, 420);
            assert_eq!(
                state
                    .active_workspace()
                    .docs()
                    .iter()
                    .filter(|doc| doc.id == child)
                    .count(),
                1,
                "{scenario}",
            );
            assert_eq!(
                state.active_workspace().folder_rows,
                original_rows,
                "{scenario}"
            );
            assert_eq!(
                bridge.session().doc_update_v1(&parent),
                Some(parent_bytes.clone()),
                "{scenario}"
            );
            assert!(
                state
                    .active_workspace()
                    .link_graph
                    .inbound_edges(&child)
                    .is_empty()
            );
        }
    }
}

#[test]
fn remote_trash_and_restore_project_the_latest_outgoing_edges() {
    use blocksuite_playground_doc::session::PageDocSession;
    for edit_while_trashed in [false, true] {
        let (mut state, mut bridge) = live_home();
        let mut create = |title| {
            let (doc, pending) = bridge
                .create_and_open_document(&mut state, title, None, 200)
                .unwrap();
            bridge
                .session_mut()
                .enqueue_pending_persist_updates(pending);
            doc.id.to_string()
        };
        let source = create("Source");
        let target = create("Target");
        let next = create("Next");
        let mut page = PageDocSession::new(&source, 411).unwrap();
        page.apply_remote_update_v1(&bridge.session().doc_update_v1(&source).unwrap())
            .unwrap();
        let bytes =
            affine_client::links::append_linked_doc(&mut page, "note-1", &target, "link-1", 210)
                .unwrap()
                .unwrap();
        assert!(page.undo().unwrap().is_none());
        bridge
            .session_mut()
            .merge_local_doc_update(&source, &bytes, 210)
            .unwrap();
        bridge.sync_into_state(&mut state, 210);
        assert_eq!(
            state
                .active_workspace()
                .link_graph
                .inbound_edges(&target)
                .len(),
            1
        );

        let root = bridge
            .session()
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .unwrap();
        let mut peer =
            WorkspaceDb::from_root_update_v1(state.active_workspace_id(), "peer", 412, &root, &[])
                .unwrap();
        let trash = peer.trash_page(&source, 220).unwrap().unwrap();
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .apply_remote_root_update(&trash)
            .unwrap();
        bridge.sync_into_state(&mut state, 220);
        assert!(state.doc_by_id(&source).unwrap().trashed);
        assert!(
            state
                .active_workspace()
                .link_graph
                .inbound_edges(&target)
                .is_empty()
        );
        assert!(
            state
                .active_workspace()
                .link_graph
                .outbound_edges(&source)
                .is_empty()
        );

        if edit_while_trashed {
            let bytes =
                affine_client::links::append_linked_doc(&mut page, "note-1", &next, "link-2", 230)
                    .unwrap()
                    .unwrap();
            bridge
                .session_mut()
                .merge_local_doc_update(&source, &bytes, 230)
                .unwrap();
            bridge.sync_into_state(&mut state, 230);
            assert!(
                state
                    .active_workspace()
                    .link_graph
                    .inbound_edges(&next)
                    .is_empty()
            );
            assert!(
                state
                    .active_workspace()
                    .link_graph
                    .outbound_edges(&source)
                    .is_empty()
            );
        }

        let restore = peer.restore_page(&source).unwrap().unwrap();
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .apply_remote_root_update(&restore)
            .unwrap();
        bridge.sync_into_state(&mut state, 240);
        let graph = &state.active_workspace().link_graph;
        assert!(!state.doc_by_id(&source).unwrap().trashed);
        assert_eq!(graph.inbound_edges(&target).len(), 1);
        assert_eq!(
            graph.inbound_edges(&next).len(),
            usize::from(edit_while_trashed)
        );
        assert_eq!(
            graph.outbound_edges(&source).len(),
            1 + usize::from(edit_while_trashed)
        );
    }
}

fn mount_cloud_fixture(state: &mut MobileAppState, user: &str) -> affine_store::AccountScope {
    use crate::state::{MobileAccountInfo, workspace_account_scope};
    use affine_client::AccountAccess;

    let ws = state.active_workspace_mut();
    ws.summary.is_cloud = true;
    ws.scope.server_endpoint = "https://app.affine.pro".into();
    ws.scope.account_id = user.into();
    ws.store_backed = true;
    let scope = workspace_account_scope(ws).unwrap();
    state.cloud.accounts.insert(
        scope.clone(),
        MobileAccountInfo {
            scope: scope.clone(),
            display_name: "Test".into(),
            email: "test@example.com".into(),
            server_id: "official".into(),
            plan_label: String::new(),
            access: AccountAccess::Active,
        },
    );
    scope
}

#[test]
fn home_add_rows_and_writes_require_the_active_connected_account() {
    use affine_client::WorkspaceSyncStatus;

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let scope = mount_cloud_fixture(&mut state, "account-a");
    state
        .active_workspace_mut()
        .mark_outbound_refs_ready("doc-arch");
    let other = affine_store::AccountScope {
        user_id: "account-b".into(),
        ..scope.clone()
    };
    let space = state.active_workspace_id().to_owned();
    let session = WorkspaceSession::new(
        &space,
        &other.user_id,
        410,
        HostKind::Native,
        "official",
        "https://app.affine.pro",
        100,
    )
    .unwrap();
    let mut wrong_bridge = crate::MobileWorkspaceBridge::new(session);
    let model = home_model(&mut state);
    let doc = model
        .rows
        .iter()
        .find(|row| row.id == "mobile.home.fav.doc-arch")
        .unwrap();
    assert!(state.toggle_home_disclosure(doc));

    for (bound, sync_status, visible) in [
        (other, WorkspaceSyncStatus::Offline, false),
        (scope.clone(), WorkspaceSyncStatus::PermissionRevoked, false),
        (scope, WorkspaceSyncStatus::Offline, true),
    ] {
        state.home.write_binding = Some((space.clone(), Some(bound)));
        state.active_workspace_mut().sync_status = sync_status;
        let model = home_model(&mut state);
        for id in [
            "mobile.home.section.favorites.add",
            "mobile.home.folder.f-eng.add",
            "mobile.home.fav.doc-arch.add",
        ] {
            assert_eq!(model.rows.iter().any(|row| row.id == id), visible, "{id}");
        }
        for action in [
            HomeAdd::Favorite,
            HomeAdd::Folder("f-eng".into()),
            HomeAdd::LinkedDoc("doc-arch".into()),
        ] {
            assert!(
                !wrong_bridge
                    .create_home_doc(&mut state, &action, 200)
                    .unwrap()
            );
        }
    }
}

#[test]
fn home_linked_add_requires_the_current_cloud_snapshot_even_after_reconnect() {
    use affine_client::EditorDocMode;
    use blocksuite_playground_doc::session::PageDocSession;

    for previously_expanded in [false, true] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let account = mount_cloud_fixture(&mut state, "tester");
        let old_session = WorkspaceSession::new(
            state.active_workspace_id(),
            &account.user_id,
            410,
            HostKind::Native,
            "official",
            account.origin.as_str(),
            190,
        )
        .unwrap();
        let mut bridge = crate::MobileWorkspaceBridge::new(old_session);
        state.home.write_binding = Some((
            state.active_workspace_id().to_owned(),
            Some(account.clone()),
        ));
        let (parent, _) = bridge
            .session_mut()
            .create_document(
                "Cloud parent",
                EditorDocMode::Page,
                Some("cloud-parent"),
                200,
            )
            .unwrap();
        let parent = parent.id.to_string();
        bridge
            .session_mut()
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, &parent),
                FavoritePosition::First,
                201,
            )
            .unwrap();
        let mut arrived = PageDocSession::new(&parent, 411).unwrap();
        arrived
            .apply_remote_update_v1(&bridge.session().doc_update_v1(&parent).unwrap())
            .unwrap();
        let row_id = format!("mobile.home.fav.{parent}");
        let add_id = format!("{row_id}.add");
        let action = HomeAdd::LinkedDoc(parent.clone());
        if previously_expanded {
            bridge.sync_into_state(&mut state, 210);
            let model = home_model(&mut state);
            let row = model.rows.iter().find(|row| row.id == row_id).unwrap();
            assert!(state.toggle_home_disclosure(row));
            state.persist_home_expansion();
            assert!(
                home_model(&mut state)
                    .rows
                    .iter()
                    .any(|row| row.id == add_id)
            );
            assert!(
                !state
                    .active_workspace()
                    .doc_crdt_updates()
                    .contains_key(&parent)
            );
            state.select_workspace(1, 215.0);
            state.select_workspace(0, 216.0);
        }

        // The receiving session starts with only root metadata and the favorites table.
        let (root, favorites) = {
            let dir = bridge.session().directory().lock_directory();
            let db = dir.db();
            let name = UserdataTableName::Favorite;
            let update = db.userdata_table(name).unwrap().encode_update_v1().unwrap();
            (db.root().encode_update_v1().unwrap(), update)
        };
        let mut remote_db = WorkspaceDb::from_root_update_v1(
            state.active_workspace_id(),
            "tester",
            412,
            &root,
            &[],
        )
        .unwrap();
        remote_db
            .load_userdata_table(UserdataTableName::Favorite, &favorites)
            .unwrap();
        let session = WorkspaceSession::from_workspace_db(
            remote_db,
            412,
            HostKind::Native,
            "official",
            account.origin.as_str(),
            220,
        )
        .unwrap();
        let mut remote = crate::MobileWorkspaceBridge::new(session);
        state.home.write_binding = Some((state.active_workspace_id().to_owned(), Some(account)));
        remote.sync_into_state(&mut state, 220);
        let row = home_model(&mut state)
            .rows
            .iter()
            .find(|row| row.id == row_id)
            .unwrap()
            .clone();
        assert_eq!(row.disclosure(), Some(previously_expanded));
        if !previously_expanded {
            assert!(state.toggle_home_disclosure(&row));
        }
        assert!(remote.session().doc_update_v1(&parent).is_none());
        assert!(
            home_model(&mut state)
                .rows
                .iter()
                .all(|row| row.id != add_id)
        );
        assert!(!remote.create_home_doc(&mut state, &action, 230).unwrap());

        // A stale shell marker cannot stand in for the snapshot in the current session.
        let before_count = state.active_workspace().docs().len();
        state
            .active_workspace_mut()
            .mark_outbound_refs_ready(&parent);
        assert!(action.permitted(&state));
        assert!(!remote.create_home_doc(&mut state, &action, 235).unwrap());
        assert_eq!(state.active_workspace().docs().len(), before_count);
        state.active_workspace_mut().forget_outbound_refs(&parent);

        remote.session_mut().register_loaded_doc(&parent, arrived);
        remote.sync_into_state(&mut state, 240);
        assert!(
            home_model(&mut state)
                .rows
                .iter()
                .any(|row| row.id == add_id)
        );
        assert!(remote.create_home_doc(&mut state, &action, 250).unwrap());
        let child = state.page_doc_id().unwrap();
        let edges = state.active_workspace().link_graph.outbound_edges(&parent);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].target_doc_id, child);
    }
}

#[test]
fn home_rejects_an_outgoing_snapshot_from_a_revoked_account() {
    use affine_client::{EditorDocMode, Scope};
    use blocksuite_playground_doc::session::PageDocSession;

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let account = mount_cloud_fixture(&mut state, "account-a");
    let workspace_id = state.active_workspace_id().to_owned();
    let mut session = WorkspaceSession::new(
        &workspace_id,
        &account.user_id,
        410,
        HostKind::Native,
        "official",
        account.origin.as_str(),
        100,
    )
    .unwrap();
    let (source, _) = session
        .create_document("Source", EditorDocMode::Page, Some("source"), 110)
        .unwrap();
    let (target, _) = session
        .create_document("Target", EditorDocMode::Page, Some("target"), 120)
        .unwrap();
    let mut old = crate::MobileWorkspaceBridge::new(session);
    state.home.write_binding = Some((workspace_id.clone(), Some(account.clone())));
    old.sync_into_state(&mut state, 130);
    let new_scope = Scope::new("account-b", account.origin.as_str(), &workspace_id);
    let new_summary = state.active_workspace().summary.clone();
    let mut replacement =
        crate::state::WorkspaceData::empty(new_scope, new_summary, state.locale());
    replacement
        .docs_mut()
        .extend(state.active_workspace().docs().iter().cloned());
    state.workspace_store.push(replacement);
    state.revoke_access(&account, Some(&workspace_id), 140.0);
    let replacement_idx = state
        .workspace_store
        .iter()
        .position(|ws| ws.scope.account_id == "account-b")
        .unwrap();
    state.select_workspace(replacement_idx, 150.0);

    let mut page = PageDocSession::new(source.id.as_str(), 411).unwrap();
    page.apply_remote_update_v1(&old.session().doc_update_v1(source.id.as_str()).unwrap())
        .unwrap();
    let update = affine_client::links::append_linked_doc(
        &mut page,
        "note-1",
        target.id.as_str(),
        "late-link",
        160,
    )
    .unwrap()
    .unwrap();
    old.session_mut()
        .merge_local_doc_update(source.id.as_str(), &update, 160)
        .unwrap();
    old.sync_into_state(&mut state, 160);
    assert_eq!(state.active_workspace().scope.account_id, "account-b");
    assert!(state.outgoing_link_targets(source.id.as_str()).is_empty());
    assert!(
        state
            .active_workspace()
            .link_graph
            .inbound_edges(target.id.as_str())
            .is_empty()
    );
}

#[test]
fn home_restores_outbound_refs_ready_on_unchanged_stored_read_after_restart() {
    use blocksuite_playground_doc::refs::{DocRefEdge, OutboundRefKind};

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.home.write_binding = Some((state.active_workspace_id().to_owned(), None));
    let parent = "doc-sync";
    let child = "doc-arch";
    let ws = state.active_workspace_mut();
    ws.store_backed = true;
    ws.previews
        .show(std::collections::BTreeSet::from([parent.to_owned()]));
    let epoch0 = ws.previews.epoch();
    let edge = vec![DocRefEdge {
        source_doc_id: parent.into(),
        target_doc_id: child.into(),
        source_block_id: "note-1".into(),
        kind: OutboundRefKind::EmbedLinkedDoc,
    }];
    assert_eq!(
        ws.apply_stored_reads_with_edges(
            epoch0,
            0,
            vec![(
                parent.to_owned(),
                crate::state::StoredRead::Page {
                    clock_ms: 100,
                    text: "Summary".into(),
                },
                Some(edge),
            )],
            0.0,
        ),
        1
    );
    assert!(state.active_workspace().outbound_refs_are_ready(parent));

    let row_id = format!("mobile.home.fav.{parent}");
    let row = home_model(&mut state)
        .rows
        .iter()
        .find(|row| row.id == row_id)
        .unwrap()
        .clone();
    assert!(state.toggle_home_disclosure(&row));

    state.active_workspace_mut().restart_previews();
    assert!(!state.active_workspace().outbound_refs_are_ready(parent));

    let ws = state.active_workspace_mut();
    let epoch1 = ws.previews.epoch();
    assert_eq!(
        ws.apply_stored_reads_with_edges(
            epoch1,
            0,
            vec![(parent.to_owned(), crate::state::StoredRead::Unchanged, None)],
            0.0,
        ),
        1
    );
    assert!(state.active_workspace().outbound_refs_are_ready(parent));

    let rows = &home_model(&mut state).rows;
    assert!(
        rows.iter()
            .any(|row| row.id == format!("{row_id}/doc-{child}"))
    );
    assert!(rows.iter().any(|row| row.id == format!("{row_id}.add")));
}
