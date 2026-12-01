#![cfg(not(target_family = "wasm"))]

use affine_client::{HostKind, SqliteWorkspaceStore, WorkspaceSession};
use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef, UserdataTableName};

const SPACE: &str = "favorite-reorder";
const USER: &str = "user";

async fn load(store: &SqliteWorkspaceStore, client: u64) -> WorkspaceSession {
    store
        .load_workspace_session(USER, client, HostKind::Native, "", "", 1_000)
        .await
        .unwrap()
}

#[tokio::test]
async fn same_position_writes_no_sqlite_rows_and_one_reorder_survives_cold_reopen() {
    use FavoritePosition::{After, Before, First, Last};

    let temp = std::env::temp_dir().join(format!("{SPACE}-{}", std::process::id()));
    let store = SqliteWorkspaceStore::open(&temp, "workspace", "local", SPACE)
        .await
        .unwrap();
    let mut session = load(&store, 7).await;
    let [a, b, c] = ["doc:home", "middle", "end"].map(|id| FavoriteRef::new(FavoriteKind::Doc, id));
    for target in [&a, &b, &c] {
        assert!(session.place_favorite(target, Last, 1_010).unwrap());
    }
    store
        .flush_session_mutations(&mut session, None, 1_020)
        .await
        .unwrap();
    let id = UserdataTableName::Favorite.local_doc_id(USER);
    let before = store.storage().get_doc(&id).await.unwrap().unwrap().bin;
    let original = session.favorites();
    for (source, position) in [(&a, First), (&c, Last), (&b, Before(&c)), (&b, After(&a))] {
        assert!(!session.place_favorite(source, position, 1_030).unwrap());
    }
    assert_eq!(
        store
            .flush_session_mutations(&mut session, None, 1_040)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        store.storage().get_doc(&id).await.unwrap().unwrap().bin,
        before
    );

    assert!(session.place_favorite(&c, Before(&b), 1_050).unwrap());
    assert_eq!(
        store
            .flush_session_mutations(&mut session, None, 1_060)
            .await
            .unwrap(),
        1
    );
    let changed = session.favorites();
    assert_eq!(changed[0], original[0]);
    assert_eq!(changed[1].target, c);
    assert_eq!(changed[2], original[1]);
    assert!(
        changed
            .windows(2)
            .all(|records| records[0].index < records[1].index)
    );
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&temp, "workspace", "local", SPACE)
        .await
        .unwrap();
    let persisted = load(&reopened, 8).await.favorites();
    assert_eq!(persisted, changed);
    assert_eq!(persisted[0].target.key(), "doc:doc:home");
    reopened.close().await;
    std::fs::remove_dir_all(temp).unwrap();
}
