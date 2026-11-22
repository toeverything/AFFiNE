//! Administrator grants, revokes, bans and deletes append one redacted
//! `admin_audit_logs` row in the transaction of the write when they change
//! state, and administrator set changes publish user profile events.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use http::{Request, header};
use serde_json::{Value, json};
use server_db::{DbConfig, ServerDb};
use server_domain::users::ADMIN_FEATURE_NAME;
use server_http::{AppServices, AppState, RuntimeConfig, build_router};
use server_spi::CommunityExtension;
use server_types::ServerRole;
use tower::ServiceExt as _;

fn with_migrated_db<F, Fut>(f: F)
where
  F: FnOnce(String) -> Fut,
  Fut: std::future::Future<Output = ()>,
{
  let cluster = test_db_harness::pg::PgCluster::from_env_or_docker().expect("test postgres cluster");
  let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let migrations = test_db_harness::migrations::MigrationSet::load(&migrations_dir).expect("load prisma migrations");
  let template = cluster.ensure_template(&migrations).expect("ensure migrated template");
  let lease = cluster
    .lease(&template, test_db_harness::pg::DEFAULT_LEASE_TTL)
    .expect("lease test database");
  let db_url = lease.url().to_owned();
  tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("build tokio runtime")
    .block_on(f(db_url));
}

#[derive(Default)]
struct RecordingEventBus {
  events: Mutex<Vec<(String, Value)>>,
}

#[async_trait::async_trait]
impl server_domain::events::EventBusPublisher for RecordingEventBus {
  async fn publish_event(
    &self,
    event_type: &str,
    payload: Value,
    request_id: Option<&str>,
  ) -> Result<server_domain::events::EventBusEnvelopeV1, server_types::DomainError> {
    self
      .events
      .lock()
      .unwrap()
      .push((event_type.to_owned(), payload.clone()));
    Ok(server_domain::events::EventBusEnvelopeV1 {
      v: 1,
      id: "test-event".to_owned(),
      event: event_type.to_owned(),
      origin_id: "test-origin".to_owned(),
      origin_channel: "test".to_owned(),
      request_id: request_id.map(str::to_owned),
      payload,
    })
  }
}

struct Fixture {
  db: ServerDb,
  app: axum::Router,
  events: Arc<RecordingEventBus>,
}

async fn fixture(db_url: &str) -> Fixture {
  let db = ServerDb::connect(DbConfig {
    database_url: db_url.to_owned(),
    channel: "canary".into(),
    role: ServerRole::Allinone,
    selfhosted: true,
    max_connections: 4,
    statement_timeout_ms: 5_000,
    tier_permits: [4, 2, 2, 1],
  })
  .await
  .expect("connect test db");
  sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
    .execute(db.pool())
    .await
    .expect("reset schema");
  db.ensure_schema_ready().await.expect("ensure schema ready");
  let events = Arc::new(RecordingEventBus::default());
  let extension: Arc<dyn server_spi::ServerExtension> = Arc::new(CommunityExtension::new());
  let cfg = RuntimeConfig {
    role: ServerRole::Allinone,
    external_url: "http://localhost:3010".into(),
    ..RuntimeConfig::default()
  };
  let base = AppState::new(db.clone(), None, cfg.clone(), Arc::clone(&extension));
  let state = AppState::with_services(
    db.clone(),
    None,
    cfg,
    Arc::clone(&extension),
    AppServices {
      auth: base.auth.clone(),
      users: base.users.clone(),
      workspaces: base.workspaces.clone(),
      doc_sharing: base.doc_sharing.clone(),
      histories: base.histories.clone(),
      comments: base.comments.clone(),
      notifications: base.notifications.clone(),
      licenses: base.licenses.clone(),
      app_config: base.app_config.clone(),
      blobs: server_blob::BlobService::new(db.clone(), Arc::clone(&base.avatars), extension.quota_gate()),
      search: Arc::clone(&base.search),
      avatars: Arc::clone(&base.avatars),
      comment_attachments: Arc::clone(&base.comment_attachments),
      copilot_storage: Arc::clone(&base.boot_copilot_storage),
      invalidation: Arc::clone(&base.invalidation),
      event_bus: events.clone(),
    },
  );
  Fixture {
    db,
    app: build_router(state),
    events,
  }
}

async fn seed_user(db: &ServerDb, email: &str, is_admin: bool) -> (String, String) {
  let user_id = uuid::Uuid::new_v4().to_string();
  let session_id = uuid::Uuid::new_v4().to_string();
  sqlx::query("INSERT INTO users (id, name, email, registered, disabled) VALUES ($1, $1, $2, true, false)")
    .bind(&user_id)
    .bind(email)
    .execute(db.pool())
    .await
    .unwrap();
  if is_admin {
    sqlx::query("INSERT INTO user_features (user_id, name, type, reason, activated) VALUES ($1, $2, 0, 'test', true)")
      .bind(&user_id)
      .bind(ADMIN_FEATURE_NAME)
      .execute(db.pool())
      .await
      .unwrap();
  }
  sqlx::query("INSERT INTO multiple_users_sessions (id) VALUES ($1)")
    .bind(&session_id)
    .execute(db.pool())
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO user_sessions (id, session_id, user_id, expires_at) VALUES ($1, $2, $3, now() + interval '1 day')",
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&session_id)
  .bind(&user_id)
  .execute(db.pool())
  .await
  .unwrap();
  (
    user_id.clone(),
    format!("affine_session={session_id}; affine_user_id={user_id}"),
  )
}

async fn gql(app: &axum::Router, cookie: &str, query: &str, variables: Value) -> Value {
  let req = Request::builder()
    .method("POST")
    .uri("/graphql")
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::COOKIE, cookie)
    .body(Body::from(
      json!({ "query": query, "variables": variables }).to_string(),
    ))
    .unwrap();
  let resp = app.clone().oneshot(req).await.unwrap();
  let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
  serde_json::from_slice(&bytes).unwrap()
}

fn ok(resp: Value) -> Value {
  assert!(resp.get("errors").is_none(), "{resp}");
  resp["data"].clone()
}

async fn audit_rows(db: &ServerDb) -> Vec<(String, String, Option<String>, Value)> {
  sqlx::query_as("SELECT actor_user_id, action, target_id, detail FROM admin_audit_logs ORDER BY id")
    .fetch_all(db.pool())
    .await
    .unwrap()
}

#[test]
fn admin_set_writes_append_one_audit_row_only_when_they_change_state() {
  with_migrated_db(|db_url| async move {
    let Fixture { db, app, .. } = fixture(&db_url).await;
    let (admin, cookie) = seed_user(&db, "admin@affine.test", true).await;
    let (member, _) = seed_user(&db, "member@affine.test", false).await;
    let (other_admin, _) = seed_user(&db, "other-admin@affine.test", true).await;
    let (expired_admin, _) = seed_user(&db, "expired-admin@affine.test", true).await;
    let (banned, _) = seed_user(&db, "banned@affine.test", false).await;
    let (deleted, _) = seed_user(&db, "deleted@affine.test", false).await;
    sqlx::query("UPDATE user_features SET expired_at = now() - interval '1 day' WHERE user_id = $1")
      .bind(&expired_admin)
      .execute(db.pool())
      .await
      .unwrap();
    let features = |list: &str| format!("mutation($id: String!) {{ updateUserFeatures(id: $id, features: {list}) }}");
    for (query, target) in [
      (features("[]"), &member),
      (features("[Admin]"), &other_admin),
      (features("[]"), &expired_admin),
      (features("[Admin]"), &member),
      (features("[]"), &member),
      ("mutation($id: String!) { banUser(id: $id) { id } }".to_owned(), &banned),
      (
        "mutation($id: String!) { deleteUser(id: $id) { success } }".to_owned(),
        &deleted,
      ),
    ] {
      ok(gql(&app, &cookie, &query, json!({ "id": target })).await);
    }
    let rows = audit_rows(&db).await;
    let replacement = rows[2].3["replacementUserId"].as_str().unwrap().to_owned();
    assert_ne!(replacement, banned);
    assert_eq!(
      rows,
      vec![
        (
          admin.clone(),
          "user.admin.grant".to_owned(),
          Some(member.clone()),
          json!({})
        ),
        (
          admin.clone(),
          "user.admin.revoke".to_owned(),
          Some(member.clone()),
          json!({})
        ),
        (
          admin.clone(),
          "user.ban".to_owned(),
          Some(banned.clone()),
          json!({ "replacementUserId": replacement })
        ),
        (
          admin.clone(),
          "user.delete".to_owned(),
          Some(deleted.clone()),
          json!({})
        ),
      ]
    );
  });
}

#[test]
fn admin_audit_row_commits_and_rolls_back_with_its_business_write() {
  with_migrated_db(|db_url| async move {
    let Fixture { db, app, .. } = fixture(&db_url).await;
    let (_, cookie) = seed_user(&db, "admin@affine.test", true).await;
    let (member, _) = seed_user(&db, "member@affine.test", false).await;
    sqlx::raw_sql(
      "CREATE FUNCTION reject_admin_audit() RETURNS trigger LANGUAGE plpgsql AS $$
       BEGIN RAISE EXCEPTION 'audit store rejected'; END $$;
       CREATE TRIGGER reject_admin_audit BEFORE INSERT ON admin_audit_logs
         FOR EACH ROW EXECUTE FUNCTION reject_admin_audit();",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let grant = gql(
      &app,
      &cookie,
      "mutation($id: String!) { updateUserFeatures(id: $id, features: [Admin]) }",
      json!({ "id": member }),
    )
    .await;
    assert!(grant.get("errors").is_some(), "{grant}");
    let features: i64 = sqlx::query_scalar("SELECT count(*) FROM user_features WHERE user_id = $1")
      .bind(&member)
      .fetch_one(db.pool())
      .await
      .unwrap();
    assert_eq!(features, 0, "a failed audit write must roll back the grant");
  });
}

#[test]
fn admin_feature_and_enable_mutations_publish_user_profile_events() {
  with_migrated_db(|db_url| async move {
    let Fixture { db, app, events } = fixture(&db_url).await;
    let (_, cookie) = seed_user(&db, "admin@affine.test", true).await;
    let (member, _) = seed_user(&db, "member@affine.test", false).await;
    for query in [
      "mutation($id: String!) { updateUserFeatures(id: $id, features: [Admin]) }",
      "mutation($id: String!) { updateUserFeatures(id: $id, features: []) }",
      "mutation($id: String!) { enableUser(id: $id) { id } }",
    ] {
      events.events.lock().unwrap().clear();
      ok(gql(&app, &cookie, query, json!({ "id": member })).await);
      let room = format!("user:{member}:profile");
      let published = events.events.lock().unwrap().iter().any(|(event, payload)| {
        event == "realtime.topic.changed" && payload["topic"] == "user.profile.changed" && payload["room"] == room
      });
      assert!(published, "{query}");
    }
  });
}
