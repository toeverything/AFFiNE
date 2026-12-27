//! `Doc Info` workspace properties of a connected SQLite workspace: `+ Add property` writes
//! the property table, and the edited `text`, `number`, and `date` values survive a cold reopen.

use affine_client::{HostKind, SqliteWorkspaceStore, WorkspaceSession, domain::PropertyKind};
use affine_mobile::{Locale, MobileWorkspaceBridge, seed_showcase_state};
use ui_tokens::ThemeMode;

/// The primary showcase workspace, so the shell scope and the session space agree.
const WS_ID: &str = "ws-mobile-rust";

async fn load(store: &SqliteWorkspaceStore, client_id: u64, now_ms: i64) -> WorkspaceSession {
    store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            client_id,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            now_ms,
        )
        .await
        .expect("load session")
}

/// `(name, type, value of doc_id)` of each property definition of a session, in order.
fn stored(session: &WorkspaceSession, doc_id: &str) -> Vec<(String, String, String)> {
    let dir = session.directory().lock_directory();
    WorkspaceSession::custom_property_rows(dir.db(), doc_id)
        .into_iter()
        .filter(|(row, _)| {
            !WorkspaceSession::BUILTIN_PROPERTIES
                .iter()
                .any(|(id, ..)| *id == row.id)
        })
        .map(|(row, value)| (row.name.unwrap_or_default(), row.property_type, value))
        .collect()
}

#[tokio::test]
async fn added_properties_and_their_text_number_and_date_values_persist_across_reopen() {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-doc-info-properties-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let mut bridge = MobileWorkspaceBridge::new(load(&store, 9821, 1_000).await);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    bridge.sync_into_state(&mut state, 1_010);
    let doc_id = bridge
        .create_and_open_document_in_folder(&mut state, "Plan", None, None, 1_020)
        .expect("create doc")
        .id
        .as_str()
        .to_string();

    // Each new property goes before the others, and a taken name takes the next free one.
    for (step, (kind, name)) in [
        (PropertyKind::Text, "Text"),
        (PropertyKind::Number, "Number"),
        (PropertyKind::Date, "Date"),
        (PropertyKind::Text, "Text"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = 1_030 + step as i64;
        assert!(
            bridge
                .create_doc_property(&mut state, WS_ID, kind, name, now)
                .expect("create property"),
            "{name}"
        );
    }
    let shown: Vec<(String, PropertyKind)> = state
        .active_workspace()
        .doc_properties
        .iter()
        .map(|property| (property.name.clone(), property.kind))
        .collect();
    let expected = [
        ("Text 2", PropertyKind::Text),
        ("Date", PropertyKind::Date),
        ("Number", PropertyKind::Number),
        ("Text", PropertyKind::Text),
    ]
    .map(|(name, kind)| (name.to_string(), kind));
    assert_eq!(shown, expected);

    let ids: Vec<String> = state
        .active_workspace()
        .doc_properties
        .iter()
        .map(|property| property.id.clone())
        .collect();
    // `(property, value, written)`: an invalid number or date writes nothing.
    for (index, value, written) in [
        (0, "Launch notes", true),
        (2, "abc", false),
        (2, "42.5", true),
        (1, "2026-02-31", false),
        (1, "2026-12-20", true),
    ] {
        let wrote = bridge
            .set_doc_property(&mut state, WS_ID, &doc_id, &ids[index], value, 1_100)
            .expect("set value");
        assert_eq!(wrote, written, "{value}");
    }
    let expected_rows = vec![
        ("Text 2".into(), "text".into(), "Launch notes".into()),
        ("Date".into(), "date".into(), "2026-12-20".into()),
        ("Number".into(), "number".into(), "42.5".into()),
        ("Text".into(), "text".into(), String::new()),
    ];
    assert_eq!(stored(bridge.session(), &doc_id), expected_rows);

    bridge
        .flush_session_mutations(&state, &store, 1_200)
        .await
        .expect("flush session mutations");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    let mut bridge = MobileWorkspaceBridge::new(load(&reopened, 9822, 2_000).await);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    bridge.sync_into_state(&mut state, 2_010);
    assert_eq!(stored(bridge.session(), &doc_id), expected_rows);
    let projected: Vec<(String, Option<String>)> = state
        .active_workspace()
        .doc_properties
        .iter()
        .map(|property| (property.name.clone(), property.values.get(&doc_id).cloned()))
        .collect();
    assert_eq!(
        projected,
        [
            ("Text 2", Some("Launch notes")),
            ("Date", Some("2026-12-20")),
            ("Number", Some("42.5")),
            ("Text", None),
        ]
        .map(|(name, value)| (name.to_string(), value.map(str::to_string)))
    );
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn doc_info_add_property_persists_all_14_kinds_and_guards_tags_singleton() {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-doc-info-all14-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let mut bridge = MobileWorkspaceBridge::new(load(&store, 9831, 1_000).await);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    bridge.sync_into_state(&mut state, 1_010);

    // Built-in singleton `tags` cannot be duplicated while active.
    assert!(
        !bridge
            .create_doc_property_by_wire(&mut state, WS_ID, "tags", "Tags", 1_020)
            .expect("tags singleton"),
        "active singleton tags must reject duplicate creation"
    );

    let non_singleton_kinds = [
        ("text", "Text"),
        ("number", "Number"),
        ("checkbox", "Checkbox"),
        ("date", "Date"),
        ("createdBy", "Created by"),
        ("updatedBy", "Last edited by"),
        ("updatedAt", "Updated"),
        ("createdAt", "Created"),
        ("docPrimaryMode", "Doc mode"),
        ("journal", "Journal"),
        ("edgelessTheme", "Edgeless theme"),
        ("pageWidth", "Page width"),
        ("template", "Template"),
    ];
    for (step, (wire, name)) in non_singleton_kinds.iter().enumerate() {
        let now = 1_030 + step as i64;
        assert!(
            bridge
                .create_doc_property_by_wire(&mut state, WS_ID, wire, name, now)
                .expect("create property"),
            "failed to create {wire}"
        );
    }

    bridge
        .flush_session_mutations(&state, &store, 1_200)
        .await
        .expect("flush session mutations");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    let mut bridge = MobileWorkspaceBridge::new(load(&reopened, 9832, 2_000).await);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    bridge.sync_into_state(&mut state, 2_010);

    let projected_wires: Vec<String> = state
        .active_workspace()
        .doc_properties
        .iter()
        .map(|property| property.wire_type().to_owned())
        .collect();
    let expected_wires: Vec<String> = non_singleton_kinds
        .iter()
        .rev()
        .map(|(wire, _)| (*wire).to_owned())
        .collect();
    assert_eq!(
        projected_wires, expected_wires,
        "all 13 non-singleton property kinds must survive SQLite flush + projection without type loss"
    );

    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}
