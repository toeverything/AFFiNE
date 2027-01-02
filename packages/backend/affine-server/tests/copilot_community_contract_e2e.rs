//! Community edition contract tests for Copilot GraphQL schema, guard
//! precedence, role isolation, `ServerConfigType.features`, and `UserType.quotaUsage`.

use std::net::SocketAddr;
use std::sync::Arc;

use affine_server::{DeploymentModeArg, RoleArg, ServerCli, serve_with_extension};
use serde_json::{Value, json};
use server_db::{DbConfig, ServerDb};
use server_http::{AppState, RuntimeConfig, graphql::build_schema};
use server_spi::{CommunityExtension, CopilotPolicySpi, QuotaGate, ServerExtension, SessionPolicyHook};
use server_types::{AccessGrant, BillingSubject, DomainError, LicenseTier, Limits, Rights, ServerRole};
use server_worker::CancellationToken;
use test_db_harness::migrations::MigrationSet;
use test_db_harness::pg::{DEFAULT_LEASE_TTL, PgCluster};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

// Use the community grant in this transport test without an embedded license key.
struct CommunityGrantFixture;

#[async_trait::async_trait]
impl QuotaGate for CommunityGrantFixture {
  async fn resolve_workspace_grant(
    &self,
    _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    _workspace_id: &str,
    _now: chrono::DateTime<chrono::Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(AccessGrant {
      tier: LicenseTier::SelfhostDefault,
      billing_subject: BillingSubject::Owner,
      seat_quantity: Some(10),
      expires_at: None,
      limits: Limits {
        blob_limit_bytes: 100 * 1024 * 1024,
        storage_quota_bytes: 100 * 1024 * 1024 * 1024,
        seat_limit: 10,
        seat_quota_bytes: None,
        history_period_seconds: 30 * 86_400,
        copilot_action_limit: None,
      },
      rights: Rights {
        commercial: false,
        copilot_byok: true,
        unlimited_copilot: false,
      },
      diagnostics: Vec::new(),
    })
  }

  async fn check_seat_admission(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace_id: &str,
    current_active_seats: i32,
    adding_seats: i32,
    now: chrono::DateTime<chrono::Utc>,
  ) -> Result<AccessGrant, DomainError> {
    let grant = self.resolve_workspace_grant(tx, workspace_id, now).await?;
    assert!(current_active_seats.saturating_add(adding_seats) <= grant.limits.seat_limit);
    Ok(grant)
  }
}

struct CommunityCopilotFixture(CommunityExtension);

impl ServerExtension for CommunityCopilotFixture {
  fn edition_name(&self) -> &'static str {
    self.0.edition_name()
  }
  fn quota_gate(&self) -> Arc<dyn QuotaGate> {
    Arc::new(CommunityGrantFixture)
  }
  fn session_policy(&self) -> Arc<dyn SessionPolicyHook> {
    self.0.session_policy()
  }
  fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi> {
    self.0.copilot_policy()
  }
  fn rate_limit_policy(&self) -> Arc<dyn server_spi::RateLimitPolicy> {
    self.0.rate_limit_policy()
  }
  fn uses_community_copilot(&self) -> bool {
    true
  }
}

async fn http_request(
  addr: SocketAddr,
  method: &str,
  path: &str,
  headers: &[(&str, &str)],
  body: &[u8],
) -> (u16, String, Vec<u8>) {
  let mut stream = TcpStream::connect(addr).await.expect("connect server");
  let mut req = format!(
    "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n",
    body.len()
  );
  for (k, v) in headers {
    req.push_str(&format!("{k}: {v}\r\n"));
  }
  req.push_str("Connection: close\r\n\r\n");
  stream.write_all(req.as_bytes()).await.unwrap();
  if !body.is_empty() {
    stream.write_all(body).await.unwrap();
  }
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.unwrap();
  let split = raw
    .windows(4)
    .position(|w| w == b"\r\n\r\n")
    .expect("valid HTTP response");
  let head = String::from_utf8_lossy(&raw[..split]).to_string();
  let status = head
    .lines()
    .next()
    .and_then(|l| l.split_whitespace().nth(1))
    .and_then(|s| s.parse::<u16>().ok())
    .expect("HTTP status code");
  (status, head, raw[split + 4..].to_vec())
}

async fn graphql_post(addr: SocketAddr, query: &str, headers: &[(&str, &str)]) -> (u16, Value) {
  let payload = serde_json::to_vec(&json!({ "query": query })).unwrap();
  let mut all_headers = vec![("Content-Type", "application/json")];
  all_headers.extend_from_slice(headers);
  let (status, _head, body) = http_request(addr, "POST", "/graphql", &all_headers, &payload).await;
  let val = serde_json::from_slice(&body).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&body) }));
  (status, val)
}

fn extract_cookie_header(head: &str) -> String {
  head
    .lines()
    .filter_map(|line| {
      let (k, v) = line.split_once(':')?;
      if k.eq_ignore_ascii_case("set-cookie") {
        Some(v.trim().split(';').next().unwrap_or("").to_string())
      } else {
        None
      }
    })
    .filter(|c| !c.is_empty())
    .collect::<Vec<_>>()
    .join("; ")
}

#[test]
fn community_copilot_byok_managed_rejection_schema_guards_role_isolation_and_quota_usage() {
  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let migrations_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let migrations = MigrationSet::load(&migrations_dir).expect("load prisma migrations");
  let template = cluster.ensure_template(&migrations).expect("ensure migrated template");
  let lease = cluster
    .lease(&template, DEFAULT_LEASE_TTL)
    .expect("lease test database");
  let db_url = lease.url().to_owned();

  let rt = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("build tokio runtime");
  rt.block_on(async move {
    let db = ServerDb::connect(DbConfig {
    database_url: db_url.clone(),
    channel: "production".into(),
    role: ServerRole::Allinone,
    selfhosted: true,
    max_connections: 4,
    statement_timeout_ms: 10_000,
    tier_permits: [8, 4, 4, 2],
  })
  .await
  .expect("connect db");

  // 1. Verify live GraphQL SDL contains all Copilot types, inputs, enums, and fields.
  let schema = build_schema(AppState::new(
    db.clone(),
    None,
    RuntimeConfig::default(),
    Arc::new(CommunityExtension::new()),
  ));
  let sdl = schema.sdl();
  for expected in [
    "type Copilot {",
    "type CopilotHistories {",
    "type PaginatedCopilotHistoriesType {",
    "type CopilotHistoriesTypeEdge {",
    "type CopilotSessionType {",
    "type CopilotQuota {",
    "type CopilotRouteOptions {",
    "type CopilotRouteTarget {",
    "type ChatMessage {",
    "type StreamObject {",
    "enum ChatHistoryOrder {",
    "input CreateChatSessionInput {",
    "input UpdateChatSessionInput {",
    "input ForkChatSessionInput {",
    "input DeleteSessionInput {",
    "input CreateChatMessageInput {",
    "input QueryChatSessionsInput {",
    "input QueryChatHistoriesInput {",
    "type UserQuotaUsageType {",
    "quotaUsage: UserQuotaUsageType!",
    "copilot(workspaceId: String): Copilot!",
    "createCopilotSession(options: CreateChatSessionInput!): String!",
    "createCopilotSessionWithHistory(options: CreateChatSessionInput!): CopilotHistories!",
    "updateCopilotSession(options: UpdateChatSessionInput!): String!",
    "forkCopilotSession(options: ForkChatSessionInput!): String!",
    "cleanupCopilotSession(options: DeleteSessionInput!): [String!]!",
    "createCopilotMessage(options: CreateChatMessageInput!): String!",
  ] {
    assert!(sdl.contains(expected), "SDL missing expected fragment: {expected}");
  }

  sqlx::query("INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ('copilot.enabled', 'false'::jsonb, clock_timestamp(), clock_timestamp())")
    .execute(db.pool()).await.unwrap();

  // 2. Boot full allinone server with an extension that follows `copilot.enabled`
  //    (`uses_community_copilot = false`) to verify disabled-state 403 gating,
  //    then verify `uses_community_copilot = true` ignores `copilot.enabled`.
  struct GatedCopilotFixture(CommunityExtension);

  impl ServerExtension for GatedCopilotFixture {
    fn edition_name(&self) -> &'static str {
      self.0.edition_name()
    }
    fn quota_gate(&self) -> Arc<dyn QuotaGate> {
      Arc::new(CommunityGrantFixture)
    }
    fn session_policy(&self) -> Arc<dyn SessionPolicyHook> {
      self.0.session_policy()
    }
    fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi> {
      self.0.copilot_policy()
    }
    fn rate_limit_policy(&self) -> Arc<dyn server_spi::RateLimitPolicy> {
      self.0.rate_limit_policy()
    }
    fn uses_community_copilot(&self) -> bool {
      false
    }
  }

  let shutdown = CancellationToken::new();
  let cli = ServerCli {
    role: Some(RoleArg::Allinone),
    deployment_mode: DeploymentModeArg::Selfhosted,
    listen_addr: Some("127.0.0.1".into()),
    port: 0,
    database_url: db_url.clone(),
    redis_url: None,
    private_key: Some("test-copilot-community-key".into()),
    external_url: Some("http://127.0.0.1".into()),
    skip_schema_check: true,
    ..ServerCli::default()
  };
  let running = serve_with_extension(cli.clone(), Arc::new(GatedCopilotFixture(CommunityExtension::new())), shutdown.clone())
    .await
    .expect("start gated allinone server");
  let addr = running.addr;

  // 3. ServerConfigType.features omits Copilot on CommunityExtension.
  let (st, cfg_body) = graphql_post(addr, "{ serverConfig { features } }", &[]).await;
  assert_eq!(st, 200);
  let features = cfg_body["data"]["serverConfig"]["features"]
    .as_array()
    .expect("features array");
  assert!(
    !features.iter().any(|f| f.as_str() == Some("Copilot")),
    "CommunityExtension must not advertise ServerFeature::Copilot: {features:?}"
  );

  // 4. Unauthenticated GraphQL & all 7 /api/copilot/* routes return 401 AUTHENTICATION_REQUIRED.
  let (_, unauth_gql) = graphql_post(
    addr,
    r#"mutation { createCopilotSession(options: { workspaceId: "ws-1", promptName: "Chat With AFFiNE AI" }) }"#,
    &[],
  )
  .await;
  assert_eq!(unauth_gql["errors"][0]["extensions"]["status"], 401);
  assert_eq!(unauth_gql["errors"][0]["extensions"]["type"], "AUTHENTICATION_REQUIRED");

  let rest_routes = [
    ("GET", "/api/copilot/chat/s1/stream"),
    ("GET", "/api/copilot/chat/s1/stream-object"),
    ("GET", "/api/copilot/actions/s1/stream"),
    ("GET", "/api/copilot/chat/s1/images"),
    ("GET", "/api/copilot/unsplash/photos?query=cat"),
    ("PUT", "/api/copilot/chat/s1/attachments/abc?workspaceId=ws1"),
    ("GET", "/api/copilot/chat/s1/attachments/abc?workspaceId=ws1"),
  ];
  for (method, path) in rest_routes {
    let (status, _, body) = http_request(addr, method, path, &[], b"").await;
    assert_eq!(status, 401, "{method} {path} must require auth");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["type"], "AUTHENTICATION_REQUIRED");
  }

  // Create admin user & sign in to get session cookie.
  let setup_body = serde_json::to_vec(&json!({
    "email": "copilot-admin@example.test",
    "name": "Copilot Admin",
    "password": "Password123!"
  }))
  .unwrap();
  let (st, head, _) = http_request(
    addr,
    "POST",
    "/api/setup/create-admin-user",
    &[("Content-Type", "application/json")],
    &setup_body,
  )
  .await;
  assert_eq!(st, 200);
  let cookie = extract_cookie_header(&head);
  assert!(!cookie.is_empty());

  // 5. Authenticated GraphQL & all 7 REST routes return 403 ACTION_FORBIDDEN ("Copilot is disabled.").
  let (_, authed_gql) = graphql_post(
    addr,
    "{ currentUser { copilot { quota { used } } } }",
    &[("Cookie", &cookie)],
  )
  .await;
  assert_eq!(authed_gql["errors"][0]["extensions"]["status"], 403);
  assert_eq!(authed_gql["errors"][0]["extensions"]["type"], "ACTION_FORBIDDEN");
  assert_eq!(authed_gql["errors"][0]["extensions"]["message"], "Copilot is disabled.");

  let (_, authed_mut) = graphql_post(
    addr,
    r#"mutation { createCopilotSession(options: { workspaceId: "ws-1", promptName: "Chat With AFFiNE AI" }) }"#,
    &[("Cookie", &cookie)],
  )
  .await;
  assert_eq!(authed_mut["errors"][0]["extensions"]["status"], 403);
  assert_eq!(authed_mut["errors"][0]["extensions"]["message"], "Copilot is disabled.");

  for (method, path) in rest_routes {
    let (status, _, body) = http_request(addr, method, path, &[("Cookie", &cookie)], b"hello").await;
    assert_eq!(status, 403, "{method} {path} must return 403 when Copilot disabled");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["type"], "ACTION_FORBIDDEN");
    assert_eq!(v["message"], "Copilot is disabled.");
  }

  // 6. UserType.quotaUsage matches UserType.quota.usedStorageQuota.
  let user_id: String = sqlx::query_scalar("SELECT id FROM users WHERE email = 'copilot-admin@example.test'")
    .fetch_one(db.pool())
    .await
    .unwrap();
  sqlx::query("INSERT INTO workspaces (id, name) VALUES ('ws-personal-1', 'Personal')")
    .execute(db.pool())
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO workspace_members (id, workspace_id, user_id, role, state) \
     VALUES ('wm-1', 'ws-personal-1', $1, 'owner', 'active')",
  )
  .bind(&user_id)
  .execute(db.pool())
  .await
  .unwrap();
  sqlx::query(
    "INSERT INTO blobs (workspace_id, key, mime, size, status) \
     VALUES ('ws-personal-1', 'blob-1', 'text/plain', 4096, 'completed')",
  )
  .execute(db.pool())
  .await
  .unwrap();

  let (_, quota_resp) = graphql_post(
    addr,
    "{ currentUser { quota { usedStorageQuota } quotaUsage { storageQuota } } }",
    &[("Cookie", &cookie)],
  )
  .await;
  assert!(quota_resp["errors"].is_null(), "quota query errors: {quota_resp}");
  assert_eq!(quota_resp["data"]["currentUser"]["quota"]["usedStorageQuota"], 4096);
  assert_eq!(quota_resp["data"]["currentUser"]["quotaUsage"]["storageQuota"], 4096);

  shutdown.cancel();
  let _ = running.join_handle.await;

  // Boot the server with `uses_community_copilot = true` while `copilot.enabled = false` is still in DB
  // to verify BYOK and chat sessions ignore `copilot.enabled`.
  let oss_shutdown = CancellationToken::new();
  let oss_running = serve_with_extension(
    cli,
    Arc::new(CommunityCopilotFixture(CommunityExtension::new())),
    oss_shutdown.clone(),
  )
  .await
  .expect("start community allinone server");
  let addr = oss_running.addr;
  let shutdown = oss_shutdown;
  let running = oss_running;

  let (_, options) = graphql_post(addr, r#"{ currentUser { copilot(workspaceId: "ws-personal-1") { quota { limit used } } } }"#,
    &[("Cookie", &cookie)]).await;
  assert!(options["errors"].is_null(), "{options}");
  assert_eq!(options["data"]["currentUser"]["copilot"]["quota"]["used"], 0);

  let (_, session) = graphql_post(addr, r#"mutation { createCopilotSession(options: {
    workspaceId: "ws-personal-1", promptName: "Chat With AFFiNE AI"
  }) }"#, &[("Cookie", &cookie)]).await;
  assert!(session["errors"].is_null(), "{session}");
  let session = session["data"]["createCopilotSession"].as_str().unwrap();
  let (status, headers, body) = http_request(addr, "GET",
    &format!("/api/copilot/chat/{session}/stream?routeTargetId=luna"),
    &[( "Cookie", &cookie)], b"").await;
  assert_eq!(status, 200);
  assert!(headers.contains("text/event-stream"));
  let error_stream = String::from_utf8_lossy(&body);
  assert!(error_stream.contains("event: error") && error_stream.contains("managed_target_unavailable"), "{error_stream}");

  let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let upstream_addr = upstream_listener.local_addr().unwrap();
  let upstream_shutdown = shutdown.clone();
  let upstream = tokio::spawn(async move {
    use axum::{Json, Router, routing::post};
    let route = post(|Json(request): Json<Value>| async move {
      let messages = request["messages"].as_array().unwrap();
      assert_eq!(messages[0]["role"], "system");
      assert!(messages[0]["content"].as_str().is_some_and(|content| content.contains("AFFiNE")));
      assert!(messages.last().and_then(|message| message["content"].as_str()).is_some_and(|text| text.contains("A local BYOK request")));
      let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Local BYOK response\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
      );
      ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body)
    });
    axum::serve(upstream_listener, Router::new().route("/v1/chat/completions", route))
      .with_graceful_shutdown(async move { upstream_shutdown.cancelled().await }).await.unwrap();
  });
  sqlx::raw_sql(
    "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES
       ('copilot.byok.allowCustomEndpoint', 'true', clock_timestamp(), clock_timestamp()),
       ('copilot.byok.allowPrivateEndpoint', 'true', clock_timestamp(), clock_timestamp())",
  ).execute(db.pool()).await.unwrap();
  let (_, profile) = graphql_post(addr, &format!(
    r#"mutation {{ createWorkspaceByokProfile(input: {{
      workspaceId: "ws-personal-1", provider: openai, name: "Loopback", description: null, credential: "fixture-key", enabled: true,
      definition: {{ endpoint: {{ kind: openai_compatible, url: "http://{upstream_addr}/v1", dialect: chat_completions }},
        models: [{{ modelId: "gpt-4o-mini", enabled: true, capabilities: [{{
          input: [text], output: [text], features: [], attachmentKinds: [], attachmentSources: []
        }}] }}] }}
    }}) {{ profileId }} }}"#,
  ), &[("Cookie", &cookie)]).await;
  assert!(profile["errors"].is_null(), "{profile}");
  let profile_id = profile["data"]["createWorkspaceByokProfile"]["profileId"].as_str().unwrap();
  let (_, message) = graphql_post(addr, &format!(
    r#"mutation {{ createCopilotMessage(options: {{ sessionId: "{session}", content: "A local BYOK request" }}) }}"#,
  ), &[("Cookie", &cookie)]).await;
  assert!(message["errors"].is_null(), "{message}");
  let message_id = message["data"]["createCopilotMessage"].as_str().unwrap();
  let (status, headers, body) = http_request(addr, "GET",
    &format!("/api/copilot/chat/{session}/stream?profileId={profile_id}&messageId={message_id}"),
    &[("Cookie", &cookie)], b"").await;
  assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
  assert!(headers.contains("text/event-stream"));
  let response_stream = String::from_utf8_lossy(&body);
  assert!(response_stream.contains("Local BYOK response"), "{response_stream}");

  // 7. Low client version when client.versionControl.enabled = true -> 403 UNSUPPORTED_CLIENT_VERSION (before CopilotDisabled).
  // Also verify anonymous attachment PUT/GET missing workspaceId returns 401 (auth before query validation),
  // and >120 consecutive anonymous attachment GET/PUT requests always return 401 with no x-ratelimit-* headers.
  let (anon_put_status, _, _) = http_request(addr, "PUT", "/api/copilot/chat/s1/attachments/k1", &[], b"").await;
  assert_eq!(anon_put_status, 401);
  let (anon_get_status, _, _) = http_request(addr, "GET", "/api/copilot/chat/s1/attachments/k1", &[], b"").await;
  assert_eq!(anon_get_status, 401);
  for i in 0..125 {
    let method = if i % 2 == 0 { "GET" } else { "PUT" };
    let (st, head, _) = http_request(addr, method, "/api/copilot/chat/s1/attachments/k1?workspaceId=ws1", &[], b"").await;
    assert_eq!(st, 401, "anonymous {method} #{i} must stay 401 without throttling");
    let lower = head.to_ascii_lowercase();
    assert!(
      !lower.contains("x-ratelimit-"),
      "anonymous {method} #{i} must not emit x-ratelimit-* headers: {head}"
    );
  }
  let (_, upd) = graphql_post(
    addr,
    r#"mutation { updateAppConfig(updates: [{ module: "client", key: "versionControl", value: { enabled: true, requiredVersion: "9.9.9" } }]) }"#,
    &[("Cookie", &cookie)],
  )
  .await;
  assert!(upd["errors"].is_null(), "updateAppConfig error: {upd}");

  let (vc_status, _, vc_body) = http_request(
    addr,
    "GET",
    "/api/copilot/chat/s1/stream",
    &[("Cookie", &cookie), ("x-affine-version", "0.1.0")],
    b"",
  )
  .await;
  assert_eq!(vc_status, 403);
  let vc_json: Value = serde_json::from_slice(&vc_body).unwrap();
  assert_eq!(vc_json["name"], "UNSUPPORTED_CLIENT_VERSION");

  shutdown.cancel();
  let _ = running.join_handle.await;
  upstream.await.unwrap();

  // 8. Role isolation: Front and Worker roles return 404 on /api/copilot/*.
  for role_arg in [RoleArg::Front, RoleArg::Worker] {
    let role_shutdown = CancellationToken::new();
    let role_cli = ServerCli {
      role: Some(role_arg),
      deployment_mode: DeploymentModeArg::Selfhosted,
      listen_addr: Some("127.0.0.1".into()),
      port: 0,
      database_url: db_url.clone(),
      redis_url: None,
      private_key: Some("test-copilot-community-key".into()),
      external_url: Some("http://127.0.0.1".into()),
      skip_schema_check: true,
      ..ServerCli::default()
    };
    let role_srv = serve_with_extension(role_cli, Arc::new(CommunityExtension::new()), role_shutdown.clone())
      .await
      .expect("start role server");
    let (st, _, _) = http_request(role_srv.addr, "GET", "/api/copilot/chat/s1/stream", &[], b"").await;
    assert_eq!(st, 404, "role {role_arg:?} must not mount /api/copilot/*");
    role_shutdown.cancel();
    let _ = role_srv.join_handle.await;
  }

    db.pool().close().await;
  });
}

#[test]
fn fresh_oss_install_enables_byok_and_readonly_mcp_with_empty_app_configs() {
  let cluster = PgCluster::from_env_or_docker().expect("PG16 cluster required");
  let migrations = MigrationSet::from_migrations(Vec::new());
  let template = cluster.ensure_template(&migrations).expect("ensure empty template");
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).expect("lease db");
  let db_url = lease.url().to_owned();

  let rt = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("tokio runtime");

  rt.block_on(async move {
    let db = ServerDb::connect(DbConfig {
      database_url: db_url.clone(),
      channel: "stable".into(),
      role: ServerRole::Allinone,
      selfhosted: true,
      max_connections: 4,
      statement_timeout_ms: 10_000,
      tier_permits: [4, 2, 2, 1],
    })
    .await
    .expect("connect db");
    sqlx::query("DROP TABLE _prisma_migrations")
      .execute(db.pool())
      .await
      .expect("drop empty prisma table");
    db.migrate_schema().await.expect("migrate schema");

    // Verify app_configs is strictly 0 rows (no copilot.enabled override).
    let cfg_rows: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM app_configs")
      .fetch_one(db.pool())
      .await
      .expect("count app_configs");
    assert_eq!(cfg_rows, 0, "fresh install must start with 0 rows in app_configs");

    let shutdown = CancellationToken::new();
    let running = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Allinone),
        deployment_mode: DeploymentModeArg::Selfhosted,
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        redis_url: None,
        private_key: Some("fresh-oss-empty-app-configs-key".into()),
        external_url: Some("http://127.0.0.1".into()),
        ..ServerCli::default()
      },
      Arc::new(CommunityExtension::new()),
      shutdown.clone(),
    )
    .await
    .expect("start fresh OSS allinone server");
    let addr = running.addr;

    // 1. serverConfig.features advertises both Copilot and SelfhostedOss on 0-row app_configs.
    let (st, cfg_body) = graphql_post(addr, "{ serverConfig { features } }", &[]).await;
    assert_eq!(st, 200);
    let features = cfg_body["data"]["serverConfig"]["features"]
      .as_array()
      .expect("features array");
    assert!(
      features.iter().any(|f| f.as_str() == Some("Copilot")),
      "fresh OSS must advertise Copilot: {features:?}"
    );
    assert!(
      features.iter().any(|f| f.as_str() == Some("SelfhostedOss")),
      "fresh OSS must advertise SelfhostedOss: {features:?}"
    );

    // Create admin user & workspace.
    let setup_body = serde_json::to_vec(&json!({
      "email": "fresh-oss@example.test",
      "name": "Fresh OSS Admin",
      "password": "Password123!"
    }))
    .unwrap();
    let (st, head, _) = http_request(
      addr,
      "POST",
      "/api/setup/create-admin-user",
      &[("Content-Type", "application/json")],
      &setup_body,
    )
    .await;
    assert_eq!(st, 200);
    let cookie = extract_cookie_header(&head);
    assert!(!cookie.is_empty());

    let user_id: String = sqlx::query_scalar("SELECT id FROM users WHERE email = 'fresh-oss@example.test'")
      .fetch_one(db.pool())
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspaces (id, name, enable_ai) VALUES ('ws-fresh-oss', 'Fresh OSS', true)")
      .execute(db.pool())
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO workspace_members (id, workspace_id, user_id, role, state) \
       VALUES ('wm-fresh-oss', 'ws-fresh-oss', $1, 'owner', 'active')",
    )
    .bind(&user_id)
    .execute(db.pool())
    .await
    .unwrap();

    // 2. Workspace BYOK settings and profile CRUD work directly with 0 rows in app_configs.
    let (_, byok_settings) = graphql_post(
      addr,
      r#"{ workspace(id: "ws-fresh-oss") { byokSettings { entitled serverEntitled localEntitled policy { enabled } } } }"#,
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(byok_settings["errors"].is_null(), "byokSettings errors: {byok_settings}");
    assert_eq!(byok_settings["data"]["workspace"]["byokSettings"]["entitled"], true);
    assert_eq!(byok_settings["data"]["workspace"]["byokSettings"]["policy"]["enabled"], true);

    let (_, created_default_profile) = graphql_post(
      addr,
      r#"mutation { createWorkspaceByokProfile(input: {
        workspaceId: "ws-fresh-oss", provider: openai, name: "Default OpenAI", description: null,
        credential: "sk-fresh-test", enabled: true,
        definition: { endpoint: { kind: provider_default },
          models: [{ modelId: "gpt-4o-mini", enabled: true, capabilities: [{
            input: [text], output: [text], features: [], attachmentKinds: [], attachmentSources: []
          }] }] }
      }) { profileId name } }"#,
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(
      created_default_profile["errors"].is_null(),
      "createWorkspaceByokProfile errors: {created_default_profile}"
    );
    assert_eq!(
      created_default_profile["data"]["createWorkspaceByokProfile"]["name"],
      "Default OpenAI"
    );

    // 3. Read-only Workspace MCP works directly with 0 rows in app_configs; write mode is rejected.
    let (_, rw_avail) = graphql_post(
      addr,
      "{ mcpCredentialReadWriteAvailable }",
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(rw_avail["errors"].is_null(), "mcpCredentialReadWriteAvailable: {rw_avail}");
    assert_eq!(rw_avail["data"]["mcpCredentialReadWriteAvailable"], false);

    let (_, rw_cred) = graphql_post(
      addr,
      r#"mutation { createMcpCredential(input: {
        workspaceId: "ws-fresh-oss", name: "Write Attempt", accessMode: READ_WRITE, expirationDays: 30
      }) { token credential { id accessMode } } }"#,
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(
      rw_cred["errors"].is_array(),
      "READ_WRITE MCP credential must be rejected on OSS: {rw_cred}"
    );

    let (_, ro_cred) = graphql_post(
      addr,
      r#"mutation { createMcpCredential(input: {
        workspaceId: "ws-fresh-oss", name: "Read Only", accessMode: READ_ONLY, expirationDays: 30
      }) { token credential { id accessMode } } }"#,
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(ro_cred["errors"].is_null(), "createMcpCredential READ_ONLY errors: {ro_cred}");
    let mcp_token = ro_cred["data"]["createMcpCredential"]["token"]
      .as_str()
      .expect("mcp token");
    let auth_header = format!("Bearer {mcp_token}");

    let init_req = serde_json::to_vec(&json!({
      "jsonrpc": "2.0",
      "id": 1,
      "method": "initialize",
      "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
    }))
    .unwrap();
    let (mcp_st, _, mcp_body) = http_request(
      addr,
      "POST",
      "/api/workspaces/ws-fresh-oss/mcp",
      &[
        ("Authorization", &auth_header),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
      ],
      &init_req,
    )
    .await;
    assert_eq!(mcp_st, 200, "MCP initialize failed: {}", String::from_utf8_lossy(&mcp_body));

    let list_req = serde_json::to_vec(&json!({
      "jsonrpc": "2.0",
      "id": 2,
      "method": "tools/list",
      "params": {}
    }))
    .unwrap();
    let (list_st, _, list_body) = http_request(
      addr,
      "POST",
      "/api/workspaces/ws-fresh-oss/mcp",
      &[
        ("Authorization", &auth_header),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
      ],
      &list_req,
    )
    .await;
    assert_eq!(list_st, 200, "MCP tools/list failed: {}", String::from_utf8_lossy(&list_body));
    let list_json: Value = serde_json::from_slice(&list_body).expect("parse tools/list");
    let tools = list_json["result"]["tools"].as_array().expect("tools array");
    assert!(!tools.is_empty(), "read-only MCP must expose read tools");
    assert!(
      !tools.iter().any(|t| t["name"].as_str().is_some_and(|n| n.contains("create") || n.contains("update") || n.contains("delete"))),
      "read-only MCP must not expose write tools: {tools:?}"
    );

    // Still 0 copilot.* rows in app_configs before enabling loopback endpoint for the local mock BYOK stream test.
    let copilot_cfg_rows: i64 =
      sqlx::query_scalar("SELECT count(*)::bigint FROM app_configs WHERE id LIKE 'copilot.%'")
        .fetch_one(db.pool())
        .await
        .expect("count copilot app_configs");
    assert_eq!(
      copilot_cfg_rows, 0,
      "no copilot.* app_configs rows may be seeded throughout fresh OSS checks"
    );

    // 4. End-to-end BYOK chat stream without ever setting copilot.enabled in app_configs.
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_shutdown = shutdown.clone();
    let upstream = tokio::spawn(async move {
      use axum::{Json, Router, routing::post};
      let route = post(|Json(_request): Json<Value>| async move {
        let body = concat!(
          "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Fresh OSS BYOK OK\"},\"finish_reason\":\"stop\"}]}\n\n",
          "data: [DONE]\n\n",
        );
        ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body)
      });
      axum::serve(upstream_listener, Router::new().route("/v1/chat/completions", route))
        .with_graceful_shutdown(async move { upstream_shutdown.cancelled().await })
        .await
        .unwrap();
    });

    sqlx::raw_sql(
      "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES
         ('copilot.byok.allowCustomEndpoint', 'true', clock_timestamp(), clock_timestamp()),
         ('copilot.byok.allowPrivateEndpoint', 'true', clock_timestamp(), clock_timestamp())",
    )
    .execute(db.pool())
    .await
    .unwrap();

    let (_, loopback_profile) = graphql_post(
      addr,
      &format!(
        r#"mutation {{ createWorkspaceByokProfile(input: {{
          workspaceId: "ws-fresh-oss", provider: openai, name: "Loopback", description: null,
          credential: "fixture-key", enabled: true,
          definition: {{ endpoint: {{ kind: openai_compatible, url: "http://{upstream_addr}/v1", dialect: chat_completions }},
            models: [{{ modelId: "gpt-4o-mini", enabled: true, capabilities: [{{
              input: [text], output: [text], features: [], attachmentKinds: [], attachmentSources: []
            }}] }}] }}
        }}) {{ profileId }} }}"#,
      ),
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(loopback_profile["errors"].is_null(), "{loopback_profile}");
    let profile_id = loopback_profile["data"]["createWorkspaceByokProfile"]["profileId"]
      .as_str()
      .unwrap();

    let (_, session) = graphql_post(
      addr,
      r#"mutation { createCopilotSession(options: {
        workspaceId: "ws-fresh-oss", promptName: "Chat With AFFiNE AI"
      }) }"#,
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(session["errors"].is_null(), "{session}");
    let session_id = session["data"]["createCopilotSession"].as_str().unwrap();

    let (_, message) = graphql_post(
      addr,
      &format!(
        r#"mutation {{ createCopilotMessage(options: {{ sessionId: "{session_id}", content: "Hello fresh OSS" }}) }}"#
      ),
      &[("Cookie", &cookie)],
    )
    .await;
    assert!(message["errors"].is_null(), "{message}");
    let message_id = message["data"]["createCopilotMessage"].as_str().unwrap();

    let (stream_st, stream_headers, stream_body) = http_request(
      addr,
      "GET",
      &format!("/api/copilot/chat/{session_id}/stream?profileId={profile_id}&messageId={message_id}"),
      &[("Cookie", &cookie)],
      b"",
    )
    .await;
    assert_eq!(stream_st, 200, "{}", String::from_utf8_lossy(&stream_body));
    assert!(stream_headers.contains("text/event-stream"));
    let stream_text = String::from_utf8_lossy(&stream_body);
    assert!(stream_text.contains("Fresh OSS BYOK OK"), "{stream_text}");

    shutdown.cancel();
    let _ = running.join_handle.await;
    upstream.await.unwrap();
    db.pool().close().await;
  });
}
