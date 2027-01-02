//! Real PostgreSQL 16 integration tests for P1+P2:
//! 1. `deployment.type = "cloud"` parsing and `ServerExtension::allows_cloud_deployment`
//! 2. `AFFINE_SERVER_HOST` FQDN vs `LISTEN_ADDR` separation
//! 3. Startup infrastructure keys blocked from shared DB `app_configs`
//! 4. `affine-server migrate` subcommand (fresh + idempotent) and read-only online role check
//! 5. SelfHosted `private.key` file loading for sessions and CalDAV crypto
//! 6. `ServerFeature::SelfhostedPro` SPI capability flag
//! 7. Community startup guard against licenses in `installed_licenses` that have not expired

use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use affine_server::{
  DeploymentModeArg, OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE, RoleArg, ServerCli, ServerError, build_server,
  serve_with_extension,
};
use serde_json::json;
use server_db::{DbConfig, ServerDb};
use server_domain::app_config::{AppConfigService, AppConfigUpdate, RuntimeAppConfigBaseline, ServerRuntimeConfig};
use server_domain::auth::oauth::OAuthPreflightInput;
use server_domain::calendar::crypto::{decrypt_token, encrypt_token};
use server_domain::events::NoopEventPublisher;
use server_spi::{CommunityExtension, CopilotPolicySpi, QuotaGate, ServerExtension, SessionPolicyHook};
use server_types::{DeploymentMode, ServerRole};
use server_worker::CancellationToken;
use test_db_harness::migrations::MigrationSet;
use test_db_harness::pg::{DEFAULT_LEASE_TTL, PgCluster};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
  fn new(prefix: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    Self(dir)
  }
}

impl Drop for TempDirGuard {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

struct ProTestExtension {
  inner: CommunityExtension,
  allow_cloud: bool,
  selfhosted_pro: bool,
}

impl ServerExtension for ProTestExtension {
  fn edition_name(&self) -> &'static str {
    "pro-test"
  }

  fn allows_cloud_deployment(&self) -> bool {
    self.allow_cloud
  }

  fn is_selfhosted_pro(&self) -> bool {
    self.selfhosted_pro
  }

  fn quota_gate(&self) -> Arc<dyn QuotaGate> {
    self.inner.quota_gate()
  }

  fn session_policy(&self) -> Arc<dyn SessionPolicyHook> {
    self.inner.session_policy()
  }

  fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi> {
    self.inner.copilot_policy()
  }
}

async fn graphql_post(addr: SocketAddr, query: &str) -> serde_json::Value {
  let body = json!({ "query": query }).to_string();
  let req = format!(
    "POST /graphql HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
    body.len()
  );
  let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect graphql");
  stream.write_all(req.as_bytes()).await.expect("write request");
  let mut resp = String::new();
  stream.read_to_string(&mut resp).await.expect("read response");
  let (_, json_body) = resp.split_once("\r\n\r\n").expect("http header/body split");
  serde_json::from_str(json_body).expect("parse graphql json")
}

async fn drop_empty_prisma_table(db_url: &str) {
  let pool = sqlx::postgres::PgPoolOptions::new()
    .max_connections(1)
    .connect(db_url)
    .await
    .expect("connect pg");
  sqlx::query(r#"DROP TABLE IF EXISTS "_prisma_migrations""#)
    .execute(&pool)
    .await
    .expect("drop _prisma_migrations");
  pool.close().await;
}

#[test]
fn selfhosted_startup_config_and_admin_overrides() {
  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let template = cluster
    .ensure_template(&MigrationSet {
      migrations: vec![],
      digest: "config027600000001".into(),
    })
    .unwrap();
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();
  let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .unwrap();
  runtime.block_on(async {
    let dir = TempDirGuard::new("affine-startup-config");
    let path = dir.0.join("config.json");
    let file = json!({
      "indexer": { "enabled": false, "provider": { "endpoint": "http://example.test:9200", "username": "example", "password": "test" } }
    });
    std::fs::write(&path, file.to_string()).unwrap();
    let cli = ServerCli {
      database_url: lease.url().to_owned(), config_path: Some(path.clone()),
      ..ServerCli::default()
    };
    drop_empty_prisma_table(lease.url()).await;
    affine_server::run_migrate(&cli).await.unwrap();
    let boot = |settings: ServerCli| async move {
      build_server(
        &settings,
        Arc::new(ProTestExtension { inner: CommunityExtension::new(), allow_cloud: true, selfhosted_pro: false }),
        CancellationToken::new(),
      ).await.unwrap()
    };

    let (first, second) = tokio::join!(boot(cli.clone()), boot(cli.clone()));
    let key = first.state.auth.config().private_key.clone();
    assert!(!key.is_empty());
    assert_eq!(&key, &second.state.auth.config().private_key);
    assert_eq!(first.state.app_config.get_internal_private_key().await.unwrap(), Some(key.clone()));
    let pool = first.state.db.pool();
    let persisted: serde_json::Value = sqlx::query_scalar("SELECT value FROM public.app_configs WHERE id = 'crypto.privateKey'")
      .fetch_one(pool).await.unwrap();
    assert_eq!(persisted, json!(key));
    assert_eq!(boot(cli.clone()).await.state.auth.config().private_key, key);

    for (id, value) in [
      ("server", json!({"externalUrl": "https://old.example.test", "hosts": ["alias.example.test"], "name": "Example"})),
      ("server.externalUrl", json!("https://db.example.test/sub/")),
      ("indexer", json!({"enabled": false, "provider": {"type": "elasticsearch"}})),
      ("indexer.enabled", json!(true)),
      ("crypto.privateKey", json!("example-key \n ")),
    ] {
      sqlx::query("INSERT INTO public.app_configs (id, value, created_at, updated_at) VALUES ($1, $2, now(), now())
        ON CONFLICT (id) DO UPDATE SET value = EXCLUDED.value")
        .bind(id).bind(value).execute(pool).await.unwrap();
    }
    for (id, value) in [("server.host", json!("stale.example.test")), ("server.https", json!(true)), ("server.path", json!("/stale"))] {
      sqlx::query("INSERT INTO public.app_configs (id, value, created_at, updated_at) VALUES ($1, $2, now(), now())")
        .bind(id).bind(value).execute(pool).await.unwrap();
    }
    for (file_server, cli_host, cli_https, expected) in [
      (json!({}), Some("cli.example.test"), None, "http://cli.example.test"),
      (json!({}), None, Some(false), "http://localhost:3010"),
      (json!({"host": "file.example.test"}), None, None, "http://file.example.test"),
      (json!({"https": false}), None, None, "http://localhost:3010"),
      (json!({"path": "/"}), None, None, "http://localhost:3010"),
    ] {
      let mut source = file.clone();
      source["server"] = file_server;
      std::fs::write(&path, source.to_string()).unwrap();
      let configured = boot(ServerCli { host: cli_host.map(str::to_owned), https: cli_https, ..cli.clone() }).await;
      assert_eq!(configured.state.config.load().external_url, expected);
      assert_eq!(configured.state.app_config.get_effective_app_config().await.unwrap()["server"]["externalUrl"], expected);
    }
    std::fs::write(&path, file.to_string()).unwrap();
    let selfhosted = boot(cli.clone()).await;
    assert!(selfhosted.state.search.enabled());
    let cfg = selfhosted.state.config.load();
    assert_eq!(cfg.external_url, "https://db.example.test/sub");
    assert_eq!(cfg.app_config_baseline.server.host, "db.example.test");
    assert_eq!(cfg.app_config_baseline.server.path, "/sub");
    assert!(cfg.https);
    assert_eq!(cfg.server_name, "Example");
    assert_eq!(selfhosted.state.app_config.effective_server_hosts().await, ["alias.example.test"]);
    let mut with_file_key = file.clone();
    with_file_key["crypto"] = json!({"privateKey": "example-key"});
    with_file_key["server"] = json!({"externalUrl": "https://file.example.test", "hosts": ["file-alias.example.test"]});
    std::fs::write(&path, with_file_key.to_string()).unwrap();
    let file_boot = boot(cli.clone()).await;
    assert_eq!(file_boot.state.config.load().external_url, "https://file.example.test");
    assert_eq!(file_boot.state.app_config.effective_server_hosts().await, ["file-alias.example.test"]);
    let preferred = boot(ServerCli {
      external_url: Some("http://cli.example.test".into()), search_enabled: Some(false),
      search_provider: Some("embedded".into()), private_key: Some("environment-key".into()),
      ..cli.clone()
    }).await;
    assert_eq!(preferred.state.config.load().external_url, "http://cli.example.test");
    assert!(!preferred.state.search.enabled());
    assert_eq!(preferred.state.auth.config().private_key, "example-key \n ");
    assert_eq!(preferred.state.app_config.get_internal_private_key().await.unwrap().as_deref(), Some("example-key \n "));
    assert_eq!(preferred.state.app_config.get_effective_app_config().await.unwrap()["server"]["externalUrl"], "http://cli.example.test");

    with_file_key.as_object_mut().unwrap().remove("server");
    std::fs::write(&path, with_file_key.to_string()).unwrap();
    let cloud = boot(ServerCli { deployment_mode: DeploymentModeArg::Cloud, role: Some(RoleArg::Graphql), ..cli.clone() }).await;
    assert!(!cloud.state.search.enabled());
    assert_eq!(cloud.state.auth.config().private_key, "example-key");
    assert_eq!(cloud.state.config.load().external_url, "http://localhost:3010");
    assert!(cloud.state.app_config.effective_server_hosts().await.is_empty());

    for (key, value) in [
      ("server.externalUrl", json!("https://admin.example.test")),
      ("server.hosts", json!(["admin-alias.example.test"])),
      ("indexer.enabled", json!(false)),
      ("indexer.provider.password", json!("test-new")),
    ] {
      let update = [AppConfigUpdate { key: key.into(), value: Some(value) }];
      assert!(cloud.state.app_config.update_app_config(None, &update).await.is_err(), "{key}");
      let effective = selfhosted.state.app_config.update_app_config(None, &update).await.unwrap();
      assert!(effective.pointer("/indexer/provider/password").is_none());
    }
    assert_eq!(selfhosted.state.app_config.effective_server_hosts().await, ["admin-alias.example.test"]);
    assert!(selfhosted.state.search.enabled());
    use tower::ServiceExt as _;
    for (origin, expected) in [
      ("https://alias.example.test", http::StatusCode::FORBIDDEN),
      ("https://admin-alias.example.test", http::StatusCode::NO_CONTENT),
    ] {
      let response = selfhosted.router.clone().oneshot(
        http::Request::builder().method("OPTIONS").uri("/sub/socket.io/")
          .header(http::header::ORIGIN, origin).body(axum::body::Body::empty()).unwrap(),
      ).await.unwrap();
      assert_eq!(response.status(), expected, "{origin}");
    }
    let restarted = boot(cli.clone()).await;
    assert!(!restarted.state.search.enabled());
    assert_eq!(restarted.state.config.load().external_url, "https://admin.example.test");

    std::fs::write(&path, "{}").unwrap();
    sqlx::query("DELETE FROM public.app_configs WHERE id = 'indexer' OR id LIKE 'indexer.%'")
      .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO public.app_configs (id, value, updated_at) VALUES
      ('indexer.enabled', 'false', now()), ('indexer.provider.type', '\"elasticsearch\"', now())")
      .execute(pool).await.unwrap();
    let disabled = boot(cli.clone()).await;
    assert!(!disabled.state.search.enabled());
    for (key, value) in [
      ("indexer.enabled", json!(true)),
      ("indexer.provider.type", json!("invalid")),
    ] {
      let err = disabled.state.app_config.update_app_config(None, &[AppConfigUpdate {
        key: key.into(), value: Some(value)
      }]).await.unwrap_err();
      assert!(matches!(err, server_types::DomainError::Validation(_)));
    }
    let stored = disabled.state.app_config.get_effective_app_config().await.unwrap();
    assert_eq!(stored["indexer"]["enabled"], false);
    assert_eq!(stored["indexer"]["provider"]["type"], "elasticsearch");
    sqlx::query("DELETE FROM public.app_configs WHERE id = 'crypto.privateKey'").execute(pool).await.unwrap();
    std::fs::write(&path, file.to_string()).unwrap();
    std::fs::write(dir.0.join("private.key"), " disk-key \n").unwrap();
    let disk = boot(cli).await;
    assert_eq!(disk.state.auth.config().private_key, " disk-key \n");
  });
}

#[test]
fn indexer_admin_validation_uses_startup_environment_and_role() {
  use clap::Parser as _;

  const CASE_ENV: &str = "AFFINE_INDEXER_ADMIN_TEST_CASE";
  if let Ok(case) = std::env::var(CASE_ENV) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .unwrap();
    runtime.block_on(async {
      let cli = ServerCli::try_parse_from(["affine-server"]).unwrap();
      drop_empty_prisma_table(&cli.database_url).await;
      affine_server::run_migrate(&cli).await.unwrap();
      let built = build_server(&cli, Arc::new(CommunityExtension::new()), CancellationToken::new())
        .await
        .unwrap();
      let app = &built.state.app_config;
      let valid = case == "endpoint";
      let input = [("indexer".into(), "enabled".into(), Some(json!(true)), false)];
      let dry_run = app.validate_app_config(&input).await.unwrap();
      assert_eq!(dry_run[0].valid, valid, "{case}: {:?}", dry_run[0].error);
      let saved = app
        .update_app_config(
          None,
          &[AppConfigUpdate {
            key: "indexer.enabled".into(),
            value: Some(json!(true)),
          }],
        )
        .await;
      if valid {
        saved.unwrap();
      } else {
        let reason = if case == "split-role" {
          "--role allinone"
        } else {
          "HTTP or HTTPS endpoint"
        };
        assert!(
          dry_run[0].error.as_deref().is_some_and(|error| error.contains(reason)),
          "{case}"
        );
        assert!(
          matches!(saved, Err(server_types::DomainError::Validation(error)) if error.contains(reason)),
          "{case}"
        );
      }
      let stored: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM public.app_configs WHERE id = 'indexer.enabled'")
          .fetch_optional(built.state.db.pool())
          .await
          .unwrap();
      assert_eq!(stored, valid.then_some(json!(true)), "{case}");
    });
    return;
  }

  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let template = cluster
    .ensure_template(&MigrationSet {
      migrations: vec![],
      digest: "indexer027600000001".into(),
    })
    .unwrap();
  let dir = TempDirGuard::new("affine-indexer-env");
  let path = dir.0.join("config.json");
  for (case, role, file, override_) in [
    (
      "missing-endpoint",
      "allinone",
      json!({}),
      Some(("AFFINE_INDEXER_PROVIDER", "elasticsearch")),
    ),
    (
      "endpoint",
      "allinone",
      json!({"indexer": {"provider": "elasticsearch"}}),
      Some(("AFFINE_SEARCH_ENDPOINT", "https://search.example.test")),
    ),
    ("split-role", "graphql", json!({}), None),
  ] {
    let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).unwrap();
    std::fs::write(&path, file.to_string()).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
      .args(["--exact", "indexer_admin_validation_uses_startup_environment_and_role"])
      .env(CASE_ENV, case)
      .env("DATABASE_URL", lease.url())
      .env("AFFINE_CONFIG_PATH", &path)
      .env("AFFINE_SERVER_ROLE", role)
      .env("AFFINE_DEPLOYMENT_MODE", "selfhosted");
    for key in [
      "AFFINE_INDEXER_ENABLED",
      "AFFINE_INDEXER_PROVIDER",
      "AFFINE_INDEXER_ENDPOINT",
      "AFFINE_SEARCH_ENABLED",
      "AFFINE_SEARCH_PROVIDER",
      "AFFINE_SEARCH_ENDPOINT",
    ] {
      child.env_remove(key);
    }
    if let Some((key, value)) = override_ {
      child.env(key, value);
    }
    let output = child.output().unwrap();
    assert!(
      output.status.success(),
      "{case}: {} {}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
  }
}

#[test]
fn migrate_subcommand_readonly_roles_and_runtime_config_guards() {
  let cluster = PgCluster::from_env_or_docker().expect("test postgres cluster");
  let migrations = MigrationSet {
    migrations: vec![],
    digest: "p1p2000000000001".into(),
  };
  let template = cluster.ensure_template(&migrations).expect("ensure empty template");
  let empty_boot_lease = cluster
    .lease(&template, DEFAULT_LEASE_TTL)
    .expect("lease empty boot db");
  let empty_boot_db_url = empty_boot_lease.url().to_owned();
  let lease = cluster.lease(&template, DEFAULT_LEASE_TTL).expect("lease db");
  let db_url = lease.url().to_owned();

  let rt = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("build tokio runtime");

  rt.block_on(async move {
    // 0. Brand-new empty DB `Selfhosted + Allinone` first boot succeeds without
    //    `relation "installed_licenses" does not exist` (OSS guard checks to_regclass first).
    drop_empty_prisma_table(&empty_boot_db_url).await;
    let empty_cfg_dir = TempDirGuard::new("affine-p1p2-empty-boot");
    let empty_cfg_path = empty_cfg_dir.0.join("config.json");
    std::fs::write(
      &empty_cfg_path,
      json!({ "deployment": { "type": "selfhosted" } }).to_string(),
    )
    .unwrap();
    let stop_empty = CancellationToken::new();
    let empty_srv = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Allinone),
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: empty_boot_db_url.clone(),
        config_path: Some(empty_cfg_path),
        ..ServerCli::default()
      },
      Arc::new(CommunityExtension::new()),
      stop_empty.clone(),
    )
    .await
    .expect("empty DB Selfhosted + Allinone first boot must succeed");
    stop_empty.cancel();
    empty_srv.join_handle.await.unwrap().unwrap();
    empty_srv.state.db.pool().close().await;

    drop_empty_prisma_table(&db_url).await;

    // 1. Split online role on empty DB fails read-only check with zero DDL writes.
    let pre_db = ServerDb::connect(DbConfig {
      database_url: db_url.clone(),
      channel: "canary".into(),
      role: ServerRole::Graphql,
      selfhosted: false,
      max_connections: 2,
      statement_timeout_ms: 5_000,
      tier_permits: [4, 2, 2, 1],
    })
    .await
    .expect("connect pre_db");
    assert!(
      pre_db.ensure_schema_ready().await.is_err(),
      "online role must reject uninitialized database"
    );
    let table_count: i64 =
      sqlx::query_scalar("SELECT count(*)::bigint FROM pg_tables WHERE schemaname = 'public'")
        .fetch_one(pre_db.pool())
        .await
        .expect("count public tables");
    assert_eq!(table_count, 0, "readonly check must perform zero DDL");
    pre_db.pool().close().await;

    // 2. `affine-server migrate` initializes fresh DB and is idempotent on repeat.
    let bin = env!("CARGO_BIN_EXE_affine-server");
    for run in ["fresh", "idempotent"] {
      let out = Command::new(bin)
        .args(["migrate", "--database-url", &db_url])
        .env_remove("AFFINE_CONFIG_PATH")
        .env_remove("AFFINE_DEPLOYMENT_MODE")
        .output()
        .expect("run affine-server migrate");
      assert!(
        out.status.success(),
        "migrate ({run}) failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
      );
    }

    // 3. Online roles (front/graphql/worker) start cleanly with a non-DDL database user.
    let admin_pool = sqlx::postgres::PgPoolOptions::new()
      .max_connections(2)
      .connect(&db_url)
      .await
      .expect("connect admin pg");
    let ro_role = format!("affine_noddl_{}", uuid::Uuid::new_v4().simple());
    sqlx::raw_sql(&format!(
      "CREATE ROLE {ro_role} LOGIN PASSWORD 'noddl_pass'; \
       REVOKE CREATE ON SCHEMA public FROM PUBLIC; \
       GRANT USAGE ON SCHEMA public TO {ro_role}; \
       GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ro_role};"
    ))
    .execute(&admin_pool)
    .await
    .expect("create non-DDL role");

    let mut noddl_url = url::Url::parse(&db_url).expect("parse db_url");
    noddl_url.set_username(&ro_role).expect("set ro username");
    noddl_url.set_password(Some("noddl_pass")).expect("set ro password");
    let noddl_db_url = noddl_url.to_string();

    for role in [ServerRole::Front, ServerRole::Graphql, ServerRole::Worker] {
      let role_db = ServerDb::connect(DbConfig {
        database_url: noddl_db_url.clone(),
        channel: "stable".into(),
        role,
        selfhosted: false,
        max_connections: 2,
        statement_timeout_ms: 5_000,
        tier_permits: [4, 2, 2, 1],
      })
      .await
      .expect("connect non-DDL role db");
      role_db
        .ensure_schema_ready()
        .await
        .unwrap_or_else(|e| panic!("role {role:?} readonly schema check failed without DDL privs: {e}"));
      role_db.pool().close().await;
    }

    // 4. Startup infrastructure keys cannot be overridden via shared DB `app_configs`.
    for (k, v) in [
      ("deployment.type", json!("selfhosted")),
      ("server.port", json!(9999)),
      ("server.listenAddr", json!("10.9.8.7")),
      ("server.externalUrl", json!("https://hijacked.example.test")),
      ("server.host", json!("hijacked.example.test")),
      ("redis.host", json!("hijacked-redis.internal")),
      ("indexer.enabled", json!(true)),
      (
        "storages.blob.storage",
        json!({ "provider": "fs", "bucket": "hijacked", "config": { "path": "/tmp/hijacked" } }),
      ),
      ("crypto.privateKey", json!("db-hijacked-key")),
      ("payment.stripe", json!({ "apiKey": "sk_hijacked" })),
      ("copilot.providers.profiles", json!([{ "id": "hijacked" }])),
      (
        "oauth.providers.google",
        json!({ "clientId": "db-poisoned-google", "clientSecret": "db-poisoned-secret" }),
      ),
      ("oauth.providers.github", json!({})),
      ("mailer.SMTP.host", json!("hijacked-smtp.internal")),
      ("mailer.SMTP.password", json!("hijacked-smtp-pass")),
      (
        "calendar.google",
        json!({ "clientId": "db-hijacked-cal-client", "clientSecret": "db-hijacked-cal-secret" }),
      ),
      (
        "captcha.config",
        json!({ "turnstile": { "siteKey": "db-hijacked-site-key", "secret": "db-hijacked-turnstile-secret" } }),
      ),
      ("telemetry.ga4.apiSecret", json!("hijacked-ga4-secret")),
      ("worker.concurrency", json!(99)),
    ] {
      sqlx::query(
        "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ($1, $2, now(), now())
         ON CONFLICT (id) DO UPDATE SET value = EXCLUDED.value",
      )
      .bind(k)
      .bind(v)
      .execute(&admin_pool)
      .await
      .expect("seed poisoned app_configs");
    }

    let cloud_db = ServerDb::connect(DbConfig {
      database_url: db_url.clone(),
      channel: "beta".into(),
      role: ServerRole::Graphql,
      selfhosted: false,
      max_connections: 2,
      statement_timeout_ms: 5_000,
      tier_permits: [4, 2, 2, 1],
    })
    .await
    .expect("connect cloud db");
    let baseline = RuntimeAppConfigBaseline {
      server: ServerRuntimeConfig {
        name: "AFFiNE Cloud Beta".into(),
        external_url: "https://beta.affine.example".into(),
        host: "beta.affine.example".into(),
        listen_addr: "0.0.0.0".into(),
        port: 3010,
        ..Default::default()
      },
      file_json: json!({
        "crypto": { "privateKey": "file-cloud-key" },
        "mailer": { "SMTP": { "host": "file-smtp.example", "password": "file-smtp-pass" } },
        "storages": { "blob": { "storage": { "provider": "fs", "bucket": "beta-blobs", "config": { "path": "/var/beta" } } } }
      }),
      ..Default::default()
    };
    let cloud_cfg_svc = AppConfigService::new(cloud_db.clone(), baseline.clone(), Arc::new(NoopEventPublisher::default()));
    let cloud_effective = cloud_cfg_svc.get_effective_app_config().await.expect("cloud effective cfg");
    assert_eq!(cloud_effective.pointer("/server/port"), Some(&json!(3010)));
    assert_eq!(cloud_effective.pointer("/server/listenAddr"), Some(&json!("0.0.0.0")));
    assert_eq!(
      cloud_effective.pointer("/server/externalUrl"),
      Some(&json!("https://beta.affine.example"))
    );
    assert_eq!(
      cloud_effective.pointer("/server/host"),
      Some(&json!("beta.affine.example"))
    );
    assert_eq!(cloud_effective.pointer("/indexer/enabled"), Some(&json!(false)));
    assert_eq!(
      cloud_effective.pointer("/mailer/SMTP/host"),
      Some(&json!("file-smtp.example"))
    );
    let internal_mailer = cloud_cfg_svc
      .get_internal_mailer_config()
      .await
      .expect("cloud internal mailer");
    assert_eq!(internal_mailer.pointer("/SMTP/host"), Some(&json!("file-smtp.example")));
    assert_eq!(
      internal_mailer.pointer("/SMTP/password"),
      Some(&json!("file-smtp-pass"))
    );
    assert_eq!(
      cloud_cfg_svc.get_internal_private_key().await.unwrap().as_deref(),
      Some("file-cloud-key")
    );
    let cloud_blob = cloud_cfg_svc
      .load_effective_blob_storage_config_uncached()
      .await
      .unwrap()
      .expect("file blob config");
    assert_eq!(cloud_blob["bucket"], json!("beta-blobs"));
    assert!(
      cloud_cfg_svc
        .update_app_config(
          None,
          &[AppConfigUpdate {
            key: "server.externalUrl".into(),
            value: Some(json!("https://other.example")),
          }]
        )
        .await
        .is_err(),
      "startup key server.externalUrl must not be mutable via app_configs"
    );

    // 4b. Cloud `clear` (value: None) must reject protected keys and roll back mixed batches.
    for protected_clear in [
      "oauth.providers.google",
      "crypto.privateKey",
      "storages.blob.storage",
      "indexer.enabled",
      "mailer.SMTP.host",
    ] {
      assert!(
        cloud_cfg_svc
          .update_app_config(
            None,
            &[AppConfigUpdate {
              key: protected_clear.into(),
              value: None,
            }]
          )
          .await
          .is_err(),
        "cloud clear must reject {protected_clear}"
      );
      let still_present: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM app_configs WHERE id = $1)")
        .bind(protected_clear)
        .fetch_one(&admin_pool)
        .await
        .expect("check protected row still present");
      assert!(still_present, "protected row {protected_clear} must not be deleted");
    }
    assert!(
      cloud_cfg_svc
        .update_app_config(
          None,
          &[
            AppConfigUpdate {
              key: "auth.allowSignup".into(),
              value: Some(json!(false)),
            },
            AppConfigUpdate {
              key: "oauth.providers.google".into(),
              value: None,
            },
          ]
        )
        .await
        .is_err(),
      "mixed batch with forbidden clear must fail"
    );
    let signup_row_exists: bool =
      sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM app_configs WHERE id = 'auth.allowSignup')")
        .fetch_one(&admin_pool)
        .await
        .expect("check mixed batch rollback");
    assert!(!signup_row_exists, "mixed batch failure must roll back auth.allowSignup");
    cloud_db.pool().close().await;

    // SelfHosted legal clear on oauth.providers.google succeeds.
    let sh_db = ServerDb::connect(DbConfig {
      database_url: db_url.clone(),
      channel: "stable".into(),
      role: ServerRole::Allinone,
      selfhosted: true,
      max_connections: 2,
      statement_timeout_ms: 5_000,
      tier_permits: [4, 2, 2, 1],
    })
    .await
    .expect("connect selfhosted db");
    let sh_cfg_svc = AppConfigService::new(sh_db.clone(), baseline.clone(), Arc::new(NoopEventPublisher::default()));
    sh_cfg_svc
      .update_app_config(
        None,
        &[AppConfigUpdate {
          key: "oauth.providers.google".into(),
          value: None,
        }],
      )
      .await
      .expect("selfhosted legal clear on oauth.providers.google must succeed");
    sh_db.pool().close().await;

    // Clean up poisoned app_configs rows before server startup checks.
    sqlx::query("DELETE FROM app_configs")
      .execute(&admin_pool)
      .await
      .expect("clean app_configs");

    // 5. SelfHosted `private.key` loading + AFFINE_SERVER_HOST FQDN vs LISTEN_ADDR + external URL matrix.
    let key_dir = TempDirGuard::new("affine-p1p2-key");
    let cfg_path = key_dir.0.join("config.json");
    let key_path = key_dir.0.join("private.key");
    let persisted_key = "selfhost-persisted-key-v0275-exact-bytes\n";
    std::fs::write(&cfg_path, json!({ "deployment": { "type": "selfhosted" } }).to_string()).unwrap();
    std::fs::write(&key_path, persisted_key).unwrap();

    let built = build_server(
      &ServerCli {
        role: Some(RoleArg::Allinone),
        host: Some("affine.example.com".into()),
        https: Some(true),
        listen_addr: Some("127.0.0.1".into()),
        port: 41234,
        database_url: db_url.clone(),
        config_path: Some(cfg_path.clone()),
        private_key: None,
        ..ServerCli::default()
      },
      Arc::new(CommunityExtension::new()),
      CancellationToken::new(),
    )
    .await
    .expect("build_server with domain host and private.key");
    assert_eq!(built.state.auth.config().private_key, persisted_key);
    assert_eq!(
      built.state.config.load().app_config_baseline.server.host,
      "affine.example.com"
    );
    assert_eq!(
      built.state.config.load().external_url,
      "https://affine.example.com",
      "FQDN with https=true must not append internal listening port"
    );
    assert_eq!(
      built.state.config.load().app_config_baseline.server.external_url,
      "https://affine.example.com"
    );
    let cal_ct = encrypt_token(persisted_key, "caldav-secret-token").expect("encrypt");
    let loaded_cal_key = built
      .state
      .config
      .load()
      .calendar_fallback_private_key
      .clone()
      .expect("calendar fallback private key");
    assert_eq!(
      decrypt_token(&loaded_cal_key, &cal_ct).expect("decrypt with loaded private.key"),
      "caldav-secret-token"
    );
    built.state.db.pool().close().await;

    // External URL matrix: localhost / 127.0.0.1 / ::1 include port; explicit externalUrl wins.
    for (host, https, port, explicit, expected) in [
      (Some("beta.affine.pro"), Some(true), 3010, None, "https://beta.affine.pro"),
      (Some("beta.affine.pro"), Some(true), 49999, None, "https://beta.affine.pro"),
      (
        Some("beta.affine.pro"),
        Some(false),
        3010,
        Some("https://override.affine.pro/sub"),
        "https://override.affine.pro/sub",
      ),
      (Some("localhost"), Some(false), 3010, None, "http://localhost:3010"),
      (Some("127.0.0.1"), Some(false), 4011, None, "http://127.0.0.1:4011"),
      (Some("::1"), Some(true), 4012, None, "https://[::1]:4012"),
    ] {
      let b = build_server(
        &ServerCli {
          role: Some(RoleArg::Allinone),
          host: host.map(str::to_owned),
          https,
          external_url: explicit.map(str::to_owned),
          listen_addr: Some("127.0.0.1".into()),
          port,
          database_url: db_url.clone(),
          config_path: Some(cfg_path.clone()),
          ..ServerCli::default()
        },
        Arc::new(CommunityExtension::new()),
        CancellationToken::new(),
      )
      .await
      .expect("build_server for external URL matrix");
      assert_eq!(b.state.config.load().external_url, expected);
      assert_eq!(b.state.config.load().app_config_baseline.server.external_url, expected);
      b.state.db.pool().close().await;
    }

    // 5b. SelfHosted DB `crypto.privateKey` takes precedence over an unreadable `private.key` file.
    #[cfg(unix)]
    {
      let unreadable_dir = TempDirGuard::new("affine-p1p2-unreadable-key");
      let un_cfg_path = unreadable_dir.0.join("config.json");
      let un_key_path = unreadable_dir.0.join("private.key");
      std::fs::write(&un_cfg_path, json!({ "deployment": { "type": "selfhosted" } }).to_string()).unwrap();
      std::fs::write(&un_key_path, "unreadable-disk-key").unwrap();
      std::fs::set_permissions(&un_key_path, std::fs::Permissions::from_mode(0o000)).unwrap();

      sqlx::query(
        "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ('crypto.privateKey', $1, now(), now())
         ON CONFLICT (id) DO UPDATE SET value = EXCLUDED.value",
      )
      .bind(json!("db-authoritative-key"))
      .execute(&admin_pool)
      .await
      .expect("seed db crypto.privateKey");

      let db_key_built = build_server(
        &ServerCli {
          role: Some(RoleArg::Allinone),
          listen_addr: Some("127.0.0.1".into()),
          port: 0,
          database_url: db_url.clone(),
          config_path: Some(un_cfg_path.clone()),
          private_key: None,
          ..ServerCli::default()
        },
        Arc::new(CommunityExtension::new()),
        CancellationToken::new(),
      )
      .await
      .expect("SelfHosted with DB crypto.privateKey must not be blocked by unreadable private.key");
      assert_eq!(db_key_built.state.auth.config().private_key, "db-authoritative-key");
      db_key_built.state.db.pool().close().await;

      sqlx::query("DELETE FROM app_configs WHERE id = 'crypto.privateKey'")
        .execute(&admin_pool)
        .await
        .expect("cleanup db crypto.privateKey");
      let _ = std::fs::set_permissions(&un_key_path, std::fs::Permissions::from_mode(0o600));
    }

    // 6. `ServerFeature::SelfhostedPro` + `deployment.type = "cloud"` via Pro extension.
    // 6a. Community selfhosted: no SelfhostedPro.
    let stop_oss = CancellationToken::new();
    let oss_srv = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Allinone),
        host: Some("affine.example.com".into()),
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        config_path: Some(cfg_path.clone()),
        ..ServerCli::default()
      },
      Arc::new(CommunityExtension::new()),
      stop_oss.clone(),
    )
    .await
    .expect("start community selfhosted with empty installed_licenses");
    let oss_resp = graphql_post(oss_srv.addr, "{ serverConfig { features } }").await;
    let oss_features = oss_resp["data"]["serverConfig"]["features"].as_array().unwrap();
    assert!(
      !oss_features.iter().any(|f| f.as_str() == Some("SelfhostedPro")),
      "CommunityExtension must not advertise SelfhostedPro: {oss_features:?}"
    );
    assert!(
      oss_features.iter().any(|f| f.as_str() == Some("SelfhostedOss")),
      "CommunityExtension must advertise SelfhostedOss in Selfhosted mode: {oss_features:?}"
    );
    stop_oss.cancel();
    oss_srv.join_handle.await.unwrap().unwrap();
    oss_srv.state.db.pool().close().await;

    // 6b. Pro selfhosted: advertises SelfhostedPro.
    let stop_pro = CancellationToken::new();
    let pro_ext = Arc::new(ProTestExtension {
      inner: CommunityExtension::new(),
      allow_cloud: true,
      selfhosted_pro: true,
    });
    let pro_srv = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Allinone),
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        config_path: Some(cfg_path.clone()),
        ..ServerCli::default()
      },
      Arc::clone(&pro_ext) as Arc<dyn ServerExtension>,
      stop_pro.clone(),
    )
    .await
    .expect("start pro selfhosted");
    let pro_resp = graphql_post(pro_srv.addr, "{ serverConfig { features } }").await;
    let pro_features = pro_resp["data"]["serverConfig"]["features"].as_array().unwrap();
    assert!(
      pro_features.iter().any(|f| f.as_str() == Some("SelfhostedPro")),
      "Pro extension must advertise SelfhostedPro in Selfhosted mode: {pro_features:?}"
    );
    assert!(
      !pro_features.iter().any(|f| f.as_str() == Some("SelfhostedOss")),
      "Pro extension must not advertise SelfhostedOss in Selfhosted mode: {pro_features:?}"
    );
    stop_pro.cancel();
    pro_srv.join_handle.await.unwrap().unwrap();
    pro_srv.state.db.pool().close().await;

    // 6c. `deployment.type = "cloud"` allowed for Pro extension, rejected for Community;
    //     Cloud requires explicit split role, ignores unreadable host private.key, and
    //     keeps OAuth display/login/callback strictly on local file baseline (never DB).
    let cloud_dir = TempDirGuard::new("affine-p1p2-cloud");
    let cloud_cfg_path = cloud_dir.0.join("cloud.json");
    let cloud_unreadable_key = cloud_dir.0.join("private.key");
    std::fs::write(
      &cloud_cfg_path,
      json!({
        "deployment": { "type": "cloud" },
        "server": { "host": "beta.affine.pro", "https": true },
        "oauth": {
          "providers": {
            "google": {
              "clientId": "cloud-file-google-id",
              "clientSecret": "cloud-file-google-secret"
            }
          }
        },
        "calendar": {
          "google": {
            "clientId": "cloud-file-cal-client",
            "clientSecret": "cloud-file-cal-secret"
          }
        },
        "captcha": {
          "enabled": true,
          "config": {
            "turnstile": {
              "siteKey": "cloud-file-turnstile-site-key",
              "secret": "cloud-file-turnstile-secret"
            }
          }
        }
      })
      .to_string(),
    )
    .unwrap();
    std::fs::write(&cloud_unreadable_key, "should-never-be-read-in-cloud").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&cloud_unreadable_key, std::fs::Permissions::from_mode(0o000)).unwrap();

    // Seed poisoned DB OAuth, calendar.google, and captcha.config rows.
    for (k, v) in [
      (
        "oauth.providers.google",
        json!({ "clientId": "db-other-google-id", "clientSecret": "db-other-secret" }),
      ),
      ("oauth.providers.github", json!({})),
      (
        "calendar.google",
        json!({ "clientId": "db-other-cal-client", "clientSecret": "db-other-cal-secret" }),
      ),
      (
        "captcha.config",
        json!({ "turnstile": { "siteKey": "db-other-site-key", "secret": "db-other-secret" } }),
      ),
    ] {
      sqlx::query(
        "INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ($1, $2, now(), now())
         ON CONFLICT (id) DO UPDATE SET value = EXCLUDED.value",
      )
      .bind(k)
      .bind(v)
      .execute(&admin_pool)
      .await
      .expect("seed poisoned cloud oauth rows");
    }

    let comm_cloud_err = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Graphql),
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        config_path: Some(cloud_cfg_path.clone()),
        ..ServerCli::default()
      },
      Arc::new(CommunityExtension::new()),
      CancellationToken::new(),
    )
    .await
    .err()
    .expect("community must reject deployment.type = cloud");
    assert!(matches!(comm_cloud_err, ServerError::InvalidConfig(_)));

    // Cloud missing role and Cloud + Allinone both rejected.
    for bad_role in [None, Some(RoleArg::Allinone)] {
      let role_err = serve_with_extension(
        ServerCli {
          role: bad_role,
          listen_addr: Some("127.0.0.1".into()),
          port: 0,
          database_url: db_url.clone(),
          config_path: Some(cloud_cfg_path.clone()),
          ..ServerCli::default()
        },
        Arc::clone(&pro_ext) as Arc<dyn ServerExtension>,
        CancellationToken::new(),
      )
      .await
      .err()
      .expect("cloud without explicit split role must fail");
      assert!(matches!(role_err, ServerError::InvalidConfig(_)));
    }

    let stop_cloud = CancellationToken::new();
    let cloud_srv = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Graphql),
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        config_path: Some(cloud_cfg_path.clone()),
        ..ServerCli::default()
      },
      Arc::clone(&pro_ext) as Arc<dyn ServerExtension>,
      stop_cloud.clone(),
    )
    .await
    .expect("pro extension starts cleanly in deployment.type = cloud despite unreadable private.key");
    assert_eq!(cloud_srv.state.config.load().deployment_mode, DeploymentMode::Cloud);
    assert_eq!(cloud_srv.state.config.load().external_url, "https://beta.affine.pro");
    let cloud_resp = graphql_post(cloud_srv.addr, "{ serverConfig { features oauthProviders } }").await;
    let cloud_features = cloud_resp["data"]["serverConfig"]["features"].as_array().unwrap();
    assert!(
      !cloud_features.iter().any(|f| f.as_str() == Some("SelfhostedPro")),
      "Cloud mode must not advertise SelfhostedPro: {cloud_features:?}"
    );
    assert!(
      !cloud_features.iter().any(|f| f.as_str() == Some("SelfhostedOss")),
      "Cloud mode must not advertise SelfhostedOss: {cloud_features:?}"
    );
    let gql_oauth: Vec<&str> = cloud_resp["data"]["serverConfig"]["oauthProviders"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|v| v.as_str())
      .collect();
    assert_eq!(gql_oauth, vec!["Google"]);
    assert_eq!(
      cloud_srv.state.auth.available_oauth_providers().await.unwrap(),
      vec!["google".to_owned()]
    );
    let preflight = cloud_srv
      .state
      .auth
      .oauth_preflight(OAuthPreflightInput {
        provider: "google".into(),
        client: "web".into(),
        client_nonce: "test-nonce-12345678".into(),
        client_version: None,
        redirect_uri: Some("https://beta.affine.pro/".into()),
        callback_url: format!("{}/oauth/callback", cloud_srv.state.config.load().external_url),
        redirect_base_url: cloud_srv.state.config.load().external_url.clone(),
        redirect_allowed_origins: vec!["https://beta.affine.pro".into()],
        redirect_trusted_domains: vec![],
      })
      .await
      .expect("cloud oauth preflight must use local file baseline");
    assert!(
      preflight.url.contains("client_id=cloud-file-google-id"),
      "oauth preflight must use file clientId, not DB override: {}",
      preflight.url
    );
    assert!(
      preflight
        .url
        .contains("redirect_uri=https%3A%2F%2Fbeta.affine.pro%2Foauth%2Fcallback"),
      "oauth preflight callback must omit internal listening port: {}",
      preflight.url
    );
    // Calendar and Captcha real loaders must also return local file baseline in Cloud mode.
    let cloud_calendar: serde_json::Value = cloud_srv
      .state
      .calendar
      .load_provider_config("google")
      .await
      .expect("load cloud calendar config");
    assert_eq!(cloud_calendar["clientId"], "cloud-file-cal-client");
    let cloud_captcha_cfg = server_domain::auth::captcha::load_effective_captcha_config_with_file(
      &cloud_srv.state.db,
      Some(&cloud_srv.state.config.load().app_config_baseline.file_json),
    )
    .await
    .expect("load cloud captcha config");
    assert_eq!(
      cloud_captcha_cfg.config.turnstile.site_key,
      "cloud-file-turnstile-site-key"
    );
    stop_cloud.cancel();
    cloud_srv.join_handle.await.unwrap().unwrap();
    cloud_srv.state.db.pool().close().await;
    #[cfg(unix)]
    let _ = std::fs::set_permissions(&cloud_unreadable_key, std::fs::Permissions::from_mode(0o600));
    sqlx::query("DELETE FROM app_configs")
      .execute(&admin_pool)
      .await
      .expect("cleanup cloud oauth app_configs");

    // 7. The community server starts only when each installed license has expired. A database that
    //    skips the schema check gets the same guard. A row without a payload counts as a license.
    for (key, expired_at, starts) in [
      ("lic-expired", "clock_timestamp() - interval '1 day'", true),
      ("lic-no-expiry", "NULL", false),
      ("lic-active", "clock_timestamp() + interval '30 days'", false),
    ] {
      sqlx::raw_sql(&format!(
        "DELETE FROM installed_licenses;
         INSERT INTO installed_licenses (key, workspace_id, quantity, recurring, installed_at, validate_key, validated_at, expired_at)
         VALUES ('{key}', 'ws-licensed', 20, 'yearly', now(), 'vk', now(), {expired_at})"
      ))
      .execute(&admin_pool)
      .await
      .expect("insert license");
      for skip_schema_check in [false, true] {
        let stop = CancellationToken::new();
        let started = serve_with_extension(
          ServerCli {
            role: Some(RoleArg::Allinone),
            deployment_mode: DeploymentModeArg::Selfhosted,
            listen_addr: Some("127.0.0.1".into()),
            port: 0,
            database_url: db_url.clone(),
            config_path: Some(cfg_path.clone()),
            skip_schema_check,
            ..ServerCli::default()
          },
          Arc::new(CommunityExtension::new()),
          stop.clone(),
        )
        .await;
        match started {
          Ok(server) => {
            assert!(starts, "{key} (skip_schema_check={skip_schema_check}) must block the start");
            stop.cancel();
            server.join_handle.await.unwrap().unwrap();
            server.state.db.pool().close().await;
          }
          Err(err) => assert!(
            !starts
              && matches!(err, ServerError::InvalidConfig(ref msg) if msg.contains(OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE)),
            "{key} (skip_schema_check={skip_schema_check}): {err}"
          ),
        }
      }
    }

    let stop_pro_lic = CancellationToken::new();
    let pro_lic_srv = serve_with_extension(
      ServerCli {
        role: Some(RoleArg::Allinone),
        deployment_mode: DeploymentModeArg::Selfhosted,
        listen_addr: Some("127.0.0.1".into()),
        port: 0,
        database_url: db_url.clone(),
        config_path: Some(cfg_path.clone()),
        ..ServerCli::default()
      },
      pro_ext as Arc<dyn ServerExtension>,
      stop_pro_lic.clone(),
    )
    .await
    .expect("Pro extension must start cleanly with active commercial license");
    stop_pro_lic.cancel();
    pro_lic_srv.join_handle.await.unwrap().unwrap();
    pro_lic_srv.state.db.pool().close().await;

    // Cleanup test role.
    let _ = sqlx::raw_sql(&format!(
      "REASSIGN OWNED BY {ro_role} TO CURRENT_USER; DROP OWNED BY {ro_role}; DROP ROLE IF EXISTS {ro_role};"
    ))
    .execute(&admin_pool)
    .await;
    admin_pool.close().await;
  });
}

#[test]
fn migrate_cli_enforces_oss_commercial_license_downgrade_guard_before_ddl() {
  let cluster = PgCluster::from_env_or_docker().expect("PG16 cluster required");
  let empty_migrations = MigrationSet::from_migrations(Vec::new());
  let empty_template = cluster
    .ensure_template(&empty_migrations)
    .expect("ensure empty template");
  let legacy_migrations_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../server/migrations");
  let legacy_migrations = MigrationSet::load(&legacy_migrations_dir).expect("load v0.27.5 prisma migrations");
  let legacy_template = cluster
    .ensure_template(&legacy_migrations)
    .expect("ensure v0.27.5 legacy template");
  let bin = env!("CARGO_BIN_EXE_affine-server");

  let cases = [
    (
      "active_future_license",
      Some("clock_timestamp() + interval '30 days'"),
      false,
    ),
    ("active_null_expiry_license", Some("NULL"), false),
    (
      "expired_license_only",
      Some("clock_timestamp() - interval '1 day'"),
      true,
    ),
    ("empty_fresh_db", None, true),
  ];
  let leases: Vec<_> = cases
    .iter()
    .map(|(_, expired_expr, _)| {
      let tpl = if expired_expr.is_some() {
        &legacy_template
      } else {
        &empty_template
      };
      cluster.lease(tpl, DEFAULT_LEASE_TTL).expect("lease db")
    })
    .collect();
  let db_urls: Vec<String> = leases.iter().map(|l| l.url().to_owned()).collect();

  let rt = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("tokio runtime");

  rt.block_on(async move {
    for ((case_name, expired_expr, expect_success), db_url) in cases.into_iter().zip(db_urls) {
      if expired_expr.is_none() {
        drop_empty_prisma_table(&db_url).await;
      }

      let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url)
        .await
        .expect("connect test db");

      if let Some(expr) = expired_expr {
        let mut tx = pool.begin().await.expect("begin seed tx");
        sqlx::raw_sql(
          "CREATE TABLE IF NOT EXISTS storage_reconciliation_checkpoints (
             kind TEXT NOT NULL,
             scope TEXT NOT NULL,
             status TEXT NOT NULL,
             cursor JSONB NOT NULL DEFAULT '{}',
             last_key TEXT,
             last_sid INTEGER,
             completed_at TIMESTAMPTZ(3),
             updated_at TIMESTAMPTZ(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
             metadata JSONB NOT NULL DEFAULT '{}',
             PRIMARY KEY (kind, scope)
           );
           INSERT INTO storage_reconciliation_checkpoints (kind, scope, status, completed_at)
           VALUES ('schema_baseline_0275', 'global', 'completed', now())
           ON CONFLICT (kind, scope) DO UPDATE SET status = 'completed';",
        )
        .execute(&mut *tx)
        .await
        .expect("seed schema_baseline_0275 checkpoint");
        server_db::phase_a_compat::bootstrap::seed_fresh_0275_bootstrap_markers(&mut tx)
          .await
          .expect("seed v0.27.5 baseline markers");
        sqlx::raw_sql(&format!(
          "INSERT INTO public.installed_licenses (key, workspace_id, quantity, recurring, installed_at, validate_key, validated_at, expired_at)
           VALUES ('{case_name}', 'ws-legacy', 20, 'yearly', now(), 'vk', now(), {expr});"
        ))
        .execute(&mut *tx)
        .await
        .expect("seed installed_licenses row");
        tx.commit().await.expect("commit seed tx");
      }

      let out = Command::new(bin)
        .args(["migrate", "--database-url", &db_url])
        .env("AFFINE_SERVER_VERSION", "0.27.6")
        .env("AFFINE_CHANNEL", "beta")
        .env_remove("AFFINE_CONFIG_PATH")
        .env_remove("AFFINE_DEPLOYMENT_MODE")
        .output()
        .expect("run affine-server migrate");

      let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
      );

      let has_admin_audit: bool =
        sqlx::query_scalar("SELECT to_regclass('public.admin_audit_logs') IS NOT NULL")
          .fetch_one(&pool)
          .await
          .expect("check admin_audit_logs");
      let has_native_migrations: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.native_schema_migrations') IS NOT NULL
             OR to_regclass('public._affine_schema_migrations') IS NOT NULL",
      )
      .fetch_one(&pool)
      .await
      .expect("check native schema migration tables");

      if expect_success {
        assert!(out.status.success(), "{case_name} should succeed: {combined}");
        assert!(
          has_admin_audit,
          "{case_name} should create admin_audit_logs after migrate"
        );
      } else {
        assert!(
          !out.status.success(),
          "{case_name} must fail before DDL: {combined}"
        );
        assert!(
          combined.contains(OSS_COMMERCIAL_LICENSE_GUARD_MESSAGE),
          "{case_name} must emit downgrade guard message: {combined}"
        );
        assert!(
          !has_admin_audit && !has_native_migrations,
          "{case_name} must write zero native DDL (admin_audit_logs={has_admin_audit}, _affine_schema_migrations={has_native_migrations})"
        );
      }
      pool.close().await;
    }
  });
}

#[test]
fn server_version_and_channel_propagate_to_info_and_server_config() {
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
    drop_empty_prisma_table(&db_url).await;
    let db = ServerDb::connect(DbConfig {
      database_url: db_url.clone(),
      channel: "stable".into(),
      role: ServerRole::Allinone,
      selfhosted: true,
      max_connections: 2,
      statement_timeout_ms: 10_000,
      tier_permits: [4, 2, 2, 1],
    })
    .await
    .expect("connect db");
    db.migrate_schema().await.expect("migrate schema");
    db.pool().close().await;

    for (version_in, channel_in, expected_version, expected_channel) in [
      ("0.27.6", Some("beta"), "0.27.6", "beta"),
      ("", None, "0.27.6", "canary"),
    ] {
      let stop = CancellationToken::new();
      let srv = serve_with_extension(
        ServerCli {
          role: Some(RoleArg::Allinone),
          deployment_mode: DeploymentModeArg::Selfhosted,
          listen_addr: Some("127.0.0.1".into()),
          port: 0,
          database_url: db_url.clone(),
          server_version: version_in.to_owned(),
          channel: channel_in.map(str::to_owned),
          ..ServerCli::default()
        },
        Arc::new(CommunityExtension::new()),
        stop.clone(),
      )
      .await
      .expect("start server");

      let req = "GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
      let mut stream = tokio::net::TcpStream::connect(srv.addr).await.expect("connect /info");
      stream.write_all(req.as_bytes()).await.expect("write /info");
      let mut resp = String::new();
      stream.read_to_string(&mut resp).await.expect("read /info");
      let (_, body) = resp.split_once("\r\n\r\n").expect("split /info");
      let info: serde_json::Value = serde_json::from_str(body).expect("parse /info json");
      assert_eq!(info["compatibility"], expected_version);
      assert_eq!(info["message"], format!("AFFiNE {expected_version} Server"));

      let gql = graphql_post(srv.addr, "{ serverConfig { version } }").await;
      assert_eq!(gql["data"]["serverConfig"]["version"], expected_version);

      let runtime_channel = srv.state.config.load().channel.clone();
      if channel_in.is_some() {
        assert_eq!(runtime_channel, expected_channel);
      } else {
        assert!(
          runtime_channel == "canary" || runtime_channel == "production",
          "unexpected default channel: {runtime_channel}"
        );
      }

      stop.cancel();
      srv.join_handle.await.unwrap().unwrap();
      srv.state.db.pool().close().await;
    }
  });
}
