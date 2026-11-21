//! A linked document that `StoreBackedDocDirectory::seed_created_doc` seeds is listed in the
//! workspace and keeps its blocks after the session flushes to SQLite and the store reopens.

#![cfg(not(target_family = "wasm"))]

use affine_client::{
    EditorDocMode, HostKind, SqliteWorkspaceStore, StoreBackedDocDirectory, WorkspaceDocDirectory,
};
use affine_store::directory::DocId;
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

const WORKSPACE: &str = "ws-seeded-linked-doc";

fn seed(doc_id: &str) -> Vec<u8> {
    let mut page = PageDocSession::new(doc_id, 9).unwrap();
    page.add_block(
        "seed-root",
        BlockSpec::Page {
            title: "Moved".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "seed-note",
        BlockSpec::Note { xywh: None },
        Some("seed-root"),
        None,
        2,
    )
    .unwrap();
    page.add_block(
        "seed-p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Moved body".into(),
        },
        Some("seed-note"),
        None,
        3,
    )
    .unwrap();
    page.encode_update_v1().unwrap()
}

#[tokio::test]
async fn seeded_linked_doc_is_listed_and_keeps_its_blocks_after_sqlite_reopen() {
    let dir = std::env::temp_dir().join(format!("affine-client-seeded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", WORKSPACE)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session("user", 1, HostKind::Native, "", "", 1_000)
        .await
        .unwrap();
    let mut directory =
        StoreBackedDocDirectory::from_shared(session.directory().shared_directory(), 1_001);
    let doc = directory
        .create_linked_doc("Moved", EditorDocMode::Page, None)
        .unwrap();
    directory
        .seed_created_doc(&doc.id, seed(doc.id.as_str()))
        .unwrap();
    store
        .flush_session_mutations(&mut session, None, 1_002)
        .await
        .unwrap();
    drop(session);
    store.close().await;

    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", WORKSPACE)
        .await
        .unwrap();
    let mut reopened = store
        .load_workspace_session("user", 2, HostKind::Native, "", "", 1_003)
        .await
        .unwrap();
    let doc_id = DocId::new(doc.id.as_str()).unwrap();
    let listed = reopened
        .directory()
        .lock_directory()
        .get_doc(&doc_id)
        .unwrap();
    assert_eq!(listed.map(|entry| entry.title), Some("Moved".to_owned()));
    store
        .open_or_hydrate_document(&mut reopened, doc.id.as_str(), 1_004)
        .await
        .unwrap();
    let snapshot = reopened.doc_snapshot(doc.id.as_str()).unwrap();
    assert_eq!(
        snapshot.root.as_ref().map(|root| root.id.as_str()),
        Some("seed-root")
    );
    assert!(snapshot.block("seed-p").is_some());
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}
