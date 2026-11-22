//! `sendTestEmail` keeps the `v0.27.5` input, reuses the stored SMTP password
//! only for the stored host, port, username and TLS check, and reports coarse
//! errors without SMTP server replies.

use std::sync::{
  Arc, Mutex,
  atomic::{AtomicUsize, Ordering},
};

use axum::body::Body;
use base64::Engine as _;
use http::{Request, header};
use serde_json::{Value, json};
use server_db::{DbConfig, ServerDb};
use server_domain::users::ADMIN_FEATURE_NAME;
use server_http::{AppState, RuntimeConfig, build_router};
use server_spi::CommunityExtension;
use server_types::ServerRole;
use tokio::{
  io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
  net::TcpListener,
};
use tower::ServiceExt as _;

const STORED_PASSWORD: &str = "stored-smtp-secret-58";
const LEAKY_BANNER: &str = "relay.corp.internal 10.20.30.40 pass=hunter2";
const PASSWORD_REQUIRED: &str = "Enter the SMTP password for this host, port, username and TLS setting.";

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

/// Plaintext SMTP server that records each connection and each `AUTH PLAIN`
/// `(username, password)` pair. `auth_reply` answers every `AUTH`.
#[derive(Clone)]
struct MockSmtp {
  port: u16,
  connections: Arc<AtomicUsize>,
  credentials: Arc<Mutex<Vec<(String, String)>>>,
}

impl MockSmtp {
  async fn start(auth_reply: String) -> Self {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock = Self {
      port: listener.local_addr().unwrap().port(),
      connections: Arc::default(),
      credentials: Arc::default(),
    };
    let recorder = mock.clone();
    tokio::spawn(async move {
      loop {
        let (stream, _) = listener.accept().await.unwrap();
        recorder.connections.fetch_add(1, Ordering::SeqCst);
        let credentials = Arc::clone(&recorder.credentials);
        let auth_reply = auth_reply.clone();
        tokio::spawn(async move {
          let (read, mut write) = stream.into_split();
          let mut read = BufReader::new(read);
          write.write_all(b"220 mock ESMTP\r\n").await.unwrap();
          loop {
            let mut line = String::new();
            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
              return;
            }
            let command = line.trim_end();
            let upper = command.to_ascii_uppercase();
            let reply = if upper.starts_with("EHLO") {
              "250-mock\r\n250 AUTH PLAIN\r\n".to_owned()
            } else if upper.starts_with("AUTH PLAIN ") {
              let decoded = base64::engine::general_purpose::STANDARD
                .decode(&command["AUTH PLAIN ".len()..])
                .unwrap();
              let parts: Vec<String> = decoded
                .split(|b| *b == 0)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect();
              credentials.lock().unwrap().push((parts[1].clone(), parts[2].clone()));
              auth_reply.clone()
            } else if upper == "DATA" {
              write.write_all(b"354 go ahead\r\n").await.unwrap();
              loop {
                let mut data = String::new();
                if read.read_line(&mut data).await.unwrap_or(0) == 0 || data == ".\r\n" {
                  break;
                }
              }
              "250 queued\r\n".to_owned()
            } else if upper == "QUIT" {
              let _ = write.write_all(b"221 bye\r\n").await;
              return;
            } else {
              "250 OK\r\n".to_owned()
            };
            write.write_all(reply.as_bytes()).await.unwrap();
          }
        });
      }
    });
    mock
  }

  fn credentials(&self) -> Vec<(String, String)> {
    self.credentials.lock().unwrap().clone()
  }
}

async fn app_with_stored_smtp(db_url: &str, smtp_port: u16) -> (ServerDb, axum::Router) {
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
  sqlx::query("INSERT INTO app_configs (id, value, created_at, updated_at) VALUES ('mailer.SMTP', $1, now(), now())")
    .bind(json!({
      "host": "127.0.0.1",
      "port": smtp_port,
      "username": "ops",
      "password": STORED_PASSWORD,
      "ignoreTLS": false,
      "sender": "AFFiNE <noreply@affine.test>",
    }))
    .execute(db.pool())
    .await
    .unwrap();
  let state = AppState::new(
    db.clone(),
    None,
    RuntimeConfig {
      role: ServerRole::Allinone,
      ..RuntimeConfig::default()
    },
    Arc::new(CommunityExtension::new()),
  );
  (db, build_router(state))
}

async fn seed_admin_cookie(db: &ServerDb) -> String {
  let user_id = uuid::Uuid::new_v4().to_string();
  let session_id = uuid::Uuid::new_v4().to_string();
  sqlx::query("INSERT INTO users (id, name, email, registered, disabled) VALUES ($1, 'Admin', $2, true, false)")
    .bind(&user_id)
    .bind(format!("admin-{user_id}@affine.test"))
    .execute(db.pool())
    .await
    .unwrap();
  sqlx::query("INSERT INTO user_features (user_id, name, type, reason, activated) VALUES ($1, $2, 0, 'test', true)")
    .bind(&user_id)
    .bind(ADMIN_FEATURE_NAME)
    .execute(db.pool())
    .await
    .unwrap();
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
  format!("affine_session={session_id}; affine_user_id={user_id}")
}

/// Returns `Ok(true)` or the first GraphQL error message.
async fn send_test_email(app: &axum::Router, cookie: &str, config: Value) -> Result<bool, String> {
  let body = json!({
    "query": "mutation($config: JSONObject!) { sendTestEmail(config: $config) }",
    "variables": { "config": config },
  });
  let req = Request::builder()
    .method("POST")
    .uri("/graphql")
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::COOKIE, cookie)
    .body(Body::from(body.to_string()))
    .unwrap();
  let resp = app.clone().oneshot(req).await.unwrap();
  let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
  let value: Value = serde_json::from_slice(&bytes).unwrap();
  match value["errors"][0]["message"].as_str() {
    Some(message) => Err(message.to_owned()),
    None => Ok(value["data"]["sendTestEmail"].as_bool().unwrap()),
  }
}

fn smtp(host: &str, port: u16, username: &str, password: Option<&str>, ignore_tls: bool) -> Value {
  let mut config = json!({
    "host": host,
    "port": port,
    "username": username,
    "ignoreTLS": ignore_tls,
    "sender": "AFFiNE <noreply@affine.test>",
  });
  if let Some(password) = password {
    config["password"] = json!(password);
  }
  config
}

#[test]
fn send_test_email_reuses_the_stored_password_only_for_the_stored_server() {
  with_migrated_db(|db_url| async move {
    let mock = MockSmtp::start("235 ok\r\n".into()).await;
    let (db, app) = app_with_stored_smtp(&db_url, mock.port).await;
    let p = mock.port;
    let stored = vec![("ops".to_owned(), STORED_PASSWORD.to_owned())];
    for (label, config, expected, credentials) in [
      (
        "same server",
        smtp("127.0.0.1", p, "ops", None, false),
        Ok(true),
        stored.clone(),
      ),
      (
        "same server, empty password",
        smtp("127.0.0.1", p, "ops", Some(""), false),
        Ok(true),
        stored,
      ),
      (
        "new host",
        smtp("localhost", p, "ops", None, false),
        Err(PASSWORD_REQUIRED.to_owned()),
        vec![],
      ),
      (
        "new username",
        smtp("127.0.0.1", p, "root", None, false),
        Err(PASSWORD_REQUIRED.to_owned()),
        vec![],
      ),
      (
        "TLS check off",
        smtp("127.0.0.1", p, "ops", None, true),
        Err(PASSWORD_REQUIRED.to_owned()),
        vec![],
      ),
      (
        "new host, typed password",
        smtp("localhost", p, "ops", Some("typed"), false),
        Ok(true),
        vec![("ops".to_owned(), "typed".to_owned())],
      ),
      (
        "new host, no username",
        smtp("localhost", p, "", None, false),
        Ok(true),
        vec![],
      ),
    ] {
      let cookie = seed_admin_cookie(&db).await;
      mock.credentials.lock().unwrap().clear();
      let connections = mock.connections.load(Ordering::SeqCst);
      assert_eq!(send_test_email(&app, &cookie, config).await, expected, "{label}");
      assert_eq!(mock.credentials(), credentials, "{label}");
      if expected.is_err() {
        assert_eq!(mock.connections.load(Ordering::SeqCst), connections, "{label}");
      }
    }
  });
}

#[test]
fn send_test_email_reports_coarse_errors_without_server_replies() {
  with_migrated_db(|db_url| async move {
    let mock = MockSmtp::start(format!("535 5.7.8 {LEAKY_BANNER}\r\n")).await;
    let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
      .unwrap()
      .local_addr()
      .unwrap()
      .port();
    let (db, app) = app_with_stored_smtp(&db_url, mock.port).await;
    for (label, config, expected) in [
      (
        "auth rejected",
        smtp("127.0.0.1", mock.port, "ops", None, false),
        "The SMTP server rejected the username or password.",
      ),
      (
        "connection refused",
        smtp("127.0.0.1", closed_port, "", None, false),
        "The server cannot connect to the SMTP server.",
      ),
      (
        "invalid sender",
        json!({ "host": "127.0.0.1", "port": mock.port, "sender": "not an address" }),
        "The SMTP configuration is not valid.",
      ),
    ] {
      let cookie = seed_admin_cookie(&db).await;
      let message = send_test_email(&app, &cookie, config).await.unwrap_err();
      assert_eq!(message, expected, "{label}");
      for leaked in [
        "relay.corp.internal",
        "10.20.30.40",
        "hunter2",
        STORED_PASSWORD,
        "127.0.0.1",
      ] {
        assert!(!message.contains(leaked), "{label}: {message}");
      }
    }
  });
}
