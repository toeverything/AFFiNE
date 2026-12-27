//! `BlobService` on real PostgreSQL 16 (the `v0.27.5` migration template)
//! with local file-system storage: upload, idempotent re-upload, conflicts,
//! reserved key names, soft delete and release, per-blob and total quota
//! admission, serialized concurrent admission under the workspace row lock,
//! concurrent uploads of one key, and storage failures.

use std::{
  path::PathBuf,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use chrono::{DateTime, Utc};
use server_blob::{
  BlobService, BlobStorageBackend, LocalFsBlobStorage, ObjectMetadata, PutBlobOutcome, S3BlobStorage, S3Config,
  StorageError,
};
use server_db::{DbConfig, ServerDb, WorkloadTier};
use server_spi::QuotaGate;
use server_types::{AccessGrant, DomainError};
use sqlx::{Postgres, Transaction};
use test_db_harness::{
  migrations::MigrationSet,
  pg::{DEFAULT_LEASE_TTL, DbLease, PgCluster},
};

struct FixedQuotaGate {
  blob_limit: i64,
  storage_quota: i64,
  seat_limit: i32,
}

#[async_trait::async_trait]
impl QuotaGate for FixedQuotaGate {
  async fn resolve_workspace_grant(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    let mut grant = server_types::AccessGrant::community();
    grant.limits.blob_limit_bytes = self.blob_limit;
    grant.limits.storage_quota_bytes = self.storage_quota;
    grant.limits.seat_limit = self.seat_limit;
    Ok(grant)
  }

  async fn check_seat_admission(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    _current_active_seats: i32,
    _adding_seats: i32,
    now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    self.resolve_workspace_grant(tx, workspace_id, now).await
  }
}

fn leased_0275_database() -> DbLease {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  let migrations = MigrationSet::load(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations"))
    .expect("load v0.27.5 migrations");
  let template = cluster.ensure_template(&migrations).expect("v0.27.5 template");
  cluster
    .lease(&template, DEFAULT_LEASE_TTL)
    .expect("lease test database")
}

fn runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .unwrap()
}

/// Local storage whose writes and deletes can be made to fail, and whose
/// next delete can be held at a gate.
struct FlakyStorage {
  inner: LocalFsBlobStorage,
  fail_put: AtomicBool,
  fail_delete: AtomicBool,
  delete_gate: tokio::sync::Mutex<Option<DeleteGate>>,
}

/// Signals when a delete reaches the gate, then waits to be let through.
type DeleteGate = (tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>);

fn injected(operation: &str) -> StorageError {
  StorageError::Request {
    context: operation.to_owned(),
    message: "injected failure".into(),
  }
}

#[async_trait::async_trait]
impl BlobStorageBackend for FlakyStorage {
  async fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<ObjectMetadata, StorageError> {
    if self.fail_put.load(Ordering::SeqCst) {
      return Err(injected("put"));
    }
    self.inner.put(key, body, content_type).await
  }

  async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, ObjectMetadata)>, StorageError> {
    self.inner.get(key).await
  }

  async fn head(&self, key: &str) -> Result<Option<ObjectMetadata>, StorageError> {
    self.inner.head(key).await
  }

  async fn delete(&self, key: &str) -> Result<(), StorageError> {
    if self.fail_delete.load(Ordering::SeqCst) {
      return Err(injected("delete"));
    }
    if let Some((entered, release)) = self.delete_gate.lock().await.take() {
      let _ = entered.send(());
      let _ = release.await;
    }
    self.inner.delete(key).await
  }
}

struct Fixture {
  db: ServerDb,
  storage: Arc<FlakyStorage>,
  _dir: TempDir,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

impl Fixture {
  async fn new(db_url: &str) -> Self {
    let db = ServerDb::connect(DbConfig::new(db_url))
      .await
      .expect("connect ServerDb");
    let dir = std::env::temp_dir().join(format!("server-blob-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(FlakyStorage {
      inner: LocalFsBlobStorage::new(dir.to_str().unwrap(), "blobs").unwrap(),
      fail_put: AtomicBool::new(false),
      fail_delete: AtomicBool::new(false),
      delete_gate: tokio::sync::Mutex::new(None),
    });
    Self {
      db,
      storage,
      _dir: TempDir(dir),
    }
  }

  fn service(&self, blob_limit: i64, storage_quota: i64, seat_limit: i32) -> BlobService {
    BlobService::new(
      self.db.clone(),
      self.storage.clone(),
      Arc::new(FixedQuotaGate {
        blob_limit,
        storage_quota,
        seat_limit,
      }),
    )
  }

  async fn workspace(&self) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let mut conn = self.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
      .bind(&id)
      .execute(conn.as_conn())
      .await
      .unwrap();
    id
  }

  async fn statuses(&self, workspace_id: &str) -> Vec<(String, String, bool)> {
    let mut conn = self.db.acquire_tiered(WorkloadTier::InteractiveRead).await.unwrap();
    sqlx::query_as("SELECT key, status::text, deleted_at IS NOT NULL FROM blobs WHERE workspace_id=$1 ORDER BY key")
      .bind(workspace_id)
      .fetch_all(conn.as_conn())
      .await
      .unwrap()
  }

  /// Holds the next storage delete; returns (entered, release).
  async fn gate_next_delete(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    *self.storage.delete_gate.lock().await = Some((entered_tx, release_rx));
    (entered_rx, release_tx)
  }

  /// Waits until `count` sessions of this database last ran the object-lock
  /// attempt (`pg_try_advisory_lock`): holders that took it and waiters still
  /// polling for it.
  async fn wait_for_object_lock_sessions(&self, count: i64) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
      let mut conn = self.db.acquire_tiered(WorkloadTier::InteractiveRead).await.unwrap();
      let sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() AND \
         query LIKE 'SELECT pg_try_advisory_lock(hashtextextended%'",
      )
      .fetch_one(conn.as_conn())
      .await
      .unwrap();
      if sessions >= count {
        return;
      }
      assert!(
        tokio::time::Instant::now() < deadline,
        "only {sessions} of {count} lock sessions"
      );
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
  }

  async fn row_count(&self, workspace_id: &str) -> i64 {
    let mut conn = self.db.acquire_tiered(WorkloadTier::InteractiveRead).await.unwrap();
    sqlx::query_scalar("SELECT count(*) FROM blobs WHERE workspace_id=$1")
      .bind(workspace_id)
      .fetch_one(conn.as_conn())
      .await
      .unwrap()
  }

  async fn has_object(&self, workspace_id: &str, key: &str) -> bool {
    self
      .storage
      .head(&format!("{workspace_id}/{key}"))
      .await
      .unwrap()
      .is_some()
  }
}

fn quota_kind(result: Result<PutBlobOutcome, DomainError>) -> &'static str {
  match result {
    Err(DomainError::QuotaExceeded { kind, .. }) => kind,
    other => panic!("expected quota rejection, got {other:?}"),
  }
}

#[test]
fn put_get_list_delete_release_round_trip_with_dedup_conflicts_and_reserved_keys() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let service = fx.service(1 << 20, 1 << 30, 10);
    let ws = fx.workspace().await;

    let created = service
      .put_blob(&ws, "key-a", "image/png", b"hello".to_vec())
      .await
      .unwrap();
    let PutBlobOutcome::Created(record) = &created else {
      panic!("expected Created, got {created:?}");
    };
    assert_eq!((record.size, record.mime.as_str()), (5, "image/png"));
    let sidecar = fx.storage.inner.bucket_dir().join(&ws).join("key-a.metadata.json");
    let sidecar: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar).unwrap()).unwrap();
    assert_eq!(sidecar["contentType"], "image/png");
    assert_eq!(sidecar["contentLength"], 5);
    assert_eq!(sidecar["checksumCRC32"], server_blob::checksum_crc32_base64(b"hello"));

    let again = service
      .put_blob(&ws, "key-a", "image/png", b"hello".to_vec())
      .await
      .unwrap();
    assert_eq!(again, PutBlobOutcome::AlreadyExists(record.clone()));
    assert_eq!(fx.row_count(&ws).await, 1);

    for (mime, body, message) in [
      ("image/png", b"hello!".to_vec(), "blob size mismatch"),
      ("image/jpeg", b"hello".to_vec(), "blob mime mismatch"),
    ] {
      match service.put_blob(&ws, "key-a", mime, body).await {
        Err(DomainError::Conflict(got)) => assert_eq!(got, message),
        other => panic!("expected conflict {message}, got {other:?}"),
      }
    }
    match service.put_blob(&ws, "key-a", "image/png", b"olleh".to_vec()).await {
      Err(DomainError::Conflict(message)) => assert_eq!(message, "blob content mismatch"),
      other => panic!("expected content conflict, got {other:?}"),
    }
    for key in ["../key", "key-a.metadata.json", "KEY-A.METADATA.JSON", "key%20a"] {
      assert!(
        matches!(
          service.put_blob(&ws, key, "image/png", b"x".to_vec()).await,
          Err(DomainError::Validation(_))
        ),
        "{key}"
      );
    }

    // Keys containing `.tmp-` are valid user blob keys and must round-trip cleanly.
    service
      .put_blob(&ws, "key-a.tmp-0", "image/png", b"tmp-body".to_vec())
      .await
      .expect("put .tmp- key");
    assert!(
      service
        .list_blobs(&ws)
        .await
        .expect("list_blobs")
        .iter()
        .any(|item| item.key == "key-a.tmp-0")
    );
    assert!(
      fx.storage
        .inner
        .list_prefix(&format!("{ws}/"), None, 100)
        .await
        .expect("list_prefix")
        .iter()
        .any(|(key, _)| key == &format!("{ws}/key-a.tmp-0"))
    );
    service
      .delete_blob(&ws, "key-a.tmp-0", true)
      .await
      .expect("delete .tmp- key");

    let (got, body) = service.get_blob(&ws, "key-a").await.unwrap().expect("live blob");
    assert_eq!((got, body), (record.clone(), b"hello".to_vec()));
    service
      .put_blob(&ws, "key-b", "text/plain", b"b".to_vec())
      .await
      .unwrap();
    let keys: Vec<String> = service
      .list_blobs(&ws)
      .await
      .unwrap()
      .into_iter()
      .map(|r| r.key)
      .collect();
    assert_eq!(keys, ["key-a", "key-b"]);

    assert!(service.delete_blob(&ws, "key-a", false).await.unwrap());
    assert!(!service.delete_blob(&ws, "key-a", false).await.unwrap());
    assert!(service.get_blob(&ws, "key-a").await.unwrap().is_none());
    assert!(fx.has_object(&ws, "key-a").await, "soft delete keeps the object");
    match service.put_blob(&ws, "key-a", "image/png", b"hello".to_vec()).await {
      Err(DomainError::Conflict(message)) => assert_eq!(message, "storage key is deleted"),
      other => panic!("expected deleted-key conflict, got {other:?}"),
    }

    assert_eq!(service.release_deleted_blobs(&ws).await.unwrap(), 1);
    assert!(!fx.has_object(&ws, "key-a").await);
    assert_eq!(fx.row_count(&ws).await, 1);
    assert!(matches!(
      service.put_blob(&ws, "key-a", "image/png", b"hello".to_vec()).await,
      Ok(PutBlobOutcome::Created(_))
    ));

    assert!(service.delete_blob(&ws, "key-b", true).await.unwrap());
    assert!(!fx.has_object(&ws, "key-b").await);
    assert_eq!(fx.row_count(&ws).await, 1);
  });
}

#[test]
fn quota_admission_rejects_blob_limit_storage_quota_readonly_and_missing_workspace() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = fx.service(10, 25, 10);

    // A live pending reservation of another key counts toward usage.
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      sqlx::query(
        "INSERT INTO blobs (workspace_id, key, size, mime, status, reservation_expires_at) VALUES ($1, 'pending', \
         5, 'a/b', 'pending', clock_timestamp() + interval '10 minutes')",
      )
      .bind(&ws)
      .execute(conn.as_conn())
      .await
      .unwrap();
    }

    // (key, size, expected rejection kind or None) — usage starts at 5.
    for (key, size, rejected) in [
      ("k1", 8, None),
      ("too-big", 11, Some("blob_limit")),
      ("k2", 8, None),
      ("overflow", 8, Some("storage_quota")),
      ("k3", 4, None),
      ("full", 1, Some("storage_quota")),
    ] {
      let result = service
        .put_blob(&ws, key, "application/octet-stream", vec![7; size])
        .await;
      match rejected {
        None => assert!(matches!(result, Ok(PutBlobOutcome::Created(_))), "{key}: {result:?}"),
        Some(kind) => {
          assert_eq!(quota_kind(result), kind, "{key}");
          assert!(
            !fx.has_object(&ws, key).await,
            "{key}: rejected object must not be stored"
          );
        }
      }
    }
    assert!(matches!(
      service.put_blob(&ws, "pending", "c/d", vec![0; 5]).await,
      Err(DomainError::Conflict(message)) if message == "blob upload is pending"
    ));
    assert!(matches!(
      service.put_blob(&ws, "pending", "a/b", vec![0; 5]).await,
      Ok(PutBlobOutcome::Created(_))
    ));

    let readonly = fx.service(1 << 20, 1 << 30, 0);
    assert_eq!(
      quota_kind(readonly.put_blob(&ws, "ro", "a/b", vec![1]).await),
      "storage_quota"
    );

    let missing = uuid::Uuid::new_v4().to_string();
    assert!(matches!(
      service.put_blob(&missing, "k", "a/b", vec![1]).await,
      Err(DomainError::NotFound(_))
    ));
    assert!(!fx.has_object(&missing, "k").await);
  });
}

#[test]
fn concurrent_uploads_are_admitted_one_at_a_time_under_the_workspace_lock() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = Arc::new(fx.service(10, 25, 10));

    let mut uploads = Vec::new();
    for idx in 0..6 {
      let service = Arc::clone(&service);
      let ws = ws.clone();
      uploads.push(tokio::spawn(async move {
        service.put_blob(&ws, &format!("c{idx}"), "a/b", vec![idx; 10]).await
      }));
    }
    let mut created = 0;
    for upload in uploads {
      match upload.await.unwrap() {
        Ok(PutBlobOutcome::Created(_)) => created += 1,
        Err(DomainError::QuotaExceeded {
          kind: "storage_quota", ..
        }) => {}
        other => panic!("unexpected outcome {other:?}"),
      }
    }
    assert_eq!(created, 2, "only two 10-byte blobs fit a 25-byte quota");
    assert_eq!(fx.row_count(&ws).await, 2);
    let total: i64 = service.list_blobs(&ws).await.unwrap().iter().map(|r| r.size).sum();
    assert_eq!(total, 20);
  });
}

#[test]
fn concurrent_uploads_of_one_key_keep_exactly_the_winners_bytes() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = Arc::new(fx.service(1 << 20, 1 << 30, 10));

    for round in 0..8 {
      let key = format!("race-{round}");
      let bodies = [vec![b'a'; 10], vec![b'b'; 20]];
      let uploads: Vec<_> = bodies
        .iter()
        .cloned()
        .map(|body| {
          let service = Arc::clone(&service);
          let (ws, key) = (ws.clone(), key.clone());
          tokio::spawn(async move { service.put_blob(&ws, &key, "a/b", body).await })
        })
        .collect();
      let mut winner = None;
      let mut conflicts = 0;
      for (upload, body) in uploads.into_iter().zip(bodies) {
        match upload.await.unwrap() {
          Ok(PutBlobOutcome::Created(_)) => {
            assert!(winner.replace(body).is_none(), "round {round}: two uploads won");
          }
          Err(DomainError::Conflict(_)) => conflicts += 1,
          other => panic!("round {round}: unexpected outcome {other:?}"),
        }
      }
      assert_eq!(conflicts, 1, "round {round}");
      let (_, stored) = service.get_blob(&ws, &key).await.unwrap().expect("winner is readable");
      assert_eq!(Some(stored), winner, "round {round}: stored bytes are the winner's");
    }
  });
}

#[test]
fn storage_failures_keep_ledger_consistent_and_retryable_without_leaking_details() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = fx.service(1 << 20, 1 << 30, 10);
    let unavailable = |result: Result<_, DomainError>| match result {
      Err(DomainError::Unavailable(message)) => assert_eq!(message, "blob storage unavailable"),
      other => panic!("expected storage unavailable, got {other:?}"),
    };

    // A failed object write abandons its reservation: no row, no object.
    fx.storage.fail_put.store(true, Ordering::SeqCst);
    unavailable(service.put_blob(&ws, "k", "a/b", b"data".to_vec()).await.map(|_| ()));
    assert!(fx.statuses(&ws).await.is_empty());
    fx.storage.fail_put.store(false, Ordering::SeqCst);
    assert!(matches!(
      service.put_blob(&ws, "k", "a/b", b"data".to_vec()).await,
      Ok(PutBlobOutcome::Created(_))
    ));

    // A failed object delete keeps the row soft-deleted: the key stays
    // blocked and the deletion can be retried by release.
    fx.storage.fail_delete.store(true, Ordering::SeqCst);
    unavailable(service.delete_blob(&ws, "k", true).await.map(|_| ()));
    assert_eq!(fx.statuses(&ws).await, [("k".to_owned(), "completed".to_owned(), true)]);
    assert!(fx.has_object(&ws, "k").await);
    assert!(service.get_blob(&ws, "k").await.unwrap().is_none());
    assert!(matches!(
      service.put_blob(&ws, "k", "a/b", b"data".to_vec()).await,
      Err(DomainError::Conflict(message)) if message == "storage key is deleted"
    ));
    unavailable(service.release_deleted_blobs(&ws).await.map(|_| ()));
    fx.storage.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(service.release_deleted_blobs(&ws).await.unwrap(), 1);
    assert!(fx.statuses(&ws).await.is_empty());
    assert!(!fx.has_object(&ws, "k").await);

    // An unreachable S3 endpoint surfaces only the fixed message; the
    // reservation it could not clean up stays pending until it expires.
    let port = {
      let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
      listener.local_addr().unwrap().port()
    };
    let s3 = S3BlobStorage::new(S3Config {
      endpoint: Some(format!("http://127.0.0.1:{port}")),
      region: "us-east-1".into(),
      bucket: "affine-blobs".into(),
      access_key_id: "AKIDLEAKCHECK".into(),
      secret_access_key: "secret".into(),
      session_token: Some("SESSIONLEAKCHECK".into()),
      force_path_style: true,
      request_timeout: Some(std::time::Duration::from_secs(5)),
      presign_expires: None,
    })
    .unwrap();
    let s3_service = BlobService::new(
      fx.db.clone(),
      Arc::new(s3),
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    );
    let error = s3_service
      .put_blob(&ws, "s3-key", "a/b", b"x".to_vec())
      .await
      .unwrap_err()
      .to_string();
    assert_eq!(error, "unavailable: blob storage unavailable");
    for secret in [
      "X-Amz-Signature",
      "X-Amz-Credential",
      "X-Amz-Security-Token",
      "AKIDLEAKCHECK",
    ] {
      assert!(!error.contains(secret), "{secret} leaked: {error}");
    }
    assert_eq!(
      fx.statuses(&ws).await,
      [("s3-key".to_owned(), "pending".to_owned(), false)]
    );
  });
}

#[test]
fn reupload_waits_for_an_in_flight_permanent_delete_and_keeps_its_new_object() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = Arc::new(fx.service(1 << 20, 1 << 30, 10));
    service.put_blob(&ws, "k", "a/b", b"old".to_vec()).await.unwrap();

    let (entered, release) = fx.gate_next_delete().await;
    let delete = tokio::spawn({
      let (service, ws) = (Arc::clone(&service), ws.clone());
      async move { service.delete_blob(&ws, "k", true).await }
    });
    entered.await.unwrap();
    // The permanent delete holds the object lock inside its object delete;
    // the re-upload has to wait for it.
    let upload = tokio::spawn({
      let (service, ws) = (Arc::clone(&service), ws.clone());
      async move { service.put_blob(&ws, "k", "a/b", b"new-content".to_vec()).await }
    });
    fx.wait_for_object_lock_sessions(2).await;
    release.send(()).unwrap();

    assert!(delete.await.unwrap().unwrap());
    assert!(matches!(upload.await.unwrap(), Ok(PutBlobOutcome::Created(_))));
    let (_, stored) = service.get_blob(&ws, "k").await.unwrap().expect("new blob");
    assert_eq!(stored, b"new-content");
  });
}

#[test]
fn release_rereads_under_the_object_lock_and_skips_a_key_revived_meanwhile() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let service = Arc::new(fx.service(1 << 20, 1 << 30, 10));
    service.put_blob(&ws, "k", "a/b", b"old".to_vec()).await.unwrap();
    assert!(service.delete_blob(&ws, "k", false).await.unwrap());

    // Another cleaner holds the object lock: the release has already listed
    // `k` as soft-deleted and waits for the lock.
    let mut holder = fx.db.dedicated_session_conn().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
      .bind(format!("storage-object:{ws}/k"))
      .execute(&mut holder)
      .await
      .unwrap();
    let release = tokio::spawn({
      let (service, ws) = (Arc::clone(&service), ws.clone());
      async move { service.release_deleted_blobs(&ws).await }
    });
    fx.wait_for_object_lock_sessions(1).await;

    // Under that lock the other cleaner removes the old blob and a new upload
    // revives the key.
    let object_key = format!("{ws}/k");
    fx.storage.inner.delete(&object_key).await.unwrap();
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      sqlx::query("DELETE FROM blobs WHERE workspace_id=$1 AND key='k'")
        .bind(&ws)
        .execute(conn.as_conn())
        .await
        .unwrap();
      fx.storage
        .inner
        .put(&object_key, b"new-content".to_vec(), "a/b")
        .await
        .unwrap();
      sqlx::query("INSERT INTO blobs (workspace_id, key, size, mime) VALUES ($1, 'k', 11, 'a/b')")
        .bind(&ws)
        .execute(conn.as_conn())
        .await
        .unwrap();
    }
    sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
      .bind(format!("storage-object:{ws}/k"))
      .execute(&mut holder)
      .await
      .unwrap();

    assert_eq!(release.await.unwrap().unwrap(), 0, "the revived key is not released");
    let (_, stored) = service.get_blob(&ws, "k").await.unwrap().expect("revived blob");
    assert_eq!(stored, b"new-content");
  });
}

#[test]
fn lock_holders_never_starve_a_tiny_pool() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let ws = fx.workspace().await;
    let mut config = DbConfig::new(lease.url());
    config.max_connections = 2;
    config.tier_permits = [1, 1, 1, 1];
    let tiny = ServerDb::connect(config).await.expect("connect tiny pool");
    let service = Arc::new(BlobService::new(
      tiny,
      fx.storage.clone(),
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    ));

    // More concurrent uploads than pooled connections: each holds its storage
    // locks on a dedicated session while its queries use the pool.
    let uploads: Vec<_> = (0..4u8)
      .map(|idx| {
        let (service, ws) = (Arc::clone(&service), ws.clone());
        tokio::spawn(async move { service.put_blob(&ws, &format!("tiny-{idx}"), "a/b", vec![idx; 4]).await })
      })
      .collect();
    let outcomes = tokio::time::timeout(std::time::Duration::from_secs(20), async {
      let mut outcomes = Vec::new();
      for upload in uploads {
        outcomes.push(upload.await.unwrap());
      }
      outcomes
    })
    .await
    .expect("uploads finish without exhausting the pool");
    for outcome in outcomes {
      assert!(matches!(outcome, Ok(PutBlobOutcome::Created(_))), "{outcome:?}");
    }
    assert_eq!(fx.row_count(&ws).await, 4);
  });
}

#[test]
fn reconcile_storage_orphans_exempts_copilot_and_artifact_prefixes() {
  struct AgedListStorage {
    inner: LocalFsBlobStorage,
    age_backdate: chrono::Duration,
  }

  #[async_trait::async_trait]
  impl BlobStorageBackend for AgedListStorage {
    async fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<ObjectMetadata, StorageError> {
      self.inner.put(key, body, content_type).await
    }
    async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, ObjectMetadata)>, StorageError> {
      self.inner.get(key).await
    }
    async fn head(&self, key: &str) -> Result<Option<ObjectMetadata>, StorageError> {
      self.inner.head(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), StorageError> {
      self.inner.delete(key).await
    }
    async fn list_prefix(
      &self,
      prefix: &str,
      after: Option<&str>,
      limit: usize,
    ) -> Result<Vec<(String, Option<DateTime<Utc>>)>, StorageError> {
      let aged = Utc::now() - self.age_backdate;
      let items = self.inner.list_prefix(prefix, after, limit).await?;
      Ok(items.into_iter().map(|(k, _)| (k, Some(aged))).collect())
    }
  }

  let lease = leased_0275_database();
  runtime().block_on(async {
    let db = ServerDb::connect(DbConfig::new(lease.url())).await.expect("connect db");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema for runtime migrations");
    db.ensure_schema_ready().await.expect("ensure schema ready");
    let dir = std::env::temp_dir().join(format!("server-blob-reconcile-{}", uuid::Uuid::new_v4().simple()));
    let _guard = TempDir(dir.clone());
    let storage = Arc::new(AgedListStorage {
      inner: LocalFsBlobStorage::new(dir.to_str().unwrap(), "blobs").unwrap(),
      age_backdate: chrono::Duration::hours(48),
    });
    sqlx::query("INSERT INTO users (id, name, email) VALUES ('u-1', 'Copilot User', 'u1@example.com')")
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspaces (id) VALUES ('ws-1')")
      .execute(db.pool())
      .await
      .unwrap();
    let exempted = [
      "copilot/transcript/ws-1/u-1/t-1/0",
      "copilot/artifacts/ws-1/doc-1/art-1",
      "copilot-attachments/ws-1/att-1",
    ];
    let live_copilot = [
      "artifacts/ws-1/art-2",
      "workspace-files/ws-1/file-1",
      "context-files/ws-1/ctx-1",
      "u-1/ws-1/chat-att-1",
    ];
    for key in exempted.into_iter().chain(live_copilot) {
      storage
        .put(key, b"keep-me".to_vec(), "application/octet-stream")
        .await
        .unwrap();
    }
    storage
      .put(
        "deleted-ws-999/stale-orphan",
        b"remove-me".to_vec(),
        "application/octet-stream",
      )
      .await
      .unwrap();

    let service = BlobService::new(
      db,
      storage.clone(),
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    );
    let report = service.reconcile_storage_orphans(100, &|| false).await.unwrap();
    assert!(report.leased);
    assert_eq!(report.deleted_objects, 1);
    assert_eq!(report.skipped_unknown_prefix, exempted.len());
    for key in exempted.into_iter().chain(live_copilot) {
      assert!(
        storage.get(key).await.unwrap().is_some(),
        "live/exempted key must survive orphan reconciliation: {key}"
      );
    }
    assert!(storage.get("deleted-ws-999/stale-orphan").await.unwrap().is_none());
  });
}

#[test]
fn owner_storage_quota_aggregates_past_64_personal_workspaces() {
  struct OwnerQuotaGate {
    storage_quota: i64,
  }

  #[async_trait::async_trait]
  impl QuotaGate for OwnerQuotaGate {
    async fn resolve_workspace_grant(
      &self,
      _tx: &mut Transaction<'_, Postgres>,
      _workspace_id: &str,
      _now: DateTime<Utc>,
    ) -> Result<AccessGrant, DomainError> {
      let mut grant = server_types::AccessGrant::community();
      grant.billing_subject = server_types::BillingSubject::Owner;
      grant.limits.blob_limit_bytes = 1 << 20;
      grant.limits.storage_quota_bytes = self.storage_quota;
      grant.limits.seat_limit = 10;
      Ok(grant)
    }

    async fn check_seat_admission(
      &self,
      tx: &mut Transaction<'_, Postgres>,
      workspace_id: &str,
      _current_active_seats: i32,
      _adding_seats: i32,
      now: DateTime<Utc>,
    ) -> Result<AccessGrant, DomainError> {
      self.resolve_workspace_grant(tx, workspace_id, now).await
    }
  }

  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let service = BlobService::new(
      fx.db.clone(),
      fx.storage.clone(),
      Arc::new(OwnerQuotaGate { storage_quota: 100 }),
    );
    let owner_id = format!("owner-{}", uuid::Uuid::new_v4().simple());
    sqlx::query("INSERT INTO users (id, name, email) VALUES ($1, $2, $3)")
      .bind(&owner_id)
      .bind("Owner 66")
      .bind(format!("{owner_id}@example.test"))
      .execute(fx.db.pool())
      .await
      .expect("insert owner user");

    let mut ws_ids = Vec::with_capacity(66);
    for idx in 0..66 {
      let ws_id = format!("ws-{idx:03}-{}", uuid::Uuid::new_v4().simple());
      sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&ws_id)
        .execute(fx.db.pool())
        .await
        .expect("insert workspace");
      sqlx::query(
        "INSERT INTO workspace_members (id, workspace_id, user_id, role, source, state, created_at, updated_at) VALUES ($1, $2, $3, 'owner', 'legacy', 'active', now(), now())",
      )
      .bind(uuid::Uuid::new_v4().to_string())
      .bind(&ws_id)
      .bind(&owner_id)
      .execute(fx.db.pool())
      .await
      .expect("insert workspace owner");
      ws_ids.push(ws_id);
    }
    ws_ids.sort();

    // Workspaces 0..64 remain empty; write 90 bytes into workspace 65 (index 64).
    service
      .put_blob(&ws_ids[64], "blob-65", "application/octet-stream", vec![b'a'; 90])
      .await
      .expect("90 bytes into 65th workspace fits within 100-byte owner quota");

    // Writing 20 bytes into workspace 66 (index 65) must exceed the shared 100-byte owner quota.
    let err = service
      .put_blob(&ws_ids[65], "blob-66", "application/octet-stream", vec![b'b'; 20])
      .await;
    assert_eq!(quota_kind(err), "storage_quota");
  });
}

#[test]
fn reconcile_cleans_only_ownerless_workspaces_older_than_24h_and_their_orphan_rows() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let db = ServerDb::connect(DbConfig::new(lease.url())).await.expect("connect db");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema");
    db.ensure_schema_ready().await.expect("ensure schema ready");

    let dir = std::env::temp_dir().join(format!("server-blob-ownerless-{}", uuid::Uuid::new_v4().simple()));
    let _guard = TempDir(dir.clone());
    let storage = Arc::new(LocalFsBlobStorage::new(dir.to_str().unwrap(), "blobs").unwrap());

    let owner_id = "u-owner-live";
    sqlx::query("INSERT INTO users (id, name, email) VALUES ($1, 'Owner', 'owner-live@example.test')")
      .bind(owner_id)
      .execute(db.pool())
      .await
      .unwrap();

    let ws_owned_old = "ws-owned-old";
    let ws_ownerless_new = "ws-ownerless-new";
    let ws_ownerless_old = "ws-ownerless-old";

    // (a) Active owner + older than 24h -> must be retained.
    sqlx::query("INSERT INTO workspaces (id, created_at) VALUES ($1, clock_timestamp() - interval '48 hours')")
      .bind(ws_owned_old)
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO workspace_members (id, workspace_id, user_id, role, source, state, created_at, updated_at)
       VALUES ($1, $2, $3, 'owner', 'legacy', 'active', now(), now())",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(ws_owned_old)
    .bind(owner_id)
    .execute(db.pool())
    .await
    .unwrap();

    // (b) Ownerless + younger than 24h -> must be retained.
    sqlx::query("INSERT INTO workspaces (id, created_at) VALUES ($1, clock_timestamp() - interval '2 hours')")
      .bind(ws_ownerless_new)
      .execute(db.pool())
      .await
      .unwrap();

    // (c) Ownerless + older than 24h + dependent rows -> must be deleted with its rows.
    sqlx::query("INSERT INTO workspaces (id, created_at) VALUES ($1, clock_timestamp() - interval '48 hours')")
      .bind(ws_ownerless_old)
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO blobs (workspace_id, key, mime, size, status, created_at)
       VALUES ($1, 'orphan-blob-1', 'application/octet-stream', 10, 'completed', now())",
    )
    .bind(ws_ownerless_old)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints (kind, scope, status, metadata, updated_at)
       VALUES ('doc_blob_refs', $1, 'running', '{}'::jsonb, now())",
    )
    .bind(ws_ownerless_old)
    .execute(db.pool())
    .await
    .unwrap();

    let service = BlobService::new(
      db.clone(),
      storage,
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    );

    let report = service
      .reconcile_storage_orphans(100, &|| false)
      .await
      .expect("reconcile ownerless workspaces");
    assert_eq!(report.deleted_ownerless_workspaces, 1);
    assert!(report.deleted_orphan_rows >= 1);

    let exists = |ws: &str| {
      let pool = db.pool().clone();
      let ws = ws.to_owned();
      async move {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
          .bind(ws)
          .fetch_one(&pool)
          .await
          .unwrap()
      }
    };
    assert!(exists(ws_owned_old).await, "owned >24h workspace must be retained");
    assert!(
      exists(ws_ownerless_new).await,
      "ownerless <24h workspace must be retained"
    );
    assert!(
      !exists(ws_ownerless_old).await,
      "ownerless >24h workspace must be deleted"
    );

    let remaining_blobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM blobs WHERE workspace_id = $1")
      .bind(ws_ownerless_old)
      .fetch_one(db.pool())
      .await
      .unwrap();
    assert_eq!(
      remaining_blobs, 0,
      "orphan blob rows of deleted ownerless workspace must be cleaned"
    );
  });
}

#[test]
fn blob_manifests_handle_large_workspace_root_doc() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let db = ServerDb::connect(DbConfig::new(lease.url())).await.expect("connect db");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema");
    db.ensure_schema_ready().await.expect("ensure schema ready");

    let dir = std::env::temp_dir().join(format!("server-blob-manifest-{}", uuid::Uuid::new_v4().simple()));
    let _guard = TempDir(dir.clone());
    let storage = Arc::new(LocalFsBlobStorage::new(dir.to_str().unwrap(), "blobs").unwrap());

    let owner_id = format!("owner-{}", uuid::Uuid::new_v4().simple());
    let ws_id = format!("ws-{}", uuid::Uuid::new_v4().simple());
    sqlx::query("INSERT INTO users (id, name, email) VALUES ($1, 'Owner', $2)")
      .bind(&owner_id)
      .bind(format!("{owner_id}@example.test"))
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
      .bind(&ws_id)
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO workspace_members (id, workspace_id, user_id, role, source, state, created_at, updated_at)
       VALUES ($1, $2, $3, 'owner', 'legacy', 'active', now(), now())",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&ws_id)
    .bind(&owner_id)
    .execute(db.pool())
    .await
    .unwrap();

    // Build a synthetic >1.5 MiB workspace root doc with 1,300 meta.pages entries, meta.avatar,
    // and a client clock gap so ReadDoc::from_full_update_v1 returns IncompleteSnapshot.
    let root_c1 = y_octo::DocOptions::new().with_client_id(301).build();
    let mut meta = root_c1.get_or_create_map("meta").unwrap();
    meta
      .insert("avatar".to_owned(), y_octo::Any::String("avatar-large-root".into()))
      .unwrap();
    let mut pages = root_c1.create_array().unwrap();
    let pad = "p".repeat(1_200);
    for idx in 0..1_300 {
      let mut entry = root_c1.create_map().unwrap();
      entry
        .insert("id".to_owned(), y_octo::Any::String(format!("synthetic-page-{idx:04}")))
        .unwrap();
      entry
        .insert("title".to_owned(), y_octo::Any::String(format!("Title {idx:04} {pad}")))
        .unwrap();
      pages.push(entry).unwrap();
    }
    meta.insert("pages".to_owned(), pages).unwrap();

    let mut root_c2 = y_octo::DocOptions::new().with_client_id(303).build();
    let mut scratch = root_c2.get_or_create_map("scratch").unwrap();
    scratch
      .insert("a".to_owned(), y_octo::Any::String("before".into()))
      .unwrap();
    let sv_c2 = root_c2.get_state_vector();
    scratch
      .insert("b".to_owned(), y_octo::Any::String("after".into()))
      .unwrap();
    root_c2
      .apply_update_from_binary_v1(root_c1.encode_update_v1().unwrap())
      .unwrap();
    let root_bin = root_c2.encode_state_as_update_v1(&sv_c2).unwrap();
    assert!(
      root_bin.len() > 1_500_000,
      "synthetic root doc must exceed 1.5 MiB, got {} bytes",
      root_bin.len()
    );
    assert!(
      matches!(
        y_octo::ReadDoc::from_full_update_v1(root_bin.clone()),
        Err(y_octo::ReadError::IncompleteSnapshot(_))
      ),
      "synthetic large root doc must exercise IncompleteSnapshot client clock gap path"
    );

    // Build a valid page doc with one image blob reference.
    let img_doc = y_octo::Doc::with_client(302);
    let mut blocks = img_doc.get_or_create_map("blocks").unwrap();
    let mut page = img_doc.create_map().unwrap();
    page
      .insert("sys:id".to_owned(), y_octo::Any::String("page-root".into()))
      .unwrap();
    page
      .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:page".into()))
      .unwrap();
    let mut children = img_doc.create_array().unwrap();
    children.push(y_octo::Any::String("img-block".into())).unwrap();
    page.insert("sys:children".to_owned(), children).unwrap();
    blocks.insert("page-root".to_owned(), page).unwrap();

    let mut img = img_doc.create_map().unwrap();
    img
      .insert("sys:id".to_owned(), y_octo::Any::String("img-block".into()))
      .unwrap();
    img
      .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:image".into()))
      .unwrap();
    img
      .insert("prop:sourceId".to_owned(), y_octo::Any::String("blob-valid-img".into()))
      .unwrap();
    blocks.insert("img-block".to_owned(), img).unwrap();
    let img_doc_bin = img_doc.encode_update_v1().unwrap();

    for (guid, bin) in [
      (ws_id.as_str(), root_bin.as_slice()),
      ("doc-valid-img", img_doc_bin.as_slice()),
    ] {
      sqlx::query("INSERT INTO snapshots (workspace_id, guid, blob, size, created_at, updated_at) VALUES ($1, $2, $3, $4, now(), now())")
        .bind(&ws_id)
        .bind(guid)
        .bind(bin)
        .bind(bin.len() as i64)
        .execute(db.pool())
        .await
        .unwrap();
    }

    let service = BlobService::new(
      db.clone(),
      storage,
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    );
    service
      .put_blob(&ws_id, "avatar-large-root", "image/png", b"png-avatar".to_vec())
      .await
      .unwrap();
    service
      .put_blob(&ws_id, "blob-valid-img", "image/png", b"png-image".to_vec())
      .await
      .unwrap();

    let root_manifest = service
      .get_doc_blob_manifest(&ws_id, "currentDoc", &ws_id, None, Some(&owner_id))
      .await
      .expect("large workspace root doc manifest must succeed");
    assert_eq!(
      root_manifest.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
      vec!["avatar-large-root"]
    );

    let readable = service
      .get_readable_blob_manifest(&ws_id, &owner_id, None, 100)
      .await
      .expect("readable blob manifest with large workspace root doc must succeed");
    let mut keys: Vec<&str> = readable.entries.iter().map(|e| e.key.as_str()).collect();
    keys.sort();
    assert_eq!(keys, vec!["avatar-large-root", "blob-valid-img"]);
  });
}

#[test]
fn readable_blob_manifest_fails_fast_when_decode_permits_busy_and_serves_cache_hits() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let mut cfg = DbConfig::new(lease.url());
    cfg.max_connections = 2;
    let db = ServerDb::connect(cfg).await.expect("connect db");
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
      .execute(db.pool())
      .await
      .expect("reset schema");
    db.ensure_schema_ready().await.expect("ensure schema ready");

    let dir = std::env::temp_dir().join(format!("server-blob-manifest-sem-{}", uuid::Uuid::new_v4().simple()));
    let _guard = TempDir(dir.clone());
    let storage = Arc::new(LocalFsBlobStorage::new(dir.to_str().unwrap(), "blobs").unwrap());

    let owner_id = format!("owner-{}", uuid::Uuid::new_v4().simple());
    let ws_id = format!("ws-{}", uuid::Uuid::new_v4().simple());
    sqlx::query("INSERT INTO users (id, name, email) VALUES ($1, 'Owner', $2)")
      .bind(&owner_id)
      .bind(format!("{owner_id}@example.test"))
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
      .bind(&ws_id)
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO workspace_members (id, workspace_id, user_id, role, source, state, created_at, updated_at)
       VALUES ($1, $2, $3, 'owner', 'legacy', 'active', now(), now())",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&ws_id)
    .bind(&owner_id)
    .execute(db.pool())
    .await
    .unwrap();

    let build_img_doc = |client_id: u64, blob_key: &str| {
      let doc = y_octo::Doc::with_client(client_id);
      let mut blocks = doc.get_or_create_map("blocks").unwrap();
      let mut page = doc.create_map().unwrap();
      page
        .insert("sys:id".to_owned(), y_octo::Any::String("page-root".into()))
        .unwrap();
      page
        .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:page".into()))
        .unwrap();
      let mut children = doc.create_array().unwrap();
      children.push(y_octo::Any::String("img-block".into())).unwrap();
      page.insert("sys:children".to_owned(), children).unwrap();
      blocks.insert("page-root".to_owned(), page).unwrap();

      let mut img = doc.create_map().unwrap();
      img
        .insert("sys:id".to_owned(), y_octo::Any::String("img-block".into()))
        .unwrap();
      img
        .insert("sys:flavour".to_owned(), y_octo::Any::String("affine:image".into()))
        .unwrap();
      img
        .insert("prop:sourceId".to_owned(), y_octo::Any::String(blob_key.into()))
        .unwrap();
      blocks.insert("img-block".to_owned(), img).unwrap();
      doc.encode_update_v1().unwrap()
    };

    for (guid, client_id, blob_key) in [("doc-a", 401, "blob-a"), ("doc-b", 402, "blob-b")] {
      let bin = build_img_doc(client_id, blob_key);
      sqlx::query(
        "INSERT INTO snapshots (workspace_id, guid, blob, size, created_at, updated_at)
         VALUES ($1, $2, $3, $4, now(), now())",
      )
      .bind(&ws_id)
      .bind(guid)
      .bind(&bin)
      .bind(bin.len() as i64)
      .execute(db.pool())
      .await
      .unwrap();
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(2));
    let service = BlobService::new(
      db.clone(),
      storage,
      Arc::new(FixedQuotaGate {
        blob_limit: 1 << 20,
        storage_quota: 1 << 30,
        seat_limit: 10,
      }),
    )
    .with_decode_semaphore(Arc::clone(&sem));

    service
      .put_blob(&ws_id, "blob-a", "image/png", b"png-a".to_vec())
      .await
      .unwrap();
    service
      .put_blob(&ws_id, "blob-b", "image/png", b"png-b".to_vec())
      .await
      .unwrap();

    // 1. Exhaust all permits on a cold cache: manifest must fail fast with Unavailable
    // and roll back its transaction immediately, releasing the DB pool connection.
    let busy_guard = sem.clone().acquire_many_owned(2).await.unwrap();
    let err = service
      .get_readable_blob_manifest(&ws_id, &owner_id, None, 10)
      .await
      .expect_err("cold manifest must fail fast when decode permits are exhausted");
    assert!(matches!(err, DomainError::Unavailable(_)), "got: {err:?}");
    assert_eq!(sem.available_permits(), 0);

    let one: i32 = sqlx::query_scalar("SELECT 1").fetch_one(db.pool()).await.unwrap();
    assert_eq!(one, 1, "DB connection must be returned promptly after rollback");

    // 2. Release permits and verify cursor pagination (limit = 1) returns all entries.
    drop(busy_guard);
    let page1 = service
      .get_readable_blob_manifest(&ws_id, &owner_id, None, 1)
      .await
      .expect("page 1 must succeed once permits are free");
    assert_eq!(page1.entries.len(), 1);
    assert_eq!(page1.entries[0].key, "blob-a");
    let cursor = page1.next_cursor.expect("page 1 must return next_cursor");

    let page2 = service
      .get_readable_blob_manifest(&ws_id, &owner_id, Some(&cursor), 1)
      .await
      .expect("page 2 must succeed");
    assert_eq!(page2.entries.len(), 1);
    assert_eq!(page2.entries[0].key, "blob-b");
    assert!(page2.next_cursor.is_none());

    // 3. Exhaust permits again: warm cache hits must succeed without needing any decode permit.
    let busy_guard_again = sem.clone().acquire_many_owned(2).await.unwrap();
    let warm = service
      .get_readable_blob_manifest(&ws_id, &owner_id, None, 10)
      .await
      .expect("warm cache manifest must succeed even when decode permits are exhausted");
    assert_eq!(
      warm.entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
      vec!["blob-a", "blob-b"]
    );
    drop(busy_guard_again);
  });
}

#[test]
fn concurrent_instance_blob_and_comment_attachment_share_storage_lock() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;

    // Two distinct owners and workspaces sharing a single Instance storage pool of 15 bytes.
    let owner_a = "u-inst-storage-a";
    let owner_b = "u-inst-storage-b";
    let ws_a = uuid::Uuid::new_v4().to_string();
    let ws_b = uuid::Uuid::new_v4().to_string();
    let doc_b = "doc-comment-b";
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      for (uid, email) in [(owner_a, "inst-a@example.com"), (owner_b, "inst-b@example.com")] {
        sqlx::query(
          "INSERT INTO users (id, name, email, registered, disabled, created_at) VALUES ($1, $1, $2, true, false, now())",
        )
        .bind(uid)
        .bind(email)
        .execute(conn.as_conn())
        .await
        .unwrap();
      }
      for (ws, owner) in [(&ws_a, owner_a), (&ws_b, owner_b)] {
        sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
          .bind(ws)
          .execute(conn.as_conn())
          .await
          .unwrap();
        sqlx::query(
          "INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source) VALUES ($1, $2, $3, 'owner', 'active', 'legacy')",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(ws)
        .bind(owner)
        .execute(conn.as_conn())
        .await
        .unwrap();
      }
      sqlx::query(
        "INSERT INTO snapshots (workspace_id, guid, blob, created_at, updated_at) VALUES ($1, $2, $3, now(), now())",
      )
      .bind(&ws_b)
      .bind(doc_b)
      .bind(&[0u8; 4][..])
      .execute(conn.as_conn())
      .await
      .unwrap();
    }

    let quota: Arc<dyn QuotaGate> = Arc::new(FixedQuotaGate {
      blob_limit: 10,
      storage_quota: 15,
      seat_limit: 10,
    });
    let blob_svc = Arc::new(BlobService::new(
      fx.db.clone(),
      fx.storage.clone(),
      Arc::clone(&quota),
    ));
    let noop_events = Arc::new(server_domain::events::NoopEventPublisher::default());
    let doc_sharing = server_domain::doc_sharing::DocSharingService::new(
      fx.db.clone(),
      Arc::clone(&quota),
      Arc::clone(&noop_events) as Arc<dyn server_domain::events::InvalidationPublisher>,
      Arc::clone(&noop_events) as Arc<dyn server_domain::events::EventBusPublisher>,
    );
    let comment_svc = Arc::new(server_domain::comments::CommentService::new(
      fx.db.clone(),
      Arc::clone(&quota),
      doc_sharing,
      noop_events,
    ));

    // Remaining instance pool is 15 bytes; two concurrent 10-byte reservations
    // (blob in ws_a vs comment attachment in ws_b) must serialize under the
    // instance storage advisory lock so exactly 1 succeeds and 1 fails with
    // `storage_quota`.
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let b1 = Arc::clone(&barrier);
    let blob_svc_c = Arc::clone(&blob_svc);
    let ws_a_c = ws_a.clone();
    let blob_task = tokio::spawn(async move {
      b1.wait().await;
      blob_svc_c
        .put_blob(&ws_a_c, "inst-blob-1", "application/octet-stream", vec![1u8; 10])
        .await
        .map(|_| ())
    });

    let b2 = Arc::clone(&barrier);
    let comment_svc_c = Arc::clone(&comment_svc);
    let ws_b_c = ws_b.clone();
    let comment_task = tokio::spawn(async move {
      b2.wait().await;
      comment_svc_c
        .reserve_comment_attachment(server_domain::comments::ReserveCommentAttachmentInput {
          actor_user_id: owner_b,
          workspace_id: &ws_b_c,
          raw_doc_id: doc_b,
          key: "inst-comment-1",
          filename: "att.bin",
          mime: "application/octet-stream",
          size: 10,
        })
        .await
        .map(|_| ())
    });

    let (blob_res, comment_res) = tokio::join!(blob_task, comment_task);
    let blob_res = blob_res.expect("blob task join");
    let comment_res = comment_res.expect("comment task join");
    let ok_count = usize::from(blob_res.is_ok()) + usize::from(comment_res.is_ok());
    assert_eq!(
      ok_count, 1,
      "exactly 1 of concurrent blob + comment attachment under 15B instance pool must succeed (blob={blob_res:?}, comment={comment_res:?})"
    );
    let failed = blob_res.err().or_else(|| comment_res.err()).unwrap();
    assert!(
      matches!(failed, DomainError::QuotaExceeded { kind: "storage_quota", .. }),
      "loser must fail with storage_quota, got: {failed:?}"
    );
  });
}

#[test]
fn instance_blob_reservation_stage_rejects_before_object_write_and_completion_blocks_expiry_oversell() {
  let lease = leased_0275_database();
  runtime().block_on(async {
    let fx = Fixture::new(lease.url()).await;
    let owner_a = "u-inst-r3-a";
    let owner_b = "u-inst-r3-b";
    let ws_a = uuid::Uuid::new_v4().to_string();
    let ws_b = uuid::Uuid::new_v4().to_string();
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      for (uid, email) in [(owner_a, "r3-a@example.com"), (owner_b, "r3-b@example.com")] {
        sqlx::query(
          "INSERT INTO users (id, name, email, registered, disabled, created_at) VALUES ($1, $1, $2, true, false, now())",
        )
        .bind(uid)
        .bind(email)
        .execute(conn.as_conn())
        .await
        .unwrap();
      }
      for (ws, owner) in [(&ws_a, owner_a), (&ws_b, owner_b)] {
        sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
          .bind(ws)
          .execute(conn.as_conn())
          .await
          .unwrap();
        sqlx::query(
          "INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source) VALUES ($1, $2, $3, 'owner', 'active', 'legacy')",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(ws)
        .bind(owner)
        .execute(conn.as_conn())
        .await
        .unwrap();
      }
    }

    // 1. Reservation-stage rejection: two concurrent 10B put_blob uploads across
    //    two owners under a 15B instance pool -> loser fails BEFORE writing to
    //    object storage, so actual stored object count across both workspaces == 1.
    let quota: Arc<dyn QuotaGate> = Arc::new(FixedQuotaGate {
      blob_limit: 10,
      storage_quota: 15,
      seat_limit: 10,
    });
    let svc = Arc::new(BlobService::new(
      fx.db.clone(),
      fx.storage.clone(),
      Arc::clone(&quota),
    ));
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let b1 = Arc::clone(&barrier);
    let s1 = Arc::clone(&svc);
    let wa1 = ws_a.clone();
    let t1 = tokio::spawn(async move {
      b1.wait().await;
      s1.put_blob(&wa1, "res-a", "application/octet-stream", vec![1u8; 10])
        .await
    });
    let b2 = Arc::clone(&barrier);
    let s2 = Arc::clone(&svc);
    let wb2 = ws_b.clone();
    let t2 = tokio::spawn(async move {
      b2.wait().await;
      s2.put_blob(&wb2, "res-b", "application/octet-stream", vec![2u8; 10])
        .await
    });
    let (r1, r2) = tokio::join!(t1, t2);
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    assert_eq!(
      usize::from(r1.is_ok()) + usize::from(r2.is_ok()),
      1,
      "exactly 1 concurrent upload must succeed (r1={r1:?}, r2={r2:?})"
    );
    let err = r1.err().or_else(|| r2.err()).unwrap();
    assert!(
      matches!(err, DomainError::QuotaExceeded { kind: "storage_quota", .. }),
      "loser must fail at reservation stage with storage_quota, got {err:?}"
    );
    let stored_objects =
      usize::from(fx.has_object(&ws_a, "res-a").await) + usize::from(fx.has_object(&ws_b, "res-b").await);
    assert_eq!(
      stored_objects, 1,
      "loser rejected at reservation stage must not write object bytes to storage"
    );

    // Clean up part 1 rows for part 2.
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      sqlx::query("DELETE FROM blobs").execute(conn.as_conn()).await.unwrap();
    }

    // 2. Near-expiry completion vs competing owner reservation race:
    //    Owner A reserves 10B, pauses in storage.put_object while its reservation
    //    expires and Owner B reserves + completes 10B; when Owner A enters
    //    complete_reservation, instance lock + refreshed clock_timestamp() must
    //    prevent overselling past the 15B pool.
    struct GatedPutStorage {
      inner: LocalFsBlobStorage,
      entered: Arc<tokio::sync::Notify>,
      release: Arc<tokio::sync::Notify>,
      gate_key: String,
    }
    #[async_trait::async_trait]
    impl BlobStorageBackend for GatedPutStorage {
      async fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<ObjectMetadata, StorageError> {
        let meta = self.inner.put(key, body, content_type).await?;
        if key.contains(&self.gate_key) {
          self.entered.notify_one();
          self.release.notified().await;
        }
        Ok(meta)
      }
      async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, ObjectMetadata)>, StorageError> {
        self.inner.get(key).await
      }
      async fn head(&self, key: &str) -> Result<Option<ObjectMetadata>, StorageError> {
        self.inner.head(key).await
      }
      async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.inner.delete(key).await
      }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gated_dir = std::env::temp_dir().join(format!("blob-r3-gated-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&gated_dir).unwrap();
    let gated_storage = Arc::new(GatedPutStorage {
      inner: LocalFsBlobStorage::new(gated_dir.to_str().unwrap(), "blobs").unwrap(),
      entered: Arc::clone(&entered),
      release: Arc::clone(&release),
      gate_key: "near-exp-a".to_owned(),
    });
    let gated_svc = Arc::new(BlobService::new(
      fx.db.clone(),
      gated_storage,
      Arc::clone(&quota),
    ));

    let s_a = Arc::clone(&gated_svc);
    let wa_c = ws_a.clone();
    let a_handle = tokio::spawn(async move {
      s_a.put_blob(&wa_c, "near-exp-a", "application/octet-stream", vec![1u8; 10])
        .await
    });
    entered.notified().await;

    // Cross reservation_expires_at for Owner A, then Owner B uploads 10B.
    {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveWrite).await.unwrap();
      sqlx::query(
        "UPDATE blobs SET reservation_expires_at = clock_timestamp() - interval '1 second' WHERE workspace_id = $1 AND key = 'near-exp-a'",
      )
      .bind(&ws_a)
      .execute(conn.as_conn())
      .await
      .unwrap();
    }
    gated_svc
      .put_blob(&ws_b, "winner-b", "application/octet-stream", vec![2u8; 10])
      .await
      .expect("owner B upload must succeed after owner A reservation expired");

    release.notify_one();
    let a_res = a_handle.await.unwrap();
    assert!(
      a_res.is_err(),
      "expired owner A completion must fail instead of overselling: {a_res:?}"
    );
    let total_completed: i64 = {
      let mut conn = fx.db.acquire_tiered(WorkloadTier::InteractiveRead).await.unwrap();
      sqlx::query_scalar("SELECT COALESCE(SUM(size)::bigint, 0) FROM blobs WHERE status = 'completed' AND deleted_at IS NULL")
        .fetch_one(conn.as_conn())
        .await
        .unwrap()
    };
    assert_eq!(
      total_completed, 10,
      "instance completed storage must stay at 10B (<= 15B pool), never oversell to 20B"
    );
    let _ = std::fs::remove_dir_all(&gated_dir);
  });
}
