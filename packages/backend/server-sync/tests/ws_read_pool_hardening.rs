//! Real PostgreSQL 16 concurrency regression tests for WS read-path lock
//! removal, root-doc alias single-flight/invalidation/latching, and dedicated
//! AuthSession admission isolation.

use std::{sync::Arc, time::Duration};

use http::{HeaderMap, HeaderValue};
use postgres::{Client, NoTls};
use server_db::{
  DbConfig, ServerDb, WorkloadTier, phase_a_compat::sessions::PhaseASessionRepository, with_query_scope,
};
use server_domain::{
  app_config::{AppConfigService, RuntimeAppConfigBaseline},
  auth::{AuthConfig, AuthService},
  events::NoopEventPublisher,
};
use server_spi::{CommunityQuotaGate, CommunitySessionPolicyHook};
use server_sync::{
  auth::{PgCookieSessionAuthenticator, SyncSessionAuthenticator},
  protocol::{PushDocIntent, SpaceType},
  storage::SyncStorage,
};
use test_db_harness::pg::PgCluster;
use tokio::sync::Barrier;
use uuid::Uuid;

fn runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(4)
    .enable_all()
    .build()
    .expect("build tokio runtime")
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

async fn connect_ready_db(db_url: String) -> ServerDb {
  let db = ServerDb::connect(DbConfig::new(db_url))
    .await
    .expect("connect ServerDb");
  db.ensure_schema_ready().await.expect("ensure_schema_ready");
  db
}

/// Builds a deterministic root doc (`client_id = 1`) with initial aliases so
/// incremental updates on the same `Doc` always merge deterministically.
fn new_root_doc_with_aliases(pairs: &[(&str, &str)]) -> (y_octo::Doc, Vec<u8>) {
  let root = y_octo::DocOptions::new().with_client_id(1).build();
  let mut meta = root.get_or_create_map("meta").expect("meta map");
  let mut pages = root.create_array().expect("pages array");
  let mut spaces = root.get_or_create_map("spaces").expect("spaces map");
  for &(logical_id, physical_guid) in pairs {
    let mut page = root.create_map().expect("page map");
    page
      .insert("id".to_owned(), y_octo::Any::String(logical_id.to_owned()))
      .expect("insert page id");
    pages.push(page).expect("push page");
    let subdoc = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid(physical_guid.to_owned()));
    spaces.insert(logical_id.to_owned(), subdoc).expect("insert subdoc");
  }
  meta.insert("pages".to_owned(), pages).expect("insert pages");
  let encoded = root.encode_update_v1().expect("encode root doc");
  (root, encoded)
}

fn append_root_doc_alias(root: &y_octo::Doc, logical_id: &str, physical_guid: &str) -> Vec<u8> {
  let sv = root.get_state_vector();
  let Some(y_octo::Value::Array(mut pages)) = root.get_map("meta").expect("meta map").get("pages") else {
    panic!("expected meta.pages array");
  };
  let mut page = root.create_map().expect("page map");
  page
    .insert("id".to_owned(), y_octo::Any::String(logical_id.to_owned()))
    .expect("insert page id");
  pages.push(page).expect("push page");
  let subdoc = y_octo::Doc::with_options(y_octo::DocOptions::new().with_guid(physical_guid.to_owned()));
  root
    .get_or_create_map("spaces")
    .expect("spaces map")
    .insert(logical_id.to_owned(), subdoc)
    .expect("insert subdoc");
  root.encode_state_as_update_v1(&sv).expect("encode incremental delta")
}

async fn seed_owner_and_workspace(db: &ServerDb) -> (String, String) {
  let owner_id = Uuid::new_v4().to_string();
  let workspace_id = Uuid::new_v4().to_string();

  sqlx::query("INSERT INTO users(id, name, email, registered, disabled) VALUES ($1, 'Owner', $2, true, false)")
    .bind(&owner_id)
    .bind(format!("owner-{}@affine.test", &owner_id[..8]))
    .execute(db.pool())
    .await
    .expect("insert owner user");

  sqlx::query("INSERT INTO workspaces(id, name) VALUES ($1, 'Hardening Test Workspace')")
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
  .expect("insert owner membership");

  (owner_id, workspace_id)
}

#[test]
fn load_doc_diff_is_lock_free_while_doc_update_lock_is_held() {
  let guard = empty_test_database("p4d_load_lockfree");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let db = connect_ready_db(db_url).await;
    let (owner_id, workspace_id) = seed_owner_and_workspace(&db).await;
    let storage = SyncStorage::with_quota_gate(db.clone(), Arc::new(CommunityQuotaGate));

    let (_root_doc, root_bin) = new_root_doc_with_aliases(&[("page-1", "phys-1")]);
    sqlx::query(
      "INSERT INTO snapshots(workspace_id, guid, blob, created_by, updated_by, updated_at) \
       VALUES ($1, $1, $2, $3, $3, now())",
    )
    .bind(&workspace_id)
    .bind(&root_bin)
    .bind(&owner_id)
    .execute(db.pool())
    .await
    .expect("seed root snapshot");

    // Hold the exclusive `workspace-doc-update:<ws>/<ws>` advisory lock in an
    // active transaction, simulating an in-flight writer on the root doc.
    let mut writer_tx = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .expect("begin writer tx");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(format!("workspace-doc-update:{workspace_id}/{workspace_id}"))
      .execute(&mut **writer_tx.tx_mut())
      .await
      .expect("acquire exclusive workspace-doc-update lock");

    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
      let s = storage.clone();
      let ws = workspace_id.clone();
      let b = Arc::clone(&barrier);
      handles.push(tokio::spawn(async move {
        b.wait().await;
        tokio::time::timeout(
          Duration::from_secs(5),
          s.load_doc_diff(SpaceType::Workspace, &ws, &ws, None),
        )
        .await
      }));
    }

    for handle in handles {
      let diff = handle
        .await
        .expect("join reader task")
        .expect("lock-free load_doc_diff must not block behind workspace-doc-update lock")
        .expect("load_doc_diff ok")
        .expect("root snapshot exists");
      assert!(!diff.missing.is_empty());
    }

    writer_tx.rollback().await.expect("rollback writer tx");
    db.pool().close().await;
  });
}

#[test]
fn doc_alias_cache_single_flight_invalidation_and_lifecycle_latch() {
  let guard = empty_test_database("p4d_alias_cache");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let db = connect_ready_db(db_url).await;
    let (owner_id, workspace_id) = seed_owner_and_workspace(&db).await;

    // Ensure lifecycle is NOT active so the legacy alias path runs.
    sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE kind = 'workspace_doc_lifecycle_activation'")
      .execute(db.pool())
      .await
      .expect("clear lifecycle checkpoint");

    let (root_doc, root_v1) = new_root_doc_with_aliases(&[("page-a", "phys-a-1")]);
    sqlx::query(
      "INSERT INTO snapshots(workspace_id, guid, blob, created_by, updated_by, updated_at) \
       VALUES ($1, $1, $2, $3, $3, now())",
    )
    .bind(&workspace_id)
    .bind(&root_v1)
    .bind(&owner_id)
    .execute(db.pool())
    .await
    .expect("seed legacy root snapshot");

    let storage = SyncStorage::with_quota_gate(db.clone(), Arc::new(CommunityQuotaGate));
    let doc_sharing = storage.doc_sharing().clone();

    // 1. N=12 concurrent resolve_storage_doc_id calls coalesce into 1 DB load.
    let barrier = Arc::new(Barrier::new(12));
    let mut handles = Vec::with_capacity(12);
    for _ in 0..12 {
      let ds = doc_sharing.clone();
      let ws = workspace_id.clone();
      let b = Arc::clone(&barrier);
      handles.push(tokio::spawn(async move {
        b.wait().await;
        ds.resolve_storage_doc_id(&ws, "page-a").await
      }));
    }
    for handle in handles {
      let resolved = handle.await.expect("join").expect("resolve");
      assert_eq!(resolved, "phys-a-1");
    }
    assert_eq!(
      doc_sharing.root_doc_alias_load_count(),
      1,
      "12 concurrent alias resolutions must coalesce into 1 root-doc load"
    );

    // 2. Updating root doc `(ws, ws)` via `push_doc_update` immediately
    //    invalidates the cached aliases for that workspace.
    let root_delta = append_root_doc_alias(&root_doc, "page-b", "phys-b-2");
    storage
      .push_doc_update(
        SpaceType::Workspace,
        &workspace_id,
        &workspace_id,
        &root_delta,
        &owner_id,
        PushDocIntent::Update,
        None,
        None,
      )
      .await
      .expect("push root doc update");

    let resolved_b = doc_sharing
      .resolve_storage_doc_id(&workspace_id, "page-b")
      .await
      .expect("resolve updated alias");
    assert_eq!(resolved_b, "phys-b-2");
    assert_eq!(doc_sharing.root_doc_alias_load_count(), 2);

    // 3. Activating `workspace_doc_lifecycle_activation` (`scope = 'global'`)
    //    latches the process flag on first observation, after which resolution
    //    uses 0 SQL queries.
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints (kind, scope, status, updated_at) \
       VALUES ('workspace_doc_lifecycle_activation', 'global', 'active', now()) \
       ON CONFLICT (kind, scope) DO UPDATE SET status = 'active', updated_at = now()",
    )
    .execute(db.pool())
    .await
    .expect("activate workspace_doc_lifecycle_activation");
    storage.invalidate_doc_id_aliases(&workspace_id);

    let after_activate = doc_sharing
      .resolve_storage_doc_id(&workspace_id, "page-b")
      .await
      .expect("observe active lifecycle");
    assert_eq!(after_activate, "page-b");
    assert!(doc_sharing.is_doc_lifecycle_latched_active());
    let loads_after_latch = doc_sharing.root_doc_alias_load_count();

    let (results, counters) = with_query_scope(async {
      let mut out = Vec::with_capacity(10);
      for i in 0..10 {
        let id = format!("doc-{i}");
        let resolved = doc_sharing
          .resolve_storage_doc_id(&workspace_id, &id)
          .await
          .expect("latched fast-path resolve");
        out.push((id, resolved));
      }
      out
    })
    .await;

    for (expected, actual) in results {
      assert_eq!(actual, expected);
    }
    assert_eq!(counters.queries, 0, "latched lifecycle must execute 0 SQL queries");
    assert_eq!(
      counters.pool_acquires, 0,
      "latched lifecycle must acquire 0 PG pool connections"
    );
    assert_eq!(doc_sharing.root_doc_alias_load_count(), loads_after_latch);

    db.pool().close().await;
  });
}

#[test]
fn auth_session_tier_bypasses_saturated_interactive_read_semaphore() {
  let guard = empty_test_database("p4d_pool_auth");
  let db_url = guard.url.clone();
  runtime().block_on(async move {
    let mut cfg = DbConfig::new(db_url);
    cfg.max_connections = 6;
    cfg.tier_permits = [2, 2, 1, 1];

    let db = ServerDb::connect(cfg).await.expect("connect ServerDb");
    db.ensure_schema_ready().await.expect("ensure_schema_ready");

    // Seed a valid cookie session so we exercise the real production
    // `AuthService::resolve_cookie_principal` path as well as
    // `PgCookieSessionAuthenticator`.
    let user_id = Uuid::new_v4().to_string();
    let session_id = format!("sess_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO users(id, name, email, registered, disabled) VALUES ($1, 'AuthUser', $2, true, false)")
      .bind(&user_id)
      .bind(format!("auth-{}@affine.test", &user_id[..8]))
      .execute(db.pool())
      .await
      .expect("insert user");
    sqlx::query("INSERT INTO multiple_users_sessions(id) VALUES ($1)")
      .bind(&session_id)
      .execute(db.pool())
      .await
      .expect("insert multiple_users_sessions");
    sqlx::query("INSERT INTO user_sessions(id, session_id, user_id) VALUES ($1, $2, $3)")
      .bind(Uuid::new_v4().to_string())
      .bind(&session_id)
      .bind(&user_id)
      .execute(db.pool())
      .await
      .expect("insert user_sessions");

    // Saturate ALL `InteractiveRead` permits so another `InteractiveRead` must
    // queue behind the tier semaphore.
    let read_1 = db.acquire_tiered(WorkloadTier::InteractiveRead).await.expect("read_1");
    let read_2 = db.acquire_tiered(WorkloadTier::InteractiveRead).await.expect("read_2");

    let db_waiter = db.clone();
    let queued_read = tokio::spawn(async move { db_waiter.acquire_tiered(WorkloadTier::InteractiveRead).await });
    for _ in 0..8 {
      tokio::task::yield_now().await;
    }
    assert!(
      !queued_read.is_finished(),
      "InteractiveRead waiter must stay queued while InteractiveRead permits are saturated"
    );

    // Production `AppConfigService::get_client_version_control` (WS handshake
    // step 1) and `AuthService::resolve_cookie_principal(..., false)` with
    // `AppConfigService` attached both use `WorkloadTier::AuthSession` and
    // complete without waiting on `InteractiveRead`.
    let app_config = AppConfigService::new(
      db.clone(),
      RuntimeAppConfigBaseline::default(),
      Arc::new(NoopEventPublisher::default()),
    );
    let (_vc_enabled, _vc_required) =
      tokio::time::timeout(Duration::from_secs(5), app_config.get_client_version_control())
        .await
        .expect("AppConfigService::get_client_version_control must not block on saturated InteractiveRead")
        .expect("get_client_version_control ok");

    let auth = AuthService::new(
      db.clone(),
      Arc::new(PhaseASessionRepository),
      Arc::new(CommunitySessionPolicyHook),
      AuthConfig {
        private_key: "test-private-key-p4d".to_owned(),
        ..AuthConfig::default()
      },
    )
    .with_app_config(app_config);
    let principal = tokio::time::timeout(
      Duration::from_secs(5),
      auth.resolve_cookie_principal(&session_id, Some(&user_id), None, false),
    )
    .await
    .expect("AuthService::resolve_cookie_principal must not block on saturated InteractiveRead")
    .expect("resolve_cookie_principal ok")
    .expect("cookie principal exists");
    assert_eq!(principal.user.id, user_id);

    // `PgCookieSessionAuthenticator` also uses `WorkloadTier::AuthSession`.
    let authenticator = PgCookieSessionAuthenticator::new(db.clone());
    let mut headers = HeaderMap::new();
    headers.insert(
      http::header::COOKIE,
      HeaderValue::from_str(&format!("affine_session={session_id}")).expect("cookie header"),
    );
    let authed = tokio::time::timeout(Duration::from_secs(5), authenticator.authenticate(&headers))
      .await
      .expect("PgCookieSessionAuthenticator must not block on saturated InteractiveRead")
      .expect("cookie auth ok");
    assert_eq!(authed.id, user_id);

    // The queued InteractiveRead is still blocked until a read permit drops.
    assert!(!queued_read.is_finished());
    drop(read_1);
    let read_3 = tokio::time::timeout(Duration::from_secs(5), queued_read)
      .await
      .expect("queued read wakes after permit drop")
      .expect("join queued read")
      .expect("acquire queued read");
    drop((read_2, read_3));

    db.pool().close().await;
  });
}
