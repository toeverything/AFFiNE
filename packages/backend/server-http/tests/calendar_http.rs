use std::sync::Arc;

use axum::body::Body;
use http::{Request, StatusCode};
use server_db::{DbConfig, ServerDb};
use server_http::graphql::{AuthenticatedUser, build_schema};
use server_http::{AppState, RuntimeConfig, build_router};
use server_spi::CommunityExtension;
use test_db_harness::pg::PgCluster;
use tower::ServiceExt as _;
use uuid::Uuid;

fn test_runtime() -> tokio::runtime::Runtime {
  tokio::runtime::Builder::new_multi_thread()
    .worker_threads(2)
    .enable_all()
    .build()
    .expect("build tokio runtime")
}

fn lease_test_db(cluster: &PgCluster) -> test_db_harness::pg::DbLease {
  let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let migrations = test_db_harness::migrations::MigrationSet::load(&migrations_dir).expect("load prisma migrations");
  let template = cluster.ensure_template(&migrations).expect("ensure migrated template");
  cluster
    .lease(&template, test_db_harness::pg::DEFAULT_LEASE_TTL)
    .expect("lease test database")
}

#[test]
fn google_calendar_routes_are_absent_and_links_are_refused_without_a_provider() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  test_runtime().block_on(async {
    let db = ServerDb::connect(DbConfig::new(&db_url)).await.expect("connect db");
    sqlx::query(
      r#"INSERT INTO app_configs (id, value, created_at, updated_at)
         VALUES ('calendar.google', '{"enabled":true,"clientId":"cid","clientSecret":"csec"}'::jsonb, now(), now())"#,
    )
    .execute(db.pool())
    .await
    .expect("seed google calendar config");
    let user_id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO users (id, name, email, registered) VALUES ($1, 'Lin', 'lin@example.com', true)")
      .bind(&user_id)
      .execute(db.pool())
      .await
      .expect("insert user");
    let state = AppState::new(
      db.clone(),
      None,
      RuntimeConfig::default(),
      Arc::new(CommunityExtension::new()),
    );
    let router = build_router(Arc::clone(&state));

    for (method, uri) in [
      ("POST", "/api/calendar/oauth/preflight"),
      ("GET", "/api/calendar/oauth/callback?code=c&state=s"),
      ("POST", "/api/calendar/webhook/google"),
    ] {
      let request = Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
      let response = router.clone().oneshot(request).await.unwrap();
      assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {uri}");
    }

    let schema = build_schema(Arc::clone(&state));
    let providers = schema.execute("{ serverConfig { calendarProviders } }").await;
    assert!(providers.errors.is_empty(), "{:?}", providers.errors);
    assert_eq!(
      providers.data.into_json().unwrap(),
      serde_json::json!({ "serverConfig": { "calendarProviders": [] } })
    );
    let link = schema
      .execute(
        async_graphql::Request::new("mutation { linkCalendarAccount(input: { provider: Google }) }")
          .data(AuthenticatedUser { user_id, user: None }),
      )
      .await;
    assert_eq!(link.errors.len(), 1);
    assert_eq!(link.errors[0].message, "Calendar provider google not configured.");

    db.pool().close().await;
  });
}
