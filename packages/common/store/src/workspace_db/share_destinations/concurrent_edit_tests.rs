use y_octo::YTypeKind;

use super::*;

const SPACE: &str = "ws";

fn fork(client_id: u64, update: &[u8]) -> WorkspaceRootDoc {
    WorkspaceRootDoc::from_update_v1(SPACE, client_id, update).unwrap()
}

fn assert_after_exchange(
    mut a: WorkspaceRootDoc,
    a_frame: &[u8],
    mut b: WorkspaceRootDoc,
    b_frame: &[u8],
    assert_state: impl Fn(&WorkspaceRootDoc),
) {
    b.apply_remote_update(a_frame).unwrap();
    a.apply_remote_update(b_frame).unwrap();
    for replica in [a, b] {
        assert_state(&replica);
        let cold = fork(30, &replica.encode_update_v1().unwrap());
        assert_state(&cold);
        assert!(!cold.has_local_writeback().unwrap());
    }
}

fn create_destinations(doc: &mut WorkspaceRootDoc, id: &str) -> [Vec<u8>; 2] {
    let tag_update = doc.define_tag(id, id, "#1e96eb", 1).unwrap().unwrap();
    let collection_update = doc
        .define_collection(&format!("col-{id}"), id)
        .unwrap()
        .unwrap();
    [tag_update, collection_update]
}

fn assert_destinations(doc: &WorkspaceRootDoc, ids: &[&str]) {
    let mut tags = doc.navigation_tags().unwrap().unwrap();
    tags.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(
        tags,
        ids.iter()
            .map(|id| WorkspaceTag {
                id: (*id).into(),
                name: (*id).into(),
                color: "#1e96eb".into(),
            })
            .collect::<Vec<_>>()
    );
    let mut collections = doc.navigation_collections().unwrap().unwrap();
    collections.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(
        collections,
        ids.iter()
            .map(|id| WorkspaceCollection {
                id: format!("col-{id}"),
                name: (*id).into(),
                allow_list: vec![],
                filters: vec![],
            })
            .collect::<Vec<_>>()
    );
}

#[test]
fn first_offline_tags_and_collections_survive_both_merge_orders() {
    let mut seed = WorkspaceRootDoc::new(SPACE, 1);
    let initial = seed.initialize_meta().unwrap().unwrap();
    let state_vector = seed.encode_state_vector_v1().unwrap();
    for (a_id, b_id) in [(10, 20), (20, 10)] {
        let mut a = fork(a_id, &initial);
        let mut b = fork(b_id, &initial);
        create_destinations(&mut a, "one");
        create_destinations(&mut b, "two");
        let a_frame = a.encode_diff_v1(&state_vector).unwrap();
        let b_frame = b.encode_diff_v1(&state_vector).unwrap();
        assert_after_exchange(a, &a_frame, b, &b_frame, |doc| {
            assert_destinations(doc, &["one", "two"]);
        });
    }
}

// Yjs 13.6.21 updates with shared collection rows and four allowList shapes.
const ARRAY_ALLOW_LIST: &[u8] = &[
    1, 8, 197, 254, 5, 0, 39, 1, 4, 109, 101, 116, 97, 5, 112, 97, 103, 101, 115, 0, 39, 1, 7, 115,
    101, 116, 116, 105, 110, 103, 11, 99, 111, 108, 108, 101, 99, 116, 105, 111, 110, 115, 0, 7, 0,
    197, 254, 5, 1, 1, 40, 0, 197, 254, 5, 2, 2, 105, 100, 1, 119, 1, 99, 40, 0, 197, 254, 5, 2, 4,
    110, 97, 109, 101, 1, 119, 8, 79, 114, 105, 103, 105, 110, 97, 108, 40, 0, 197, 254, 5, 2, 10,
    99, 117, 115, 116, 111, 109, 77, 101, 116, 97, 1, 119, 4, 107, 101, 101, 112, 39, 0, 197, 254,
    5, 2, 9, 97, 108, 108, 111, 119, 76, 105, 115, 116, 0, 8, 0, 197, 254, 5, 6, 1, 119, 3, 111,
    108, 100, 0,
];
const PLAIN_ALLOW_LIST: &[u8] = &[
    1, 7, 197, 254, 5, 0, 39, 1, 4, 109, 101, 116, 97, 5, 112, 97, 103, 101, 115, 0, 39, 1, 7, 115,
    101, 116, 116, 105, 110, 103, 11, 99, 111, 108, 108, 101, 99, 116, 105, 111, 110, 115, 0, 7, 0,
    197, 254, 5, 1, 1, 40, 0, 197, 254, 5, 2, 2, 105, 100, 1, 119, 1, 99, 40, 0, 197, 254, 5, 2, 4,
    110, 97, 109, 101, 1, 119, 8, 79, 114, 105, 103, 105, 110, 97, 108, 40, 0, 197, 254, 5, 2, 10,
    99, 117, 115, 116, 111, 109, 77, 101, 116, 97, 1, 119, 4, 107, 101, 101, 112, 40, 0, 197, 254,
    5, 2, 9, 97, 108, 108, 111, 119, 76, 105, 115, 116, 1, 117, 1, 119, 3, 111, 108, 100, 0,
];
const MISSING_ALLOW_LIST: &[u8] = &[
    1, 6, 197, 254, 5, 0, 39, 1, 4, 109, 101, 116, 97, 5, 112, 97, 103, 101, 115, 0, 39, 1, 7, 115,
    101, 116, 116, 105, 110, 103, 11, 99, 111, 108, 108, 101, 99, 116, 105, 111, 110, 115, 0, 7, 0,
    197, 254, 5, 1, 1, 40, 0, 197, 254, 5, 2, 2, 105, 100, 1, 119, 1, 99, 40, 0, 197, 254, 5, 2, 4,
    110, 97, 109, 101, 1, 119, 8, 79, 114, 105, 103, 105, 110, 97, 108, 40, 0, 197, 254, 5, 2, 10,
    99, 117, 115, 116, 111, 109, 77, 101, 116, 97, 1, 119, 4, 107, 101, 101, 112, 0,
];

const NULL_ALLOW_LIST: &[u8] = &[
    1, 7, 197, 254, 5, 0, 39, 1, 4, 109, 101, 116, 97, 5, 112, 97, 103, 101, 115, 0, 39, 1, 7, 115,
    101, 116, 116, 105, 110, 103, 11, 99, 111, 108, 108, 101, 99, 116, 105, 111, 110, 115, 0, 7, 0,
    197, 254, 5, 1, 1, 40, 0, 197, 254, 5, 2, 2, 105, 100, 1, 119, 1, 99, 40, 0, 197, 254, 5, 2, 4,
    110, 97, 109, 101, 1, 119, 8, 79, 114, 105, 103, 105, 110, 97, 108, 40, 0, 197, 254, 5, 2, 10,
    99, 117, 115, 116, 111, 109, 77, 101, 116, 97, 1, 119, 4, 107, 101, 101, 112, 40, 0, 197, 254,
    5, 2, 9, 97, 108, 108, 111, 119, 76, 105, 115, 116, 1, 126, 0,
];

const ALLOW_LIST_FIXTURES: [(&str, &[u8], bool); 4] = [
    ("shared", ARRAY_ALLOW_LIST, true),
    ("plain", PLAIN_ALLOW_LIST, true),
    ("missing", MISSING_ALLOW_LIST, false),
    ("null", NULL_ALLOW_LIST, false),
];

fn collection_before_and_after_migration(fixture: &[u8], pages: &[&str]) -> [(bool, Vec<u8>); 2] {
    let mut seed = fork(1, fixture);
    for page in pages {
        seed.create_page(PageIdSource::Explicit(page), page, 1)
            .unwrap();
    }
    let before = seed.encode_update_v1().unwrap();
    assert!(seed.navigation_tags().unwrap().is_none());
    seed.migrate_navigation_lists().unwrap().unwrap();
    assert_eq!(seed.navigation_tags().unwrap(), Some(vec![]));
    assert!(seed.migrate_navigation_lists().unwrap().is_none());
    [(false, before), (true, seed.encode_update_v1().unwrap())]
}

#[test]
fn concurrent_public_rename_and_share_preserve_name_and_members_before_and_after_migration() {
    for (shape, fixture, has_old) in ALLOW_LIST_FIXTURES {
        let mut members = Vec::new();
        if has_old {
            members.push("old".into());
        }
        members.push("page-one".into());
        let expected = [WorkspaceCollection {
            id: "c".into(),
            name: "Renamed".into(),
            allow_list: members,
            filters: vec![],
        }];
        let rename = NavigationEdit::RenameCollection {
            id: "c".into(),
            name: "Renamed".into(),
        };
        for (migrated, initial) in collection_before_and_after_migration(fixture, &["page-one"]) {
            for (rename_id, share_id) in [(10, 20), (20, 10)] {
                let mut renamer = fork(rename_id, &initial);
                let mut sharer = fork(share_id, &initial);
                let rename_frame = renamer
                    .edit_workspace_navigation(&rename, 42)
                    .unwrap()
                    .unwrap();
                let share_frame = sharer
                    .apply_share_destinations("page-one", &[], Some("c"), true)
                    .unwrap()
                    .unwrap();
                assert!(
                    sharer
                        .apply_share_destinations("page-one", &[], Some("c"), true)
                        .unwrap()
                        .is_none()
                );
                assert_after_exchange(renamer, &rename_frame, sharer, &share_frame, |doc| {
                    assert_eq!(
                        doc.navigation_collections().unwrap().unwrap(),
                        expected,
                        "{shape} allowList with clients {rename_id}/{share_id}, migrated: {migrated}"
                    );
                    let rows = doc
                        .root
                        .session()
                        .unwrap()
                        .read_array(&TypeTarget::Path(
                            TypePath::root("setting").key("collections"),
                        ))
                        .unwrap();
                    assert!(rows.iter().all(|row| {
                        matches!(row, SessionReadValue::Any(Any::Object(_)))
                            && field_string(doc.root.session().unwrap(), row, "customMeta")
                                .as_deref()
                                == Some("keep")
                    }));
                    assert_eq!(
                        merge_collection(doc.root.session().unwrap(), &rows)
                            .unwrap()
                            .update_date,
                        Some(42)
                    );
                });
            }
        }
    }
}

#[test]
fn concurrent_public_shares_preserve_members_before_and_after_migration() {
    for (shape, fixture, has_old) in ALLOW_LIST_FIXTURES {
        let pages = ["page-left", "page-right"];
        let expected = if has_old {
            &["old", "page-left", "page-right"][..]
        } else {
            &pages
        };
        for (migrated, initial) in collection_before_and_after_migration(fixture, &pages) {
            for (left_id, right_id) in [(10, 20), (20, 10)] {
                let mut left = fork(left_id, &initial);
                let mut right = fork(right_id, &initial);
                let left_frame = left
                    .apply_share_destinations("page-left", &[], Some("c"), true)
                    .unwrap()
                    .unwrap();
                let right_frame = right
                    .apply_share_destinations("page-right", &[], Some("c"), true)
                    .unwrap()
                    .unwrap();
                assert_after_exchange(left, &left_frame, right, &right_frame, |doc| {
                    let mut members = doc.collection_allow_list("c").unwrap().unwrap();
                    members.sort_unstable();
                    assert_eq!(
                        members, expected,
                        "{shape} allowList with clients {left_id}/{right_id}, migrated: {migrated}"
                    );
                });
            }
        }
    }
}

#[test]
fn duplicate_collection_rows_fold_on_rename_and_share_without_losing_members() {
    let mut seed = fork(1, ARRAY_ALLOW_LIST);
    seed.create_page(PageIdSource::Explicit("page-one"), "First", 1)
        .unwrap();
    let collections = TypeTarget::Path(TypePath::root("setting").key("collections"));
    seed.with_tx(|root| {
        let duplicate = collection_record(&WorkspaceCollection {
            id: "c".into(),
            name: "Other".into(),
            allow_list: vec!["other".into()],
            filters: vec![],
        });
        root.array_push(&collections, vec![duplicate])
            .map_err(y_error)?;
        Ok(())
    })
    .unwrap()
    .unwrap();
    let initial = seed.encode_update_v1().unwrap();
    for name in ["Original", "Renamed"] {
        let mut renamer = fork(10, &initial);
        let mut sharer = fork(20, &initial);
        let rename_frame = renamer
            .edit_workspace_navigation(
                &NavigationEdit::RenameCollection {
                    id: "c".into(),
                    name: name.into(),
                },
                42,
            )
            .unwrap()
            .unwrap();
        let share_frame = sharer
            .apply_share_destinations("page-one", &[], Some("c"), true)
            .unwrap()
            .unwrap();
        for doc in [&renamer, &sharer] {
            assert_eq!(
                doc.root
                    .session()
                    .unwrap()
                    .read_array(&collections)
                    .unwrap()
                    .len(),
                1
            );
        }
        assert_after_exchange(renamer, &rename_frame, sharer, &share_frame, |doc| {
            assert_eq!(
                doc.navigation_collections().unwrap().unwrap(),
                [WorkspaceCollection {
                    id: "c".into(),
                    name: name.into(),
                    allow_list: vec!["old".into(), "other".into(), "page-one".into()],
                    filters: vec![],
                }]
            );
        });
    }
}

// Yjs 13.6.21 appends a plain duplicate of collection c to ARRAY_ALLOW_LIST.
const DUPLICATE_COLLECTION_UPDATE: &[u8] = &[
    1, 1, 255, 213, 4, 0, 136, 197, 254, 5, 2, 1, 118, 4, 2, 105, 100, 119, 1, 99, 4, 110, 97, 109,
    101, 119, 8, 79, 114, 105, 103, 105, 110, 97, 108, 9, 97, 108, 108, 111, 119, 76, 105, 115,
    116, 117, 1, 119, 5, 111, 116, 104, 101, 114, 10, 99, 117, 115, 116, 111, 109, 77, 101, 116,
    97, 119, 4, 107, 101, 101, 112, 0,
];

#[test]
fn same_name_rename_merges_duplicate_collection_members() -> StoreResult<()> {
    for (_, initial) in collection_before_and_after_migration(ARRAY_ALLOW_LIST, &[]) {
        let mut doc = fork(10, &initial);
        let rename = NavigationEdit::RenameCollection {
            id: "c".into(),
            name: "Original".into(),
        };
        assert!(doc.edit_workspace_navigation(&rename, 42)?.is_none());
        doc.apply_remote_update(DUPLICATE_COLLECTION_UPDATE)?;
        let projected = doc
            .navigation_collections()?
            .unwrap()
            .into_iter()
            .find(|row| row.id == "c")
            .unwrap();
        assert_eq!(
            doc.collection_allow_list("c")?,
            Some(projected.allow_list.clone())
        );
        assert_eq!(doc.collection_allow_list("missing")?, None);
        assert_eq!(projected.allow_list, ["old", "other"]);

        assert!(doc.edit_workspace_navigation(&rename, 42)?.is_some());
        let collections = TypeTarget::Path(TypePath::root("setting").key("collections"));
        assert_eq!(
            doc.root
                .session()
                .unwrap()
                .read_array(&collections)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(doc.navigation_collections()?, Some(vec![projected]));
        assert!(doc.edit_workspace_navigation(&rename, 43)?.is_none());
    }
    Ok(())
}

#[test]
fn share_destinations_validates_targets_and_appends_only_new_tags() -> StoreResult<()> {
    for initial_tags in [
        SessionValue::Array(vec![
            SessionValue::Any(Any::String("existing".into())),
            SessionValue::Any(Any::String("existing".into())),
        ]),
        SessionValue::Any(Any::True),
    ] {
        let mut doc = fork(10, ARRAY_ALLOW_LIST);
        doc.create_page(PageIdSource::Explicit("page-one"), "First", 1)?;
        doc.define_tag("existing", "Existing", "", 1)?;
        doc.define_tag("new", "New", "", 1)?;
        let target = doc.find_page_map_target("page-one")?.unwrap();
        doc.with_tx(|root| {
            root.map_set(&target, "tags".into(), initial_tags)
                .map(drop)
                .map_err(y_error)
        })?;
        let tags_before = doc
            .root
            .session()
            .unwrap()
            .get_map_value(&target, "tags")
            .unwrap();
        let before = doc.encode_update_v1()?;
        assert!(matches!(
            doc.apply_share_destinations("missing", &[], Some("c"), true),
            Err(StoreError::DocNotFound(id)) if id == "missing"
        ));
        assert!(matches!(
            doc.apply_share_destinations("page-one", &["missing".into()], Some("c"), true),
            Err(StoreError::InvalidProtocol(_))
        ));
        assert_eq!(doc.encode_update_v1()?, before);

        assert!(
            doc.apply_share_destinations("page-one", &[" ".into()], Some("c"), true)?
                .is_some()
        );
        assert_eq!(
            doc.root
                .session()
                .unwrap()
                .get_map_value(&target, "tags")
                .unwrap(),
            tags_before
        );
        assert_eq!(
            doc.collection_allow_list("c")?,
            Some(vec!["old".into(), "page-one".into()])
        );
        let requested = ["existing".into(), " new ".into(), "new".into()];
        assert!(
            doc.apply_share_destinations("page-one", &requested, Some("c"), true)?
                .is_some()
        );
        assert_eq!(doc.get_page("page-one")?.unwrap().tags, ["existing", "new"]);
        if let Some(SessionReadValue::Array(id)) = tags_before {
            assert_eq!(
                doc.root
                    .session()
                    .unwrap()
                    .get_map_value(&target, "tags")
                    .unwrap(),
                Some(SessionReadValue::Array(id))
            );
        }
        assert!(
            doc.apply_share_destinations("page-one", &requested, Some("c"), true)?
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn delayed_duplicate_keeps_concurrent_collection_rename_and_share() {
    let mut seed = fork(1, ARRAY_ALLOW_LIST);
    seed.create_page(PageIdSource::Explicit("page-one"), "First", 1)
        .unwrap();
    let initial = seed.encode_update_v1().unwrap();
    let rename = NavigationEdit::RenameCollection {
        id: "c".into(),
        name: "Renamed".into(),
    };
    for (rename_id, share_id) in [(10, 20), (20, 10)] {
        for duplicate_at_rename in [true, false] {
            let mut renamer = fork(rename_id, &initial);
            let mut sharer = fork(share_id, &initial);
            if duplicate_at_rename {
                renamer
                    .apply_remote_update(DUPLICATE_COLLECTION_UPDATE)
                    .unwrap();
            } else {
                sharer
                    .apply_remote_update(DUPLICATE_COLLECTION_UPDATE)
                    .unwrap();
            }

            let rename_frame = renamer
                .edit_workspace_navigation(&rename, 42)
                .unwrap()
                .unwrap();
            let share_frame = sharer
                .apply_share_destinations("page-one", &[], Some("c"), true)
                .unwrap()
                .unwrap();

            if duplicate_at_rename {
                sharer
                    .apply_remote_update(DUPLICATE_COLLECTION_UPDATE)
                    .unwrap();
            } else {
                renamer
                    .apply_remote_update(DUPLICATE_COLLECTION_UPDATE)
                    .unwrap();
            }
            assert_after_exchange(renamer, &rename_frame, sharer, &share_frame, |doc| {
                let mut rows = doc.navigation_collections().unwrap().unwrap();
                for row in &mut rows {
                    row.allow_list.sort_unstable();
                }
                assert_eq!(
                    rows,
                    [WorkspaceCollection {
                        id: "c".into(),
                        name: "Renamed".into(),
                        allow_list: vec!["old".into(), "other".into(), "page-one".into()],
                        filters: vec![],
                    }],
                    "clients {rename_id}/{share_id}, duplicate at rename: {duplicate_at_rename}"
                );
            });
        }
    }
}

#[test]
fn legacy_minimal_root_creates_and_reopens_destinations_sequentially() {
    let mut seed = WorkspaceRootDoc::new(SPACE, 1);
    seed.with_tx(|root| {
        let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).map_err(y_error)?);
        root.map_set(&meta, "pages".into(), SessionValue::Array(vec![]))
            .map(drop)
            .map_err(y_error)
    })
    .unwrap();

    let mut first = fork(10, &seed.encode_update_v1().unwrap());
    assert!(first.is_meta_initialized());
    assert!(first.initialize_meta().unwrap().is_none());
    assert_eq!(first.navigation_tags().unwrap(), None);
    assert_eq!(first.navigation_collections().unwrap(), None);
    assert!(!first.has_local_writeback().unwrap());
    create_destinations(&mut first, "one");
    assert_destinations(&first, &["one"]);

    let mut second = fork(20, &first.encode_update_v1().unwrap());
    assert_destinations(&second, &["one"]);
    for frame in create_destinations(&mut second, "two") {
        first.apply_remote_update(&frame).unwrap();
    }
    for replica in [first, second] {
        assert_destinations(&replica, &["one", "two"]);
        let cold = fork(30, &replica.encode_update_v1().unwrap());
        assert_destinations(&cold, &["one", "two"]);
        let rows = cold
            .root
            .session()
            .unwrap()
            .read_array(&TypeTarget::Path(
                TypePath::root("setting").key("collections"),
            ))
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| matches!(row, SessionReadValue::Any(Any::Object(_))))
        );
        assert!(!cold.has_local_writeback().unwrap());
    }
}

#[derive(Clone, Copy)]
enum LegacyLists {
    Missing,
    AtomicParents,
    AtomicLeaves,
}

fn legacy_root(shape: LegacyLists) -> WorkspaceRootDoc {
    use super::records::object;

    let mut seed = WorkspaceRootDoc::new(SPACE, 1);
    seed.with_tx(|root| {
        let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).map_err(y_error)?);
        root.map_set(&meta, "pages".into(), SessionValue::Array(vec![]))
            .map_err(y_error)?;
        if matches!(shape, LegacyLists::Missing) {
            return Ok(());
        }

        let tags = Any::Array(vec![
            object([
                ("id", Any::String("seed".into())),
                ("value", Any::String("seed".into())),
                ("color", Any::String("#1e96eb".into())),
            ]),
            Any::Null,
        ]);
        let marker = SessionValue::Any(Any::True);
        let properties = match shape {
            LegacyLists::AtomicParents => SessionValue::Any(object([
                ("otherProperty", Any::True),
                (
                    "tags",
                    object([("otherTagField", Any::True), ("options", tags)]),
                ),
            ])),
            LegacyLists::AtomicLeaves => SessionValue::Map(vec![
                ("otherProperty".into(), marker.clone()),
                (
                    "tags".into(),
                    SessionValue::Map(vec![
                        ("otherTagField".into(), marker.clone()),
                        ("options".into(), SessionValue::Any(tags)),
                    ]),
                ),
            ]),
            LegacyLists::Missing => return Ok(()),
        };
        root.map_set(&meta, "properties".into(), properties)
            .map_err(y_error)?;

        let setting = TypeTarget::from(
            root.ensure_root("setting", YTypeKind::Map)
                .map_err(y_error)?,
        );
        root.map_set(&setting, "otherSetting".into(), marker)
            .map_err(y_error)?;
        root.map_set(
            &setting,
            "collections".into(),
            SessionValue::Any(Any::Array(vec![
                object([
                    ("id", Any::String("col-seed".into())),
                    ("name", Any::String("seed".into())),
                    ("allowList", Any::Array(vec![])),
                    ("customMeta", Any::True),
                ]),
                Any::Null,
            ])),
        )
        .map(drop)
        .map_err(y_error)
    })
    .unwrap();
    seed
}

fn assert_legacy_wire_values(doc: &WorkspaceRootDoc) {
    let properties = TypePath::root("meta").key("properties");
    let tags = properties.clone().key("tags");
    let setting = TypePath::root("setting");
    for (path, key) in [
        (properties, "otherProperty"),
        (tags.clone(), "otherTagField"),
        (setting.clone(), "otherSetting"),
    ] {
        assert_eq!(
            doc.root
                .session()
                .unwrap()
                .get_map_value(&TypeTarget::Path(path), key)
                .unwrap(),
            Some(SessionReadValue::Any(Any::True))
        );
    }
    let tag_rows = doc
        .root
        .session()
        .unwrap()
        .read_array(&TypeTarget::Path(tags.key("options")))
        .unwrap();
    assert!(matches!(
        &tag_rows[..2],
        [
            SessionReadValue::Any(Any::Object(_)),
            SessionReadValue::Any(Any::Null)
        ]
    ));
    let collection_rows = doc
        .root
        .session()
        .unwrap()
        .read_array(&TypeTarget::Path(setting.key("collections")))
        .unwrap();
    assert!(matches!(
        collection_rows[1],
        SessionReadValue::Any(Any::Null)
    ));
    assert_eq!(
        field(
            doc.root.session().unwrap(),
            &collection_rows[0],
            "customMeta"
        ),
        Some(SessionReadValue::Any(Any::True))
    );
}

#[test]
fn one_legacy_migration_preserves_concurrent_creates_after_sync_and_reopen() {
    for shape in [
        LegacyLists::Missing,
        LegacyLists::AtomicParents,
        LegacyLists::AtomicLeaves,
    ] {
        let mut seed = legacy_root(shape);
        let has_legacy_rows = !matches!(shape, LegacyLists::Missing);
        let legacy_frame = seed.encode_update_v1().unwrap();
        let migration = seed.migrate_navigation_lists().unwrap().unwrap();
        let migrated_sv = seed.encode_state_vector_v1().unwrap();
        assert!(seed.migrate_navigation_lists().unwrap().is_none());
        assert_eq!(seed.encode_state_vector_v1().unwrap(), migrated_sv);

        for (a_id, b_id) in [(10, 20), (20, 10)] {
            let mut a = fork(a_id, &legacy_frame);
            let mut b = fork(b_id, &legacy_frame);
            for replica in [&mut a, &mut b] {
                assert!(replica.is_meta_initialized());
                replica.apply_remote_update(&migration).unwrap();
                let revision = replica.revision();
                assert_eq!(replica.encode_state_vector_v1().unwrap(), migrated_sv);
                assert!(replica.migrate_navigation_lists().unwrap().is_none());
                assert_eq!(replica.revision(), revision);
                if has_legacy_rows {
                    assert_destinations(replica, &["seed"]);
                    assert_legacy_wire_values(replica);
                } else {
                    assert_destinations(replica, &[]);
                }
            }

            create_destinations(&mut a, "one");
            create_destinations(&mut b, "two");
            let a_frame = a.encode_diff_v1(&migrated_sv).unwrap();
            let b_frame = b.encode_diff_v1(&migrated_sv).unwrap();
            assert_after_exchange(a, &a_frame, b, &b_frame, |doc| {
                if has_legacy_rows {
                    assert_destinations(doc, &["one", "seed", "two"]);
                    assert_legacy_wire_values(doc);
                } else {
                    assert_destinations(doc, &["one", "two"]);
                }
            });
        }
    }
}

#[test]
fn first_atomic_list_edits_keep_existing_rows_and_fields() {
    for shape in [LegacyLists::AtomicParents, LegacyLists::AtomicLeaves] {
        let seed = legacy_root(shape);
        let mut doc = fork(10, &seed.encode_update_v1().unwrap());
        create_destinations(&mut doc, "one");
        assert_destinations(&doc, &["one", "seed"]);
        assert_legacy_wire_values(&doc);

        doc.edit_workspace_navigation(&NavigationEdit::DeleteTag("one".into()), 2)
            .unwrap()
            .unwrap();
        doc.edit_workspace_navigation(&NavigationEdit::DeleteCollection("col-one".into()), 2)
            .unwrap()
            .unwrap();
        let reopened = fork(30, &doc.encode_update_v1().unwrap());
        assert_destinations(&reopened, &["seed"]);
        assert_legacy_wire_values(&reopened);
    }
}
