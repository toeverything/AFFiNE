//! Real PostgreSQL 16 concurrency regression tests for workspace and user row
//! locks.
//!
//! Covers:
//! 1. Concurrent `SyncStorage::push_doc_update` (creating a doc) and
//!    `WorkspaceService::transfer_workspace_ownership` (`users` -> `workspaces`
//!    lock order) must not trigger PostgreSQL `40P01` deadlocks.
//! 2. `FOR NO KEY UPDATE` on `workspaces` still serializes concurrent workspace
//!    writers and blocks `WorkspaceService::delete_workspace_with_cleanup`
//!    until commit.
//! 3. `FOR NO KEY UPDATE` on `users` and `workspaces` remains compatible with
//!    child-table foreign key `FOR KEY SHARE` locks during
//!    `INSERT INTO updates` (`updates.created_by -> users(id)`) and
//!    `INSERT INTO doc_grants` (`doc_grants.workspace_id -> workspaces(id)`).
//! 4. Concurrent `SyncStorage::push_doc_update` (both creating and updating a
//!    doc) and `UserService::delete_user` on a non-owner workspace member must
//!    serialize on `users(U)` without PostgreSQL `40P01` deadlocks.

use std::{
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
  time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use postgres::{Client, NoTls};
use server_db::{DbConfig, ServerDb, WorkloadTier};
use server_domain::{
  events::{InvalidationHintV1, InvalidationPublisher},
  users::UserService,
  workspaces::WorkspaceService,
};
use server_spi::{CommunityBillingSpi, QuotaGate};
use server_sync::{
  error::SyncError,
  protocol::{PushDocIntent, SpaceType},
  storage::SyncStorage,
};
use server_types::{AccessGrant, DomainError};
use sqlx::{Postgres, Transaction};
use test_db_harness::pg::PgCluster;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

struct NoopInvalidation;

#[async_trait::async_trait]
impl InvalidationPublisher for NoopInvalidation {
  async fn publish_invalidation(&self, _hint: &InvalidationHintV1) -> Result<(), DomainError> {
    Ok(())
  }
}

fn active_test_grant() -> AccessGrant {
  let mut grant = server_types::license::default_selfhost_access_grant();
  grant.limits.seat_limit = 10;
  grant.expires_at = None;
  grant
}

struct DefaultQuotaGate;

#[async_trait::async_trait]
impl QuotaGate for DefaultQuotaGate {
  async fn resolve_workspace_grant(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(active_test_grant())
  }

  async fn check_seat_admission(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _current_active_seats: i32,
    _adding_seats: i32,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(active_test_grant())
  }
}

/// Pauses `SyncStorage::push_doc_update(creating = true)` on the second
/// `resolve_workspace_grant` call, right after `lock_permission_facts_in` has
/// locked `workspaces(W)` and right before `INSERT INTO doc_grants` and
/// `INSERT INTO updates(..., created_by = U)`.
struct PauseAfterWorkspaceLockGate {
  calls: AtomicUsize,
  ws_locked_tx: Mutex<Option<oneshot::Sender<()>>>,
  release_rx: Mutex<Option<oneshot::Receiver<()>>>,
}

#[async_trait::async_trait]
impl QuotaGate for PauseAfterWorkspaceLockGate {
  async fn resolve_workspace_grant(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    let call_idx = self.calls.fetch_add(1, Ordering::SeqCst);
    if call_idx == 1 {
      if let Some(tx) = self.ws_locked_tx.lock().await.take() {
        let _ = tx.send(());
      }
      if let Some(rx) = self.release_rx.lock().await.take() {
        let _ = rx.await;
      }
    }
    Ok(active_test_grant())
  }

  async fn check_seat_admission(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _current_active_seats: i32,
    _adding_seats: i32,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(active_test_grant())
  }
}

struct EmptyDbGuard {
  admin_url: String,
  db_name: String,
  url: String,
}

impl EmptyDbGuard {
  fn create(cluster: &PgCluster, prefix: &str) -> Self {
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("test_{prefix}_{}", &suffix[..12]);
    let mut admin = Client::connect(cluster.admin_url(), NoTls).expect("connect test admin");
    admin
      .batch_execute(&format!("CREATE DATABASE \"{db_name}\""))
      .expect("create empty test database");
    let url = cluster.url_for(&db_name);
    Self {
      admin_url: cluster.admin_url().to_owned(),
      db_name,
      url,
    }
  }
}

impl Drop for EmptyDbGuard {
  fn drop(&mut self) {
    if let Ok(mut admin) = Client::connect(&self.admin_url, NoTls) {
      let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_name));
    }
  }
}

fn empty_test_database(prefix: &str) -> EmptyDbGuard {
  let cluster = PgCluster::from_env_or_docker().expect("test PG16 cluster");
  EmptyDbGuard::create(&cluster, prefix)
}

fn runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .unwrap()
}

fn make_valid_update() -> Vec<u8> {
  let doc = y_octo::Doc::default();
  let mut text = doc.get_or_create_text("content").expect("create text");
  text.insert(0, "deadlock-regression").expect("insert text");
  doc
    .encode_state_as_update_v1(&y_octo::StateVector::default())
    .expect("encode y-octo update")
}

async fn connect_ready_db(db_url: String) -> ServerDb {
  let db = ServerDb::connect(DbConfig::new(db_url))
    .await
    .expect("connect ServerDb");
  db.ensure_schema_ready().await.expect("ensure_schema_ready");
  db
}

async fn seed_owner_member_and_workspace(db: &ServerDb) -> (String, String, String) {
  let owner_id = Uuid::new_v4().to_string();
  let member_id = Uuid::new_v4().to_string();
  let workspace_id = Uuid::new_v4().to_string();

  sqlx::query("INSERT INTO users(id, name, email, registered, disabled) VALUES ($1, 'Owner', $2, true, false)")
    .bind(&owner_id)
    .bind(format!("owner-{}@affine.test", &owner_id[..8]))
    .execute(db.pool())
    .await
    .expect("insert owner user");

  sqlx::query("INSERT INTO users(id, name, email, registered, disabled) VALUES ($1, 'Member', $2, true, false)")
    .bind(&member_id)
    .bind(format!("member-{}@affine.test", &member_id[..8]))
    .execute(db.pool())
    .await
    .expect("insert member user");

  sqlx::query("INSERT INTO workspaces(id, name) VALUES ($1, 'Deadlock Test Workspace')")
    .bind(&workspace_id)
    .execute(db.pool())
    .await
    .expect("insert workspace");

  sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES ($1)")
    .bind(&workspace_id)
    .execute(db.pool())
    .await
    .expect("insert workspace_access_policies");

  sqlx::query(
    "INSERT INTO workspace_members(id, workspace_id, user_id, role, source, state) \
     VALUES ($1, $2, $3, 'owner', 'legacy', 'active')",
  )
  .bind(format!("perm_{}", Uuid::new_v4().simple()))
  .bind(&workspace_id)
  .bind(&owner_id)
  .execute(db.pool())
  .await
  .expect("insert owner workspace_members");

  sqlx::query(
    "INSERT INTO workspace_members(id, workspace_id, user_id, role, source, state) \
     VALUES ($1, $2, $3, 'member', 'legacy', 'active')",
  )
  .bind(format!("perm_{}", Uuid::new_v4().simple()))
  .bind(&workspace_id)
  .bind(&member_id)
  .execute(db.pool())
  .await
  .expect("insert member workspace_members");

  (owner_id, member_id, workspace_id)
}

async fn wait_for_lock_waiter_matching(db: &ServerDb, query_like_patterns: &[&str], label: &str) {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    let waiting: bool = sqlx::query_scalar(
      "SELECT EXISTS(\
         SELECT 1 FROM pg_stat_activity \
         WHERE datname = current_database() \
           AND pid <> pg_backend_pid() \
           AND wait_event_type = 'Lock' \
           AND query LIKE ANY($1)\
       )",
    )
    .bind(query_like_patterns)
    .fetch_one(db.pool())
    .await
    .expect("query pg_stat_activity");
    if waiting {
      return;
    }
    assert!(
      Instant::now() < deadline,
      "timed out waiting for backend to block on {label}"
    );
    tokio::task::yield_now().await;
  }
}

async fn wait_for_workspace_lock_waiter(db: &ServerDb) {
  wait_for_lock_waiter_matching(db, &["%FROM workspaces WHERE id = $1%"], "workspaces row lock").await;
}

#[test]
fn push_doc_update_creating_does_not_deadlock_with_user_then_workspace_lock() {
  let guard = empty_test_database("deadlock_cycle");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let db = connect_ready_db(db_url).await;
    let (owner_id, member_id, workspace_id) = seed_owner_member_and_workspace(&db).await;

    let (ws_locked_tx, ws_locked_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let sync_gate = Arc::new(PauseAfterWorkspaceLockGate {
      calls: AtomicUsize::new(0),
      ws_locked_tx: Mutex::new(Some(ws_locked_tx)),
      release_rx: Mutex::new(Some(release_rx)),
    });
    let sync_storage = Arc::new(SyncStorage::with_quota_gate(db.clone(), sync_gate));
    let workspace_service = Arc::new(WorkspaceService::new(
      db.clone(),
      Arc::new(DefaultQuotaGate),
      Arc::new(NoopInvalidation),
    ));

    let doc_id = Uuid::new_v4().to_string();
    let update = make_valid_update();

    let sync_storage_task = Arc::clone(&sync_storage);
    let ws_id_sync = workspace_id.clone();
    let user_id_sync = owner_id.clone();
    let doc_id_sync = doc_id.clone();
    let mut sync_handle = tokio::spawn(async move {
      sync_storage_task
        .push_doc_update(
          SpaceType::Workspace,
          &ws_id_sync,
          &doc_id_sync,
          &update,
          &user_id_sync,
          PushDocIntent::Create,
          None,
          None,
        )
        .await
    });

    // Wait until SyncStorage holds the workspaces row lock and pauses right
    // before INSERT INTO doc_grants / INSERT INTO updates(..., created_by = U).
    tokio::select! {
      res = ws_locked_rx => {
        res.expect("SyncStorage dropped before reaching post-workspace-lock gate");
      }
      early = &mut sync_handle => {
        panic!("push_doc_update exited before reaching post-workspace-lock gate: {early:?}");
      }
      _ = tokio::time::sleep(Duration::from_secs(10)) => {
        panic!("timed out waiting for SyncStorage to lock workspace");
      }
    }

    let ws_svc_task = Arc::clone(&workspace_service);
    let ws_id_transfer = workspace_id.clone();
    let owner_id_transfer = owner_id.clone();
    let member_id_transfer = member_id.clone();
    let transfer_handle = tokio::spawn(async move {
      ws_svc_task
        .transfer_workspace_ownership(&owner_id_transfer, &ws_id_transfer, &member_id_transfer)
        .await
    });

    // Confirm transfer_workspace_ownership has locked users(U) and is now waiting on workspaces(W).
    wait_for_workspace_lock_waiter(&db).await;

    // Release SyncStorage so it runs INSERT INTO updates(..., created_by = U).
    // With FOR UPDATE on users(U), PG aborts one transaction with 40P01.
    // With FOR NO KEY UPDATE, FOR KEY SHARE succeeds immediately and both commit.
    let _ = release_tx.send(());

    let (sync_res, transfer_res) = tokio::join!(sync_handle, transfer_handle);
    let sync_out = sync_res.expect("sync task join");
    let transfer_out = transfer_res.expect("transfer task join");
    assert!(
      sync_out.is_ok(),
      "push_doc_update(creating=true) must succeed without deadlock: {sync_out:?}"
    );
    assert!(
      transfer_out.is_ok(),
      "transfer_workspace_ownership must succeed without deadlock: {transfer_out:?}"
    );

    let update_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM updates WHERE workspace_id = $1 AND guid = $2")
      .bind(&workspace_id)
      .bind(&doc_id)
      .fetch_one(db.pool())
      .await
      .expect("count updates");
    assert_eq!(update_count, 1);
  });
}

#[test]
fn workspace_no_key_update_still_serializes_concurrent_writers_and_delete() {
  let guard = empty_test_database("deadlock_cycle");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let db = connect_ready_db(db_url).await;
    let (owner_id, _member_id, workspace_id) = seed_owner_member_and_workspace(&db).await;
    let workspace_service = Arc::new(WorkspaceService::new(
      db.clone(),
      Arc::new(DefaultQuotaGate),
      Arc::new(NoopInvalidation),
    ));

    // Hold FOR NO KEY UPDATE on workspaces(W).
    let mut tx1 = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("begin tx1");
    let locked: Option<String> = sqlx::query_scalar("SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE")
      .bind(&workspace_id)
      .fetch_optional(&mut **tx1.tx_mut())
      .await
      .expect("lock workspace FOR NO KEY UPDATE");
    assert_eq!(locked.as_deref(), Some(workspace_id.as_str()));

    // A second writer requesting FOR NO KEY UPDATE NOWAIT must fail with 55P03.
    let mut tx2 = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("begin tx2");
    let nowait_err =
      sqlx::query_scalar::<_, String>("SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE NOWAIT")
        .bind(&workspace_id)
        .fetch_optional(&mut **tx2.tx_mut())
        .await
        .expect_err("second FOR NO KEY UPDATE NOWAIT must fail while tx1 holds lock");
    let sqlstate = nowait_err
      .as_database_error()
      .and_then(|e| e.code())
      .map(|c| c.into_owned());
    assert_eq!(sqlstate.as_deref(), Some("55P03"));
    let _ = tx2.rollback().await;

    // A concurrent delete_workspace_with_cleanup must block until tx1 commits.
    let ws_svc_del = Arc::clone(&workspace_service);
    let user_id_del = owner_id.clone();
    let ws_id_del = workspace_id.clone();
    let delete_handle =
      tokio::spawn(async move { ws_svc_del.delete_workspace_with_cleanup(&user_id_del, &ws_id_del).await });

    wait_for_workspace_lock_waiter(&db).await;
    assert!(
      !delete_handle.is_finished(),
      "delete_workspace_with_cleanup must wait while FOR NO KEY UPDATE is held"
    );

    tx1.commit().await.expect("commit tx1");

    let _delete_res = delete_handle
      .await
      .expect("delete task join")
      .expect("delete_workspace_with_cleanup succeeds after tx1 commits");

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE id = $1")
      .bind(&workspace_id)
      .fetch_one(db.pool())
      .await
      .expect("count workspaces");
    assert_eq!(remaining, 0);
  });
}

#[test]
fn workspace_no_key_update_allows_child_foreign_key_insert_without_blocking() {
  let guard = empty_test_database("deadlock_cycle");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let db = connect_ready_db(db_url).await;
    let (owner_id, _member_id, workspace_id) = seed_owner_member_and_workspace(&db).await;

    let mut tx1 = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("begin tx1");
    let locked_user: Option<String> = sqlx::query_scalar("SELECT id FROM users WHERE id = $1 FOR NO KEY UPDATE")
      .bind(&owner_id)
      .fetch_optional(&mut **tx1.tx_mut())
      .await
      .expect("lock user FOR NO KEY UPDATE");
    assert_eq!(locked_user.as_deref(), Some(owner_id.as_str()));

    let locked_ws: Option<String> = sqlx::query_scalar("SELECT id FROM workspaces WHERE id = $1 FOR NO KEY UPDATE")
      .bind(&workspace_id)
      .fetch_optional(&mut **tx1.tx_mut())
      .await
      .expect("lock workspace FOR NO KEY UPDATE");
    assert_eq!(locked_ws.as_deref(), Some(workspace_id.as_str()));

    // While tx1 holds FOR NO KEY UPDATE on both users(U) and workspaces(W),
    // inserting into updates (updates.created_by -> users(id)) and doc_grants
    // (doc_grants.workspace_id -> workspaces(id)) takes FOR KEY SHARE on both
    // parent rows and must commit immediately without waiting for tx1.
    let doc_id = Uuid::new_v4().to_string();
    let update = make_valid_update();
    let mut tx2 = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("begin tx2");
    sqlx::query(
      "INSERT INTO doc_grants(workspace_id, doc_id, principal_type, principal_id, role, granted_by) \
       VALUES ($1, $2, 'user', $3, 'owner', $3)",
    )
    .bind(&workspace_id)
    .bind(&doc_id)
    .bind(&owner_id)
    .execute(&mut **tx2.tx_mut())
    .await
    .expect("doc_grants FK insert must not block on workspaces FOR NO KEY UPDATE");
    sqlx::query(
      "INSERT INTO updates(workspace_id, guid, blob, created_at, created_by) \
       VALUES ($1, $2, $3, clock_timestamp(), $4)",
    )
    .bind(&workspace_id)
    .bind(&doc_id)
    .bind(&update)
    .bind(&owner_id)
    .execute(&mut **tx2.tx_mut())
    .await
    .expect("updates FK insert must not block on users FOR NO KEY UPDATE");
    tx2.commit().await.expect("commit tx2 while tx1 is still open");

    tx1.commit().await.expect("commit tx1");
  });
}

#[test]
fn push_doc_update_and_delete_non_owner_member_do_not_deadlock() {
  let mut failures = Vec::new();
  for creating in [true, false] {
    let guard = empty_test_database("deadlock_delete_user");
    let db_url = guard.url.clone();
    let case_failure = runtime().block_on(async move {
      let db = connect_ready_db(db_url).await;
      let (owner_id, member_id, workspace_id) = seed_owner_member_and_workspace(&db).await;
      let doc_id = Uuid::new_v4().to_string();
      let update = make_valid_update();
      let user_service = Arc::new(UserService::new(db.clone()));

      let mut release_tx = None;
      let mut blocker_tx = None;

      let sync_storage = if creating {
        let (ws_locked_tx, ws_locked_rx) = oneshot::channel();
        let (rel_tx, rel_rx) = oneshot::channel();
        release_tx = Some((ws_locked_rx, rel_tx));
        let sync_gate = Arc::new(PauseAfterWorkspaceLockGate {
          calls: AtomicUsize::new(0),
          ws_locked_tx: Mutex::new(Some(ws_locked_tx)),
          release_rx: Mutex::new(Some(rel_rx)),
        });
        Arc::new(SyncStorage::with_quota_gate(db.clone(), sync_gate))
      } else {
        let storage = Arc::new(SyncStorage::with_quota_gate(db.clone(), Arc::new(DefaultQuotaGate)));
        storage
          .push_doc_update(
            SpaceType::Workspace,
            &workspace_id,
            &doc_id,
            &update,
            &owner_id,
            PushDocIntent::Create,
            None,
            None,
          )
          .await
          .expect("seed existing doc");
        sqlx::query(
          "INSERT INTO doc_blob_ref_projections(workspace_id, doc_id, parser_version, status) \
           VALUES ($1, $2, 1, 'pending')",
        )
        .bind(&workspace_id)
        .bind(&doc_id)
        .execute(db.pool())
        .await
        .expect("seed doc_blob_ref_projections");

        let mut tx = db
          .begin_tiered(WorkloadTier::InteractiveWrite)
          .await
          .expect("begin blocker tx");
        sqlx::query("SELECT 1 FROM doc_blob_ref_projections WHERE workspace_id = $1 AND doc_id = $2 FOR UPDATE")
          .bind(&workspace_id)
          .bind(&doc_id)
          .fetch_one(&mut **tx.tx_mut())
          .await
          .expect("lock doc_blob_ref_projections");
        blocker_tx = Some(tx);
        storage
      };

      let sync_storage_task = Arc::clone(&sync_storage);
      let ws_id_sync = workspace_id.clone();
      let member_id_sync = member_id.clone();
      let doc_id_sync = doc_id.clone();
      let intent = if creating {
        PushDocIntent::Create
      } else {
        PushDocIntent::Update
      };
      let mut sync_handle = tokio::spawn(async move {
        sync_storage_task
          .push_doc_update(
            SpaceType::Workspace,
            &ws_id_sync,
            &doc_id_sync,
            &update,
            &member_id_sync,
            intent,
            None,
            None,
          )
          .await
      });

      let rel_sender = if let Some((ws_locked_rx, rel_tx)) = release_tx {
        tokio::select! {
          res = ws_locked_rx => {
            res.expect("SyncStorage dropped before reaching post-workspace-lock gate");
          }
          early = &mut sync_handle => {
            panic!("push_doc_update(creating={creating}) exited early: {early:?}");
          }
          _ = tokio::time::sleep(Duration::from_secs(10)) => {
            panic!("timed out waiting for SyncStorage(creating={creating}) to hold workspace lock");
          }
        }
        Some(rel_tx)
      } else {
        wait_for_lock_waiter_matching(
          &db,
          &["%UPDATE doc_blob_ref_projections%"],
          "doc_blob_ref_projections row lock",
        )
        .await;
        None
      };

      let user_svc_task = Arc::clone(&user_service);
      let member_id_del = member_id.clone();
      let delete_handle = tokio::spawn(async move {
        user_svc_task
          .delete_user(None, &member_id_del, &DefaultQuotaGate, &CommunityBillingSpi)
          .await
      });

      // Before the fix, delete_user holds users(U) FOR UPDATE and blocks on
      // DELETE FROM users cascading to workspace_members / permission_generations.
      // After the fix, delete_user blocks on SELECT ... FROM users FOR UPDATE.
      wait_for_lock_waiter_matching(
        &db,
        &[
          "%FROM users WHERE id = $1 FOR UPDATE%",
          "%DELETE FROM users WHERE id = $1%",
        ],
        "delete_user user/cascade lock",
      )
      .await;

      if let Some(tx) = rel_sender {
        let _ = tx.send(());
      }
      if let Some(tx) = blocker_tx {
        tx.commit().await.expect("commit blocker tx");
      }

      let (sync_res, delete_res) = tokio::join!(sync_handle, delete_handle);
      let sync_out = sync_res.expect("sync task join");
      let delete_out = delete_res.expect("delete_user task join");
      if sync_out.is_err() || delete_out.is_err() {
        return Some(format!(
          "creating={creating}: sync={sync_out:?}, delete_user={delete_out:?}"
        ));
      }

      let remaining_user: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = $1")
        .bind(&member_id)
        .fetch_one(db.pool())
        .await
        .expect("count deleted member user");
      assert_eq!(remaining_user, 0);

      let expected_updates = if creating { 1 } else { 2 };
      let update_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM updates WHERE workspace_id = $1 AND guid = $2")
        .bind(&workspace_id)
        .bind(&doc_id)
        .fetch_one(db.pool())
        .await
        .expect("count updates");
      assert_eq!(update_count, expected_updates);
      None
    });
    if let Some(err) = case_failure {
      failures.push(err);
    }
  }
  assert!(
    failures.is_empty(),
    "concurrent push_doc_update and delete_user failed:\n{}",
    failures.join("\n")
  );
}

#[test]
fn push_doc_update_after_concurrent_delete_user_returns_access_denied() {
  for creating in [true, false] {
    let guard = empty_test_database("deadlock_delete_first");
    let db_url = guard.url.clone();
    runtime().block_on(async move {
      let db = connect_ready_db(db_url).await;
      let (owner_id, member_id, workspace_id) = seed_owner_member_and_workspace(&db).await;
      let doc_id = Uuid::new_v4().to_string();
      let update = make_valid_update();
      let sync_storage = Arc::new(SyncStorage::with_quota_gate(db.clone(), Arc::new(DefaultQuotaGate)));
      let user_service = Arc::new(UserService::new(db.clone()));

      if !creating {
        sync_storage
          .push_doc_update(
            SpaceType::Workspace,
            &workspace_id,
            &doc_id,
            &update,
            &owner_id,
            PushDocIntent::Create,
            None,
            None,
          )
          .await
          .expect("seed existing doc");
      }

      // Hold a row lock on user_snapshots so delete_user pauses after taking
      // users(U) FOR UPDATE and before committing.
      sqlx::query(
        "INSERT INTO user_snapshots(user_id, id, blob, created_at, updated_at) \
         VALUES ($1, 'hold-delete', $2, clock_timestamp(), clock_timestamp())",
      )
      .bind(&member_id)
      .bind(&update)
      .execute(db.pool())
      .await
      .expect("seed user_snapshots");

      let mut blocker_tx = db
        .begin_tiered(WorkloadTier::InteractiveWrite)
        .await
        .expect("begin blocker tx");
      sqlx::query("SELECT id FROM user_snapshots WHERE user_id = $1 AND id = 'hold-delete' FOR UPDATE")
        .bind(&member_id)
        .fetch_one(&mut **blocker_tx.tx_mut())
        .await
        .expect("lock user_snapshots");

      let user_svc_task = Arc::clone(&user_service);
      let member_id_del = member_id.clone();
      let delete_handle = tokio::spawn(async move {
        user_svc_task
          .delete_user(None, &member_id_del, &DefaultQuotaGate, &CommunityBillingSpi)
          .await
      });

      wait_for_lock_waiter_matching(
        &db,
        &["%DELETE FROM user_snapshots WHERE user_id = $1%"],
        "delete_user user_snapshots lock",
      )
      .await;

      let sync_storage_task = Arc::clone(&sync_storage);
      let ws_id_sync = workspace_id.clone();
      let member_id_sync = member_id.clone();
      let doc_id_sync = doc_id.clone();
      let intent = if creating {
        PushDocIntent::Create
      } else {
        PushDocIntent::Update
      };
      let sync_handle = tokio::spawn(async move {
        sync_storage_task
          .push_doc_update(
            SpaceType::Workspace,
            &ws_id_sync,
            &doc_id_sync,
            &update,
            &member_id_sync,
            intent,
            None,
            None,
          )
          .await
      });

      wait_for_lock_waiter_matching(
        &db,
        &["%FROM users WHERE id = $1 FOR KEY SHARE%"],
        "push_doc_update users FOR KEY SHARE lock",
      )
      .await;

      blocker_tx.commit().await.expect("commit blocker tx");

      let (delete_res, sync_res) = tokio::join!(delete_handle, sync_handle);
      let delete_out = delete_res.expect("delete_user task join");
      let sync_out = sync_res.expect("sync task join");
      assert!(
        delete_out.is_ok(),
        "delete_user(creating={creating}) must commit cleanly: {delete_out:?}"
      );
      assert!(
        matches!(sync_out, Err(SyncError::AccessDenied(_))),
        "push_doc_update(creating={creating}) after delete_user must return AccessDenied, got: {sync_out:?}"
      );
    });
  }
}
