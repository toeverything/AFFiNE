use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::{Duration, Utc};
use server_db::{DbConfig, ServerDb};
use server_domain::calendar::caldav::{CalendarCaldavAuthType, CalendarCaldavConfig, CalendarCaldavProviderPreset};
use server_domain::calendar::crypto::{decrypt_token, encrypt_token};
use server_domain::calendar::sync::{
  SyncSubscriptionOptions, claim_due_for_sync, poll_due_calendar_subscriptions, sync_subscription,
};
use server_domain::calendar::{
  CalendarError, CalendarProviderName, CalendarService, LinkCaldavInput, TokenPatch, UpsertCalendarAccountParams,
  WorkspaceCalendarItemPatch,
};
use test_db_harness::pg::PgCluster;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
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

async fn connect_test_db(url: &str, max_connections: u32) -> ServerDb {
  let mut cfg = DbConfig::new(url);
  cfg.max_connections = max_connections;
  ServerDb::connect(cfg).await.expect("connect server db")
}

async fn insert_user(db: &ServerDb, email: &str) -> String {
  let id = Uuid::new_v4().to_string();
  sqlx::query(
    r#"INSERT INTO users (id, name, email, registered, disabled, email_verified, created_at)
       VALUES ($1, 'Test User', $2, true, false, clock_timestamp(), clock_timestamp())"#,
  )
  .bind(&id)
  .bind(email)
  .execute(db.pool())
  .await
  .expect("insert user");
  id
}

async fn insert_workspace(db: &ServerDb, owner_id: &str) -> String {
  let ws_id = Uuid::new_v4().to_string();
  sqlx::query(
    r#"INSERT INTO workspaces (id, name, avatar_key, enable_ai, enable_doc_embedding, last_check_embeddings, created_at)
       VALUES ($1, 'Test Workspace', NULL, true, true, to_timestamp(0), clock_timestamp())"#,
  )
  .bind(&ws_id)
  .execute(db.pool())
  .await
  .expect("insert workspace");
  sqlx::query(
    r#"INSERT INTO workspace_members (id, workspace_id, user_id, role, state, source, created_at, updated_at)
       VALUES ($1, $2, $3, 'owner', 'active', 'legacy', clock_timestamp(), clock_timestamp())"#,
  )
  .bind(Uuid::new_v4().to_string())
  .bind(&ws_id)
  .bind(owner_id)
  .execute(db.pool())
  .await
  .expect("insert owner member");
  ws_id
}

async fn spawn_http_mock<F>(handler: F) -> (SocketAddr, tokio::task::JoinHandle<()>)
where
  F: Fn(String) -> Vec<u8> + Send + Sync + 'static,
{
  let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
  let addr = listener.local_addr().expect("local addr");
  let handler = Arc::new(handler);
  let handle = tokio::spawn(async move {
    loop {
      let Ok((mut socket, _)) = listener.accept().await else {
        break;
      };
      let handler = Arc::clone(&handler);
      tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut chunk = [0; 4096];
        loop {
          let Ok(n) = socket.read(&mut chunk).await else {
            return;
          };
          if n == 0 {
            return;
          }
          buf.extend_from_slice(&chunk[..n]);
          if let Some(end) = buf.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let content_len = String::from_utf8_lossy(&buf[..end])
              .lines()
              .filter_map(|line| line.split_once(':'))
              .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
              .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
            if buf.len() >= end + 4 + content_len {
              break;
            }
          }
        }
        let req = String::from_utf8_lossy(&buf).into_owned();
        let resp = handler(req);
        let _ = socket.write_all(&resp).await;
        let _ = socket.shutdown().await;
      });
    }
  });
  (addr, handle)
}

#[test]
fn calendar_account_token_encryption_preserves_omitted_refresh_token_and_clears_explicitly() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  let rt = test_runtime();
  rt.block_on(async {
    let db = connect_test_db(&db_url, 2).await;
    let user_id = insert_user(&db, "cal-crypto@example.com").await;
    let private_key = "calendar-crypto-integration-secret";
    let svc = CalendarService::new(db.clone(), private_key.to_owned(), "http://localhost:3010".to_owned());

    let created = svc
      .upsert_account(UpsertCalendarAccountParams {
        user_id: user_id.clone(),
        provider: CalendarProviderName::Google,
        provider_account_id: "google-acct-1".to_owned(),
        display_name: Some("Primary".to_owned()),
        email: Some("cal-crypto@example.com".to_owned()),
        provider_preset_id: None,
        server_url: None,
        principal_url: None,
        calendar_home_url: None,
        username: None,
        auth_type: None,
        access_token: TokenPatch::Set("access-v1".to_owned()),
        refresh_token: TokenPatch::Set("refresh-v1".to_owned()),
        expires_at: Some(Utc::now() + Duration::hours(1)),
        scope: None,
        status: "active".to_owned(),
        last_error: None,
        refresh_interval_minutes: 30,
      })
      .await
      .expect("create account");

    let enc_access = created.access_token_encrypted.as_deref().expect("enc access");
    let enc_refresh = created.refresh_token_encrypted.as_deref().expect("enc refresh");
    assert_eq!(
      BASE64_STANDARD.decode(enc_access).unwrap().len(),
      12 + 12 + "access-v1".len()
    );
    assert_eq!(decrypt_token(private_key, enc_access).unwrap(), "access-v1");
    assert_eq!(decrypt_token(private_key, enc_refresh).unwrap(), "refresh-v1");
    assert!(decrypt_token("wrong-key", enc_refresh).is_err());

    let kept = svc
      .upsert_account(UpsertCalendarAccountParams {
        user_id: user_id.clone(),
        provider: CalendarProviderName::Google,
        provider_account_id: "google-acct-1".to_owned(),
        display_name: Some("Primary Updated".to_owned()),
        email: Some("cal-crypto@example.com".to_owned()),
        provider_preset_id: None,
        server_url: None,
        principal_url: None,
        calendar_home_url: None,
        username: None,
        auth_type: None,
        access_token: TokenPatch::Set("access-v2".to_owned()),
        refresh_token: TokenPatch::Keep,
        expires_at: Some(Utc::now() + Duration::hours(2)),
        scope: None,
        status: "active".to_owned(),
        last_error: None,
        refresh_interval_minutes: 30,
      })
      .await
      .expect("keep refresh token");
    assert_eq!(
      decrypt_token(private_key, kept.access_token_encrypted.as_deref().unwrap()).unwrap(),
      "access-v2"
    );
    assert_eq!(
      decrypt_token(private_key, kept.refresh_token_encrypted.as_deref().unwrap()).unwrap(),
      "refresh-v1"
    );

    let cleared = svc
      .update_account_tokens(&created.id, TokenPatch::Keep, TokenPatch::Clear, None, None, None, None)
      .await
      .expect("clear refresh token");
    assert!(cleared.refresh_token_encrypted.is_none());
    assert_eq!(
      decrypt_token(private_key, cleared.access_token_encrypted.as_deref().unwrap()).unwrap(),
      "access-v2"
    );

    let mut raw = BASE64_STANDARD
      .decode(encrypt_token(private_key, "t").unwrap())
      .unwrap();
    raw[12] ^= 0xff;
    assert!(decrypt_token(private_key, &BASE64_STANDARD.encode(raw)).is_err());

    db.pool().close().await;
  });
}

#[test]
fn caldav_discovery_basic_digest_ssrf_and_single_connection_pool_sync() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  let rt = test_runtime();
  rt.block_on(async {
    // Use max_connections = 1 to prove zero PgPool connection holding during external CalDAV HTTP I/O.
    let db = connect_test_db(&db_url, 1).await;
    let user_id = insert_user(&db, "caldav-user@example.com").await;

    let expected_basic = format!(
      "Basic {}",
      BASE64_STANDARD.encode("caldav-user@example.com:caldav-pass")
    );
    let expected_basic_clone = expected_basic.clone();
    let (caldav_addr, caldav_srv) = spawn_http_mock(move |req| {
      let first_line = req.lines().next().unwrap_or("");
      let has_basic = req
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("authorization:") && l.contains(&expected_basic_clone));
      if !has_basic {
        return b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"CalDAV\"\r\nContent-Length: 0\r\n\r\n"
          .to_vec();
      }
      if first_line.starts_with("PROPFIND /.well-known/caldav ") {
        return b"HTTP/1.1 302 Found\r\nLocation: /caldav/\r\nContent-Length: 0\r\n\r\n".to_vec();
      }
      if first_line.starts_with("PROPFIND /caldav/ ") {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/caldav/</d:href>
    <d:propstat>
      <d:prop><d:current-user-principal><d:href>/principals/user/</d:href></d:current-user-principal></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
        return format!(
          "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
          xml.len(),
          xml
        )
        .into_bytes();
      }
      if first_line.starts_with("PROPFIND /principals/user/ ") {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/principals/user/</d:href>
    <d:propstat>
      <d:prop><c:calendar-home-set><d:href>/calendars/user/</d:href></c:calendar-home-set></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
        return format!(
          "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
          xml.len(),
          xml
        )
        .into_bytes();
      }
      if first_line.starts_with("PROPFIND /calendars/user/ ") {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:ic="http://apple.com/ns/ical/">
  <d:response>
    <d:href>/calendars/user/home/</d:href>
    <d:propstat>
      <d:prop>
        <d:displayname>Home</d:displayname>
        <d:resourcetype><d:collection /><c:calendar /></d:resourcetype>
        <c:calendar-timezone>BEGIN:VTIMEZONE
TZID:UTC
END:VTIMEZONE</c:calendar-timezone>
        <ic:calendar-color>#ff0000</ic:calendar-color>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
        return format!(
          "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
          xml.len(),
          xml
        )
        .into_bytes();
      }
      if first_line.starts_with("REPORT /calendars/user/home/ ") {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/user/home/evt-1.ics</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"etag-1"</d:getetag>
        <c:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:evt-1
DTSTART:20261125T090000Z
DTEND:20261125T100000Z
SUMMARY:Team Standup
END:VEVENT
END:VCALENDAR</c:calendar-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
        return format!(
          "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
          xml.len(),
          xml
        )
        .into_bytes();
      }
      b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
    })
    .await;

    let server_url = format!("http://{caldav_addr}");
    let configs = CalendarCaldavConfig {
        enabled: true,
        allow_custom_provider: Some(false),
        providers: vec![CalendarCaldavProviderPreset {
          id: "local-basic".to_owned(),
          label: "Local Basic".to_owned(),
          server_url: server_url.clone(),
          auth_type: Some(CalendarCaldavAuthType::Auto),
          requires_app_password: Some(false),
          docs_url: None,
        }],
        allow_insecure_http: Some(true),
        allowed_hosts: Some(vec![]),
        block_private_network: Some(false),
        request_timeout_ms: Some(5_000),
        max_redirects: Some(5),
      };

    let svc = CalendarService::new(db.clone(), "caldav-test-key".to_owned(), "http://localhost:3010".to_owned())
      .with_caldav_override(configs);
    let account = svc
      .link_caldav_account(
        &user_id,
        LinkCaldavInput {
          provider_preset_id: "local-basic".to_owned(),
          username: "caldav-user@example.com".to_owned(),
          password: "caldav-pass".to_owned(),
          display_name: Some("Local CalDAV".to_owned()),
        },
      )
      .await
      .expect("link caldav account under max_connections=1");
    assert_eq!(account.calendars_count, 1);

    let event_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM calendar_events WHERE title = 'Team Standup'")
      .fetch_one(db.pool())
      .await
      .expect("count synced events");
    assert_eq!(event_count, 1);

    let strict_configs = CalendarCaldavConfig {
        enabled: true,
        allow_custom_provider: Some(false),
        providers: vec![CalendarCaldavProviderPreset {
          id: "ssrf-target".to_owned(),
          label: "SSRF Target".to_owned(),
          server_url,
          auth_type: Some(CalendarCaldavAuthType::Basic),
          requires_app_password: None,
          docs_url: None,
        }],
        allow_insecure_http: Some(true),
        allowed_hosts: Some(vec![]),
        block_private_network: Some(true),
        request_timeout_ms: Some(5_000),
        max_redirects: Some(5),
      };
    let strict_svc = CalendarService::new(db.clone(), "caldav-test-key".to_owned(), "http://localhost:3010".to_owned())
      .with_caldav_override(strict_configs);
    let ssrf_err = strict_svc
      .link_caldav_account(
        &user_id,
        LinkCaldavInput {
          provider_preset_id: "ssrf-target".to_owned(),
          username: "u".to_owned(),
          password: "p".to_owned(),
          display_name: None,
        },
      )
      .await
      .unwrap_err();
    match ssrf_err {
      CalendarError::BadRequest { code, .. } => assert_eq!(code, "caldav_private_network"),
      other => panic!("expected caldav_private_network, got {other:?}"),
    }

    let digest_hits = Arc::new(AtomicUsize::new(0));
    let digest_hits_clone = Arc::clone(&digest_hits);
    let (digest_addr, digest_srv) = spawn_http_mock(move |req| {
      let first_line = req.lines().next().unwrap_or("");
      let has_digest = req
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("authorization:") && l.contains("Digest ") && l.contains("response=\""));
      if !has_digest {
        return b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"CalDAV\", nonce=\"abc123\", qop=\"auth\", algorithm=SHA-256\r\nContent-Length: 0\r\n\r\n".to_vec();
      }
      digest_hits_clone.fetch_add(1, Ordering::SeqCst);
      if first_line.contains("/.well-known/caldav") {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:propstat><d:prop><d:current-user-principal><d:href>/p/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        return format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n{}", xml.len(), xml).into_bytes();
      }
      if first_line.contains(" /p/ ") {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:propstat><d:prop><c:calendar-home-set><d:href>/h/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        return format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n{}", xml.len(), xml).into_bytes();
      }
      let empty = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"></d:multistatus>"#;
      format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n{}", empty.len(), empty).into_bytes()
    })
    .await;

    let digest_configs = CalendarCaldavConfig {
        enabled: true,
        allow_custom_provider: Some(false),
        providers: vec![CalendarCaldavProviderPreset {
          id: "local-digest".to_owned(),
          label: "Local Digest".to_owned(),
          server_url: format!("http://{digest_addr}"),
          auth_type: Some(CalendarCaldavAuthType::Auto),
          requires_app_password: None,
          docs_url: None,
        }],
        allow_insecure_http: Some(true),
        allowed_hosts: Some(vec![]),
        block_private_network: Some(false),
        request_timeout_ms: Some(5_000),
        max_redirects: Some(5),
      };
    let digest_svc = CalendarService::new(db.clone(), "caldav-test-key".to_owned(), "http://localhost:3010".to_owned())
      .with_caldav_override(digest_configs);
    let digest_acct = digest_svc
      .link_caldav_account(
        &user_id,
        LinkCaldavInput {
          provider_preset_id: "local-digest".to_owned(),
          username: "digest-user".to_owned(),
          password: "digest-pass".to_owned(),
          display_name: None,
        },
      )
      .await
      .expect("digest caldav account");
    assert_eq!(digest_acct.auth_type.as_deref(), Some("digest"));
    assert!(digest_hits.load(Ordering::SeqCst) >= 2);

    caldav_srv.abort();
    digest_srv.abort();
    db.pool().close().await;
  });
}

#[test]
fn update_workspace_calendars_blocks_cross_user_subscription_binding() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  let rt = test_runtime();
  rt.block_on(async {
    let db = connect_test_db(&db_url, 2).await;
    let user_a = insert_user(&db, "cal-owner-a@example.com").await;
    let user_b = insert_user(&db, "cal-attacker-b@example.com").await;
    let ws_a = insert_workspace(&db, &user_a).await;
    let ws_b = insert_workspace(&db, &user_b).await;

    let svc = CalendarService::new(db.clone(), "cal-acl-key".to_owned(), "http://localhost:3010".to_owned());
    let acct_a = svc
      .upsert_account(UpsertCalendarAccountParams {
        user_id: user_a.clone(),
        provider: CalendarProviderName::Google,
        provider_account_id: "acct-a".to_owned(),
        display_name: None,
        email: Some("cal-owner-a@example.com".to_owned()),
        provider_preset_id: None,
        server_url: None,
        principal_url: None,
        calendar_home_url: None,
        username: None,
        auth_type: None,
        access_token: TokenPatch::Set("tok-a".to_owned()),
        refresh_token: TokenPatch::Keep,
        expires_at: None,
        scope: None,
        status: "active".to_owned(),
        last_error: None,
        refresh_interval_minutes: 30,
      })
      .await
      .expect("create acct A");
    let sub_a = Uuid::new_v4().to_string();
    sqlx::query(
      r#"INSERT INTO calendar_subscriptions (id, account_id, provider, external_calendar_id, enabled, next_sync_at, created_at, updated_at)
         VALUES ($1, $2, 'google', 'private-a', true, clock_timestamp(), clock_timestamp(), clock_timestamp())"#,
    )
    .bind(&sub_a)
    .bind(&acct_a.id)
    .execute(db.pool())
    .await
    .expect("insert sub A");

    let err = svc
      .update_workspace_calendars(
        &ws_b,
        &user_b,
        &[WorkspaceCalendarItemPatch {
          subscription_id: sub_a.clone(),
          sort_order: Some(0),
          color_override: None,
        }],
      )
      .await
      .unwrap_err();
    assert!(matches!(err, CalendarError::Domain(server_types::DomainError::Forbidden(_))));
    assert!(svc.get_workspace_calendars(&ws_b).await.expect("list ws B").is_empty());

    let bound = svc
      .update_workspace_calendars(
        &ws_a,
        &user_a,
        &[WorkspaceCalendarItemPatch {
          subscription_id: sub_a.clone(),
          sort_order: Some(0),
          color_override: None,
        }],
      )
      .await
      .expect("user A binds own subscription");
    assert_eq!(bound.items.len(), 1);
    assert_eq!(bound.items[0].subscription_id, sub_a);

    db.pool().close().await;
  });
}

#[test]
fn caldav_sync_persists_all_day_overflow_and_floating_24h_events_with_sync_token() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  let rt = test_runtime();
  rt.block_on(async {
    let db = connect_test_db(&db_url, 2).await;
    let user_id = insert_user(&db, "caldav-overflow@example.com").await;

    let (mock_addr, mock_srv) = spawn_http_mock(move |_req| {
      let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:href>/cal/allday-feb30.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>"e-allday"</D:getetag>
        <C:calendar-data>BEGIN:VCALENDAR
BEGIN:VEVENT
UID:allday-feb30
SUMMARY:All Day Feb30
DTSTART;VALUE=DATE:20260228
DTEND;VALUE=DATE:20260230
END:VEVENT
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/cal/floating-24h.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>"e-float24"</D:getetag>
        <C:calendar-data>BEGIN:VCALENDAR
BEGIN:VEVENT
UID:floating-24h
SUMMARY:Floating 24h
DTSTART:20260701T090000
DTEND:20260701T240000
END:VEVENT
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/cal/bad-date-tz.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>"e-badtz"</D:getetag>
        <C:calendar-data>BEGIN:VCALENDAR
BEGIN:VEVENT
UID:bad-date-tz
SUMMARY:Mars All Day
DTSTART;VALUE=DATE;TZID=Mars/Olympus_Mons:20260701
DTEND;VALUE=DATE;TZID=Mars/Olympus_Mons:20260702
END:VEVENT
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:sync-token>https://caldav.example/sync/overflow-ok</D:sync-token>
</D:multistatus>"#;
      format!(
        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
        xml.len(),
        xml
      )
      .into_bytes()
    })
    .await;

    let svc = CalendarService::new(db.clone(), "cal-overflow-key".to_owned(), "http://localhost:3010".to_owned())
      .with_caldav_override(CalendarCaldavConfig {
          enabled: true,
          allow_custom_provider: Some(true),
          allow_insecure_http: Some(true),
          allowed_hosts: Some(vec![]),
          block_private_network: Some(false),
          request_timeout_ms: Some(5000),
          ..CalendarCaldavConfig::default()
        });

    let acct = svc
      .upsert_account(UpsertCalendarAccountParams {
        user_id,
        provider: CalendarProviderName::CalDAV,
        provider_account_id: "acct-caldav-overflow".to_owned(),
        display_name: Some("CalDAV Overflow".to_owned()),
        email: Some("caldav-overflow@example.com".to_owned()),
        provider_preset_id: None,
        server_url: Some(format!("http://{mock_addr}")),
        principal_url: Some(format!("http://{mock_addr}/principal/")),
        calendar_home_url: Some(format!("http://{mock_addr}/cal/")),
        username: Some("u".to_owned()),
        auth_type: Some("basic".to_owned()),
        access_token: TokenPatch::Set("p".to_owned()),
        refresh_token: TokenPatch::Keep,
        expires_at: None,
        scope: None,
        status: "active".to_owned(),
        last_error: None,
        refresh_interval_minutes: 30,
      })
      .await
      .expect("upsert caldav account");

    let sub_id = Uuid::new_v4().to_string();
    sqlx::query(
      r#"INSERT INTO calendar_subscriptions (id, account_id, provider, external_calendar_id, timezone, enabled, sync_token, next_sync_at, created_at, updated_at)
         VALUES ($1, $2, 'caldav', $3, 'UTC', true, 'https://caldav.example/sync/prev', clock_timestamp() - interval '1 minute', clock_timestamp(), clock_timestamp())"#,
    )
    .bind(&sub_id)
    .bind(&acct.id)
    .bind(format!("http://{mock_addr}/cal/"))
    .execute(db.pool())
    .await
    .expect("insert caldav sub");

    sync_subscription(&svc, &sub_id, SyncSubscriptionOptions::default())
      .await
      .expect("sync caldav overflow events");

    let (allday_end, allday_flag): (chrono::DateTime<Utc>, bool) = sqlx::query_as(
      "SELECT end_at_utc, all_day FROM calendar_events WHERE subscription_id = $1 AND title = 'All Day Feb30'",
    )
    .bind(&sub_id)
    .fetch_one(db.pool())
    .await
    .expect("fetch allday event");
    assert_eq!(allday_end.to_rfc3339(), "2026-03-02T00:00:00+00:00");
    assert!(allday_flag);

    let (float_end, float_flag): (chrono::DateTime<Utc>, bool) = sqlx::query_as(
      "SELECT end_at_utc, all_day FROM calendar_events WHERE subscription_id = $1 AND title = 'Floating 24h'",
    )
    .bind(&sub_id)
    .fetch_one(db.pool())
    .await
    .expect("fetch floating 24h event");
    assert_eq!(float_end.to_rfc3339(), "2026-07-02T00:00:00+00:00");
    assert!(!float_flag);

    let (sync_token, retry_cnt, last_error): (Option<String>, i32, Option<String>) = sqlx::query_as(
      "SELECT s.sync_token, s.sync_retry_count, a.last_error FROM calendar_subscriptions s JOIN calendar_accounts a ON a.id = s.account_id WHERE s.id = $1",
    )
    .bind(&sub_id)
    .fetch_one(db.pool())
    .await
    .expect("fetch sync_token and last_error");
    assert_eq!(
      sync_token.as_deref(),
      Some("https://caldav.example/sync/overflow-ok")
    );
    assert_eq!(retry_cnt, 0);
    assert!(last_error.is_none());
    let mars_count: i64 =
      sqlx::query_scalar("SELECT COUNT(*) FROM calendar_events WHERE subscription_id = $1 AND title = 'Mars All Day'")
        .bind(&sub_id)
        .fetch_one(db.pool())
        .await
        .expect("count mars event");
    assert_eq!(mars_count, 0, "bad-TZ DATE event must be skipped without aborting batch");

    mock_srv.abort();
    db.pool().close().await;
  });
}

#[test]
fn google_calendar_is_unclaimed_without_a_provider_and_keeps_events_on_full_sync() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  let db_url = lease.url().to_owned();
  test_runtime().block_on(async {
    let db = connect_test_db(&db_url, 2).await;
    let user_id = insert_user(&db, "former-google@example.com").await;
    let ws_id = insert_workspace(&db, &user_id).await;
    let (caldav_addr, caldav_srv) = spawn_http_mock(|_req| {
      let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:sync-token>https://caldav.example/sync/1</d:sync-token></d:multistatus>"#;
      format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n{}", xml.len(), xml).into_bytes()
    })
    .await;
    let svc = CalendarService::new(db.clone(), "cal-oss-key".to_owned(), "http://localhost:3010".to_owned())
      .with_caldav_override(CalendarCaldavConfig {
        enabled: true,
        allow_custom_provider: Some(true),
        allow_insecure_http: Some(true),
        allowed_hosts: Some(vec![]),
        block_private_network: Some(false),
        request_timeout_ms: Some(5_000),
        ..CalendarCaldavConfig::default()
      });

    let caldav_url = format!("http://{caldav_addr}/cal/");
    let mut accounts = Vec::new();
    let mut subscriptions = Vec::new();
    for (provider, server_url, external_calendar_id, sync_token) in [
      (CalendarProviderName::Google, None, "primary".to_owned(), None),
      (
        CalendarProviderName::CalDAV,
        Some(format!("http://{caldav_addr}")),
        caldav_url.clone(),
        Some("https://caldav.example/sync/0"),
      ),
    ] {
      let account = svc
        .upsert_account(UpsertCalendarAccountParams {
          user_id: user_id.clone(),
          provider,
          provider_account_id: format!("acct-{}", provider.as_str()),
          display_name: None,
          email: None,
          provider_preset_id: None,
          server_url,
          principal_url: None,
          calendar_home_url: None,
          username: Some("u".to_owned()),
          auth_type: Some("basic".to_owned()),
          access_token: TokenPatch::Set("secret".to_owned()),
          refresh_token: TokenPatch::Keep,
          expires_at: Some(Utc::now() + Duration::hours(2)),
          scope: None,
          status: "active".to_owned(),
          last_error: None,
          refresh_interval_minutes: 30,
        })
        .await
        .expect("store account");
      let subscription_id = Uuid::new_v4().to_string();
      sqlx::query(
        r#"INSERT INTO calendar_subscriptions (id, account_id, provider, external_calendar_id, timezone, enabled, sync_token, next_sync_at, created_at, updated_at)
           VALUES ($1, $2, $3, $4, 'UTC', true, $5, '2026-01-01T00:00:00Z', clock_timestamp(), clock_timestamp())"#,
      )
      .bind(&subscription_id)
      .bind(&account.id)
      .bind(provider.as_str())
      .bind(external_calendar_id)
      .bind(sync_token)
      .execute(db.pool())
      .await
      .expect("insert due subscription");
      accounts.push(account.id);
      subscriptions.push(subscription_id);
    }
    let start = Utc::now();
    sqlx::query(
      r#"INSERT INTO calendar_events (id, subscription_id, external_event_id, status, title, start_at_utc, end_at_utc, all_day, raw, created_at, updated_at)
         VALUES ($1, $2, 'ev-1', 'confirmed', 'Kept Google Event', $3, $4, false, '{}'::jsonb, clock_timestamp(), clock_timestamp())"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&subscriptions[0])
    .bind(start)
    .bind(start + Duration::hours(1))
    .execute(db.pool())
    .await
    .expect("insert Google event");
    let calendar = svc
      .update_workspace_calendars(
        &ws_id,
        &user_id,
        &[WorkspaceCalendarItemPatch {
          subscription_id: subscriptions[0].clone(),
          sort_order: Some(0),
          color_override: None,
        }],
      )
      .await
      .expect("bind Google calendar");

    assert_eq!(poll_due_calendar_subscriptions(&svc).await.expect("poll"), 1);
    sync_subscription(&svc, &subscriptions[0], SyncSubscriptionOptions::default())
      .await
      .expect("a Google subscription has nothing to sync");

    let states: Vec<(String, bool, Option<String>, i32)> = sqlx::query_as(
      r#"SELECT id, next_sync_at = '2026-01-01T00:00:00Z' AND sync_claimed_until IS NULL, sync_token, sync_retry_count
         FROM calendar_subscriptions"#,
    )
    .fetch_all(db.pool())
    .await
    .expect("read subscriptions");
    for state in states {
      let expected = if state.0 == subscriptions[0] {
        (true, None, 0)
      } else {
        (false, Some("https://caldav.example/sync/1"), 0)
      };
      assert_eq!((state.1, state.2.as_deref(), state.3), expected, "subscription {}", state.0);
    }

    let events = svc
      .list_workspace_events(&calendar.id, start - Duration::hours(1), start + Duration::hours(2))
      .await
      .expect("list stored events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title.as_deref(), Some("Kept Google Event"));

    let google = svc.clone().with_extension(Arc::new(EmptyGoogleCalendar));
    sync_subscription(&google, &subscriptions[0], SyncSubscriptionOptions::default())
      .await
      .expect("sync Google calendar");
    let (token, titles): (Option<String>, Vec<String>) = sqlx::query_as(
      "SELECT sync_token, ARRAY(SELECT title FROM calendar_events WHERE subscription_id = $1)
       FROM calendar_subscriptions WHERE id = $1",
    )
    .bind(&subscriptions[0])
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(token.as_deref(), Some("google-next"));
    assert_eq!(titles, ["Kept Google Event"]);

    assert!(svc.unlink_account(&user_id, &accounts[0]).await.expect("unlink Google account"));
    let remaining: Vec<String> = sqlx::query_scalar("SELECT account_id FROM calendar_subscriptions")
      .fetch_all(db.pool())
      .await
      .expect("read remaining subscriptions");
    assert_eq!(remaining, [accounts[1].clone()]);

    caldav_srv.abort();
    db.pool().close().await;
  });
}

struct EmptyGoogleCalendar;

#[async_trait::async_trait]
impl server_spi::CalendarProviderSpi for EmptyGoogleCalendar {
  async fn link_policy(&self) -> Result<server_spi::calendar::CalendarLinkPolicy, CalendarError> {
    unreachable!()
  }

  async fn begin_link(&self, _: &str, _: Option<String>, _: &str) -> Result<String, CalendarError> {
    unreachable!()
  }

  async fn refresh_tokens(&self, _: &str) -> Result<server_spi::calendar::CalendarProviderTokens, CalendarError> {
    unreachable!()
  }

  async fn list_calendars(
    &self,
    _: &str,
  ) -> Result<Vec<server_spi::calendar::CalendarProviderCalendar>, CalendarError> {
    unreachable!()
  }

  async fn list_events(
    &self,
    _: &str,
    _: &str,
    query: server_spi::calendar::CalendarEventsQuery<'_>,
  ) -> Result<server_spi::calendar::CalendarProviderListEventsResult, CalendarError> {
    assert!(query.sync_token.is_none() && query.time_min.is_some() && query.time_max.is_some());
    Ok(server_spi::calendar::CalendarProviderListEventsResult {
      events: Vec::new(),
      next_sync_token: Some("google-next".to_owned()),
    })
  }

  async fn webhook_address(&self) -> Result<Option<String>, CalendarError> {
    Ok(None)
  }

  async fn watch_calendar(
    &self,
    _: &str,
    _: &str,
    _: &str,
  ) -> Result<Option<server_spi::calendar::CalendarProviderWatchResult>, CalendarError> {
    unreachable!()
  }

  async fn stop_channel(&self, _: &str, _: &str, _: &str) -> Result<(), CalendarError> {
    unreachable!()
  }
}

impl server_spi::ServerExtension for EmptyGoogleCalendar {
  fn edition_name(&self) -> &'static str {
    "test"
  }

  fn quota_gate(&self) -> Arc<dyn server_spi::QuotaGate> {
    unreachable!()
  }

  fn session_policy(&self) -> Arc<dyn server_spi::SessionPolicyHook> {
    unreachable!()
  }

  fn copilot_policy(&self) -> Arc<dyn server_spi::CopilotPolicySpi> {
    unreachable!()
  }

  fn calendar_provider_spi(&self) -> Option<Arc<dyn server_spi::CalendarProviderSpi>> {
    Some(Arc::new(Self))
  }
}

#[test]
fn calendar_window_reconciles_only_complete_caldav_snapshots() {
  let cluster = PgCluster::from_env_or_docker().expect("pg cluster");
  let lease = lease_test_db(&cluster);
  test_runtime().block_on(async {
    let db = connect_test_db(lease.url(), 1).await;
    let user_id = insert_user(&db, "calendar-window@example.com").await;
    let reports = Arc::new(std::sync::Mutex::new((207, String::new())));
    let current_report = Arc::clone(&reports);
    let (addr, mock) = spawn_http_mock(move |req| {
      let report = current_report.lock().unwrap();
      let (status, body) = if req.contains("<D:sync-token>expired") {
        (403, "<D:error xmlns:D='DAV:'><D:valid-sync-token/></D:error>")
      } else if req.contains("<C:calendar-multiget") {
        assert!(req.contains("<D:href>/cal/ended.ics</D:href>"));
        assert!(req.contains("<D:href>/cal/series.ics</D:href>"));
        (207, "<D:multistatus xmlns:D='DAV:'>
          <D:response><D:href>/cal/ended.ics</D:href><D:status>HTTP/1.1 404 Not Found</D:status><D:propstat><D:prop/></D:propstat></D:response>
          <D:response><D:href>/cal/series.ics</D:href><D:href>/cal/rdate.ics</D:href><D:status>HTTP/1.1 404 Not Found</D:status></D:response>
         </D:multistatus>")
      } else {
        (report.0, report.1.as_str())
      };
      format!(
        "HTTP/1.1 {} Test\r\nConnection: close\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{}",
        status,
        body.len(),
        body
      )
      .into_bytes()
    })
    .await;
    let base = format!("http://{addr}");
    let svc = CalendarService::new(db.clone(), "cal-window-key".to_owned(), base.clone())
      .with_caldav_override(CalendarCaldavConfig {
        enabled: true,
        allow_insecure_http: Some(true),
        block_private_network: Some(false),
        ..CalendarCaldavConfig::default()
      });
    let account = svc
      .upsert_account(UpsertCalendarAccountParams {
        user_id,
        provider: CalendarProviderName::CalDAV,
        provider_account_id: "window-account".to_owned(),
        display_name: None,
        email: None,
        provider_preset_id: None,
        server_url: Some(base.clone()),
        principal_url: None,
        calendar_home_url: None,
        username: Some("u".to_owned()),
        auth_type: Some("basic".to_owned()),
        access_token: TokenPatch::Set("p".to_owned()),
        refresh_token: TokenPatch::Keep,
        expires_at: None,
        scope: None,
        status: "active".to_owned(),
        last_error: None,
        refresh_interval_minutes: 30,
      })
      .await
      .unwrap();
    let sub = Uuid::new_v4().to_string();
    sqlx::query(
      "INSERT INTO calendar_subscriptions (id, account_id, provider, external_calendar_id, timezone, enabled, next_sync_at, created_at, updated_at)
       VALUES ($1, $2, 'caldav', $3, 'UTC', true, clock_timestamp() - interval '1 minute', now(), now())",
    )
    .bind(&sub)
    .bind(&account.id)
    .bind(format!("{base}/cal/"))
    .execute(db.pool())
    .await
    .unwrap();
    let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT date_trunc('second', clock_timestamp())")
      .fetch_one(db.pool())
      .await
      .unwrap();
    for (name, start, end) in [
      ("inside", 0, 1),
      ("history", -100, -99),
      ("future", 190, 191),
      ("cross-start", -91, -89),
      ("cross-end", 179, 181),
    ] {
      sqlx::query(
        "INSERT INTO calendar_events (id, subscription_id, external_event_id, recurrence_id, title, start_at_utc, end_at_utc, all_day, raw, created_at, updated_at)
         VALUES ($1, $2, $3, $3, $4, $5, $6, false, '{}', now(), now())",
      )
      .bind(Uuid::new_v4().to_string())
      .bind(&sub)
      .bind(format!("{base}/cal/{name}.ics"))
      .bind(name)
      .bind(now + Duration::days(start))
      .bind(now + Duration::days(end))
      .execute(db.pool())
      .await
      .unwrap();
    }
    let day = now.format("%Y%m%d");
    let old_day = (now - Duration::days(120)).format("%Y%m%d");
    let ics_item = |id: &str, events: &str| {
      format!("<D:response><D:href>/cal/{id}.ics</D:href><D:propstat><D:prop><C:calendar-data>BEGIN:VCALENDAR\n{events}END:VCALENDAR</C:calendar-data></D:prop></D:propstat></D:response>")
    };
    let event = |uid: &str, title: &str, date: &str, extra: &str| {
      format!("BEGIN:VEVENT\nUID:{uid}\nSUMMARY:{title}\nDTSTART:{date}T090000Z\n{extra}END:VEVENT\n")
    };
    let valid_item = ics_item("valid", &event("valid", "valid", &day.to_string(), ""));
    let master = event("series", "series", &old_day.to_string(), "RRULE:FREQ=WEEKLY\n");
    let recurrence_id = format!("RECURRENCE-ID:{day}T090000Z\n");
    let override_event = event("series", "override", &day.to_string(), &recurrence_id);
    let cancelled_override = override_event.replace("END:VEVENT", "STATUS:CANCELLED\nEND:VEVENT");
    let cancelled_master = master.replace("END:VEVENT", "STATUS:CANCELLED\nEND:VEVENT");
    let rdate = ics_item("rdate", &event("rdate", "rdate", &old_day.to_string(), &format!("RDATE:{day}T090000Z\n")));
    let ended = ics_item("ended", &event("ended", "ended", &old_day.to_string(), "RRULE:FREQ=DAILY;UNTIL=20000101T000000Z\n"));
    let unmappable = ics_item("unmappable", &format!("BEGIN:VEVENT\nUID:unmappable\nDTSTART;VALUE=DATE;TZID=Mars/Olympus_Mons:{day}\nEND:VEVENT\n"));
    let failed_item = "<D:response><D:href>/cal/failed.ics</D:href><D:status>HTTP/1.1 500 Error</D:status></D:response>";
    let no_data = "<D:response><D:href>/cal/failed.ics</D:href><D:propstat><D:prop/><D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat></D:response>";
    let multistatus = |items: &str| {
      format!("<D:multistatus xmlns:D='DAV:' xmlns:C='urn:ietf:params:xml:ns:caldav'>{items}</D:multistatus>")
    };
    let all_seeded = ["cross-end", "cross-start", "future", "history", "inside"];
    let with_valid = ["cross-end", "cross-start", "future", "history", "inside", "valid"];
    for (status, body, token, retry, expected) in [
      (200, "<html>Sign in</html>".to_owned(), None, 1, all_seeded.as_slice()),
      (207, multistatus(&format!("{valid_item}{failed_item}")), None, 0, with_valid.as_slice()),
      (207, multistatus(no_data), None, 0, with_valid.as_slice()),
      (207, multistatus(&unmappable), None, 0, with_valid.as_slice()),
      (207, multistatus(""), Some("sync-token"), 0, with_valid.as_slice()),
      (207, multistatus(&format!("{}{}{rdate}", ics_item("series", &format!("{master}{override_event}")), ended)),
        Some("expired"), 0, &["ended", "future", "history", "override", "rdate", "series"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &master))), None, 0,
        &["ended", "future", "history", "rdate", "series"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &override_event))), None, 0,
        &["ended", "future", "history", "override", "rdate"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &format!("{master}{override_event}")))), None, 0,
        &["ended", "future", "history", "override", "rdate", "series"]),
      (207, multistatus(&ics_item("series", &cancelled_override)), Some("sync-token"), 0,
        &["ended", "future", "history", "rdate", "series"]),
      (207, multistatus(&ics_item("series", &override_event)), Some("sync-token"), 0,
        &["ended", "future", "history", "override", "rdate", "series"]),
      (207, multistatus(&format!("{}{failed_item}", ics_item("series", &cancelled_override))), None, 0,
        &["ended", "future", "history", "rdate", "series"]),
      (207, multistatus(&format!("{}{failed_item}", ics_item("series", &cancelled_master))), None, 0,
        &["ended", "future", "history", "rdate"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &master))), None, 0,
        &["ended", "future", "history", "rdate", "series"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &format!("{cancelled_master}{override_event}")))), None, 0,
        &["ended", "future", "history", "override", "rdate"]),
      (207, multistatus(&format!("{}{ended}{rdate}", ics_item("series", &master))), None, 0,
        &["ended", "future", "history", "rdate", "series"]),
      (207, "<D:multistatus xmlns:D='DAV:'/>".to_owned(), None, 0, &["ended", "future", "history"]),
    ] {
      *reports.lock().unwrap() = (status, body);
      sqlx::query("UPDATE calendar_subscriptions SET next_sync_at = clock_timestamp() - interval '1 minute', sync_token = $2 WHERE id = $1")
        .bind(&sub)
        .bind(token)
        .execute(db.pool())
        .await
        .unwrap();
      let claims = claim_due_for_sync(&svc, 1, Some(&sub)).await.unwrap();
      assert_eq!(claims.len(), 1, "HTTP {status} with sync token {token:?}");
      sync_subscription(
        &svc,
        &sub,
        SyncSubscriptionOptions {
          claimed_until: Some(claims[0].claimed_until),
          ..SyncSubscriptionOptions::default()
        },
      )
      .await
      .unwrap();
      let titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM calendar_events WHERE subscription_id = $1 ORDER BY title",
      )
      .bind(&sub)
      .fetch_all(db.pool())
      .await
      .unwrap();
      let (retry_count, saved_token): (i32, Option<String>) =
        sqlx::query_as("SELECT sync_retry_count, sync_token FROM calendar_subscriptions WHERE id = $1")
          .bind(&sub)
          .fetch_one(db.pool())
          .await
          .unwrap();
      assert_eq!(retry_count, retry, "HTTP {status} with sync token {token:?}");
      assert_eq!(titles, expected, "HTTP {status} with sync token {token:?}");
      if token == Some("expired") {
        assert!(saved_token.is_none());
      }
    }
    mock.abort();
    db.pool().close().await;
  });
}
