//! Integration regressions for large attachment queueing, SQLite persistence, failure retry,
//! and deduplicated upload queueing in `WorkspaceSession` + `SqliteWorkspaceStore`.

#![cfg(not(target_family = "wasm"))]

use std::sync::Arc;

use affine_client::{HostKind, SqliteWorkspaceStore};
use affine_store::{blob::compute_blob_key, sqlite::resolve_workspace_db_path};

const LARGE_BLOB_BYTES: usize = 16 * 1024 * 1024;
const WORKSPACE_ID: &str = "ws-blob-install-peak";

fn make_deterministic_payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(131)) ^ (i >> 9) ^ 0x5a) as u8)
        .collect()
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "affine-blob-install-peak-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[tokio::test]
async fn large_blob_16mib_persists_retries_on_write_error_and_deduplicates_upload_queue() {
    let dir = temp_dir("16mib-retry-cold");
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("open writable store");
    let mut session = store
        .load_workspace_session(
            "user",
            11,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .expect("load session");
    // Flush bootstrap metadata before testing a read-only SQLite failure.
    store
        .flush_session_mutations(&mut session, Some("cloud"), 1_001)
        .await
        .expect("bootstrap flush");
    let db_path =
        resolve_workspace_db_path(&dir, "workspace", "cloud", WORKSPACE_ID).expect("db path");
    store.close().await;

    let payload = Arc::new(make_deterministic_payload(LARGE_BLOB_BYTES));
    let key = compute_blob_key(&payload);

    // Enqueue via shared Arc and verify duplicate enqueue of the same key stays unique.
    session
        .queue_shared_blob_upload(
            &key,
            Arc::clone(&payload),
            "application/octet-stream",
            1_002,
        )
        .expect("queue shared blob");
    session
        .queue_shared_blob_upload(
            &key,
            Arc::new(payload.as_ref().clone()),
            "application/octet-stream",
            1_003,
        )
        .expect("duplicate shared enqueue");
    session
        .queue_blob_upload(
            &key,
            payload.as_ref().clone(),
            "application/octet-stream",
            1_004,
        )
        .expect("duplicate owned enqueue");

    let queued_arc = session.blob_shared_bytes(&key).expect("queued arc");
    assert!(Arc::ptr_eq(&queued_arc, &payload));
    assert_eq!(
        session.unpersisted_blob_keys().collect::<Vec<_>>(),
        [key.as_str()]
    );
    drop(queued_arc);

    // Simulate a SQLite write error with a read-only connection: retry state must keep the same Arc.
    let readonly = SqliteWorkspaceStore::open_existing_file(&db_path)
        .await
        .expect("open readonly store");
    assert!(
        readonly
            .flush_session_mutations(&mut session, Some("cloud"), 1_005)
            .await
            .is_err()
    );
    readonly.close().await;

    assert_eq!(
        session.unpersisted_blob_keys().collect::<Vec<_>>(),
        [key.as_str()]
    );
    let retry_arc = session.blob_shared_bytes(&key).expect("retry arc");
    assert!(Arc::ptr_eq(&retry_arc, &payload));
    assert_eq!(retry_arc.len(), LARGE_BLOB_BYTES);
    drop(retry_arc);

    // Recover with a writable store and flush the queued 16 MiB blob.
    let writable = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("reopen writable store");
    writable
        .flush_session_mutations(&mut session, Some("cloud"), 1_006)
        .await
        .expect("recovery flush");
    assert_eq!(session.unpersisted_blob_keys().count(), 0);
    assert!(Arc::ptr_eq(
        &session.blob_shared_bytes(&key).expect("post-flush arc"),
        &payload
    ));
    let pending = writable
        .pending_blob_uploads("cloud")
        .await
        .expect("pending uploads");
    assert_eq!(
        pending.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
        [key.as_str()]
    );
    writable.checkpoint().await.expect("checkpoint");
    writable.close().await;
    drop(session);

    // Cold reopen SQLite and verify 1:1 byte equality across all 16 MiB.
    let cold = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("cold reopen");
    let stored = cold
        .get_blob(&key)
        .await
        .expect("read blob")
        .expect("blob exists");
    assert_eq!(stored.data.len(), LARGE_BLOB_BYTES);
    assert!(stored.data == *payload, "cold SQLite blob bytes differ");
    let cold_pending = cold
        .pending_blob_uploads("cloud")
        .await
        .expect("cold pending uploads");
    assert_eq!(
        cold_pending
            .iter()
            .map(|r| r.key.as_str())
            .collect::<Vec<_>>(),
        [key.as_str()]
    );
    cold.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_sqlite_python(db_path: &std::path::Path, sql: &str) {
    let status = std::process::Command::new("python3")
        .arg("-c")
        .arg("import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.close()")
        .arg(db_path)
        .arg(sql)
        .status()
        .expect("run python3 sqlite3");
    assert!(status.success(), "sqlite3 helper failed");
}

#[tokio::test]
async fn soft_deleted_blob_revival_keeps_pending_upload_after_peer_sync_write_failure() {
    let dir = temp_dir("soft-delete-trigger-retry");
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("open store");
    let mut initial = store
        .load_workspace_session(
            "user",
            21,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            2_000,
        )
        .await
        .expect("load initial session");

    let payload = Arc::new(make_deterministic_payload(64 * 1024));
    let key = compute_blob_key(&payload);
    initial
        .queue_shared_blob_upload(
            &key,
            Arc::clone(&payload),
            "application/octet-stream",
            2_001,
        )
        .expect("queue initial");
    store
        .flush_session_mutations(&mut initial, Some("cloud"), 2_002)
        .await
        .expect("flush initial");
    store
        .mark_blob_uploaded("cloud", &key, 2_003)
        .await
        .expect("mark uploaded");
    store
        .storage()
        .delete_blob(&key, false, 2_004)
        .await
        .expect("soft delete");
    store.checkpoint().await.expect("checkpoint");
    let db_path =
        resolve_workspace_db_path(&dir, "workspace", "cloud", WORKSPACE_ID).expect("db path");
    store.close().await;
    drop(initial);

    // Inject a fault trigger on peer_blob_sync to fail the first revival flush.
    run_sqlite_python(
        &db_path,
        "CREATE TRIGGER fail_peer_blob_sync_insert BEFORE INSERT ON peer_blob_sync \
         BEGIN SELECT RAISE(ABORT, 'injected'); END;\
         CREATE TRIGGER fail_peer_blob_sync_update BEFORE UPDATE ON peer_blob_sync \
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );

    let failing_store = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("reopen with trigger");
    let mut revived = failing_store
        .load_workspace_session(
            "user",
            22,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            2_010,
        )
        .await
        .expect("load revived session");
    revived
        .queue_shared_blob_upload(
            &key,
            Arc::clone(&payload),
            "application/octet-stream",
            2_011,
        )
        .expect("queue revived");
    assert!(
        failing_store
            .flush_session_mutations(&mut revived, Some("cloud"), 2_012)
            .await
            .is_err()
    );
    assert_eq!(
        revived.unpersisted_blob_keys().collect::<Vec<_>>(),
        [key.as_str()]
    );
    assert!(Arc::ptr_eq(
        &revived.blob_shared_bytes(&key).expect("retry arc"),
        &payload
    ));
    failing_store.close().await;

    // Remove the fault trigger and retry the flush on the same session.
    run_sqlite_python(
        &db_path,
        "DROP TRIGGER fail_peer_blob_sync_insert; DROP TRIGGER fail_peer_blob_sync_update;",
    );

    let recovered = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("reopen recovered");
    recovered
        .flush_session_mutations(&mut revived, Some("cloud"), 2_013)
        .await
        .expect("recovered flush");
    assert_eq!(revived.unpersisted_blob_keys().count(), 0);
    recovered.checkpoint().await.expect("checkpoint recovered");
    recovered.close().await;
    drop(revived);

    let cold = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("cold reopen");
    let stored = cold
        .get_blob(&key)
        .await
        .expect("get blob")
        .expect("revived blob");
    assert!(stored.data == *payload);
    let pending = cold
        .pending_blob_uploads("cloud")
        .await
        .expect("pending uploads");
    assert_eq!(
        pending.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
        [key.as_str()]
    );
    cold.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn active_uploaded_blob_reimport_preserves_uploaded_receipt() {
    let dir = temp_dir("active-uploaded-control");
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("open store");
    let mut initial = store
        .load_workspace_session(
            "user",
            31,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            3_000,
        )
        .await
        .expect("load initial");

    let payload = Arc::new(make_deterministic_payload(64 * 1024));
    let key = compute_blob_key(&payload);
    initial
        .queue_shared_blob_upload(
            &key,
            Arc::clone(&payload),
            "application/octet-stream",
            3_001,
        )
        .expect("queue initial");
    store
        .flush_session_mutations(&mut initial, Some("cloud"), 3_002)
        .await
        .expect("flush initial");
    store
        .mark_blob_uploaded("cloud", &key, 3_003)
        .await
        .expect("mark uploaded");
    store.close().await;
    drop(initial);

    let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("reopen store");
    let mut second = reopened
        .load_workspace_session(
            "user",
            32,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            3_010,
        )
        .await
        .expect("load second");
    second
        .queue_shared_blob_upload(
            &key,
            Arc::clone(&payload),
            "application/octet-stream",
            3_011,
        )
        .expect("requeue active uploaded blob");
    reopened
        .flush_session_mutations(&mut second, Some("cloud"), 3_012)
        .await
        .expect("flush second");
    reopened.checkpoint().await.expect("checkpoint");
    reopened.close().await;
    drop(second);

    let cold = SqliteWorkspaceStore::open(&dir, "workspace", "cloud", WORKSPACE_ID)
        .await
        .expect("cold reopen");
    let stored = cold
        .get_blob(&key)
        .await
        .expect("get blob")
        .expect("active blob");
    assert!(stored.data == *payload);
    let pending = cold
        .pending_blob_uploads("cloud")
        .await
        .expect("pending uploads");
    assert!(pending.is_empty());
    cold.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}
