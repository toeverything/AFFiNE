use std::{path::Path, rc::Rc};

use affine_store::workspace_db::{NavigationEdit, PendingDocUpdate, WorkspaceDb};
use ui_tokens::ThemeMode;
use y_octo::{
    AHashMap, Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionTxOrigin,
    SessionUndoConfig, SessionValue, TypePath, TypeTarget, YTypeKind,
};

use super::tests::{ExplorerShell, ExplorerTestLocalStore};
use crate::{DesktopAppState, DesktopRoute, LocalDocStore};

const WORKSPACE: &str = "ws-local-scratch";
const COLLECTION: &str = "legacy";
const NOW: i64 = 1_796_385_600_000;
const DIALOG: &str = "desktop.explorer.collection_create";
const NEW_PAGE: &str = "desktop.explorer.new_doc";
const CONFIRM_TITLE: &str = "com.affine.collection.add-doc.confirm.title";
const CONFIRM_BODY: &str = "com.affine.collection.add-doc.confirm.description";

#[derive(Clone, Copy, Debug)]
enum CollectionShape {
    LegacyObject,
    LegacyMap,
    CurrentObject,
}

fn object<const N: usize>(fields: [(&str, Any); N]) -> Any {
    Any::Object(Box::new(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    ))
}

fn string(value: &str) -> Any {
    Any::String(value.to_owned())
}

fn filter_values() -> Vec<Any> {
    [("Tags", "is not empty"), ("Tags", "is empty")]
        .into_iter()
        .map(|(name, operation)| {
            object([
                ("left", object([("name", string(name))])),
                ("funcName", string(operation)),
                ("args", Any::Array(Vec::new())),
            ])
        })
        .collect()
}

fn collection_fields(shape: CollectionShape) -> AHashMap<String, Any> {
    let mut fields = AHashMap::from_iter([
        ("id".into(), string(COLLECTION)),
        ("name".into(), string("Release notes")),
        ("allowList".into(), Any::Array(vec![string("existing")])),
        ("customField".into(), Any::True),
    ]);
    match shape {
        CollectionShape::LegacyMap | CollectionShape::LegacyObject => {
            fields.insert("filterList".into(), Any::Array(filter_values()));
        }
        CollectionShape::CurrentObject => {
            fields.insert(
                "rules".into(),
                object([
                    (
                        "filters",
                        Any::Array(vec![object([
                            ("type", string("system")),
                            ("key", string("title")),
                            ("method", string("match")),
                            ("value", string("release")),
                        ])]),
                    ),
                    ("groupBy", string("updatedAt")),
                ]),
            );
        }
    }
    fields
}

fn root_session(client: u64) -> DocSession<()> {
    DocSession::with_config(
        DocOptions::from_identity(client, WORKSPACE.to_owned()),
        SessionConfig {
            undo: SessionUndoConfig::Disabled,
        },
    )
}

fn fixture_root(shape: CollectionShape) -> Vec<u8> {
    let mut root = root_session(1);
    let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).unwrap());
    root.ensure_root("spaces", YTypeKind::Map).unwrap();
    let setting = TypeTarget::from(root.ensure_root("setting", YTypeKind::Map).unwrap());
    root.begin_tx(SessionTxOrigin::Untracked).unwrap();
    root.map_set(&meta, "pages".into(), SessionValue::Array(Vec::new()))
        .unwrap();
    let fields = collection_fields(shape);
    let collection = if matches!(shape, CollectionShape::LegacyMap) {
        SessionValue::Map(
            fields
                .into_iter()
                .map(|(key, value)| {
                    let value = match value {
                        Any::Array(values) => {
                            SessionValue::Array(values.into_iter().map(SessionValue::Any).collect())
                        }
                        _ => SessionValue::Any(value),
                    };
                    (key, value)
                })
                .collect(),
        )
    } else {
        SessionValue::Any(Any::Object(Box::new(fields)))
    };
    root.map_set(
        &setting,
        "collections".into(),
        SessionValue::Array(vec![collection]),
    )
    .unwrap();
    root.commit_tx().unwrap().unwrap().update
}

fn open_collection(
    shape: CollectionShape,
    route: DesktopRoute,
) -> (ExplorerShell, Rc<ExplorerTestLocalStore>) {
    let local = Rc::new(ExplorerTestLocalStore::default());
    local.push_update(WORKSPACE, WORKSPACE, fixture_root(shape));
    let (state, sessions) =
        DesktopAppState::open_local(&local.docs.borrow(), ThemeMode::Light, "2026-12-04", NOW)
            .unwrap();
    let shell = ExplorerShell::open(1280, 800, state);
    shell.update(|view, _, cx| {
        view.bind_local_workspaces(sessions, local.clone(), NOW, cx);
        view.state.switch_workspace(1);
        assert_eq!(view.state.store.active_workspace().id, WORKSPACE);
        view.state.navigate_active_pane(route);
        view.flush_persistence();
        cx.notify();
    });
    shell.window.request_frame();
    (shell, local)
}

#[test]
fn collection_create_dismissals_leave_persisted_workspace_unchanged() {
    let (shell, local) = open_collection(
        CollectionShape::LegacyMap,
        DesktopRoute::Collection(COLLECTION.into()),
    );
    let before = local.docs.borrow()[WORKSPACE].clone();
    let pages_before = shell.update(|view, _, _| view.state.store.docs.len());
    for dismiss in [Some("cancel"), Some("close"), None] {
        shell.click(NEW_PAGE);
        assert!(shell.contains(DIALOG));
        if let Some(button) = dismiss {
            shell.click(&format!("{DIALOG}.{button}"));
        } else {
            shell.key("escape");
        }
        assert!(!shell.contains(DIALOG), "{dismiss:?}");
        shell.update(|view, _, _| {
            assert_eq!(view.state.store.docs.len(), pages_before);
            view.flush_persistence();
        });
        assert_eq!(local.docs.borrow()[WORKSPACE], before);
    }
}

#[test]
fn collection_create_opens_a_live_document_after_a_peer_deletes_the_collection() {
    let (shell, local) = open_collection(
        CollectionShape::CurrentObject,
        DesktopRoute::Collection(COLLECTION.into()),
    );
    shell.click(NEW_PAGE);
    assert!(shell.contains(DIALOG));

    let initial_root = local.docs.borrow()[WORKSPACE][WORKSPACE][0].clone();
    let mut peer =
        WorkspaceDb::from_root_update_v1(WORKSPACE, "peer", 2, &initial_root, &[]).unwrap();
    let deletion = peer
        .edit_navigation(&NavigationEdit::DeleteCollection(COLLECTION.into()), NOW)
        .unwrap()
        .expect("peer removes the collection");
    shell.update(|view, _, _| {
        view.state
            .store
            .with_session(NOW, |session| {
                {
                    let mut directory = session.directory().lock_directory();
                    directory.db_mut().apply_remote_root_update(&deletion)?;
                    assert!(
                        directory
                            .db()
                            .root()
                            .collection_allow_list(COLLECTION)?
                            .is_none()
                    );
                }
                session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                    doc_id: WORKSPACE.into(),
                    update: deletion,
                }]);
                Ok(())
            })
            .expect("bound writer")
            .unwrap();
    });
    shell.window.request_frame();
    assert!(shell.contains(DIALOG));

    shell.click(&format!("{DIALOG}.confirm"));
    assert!(!shell.contains(DIALOG));
    let id = shell.update(|view, _, _| {
        assert_eq!(view.state.store.docs.len(), 1);
        let document = view.state.store.docs.values().next().unwrap();
        assert!(!document.meta.trashed, "confirmation keeps the page live");
        let id = document.meta.id.clone();
        assert_eq!(
            view.state.split.active().active_route().doc_id(),
            Some(id.as_str())
        );
        view.flush_persistence();
        id
    });
    drop(shell);

    let (mut reopened, _) =
        DesktopAppState::open_local(&local.docs.borrow(), ThemeMode::Light, "2026-12-04", NOW)
            .unwrap();
    reopened.switch_workspace(1);
    assert_eq!(reopened.store.active_workspace().id, WORKSPACE);
    assert!(!reopened.store.get_doc(&id).unwrap().meta.trashed);
    assert!(reopened.store.collection_record(COLLECTION).is_none());
}

#[test]
fn collection_create_persists_membership_and_preserves_fields_for_each_record_format() {
    for shape in [
        CollectionShape::LegacyObject,
        CollectionShape::LegacyMap,
        CollectionShape::CurrentObject,
    ] {
        let (shell, local) = open_collection(shape, DesktopRoute::Collection(COLLECTION.into()));
        let pages_before = shell.update(|view, _, _| view.state.store.docs.len());
        shell.click(NEW_PAGE);
        shell.click(&format!("{DIALOG}.confirm"));
        assert!(!shell.contains(DIALOG), "{shape:?}");
        let new_doc = shell.update(|view, _, _| {
            assert_eq!(view.state.store.docs.len(), pages_before + 1, "{shape:?}");
            let doc = view
                .state
                .split
                .active()
                .active_route()
                .doc_id()
                .unwrap()
                .to_owned();
            assert_eq!(
                view.state
                    .store
                    .collection_record(COLLECTION)
                    .unwrap()
                    .allow_list,
                ["existing", doc.as_str()],
                "{shape:?}",
            );
            view.flush_persistence();
            let root_updates = local.docs.borrow()[WORKSPACE][WORKSPACE].len();
            assert!(
                view.state
                    .store
                    .add_doc_to_collection(COLLECTION, &doc)
                    .unwrap()
            );
            view.flush_persistence();
            assert_eq!(
                local.docs.borrow()[WORKSPACE][WORKSPACE].len(),
                root_updates
            );
            doc
        });

        let persisted = local.docs.borrow();
        let docs = &persisted[WORKSPACE];
        assert!(!docs[&new_doc].is_empty());
        let mut raw = root_session(2);
        for bytes in &docs[WORKSPACE] {
            raw.apply_update_v1(bytes).unwrap();
        }
        assert_collection_fields(&raw, shape, &new_doc);

        let bytes = raw.encode_diff_v1(&[0]).unwrap();
        let db = WorkspaceDb::from_root_update_v1(WORKSPACE, "local", 3, &bytes, &[]).unwrap();
        let collections = db.root().navigation_collections().unwrap().unwrap();
        assert_eq!(collections[0].name, "Release notes");
        assert_eq!(collections[0].allow_list, ["existing", new_doc.as_str()]);
        assert!(
            db.root()
                .list_pages()
                .unwrap()
                .iter()
                .any(|page| page.id == new_doc)
        );
    }
}

fn assert_collection_fields(raw: &DocSession<()>, shape: CollectionShape, new_doc: &str) {
    let mut expected = collection_fields(shape);
    expected.insert(
        "allowList".into(),
        Any::Array(vec![string("existing"), string(new_doc)]),
    );
    let rows = raw
        .read_array(&TypeTarget::Path(
            TypePath::root("setting").key("collections"),
        ))
        .unwrap();
    match (shape, rows.as_slice()) {
        (CollectionShape::LegacyMap, [SessionReadValue::Map(row)]) => {
            let row = TypeTarget::Identity(row.clone());
            let actual: std::collections::BTreeMap<_, _> =
                raw.read_map(&row).unwrap().into_iter().collect();
            assert_eq!(actual.len(), expected.len());
            assert!(!actual.contains_key("rules"));
            for (key, value) in expected {
                match (actual.get(&key), value) {
                    (Some(SessionReadValue::Array(array)), Any::Array(expected)) => {
                        assert_eq!(
                            raw.read_array(&TypeTarget::Identity(array.clone()))
                                .unwrap(),
                            expected
                                .into_iter()
                                .map(SessionReadValue::Any)
                                .collect::<Vec<_>>(),
                            "{key}"
                        );
                    }
                    (actual, value) => {
                        assert_eq!(actual, Some(&SessionReadValue::Any(value)), "{key}")
                    }
                }
            }
        }
        (
            CollectionShape::LegacyObject | CollectionShape::CurrentObject,
            [SessionReadValue::Any(Any::Object(row))],
        ) => {
            assert_eq!(row.as_ref(), &expected, "{shape:?}");
        }
        _ => panic!("collection record changed shape: {shape:?} {rows:?}"),
    }
}

fn navigate_collection(shell: &ExplorerShell) {
    shell.update(|view, _, cx| {
        view.state
            .navigate_active_pane(DesktopRoute::Collection("col-rust-core".into()));
        cx.notify();
    });
    shell.window.request_frame();
}

fn screenshot(shell: &ExplorerShell, dir: &Path, filename: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let image = shell.update(|_, window, _| window.render_to_image().unwrap());
    assert_eq!(image.dimensions(), (1280, 800));
    image.save(dir.join(filename)).unwrap();
}

#[test]
fn collection_create_renders_web_copy_in_english_chinese_and_japanese() {
    let evidence = std::env::var_os("AFFINE_COLLECTION_CREATE_SHOTS").map(std::path::PathBuf::from);
    for (language, json, theme, tag) in [
        (
            "en",
            include_str!("../../../../i18n/src/resources/en.json"),
            ThemeMode::Light,
            "light",
        ),
        (
            "en",
            include_str!("../../../../i18n/src/resources/en.json"),
            ThemeMode::Dark,
            "dark",
        ),
        (
            "zh-Hans",
            include_str!("../../../../i18n/src/resources/zh-Hans.json"),
            ThemeMode::Light,
            "zh-Hans",
        ),
        (
            "ja",
            include_str!("../../../../i18n/src/resources/ja.json"),
            ThemeMode::Light,
            "ja",
        ),
    ] {
        let expected: serde_json::Value = serde_json::from_str(json).unwrap();
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-04");
        state.display_language = language.to_owned();
        let shell = ExplorerShell::open(1280, 800, state);
        navigate_collection(&shell);
        if let Some(dir) = evidence.as_ref().filter(|_| language == "en") {
            screenshot(
                &shell,
                dir,
                &format!("after-38i-collection-header-{tag}.png"),
            );
        }
        let text = |id: &str| {
            shell.update(|_, window, _| window.frame_snapshot().elements[id].text.clone())
        };
        assert_eq!(
            text(NEW_PAGE).as_deref(),
            expected["New Page"].as_str(),
            "{language}"
        );
        shell.click(NEW_PAGE);
        for (element, key) in [
            ("title", CONFIRM_TITLE),
            ("description", CONFIRM_BODY),
            ("cancel", "Cancel"),
            ("confirm", "Confirm"),
        ] {
            assert_eq!(
                text(&format!("{DIALOG}.{element}")).as_deref(),
                expected[key].as_str(),
                "{language} {element}",
            );
        }
        if let Some(dir) = evidence.as_ref().filter(|_| language != "ja") {
            screenshot(
                &shell,
                dir,
                &format!("after-38i-collection-confirm-{tag}.png"),
            );
        }
    }
}

#[test]
fn collection_list_and_pinned_add_buttons_confirm_creation_in_their_collection() {
    for pinned in [false, true] {
        let (shell, _local) =
            open_collection(CollectionShape::CurrentObject, DesktopRoute::AllDocs);
        let add = if pinned {
            shell.click("desktop.explorer.pinned.add");
            shell.click("desktop.explorer.pinned.add_option.legacy");
            shell.click("desktop.explorer.pinned.item.legacy");
            "desktop.explorer.pinned.add_doc"
        } else {
            shell.click("desktop.explorer.nav.collections");
            "desktop.explorer.collection.add_doc.legacy"
        };
        let before = shell.update(|view, _, _| view.state.store.docs.len());
        shell.click(add);
        assert!(shell.contains(DIALOG));
        assert_eq!(
            shell.update(|view, _, _| view.state.store.docs.len()),
            before
        );
        shell.click(&format!("{DIALOG}.confirm"));
        shell.update(|view, _, _| {
            assert_eq!(view.state.store.docs.len(), before + 1);
            let doc = view.state.split.active().active_route().doc_id().unwrap();
            assert!(
                view.state
                    .store
                    .collection_record(COLLECTION)
                    .unwrap()
                    .allow_list
                    .iter()
                    .any(|id| id == doc)
            );
        });
    }
}
