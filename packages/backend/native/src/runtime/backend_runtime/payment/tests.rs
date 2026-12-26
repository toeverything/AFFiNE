use std::{collections::VecDeque, sync::Arc, time::Duration};

use affine_core::{
  access_control::Plan,
  payment::{
    FinancialFact, FinancialKind, FinancialStatus, Provider, ProviderEnvironment, ProviderLifecycle, ProviderNamespace,
    SubscriptionRecurring,
  },
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgPool, Row, postgres::PgPoolOptions};
use tokio::{
  io::{AsyncReadExt, AsyncWriteExt},
  net::TcpListener,
  sync::mpsc,
};
use zeroize::Zeroizing;

use super::{super::search::project_current_doc, *};
use crate::runtime::{Deployment, RevenueCatRuntimeConfig, StripeRuntimeConfig};

async fn apply_payment_snapshot(
  connection: &mut PaymentConnection,
  snapshot: PaymentSnapshot,
  deployment: Deployment,
) -> Result<PaymentApplyResult, super::apply::PaymentApplyError> {
  super::apply_payment_snapshot(connection, snapshot, deployment, &[0; 32]).await
}

impl PaymentRuntime {
  async fn execute_for_test(&self, input: Value) -> RuntimeResult<Value> {
    self.execute(input, &mut PaymentApplyResult::default()).await
  }
}

struct MockResponse {
  status: u16,
  body: String,
  delay: Duration,
}

async fn mock_http(responses: Vec<MockResponse>) -> (String, mpsc::UnboundedReceiver<String>) {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let (requests, received) = mpsc::unbounded_channel();
  tokio::spawn(async move {
    let mut responses = VecDeque::from(responses);
    while let Some(response) = responses.pop_front() {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut request = Vec::new();
      let mut buffer = [0_u8; 4096];
      loop {
        let read = stream.read(&mut buffer).await.unwrap();
        if read == 0 {
          break;
        }
        request.extend_from_slice(&buffer[..read]);
        let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
          continue;
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
          .lines()
          .find_map(|line| {
            line
              .to_ascii_lowercase()
              .strip_prefix("content-length:")
              .map(str::trim)
              .map(str::to_string)
          })
          .and_then(|value| value.parse::<usize>().ok())
          .unwrap_or_default();
        if request.len() >= header_end + 4 + content_length {
          break;
        }
      }
      let _ = requests.send(String::from_utf8_lossy(&request).into_owned());
      tokio::time::sleep(response.delay).await;
      let reason = match response.status {
        200 => "OK",
        401 => "Unauthorized",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
      };
      let reply = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nRequest-Id: req-test\r\nContent-Length: \
         {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        reason,
        response.body.len(),
        response.body
      );
      let _ = stream.write_all(reply.as_bytes()).await;
    }
  });
  (format!("http://{address}/"), received)
}

async fn pool() -> Option<PgPool> {
  let database_url = std::env::var("DATABASE_URL").ok()?;
  Some(
    PgPoolOptions::new()
      .max_connections(3)
      .acquire_timeout(Duration::from_secs(5))
      .connect(&database_url)
      .await
      .unwrap(),
  )
}

#[tokio::test]
async fn payment_connections_reuse_only_unlocked_sessions() -> anyhow::Result<()> {
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return Ok(());
  };
  let pool = PgPoolOptions::new().max_connections(1).connect(&database_url).await?;
  let scope = PaymentScope::source(namespace(), &uuid::Uuid::new_v4().to_string()).unwrap();
  for release in [true, false] {
    let mut payment = PaymentConnection::try_acquire(&pool, vec![scope.clone()])
      .await?
      .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
      .fetch_one(payment.connection())
      .await?;
    if release {
      payment.release().await?;
    } else {
      drop(payment);
    }
    let (next_pid, advisory_locks): (i32, i64) = sqlx::query_as(
      "SELECT pg_backend_pid(), (SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND pid=pg_backend_pid())",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(advisory_locks, 0);
    assert_eq!(next_pid == pid, release);
  }
  Ok(())
}

async fn check_and_expire_reconcile_cooldown(
  runtime: &PaymentRuntime,
  namespace: &str,
  purpose: &str,
  cooldown: chrono::TimeDelta,
  reconcile: impl AsyncFnOnce(&PaymentRuntime) -> RuntimeResult<Option<PaymentApplyResult>>,
) {
  let read_cursor = || {
    sqlx::query_as::<_, (Value, chrono::DateTime<Utc>)>(
      "SELECT payload, updated_at FROM runtime_states WHERE purpose=$1 AND lookup_key=$2",
    )
    .bind(purpose)
    .bind(namespace)
    .fetch_one(&runtime.pool)
  };
  let (wrapped, updated_at) = read_cursor().await.unwrap();
  let resume_at: chrono::DateTime<Utc> = serde_json::from_value(wrapped["resumeAt"].clone()).unwrap();
  assert!(resume_at > updated_at);
  // PostgreSQL stores updated_at with millisecond precision.
  assert!(resume_at - updated_at <= cooldown + chrono::TimeDelta::milliseconds(1));
  assert_eq!(wrapped["generation"], 1);
  assert_eq!(wrapped["after"], Value::Null);
  assert!(reconcile(runtime).await.unwrap().is_none());
  assert_eq!(read_cursor().await.unwrap(), (wrapped, updated_at));
  sqlx::query(
    r#"UPDATE runtime_states SET payload=jsonb_set(payload,'{resumeAt}','"2000-01-01T00:00:00Z"'::jsonb)
       WHERE purpose=$1 AND lookup_key=$2"#,
  )
  .bind(purpose)
  .bind(namespace)
  .execute(&runtime.pool)
  .await
  .unwrap();
}

fn namespace() -> &'static str {
  "payment:v1:stripe:test:4:acct"
}

fn provider_namespace(account: &str) -> ProviderNamespace {
  ProviderNamespace {
    provider: Provider::Stripe,
    environment: ProviderEnvironment::Test,
    account: account.to_string(),
  }
}

fn subscription(target_id: &str, customer_id: &str, source_id: &str) -> SubscriptionSnapshot {
  let now = Utc::now();
  SubscriptionSnapshot {
    source_id: source_id.to_string(),
    target_type: "user".to_string(),
    target_id: target_id.to_string(),
    plan: Plan::Pro,
    recurring: SubscriptionRecurring::Monthly,
    lifecycle: ProviderLifecycle::Active,
    gives_access: None,
    will_renew: Some(true),
    quantity: None,
    external_customer_id: Some(customer_id.to_string()),
    external_subscription_id: Some(source_id.to_string()),
    external_product_id: Some("product".to_string()),
    external_price_id: Some("price".to_string()),
    iap_store: None,
    external_ref: None,
    currency: Some("USD".to_string()),
    amount: Some(1000),
    period_start: Some(now - chrono::Duration::minutes(1)),
    period_end: Some(now + chrono::Duration::days(30)),
    trial_start: None,
    trial_end: None,
    canceled_at: None,
    metadata: json!({}),
  }
}

fn team_subscription(target_id: &str, customer_id: &str, source_id: &str) -> SubscriptionSnapshot {
  let mut subscription = subscription(target_id, customer_id, source_id);
  subscription.target_type = "workspace".to_string();
  subscription.plan = Plan::Team;
  subscription.quantity = Some(2.0);
  subscription
}

fn revenuecat_subscription(target_id: &str, customer_id: &str, source_id: &str) -> SubscriptionSnapshot {
  SubscriptionSnapshot {
    source_id: source_id.to_string(),
    target_type: "user".to_string(),
    target_id: target_id.to_string(),
    plan: Plan::Ai,
    recurring: SubscriptionRecurring::Yearly,
    lifecycle: ProviderLifecycle::Active,
    gives_access: Some(false),
    will_renew: Some(false),
    quantity: None,
    external_customer_id: Some(customer_id.to_string()),
    external_subscription_id: Some(source_id.to_string()),
    external_product_id: Some("rc-product".to_string()),
    external_price_id: None,
    iap_store: Some("app_store".to_string()),
    external_ref: Some(format!("store-{source_id}")),
    currency: Some("USD".to_string()),
    amount: Some(1000),
    period_start: Some(Utc::now()),
    period_end: Some(Utc::now() + chrono::Duration::days(365)),
    trial_start: None,
    trial_end: None,
    canceled_at: None,
    metadata: json!({}),
  }
}

fn revenuecat_item(customer_id: &str, source_id: &str, transaction_id: &str) -> serde_json::Value {
  json!({
    "id": source_id,
    "customer_id": customer_id,
    "product_id": "rc-product",
    "starts_at": Utc::now().timestamp_millis(),
    "current_period_ends_at": (Utc::now() + chrono::Duration::days(365)).timestamp_millis(),
    "store": "app_store",
    "store_subscription_identifier": transaction_id,
    "ownership": "purchased",
    "environment": "sandbox",
    "auto_renewal_status": "will_renew",
    "status": "active",
    "gives_access": true,
    "entitlements": {
      "items": [{
        "id": "rc-entitlement",
        "lookup_key": "pro",
        "products": {
          "items": [{
            "id": "rc-product",
            "display_name": "AFFiNE Pro",
            "store_identifier": "app.affine.pro.Annual",
            "subscription": { "duration": "P1Y" }
          }],
          "next_page": null
        }
      }],
      "next_page": null
    }
  })
}

fn snapshot(
  namespace: ProviderNamespace,
  coverage: SnapshotCoverage,
  customer_id: &str,
  subscriptions: Vec<SubscriptionSnapshot>,
) -> PaymentSnapshot {
  PaymentSnapshot {
    namespace,
    coverage,
    customer_id: Some(customer_id.to_string()),
    customers: Vec::new(),
    subscriptions,
    ownership_transfers: Vec::new(),
    financial_facts: Vec::new(),
    trials: Vec::new(),
    invoices: Vec::new(),
    licenses: Vec::new(),
    mails: Vec::new(),
    captured_event_ids: Vec::new(),
    claimed_attempt: None,
    operation: None,
  }
}

async fn insert_user(pool: &PgPool, marker: &str) -> String {
  let id = format!("rfc12-user-{marker}");
  sqlx::query("INSERT INTO users(id,name,email) VALUES($1,'RFC12 payment test',$2)")
    .bind(&id)
    .bind(format!("rfc12-{marker}@example.invalid"))
    .execute(pool)
    .await
    .unwrap();
  id
}

async fn insert_workspace(pool: &PgPool, marker: &str, owner_id: &str) -> String {
  let id = format!("rfc12-workspace-{marker}");
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&id)
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("INSERT INTO workspace_members(id,workspace_id,user_id,role,state) VALUES($1,$2,$3,'owner','active')")
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&id)
    .bind(owner_id)
    .execute(pool)
    .await
    .unwrap();
  id
}

async fn cleanup(pool: &PgPool, namespace: &str, marker: &str) {
  sqlx::query("DELETE FROM mail_deliveries WHERE dedupe_key LIKE $1 OR workspace_id LIKE $2")
    .bind(format!("rfc12-{marker}%"))
    .bind(format!("rfc12-workspace-{marker}%"))
    .execute(pool)
    .await
    .unwrap();
  for table in [
    "payment_financial_facts",
    "payment_operations",
    "payment_events",
    "provider_subscriptions",
  ] {
    sqlx::query(&format!("DELETE FROM {table} WHERE provider_namespace=$1"))
      .bind(namespace)
      .execute(pool)
      .await
      .unwrap();
  }
  sqlx::query("DELETE FROM runtime_states WHERE purpose LIKE 'payment_reconcile_cursor:%' AND lookup_key=$1")
    .bind(namespace)
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM entitlements WHERE subject_id LIKE $1")
    .bind(format!("{namespace}%"))
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM subscription_trial_usages WHERE target_id LIKE $1")
    .bind(format!("rfc12-user-{marker}%"))
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM invoices WHERE provider_namespace=$1")
    .bind(namespace)
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM licenses WHERE key LIKE $1")
    .bind(format!("rfc12-{marker}%"))
    .execute(pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM users WHERE id LIKE $1")
    .bind(format!("rfc12-user-{marker}%"))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn payment_session_locks_are_sorted_nonblocking_and_connection_bound() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let source = PaymentScope::source(namespace(), "sub-lock-test").unwrap();
  let customer = PaymentScope::customer(namespace(), "cus-lock-test").unwrap();
  let mut first = PaymentConnection::try_acquire(&pool, vec![source.clone(), customer.clone()])
    .await
    .unwrap()
    .unwrap();
  assert_eq!(first.scopes(), &[customer.clone(), source.clone()]);
  let first_pid: i32 = sqlx::query("SELECT pg_backend_pid() AS pid")
    .fetch_one(first.connection())
    .await
    .unwrap()
    .get("pid");
  let mut tx = first.begin().await.unwrap();
  let transaction_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
    .fetch_one(&mut *tx)
    .await
    .unwrap();
  assert_eq!(transaction_pid, first_pid);
  tx.rollback().await.unwrap();

  assert!(
    PaymentConnection::try_acquire(&pool, vec![source.clone()])
      .await
      .unwrap()
      .is_none()
  );
  drop(first);

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let held: bool =
      sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE pid = $1 AND locktype = 'advisory')")
        .bind(first_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    if !held {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "dropped payment connection backend {first_pid} still holds advisory locks"
    );
    tokio::time::sleep(Duration::from_millis(5)).await;
  }

  let mut replacement = PaymentConnection::try_acquire(&pool, vec![source])
    .await
    .unwrap()
    .unwrap();
  let replacement_pid: i32 = sqlx::query("SELECT pg_backend_pid() AS pid")
    .fetch_one(replacement.connection())
    .await
    .unwrap()
    .get("pid");
  assert_ne!(first_pid, replacement_pid);

  for step in 0..32 {
    let extra = PaymentScope::source(namespace(), &format!("sub-lock-reacquire-{step}")).unwrap();
    assert!(
      replacement.reacquire_with(&pool, vec![extra.clone()]).await.unwrap(),
      "reacquire_with must not collide with its own released session locks"
    );
    assert!(replacement.scopes().contains(&extra));
  }
  replacement.release().await.unwrap();
}

#[tokio::test]
async fn payment_connection_budget_and_task_cancellation_release_capacity() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Ok(database_url) = std::env::var("DATABASE_URL") else {
    return;
  };
  let pool = PgPoolOptions::new()
    .max_connections(2)
    .acquire_timeout(Duration::from_secs(2))
    .connect(&database_url)
    .await
    .unwrap();
  let first = PaymentScope::source(namespace(), "budget-a").unwrap();
  let second = PaymentScope::source(namespace(), "budget-b").unwrap();
  let third = PaymentScope::source(namespace(), "budget-c").unwrap();
  let first = PaymentConnection::try_acquire(&pool, vec![first])
    .await
    .unwrap()
    .unwrap();
  let second = PaymentConnection::try_acquire(&pool, vec![second])
    .await
    .unwrap()
    .unwrap();
  assert!(
    PaymentConnection::try_acquire(&pool, vec![third.clone()])
      .await
      .is_err()
  );
  drop(first);
  let recovered = PaymentConnection::try_acquire(&pool, vec![third])
    .await
    .unwrap()
    .unwrap();
  drop(second);
  drop(recovered);
  pool.close().await;

  let cancellation_pool = PgPoolOptions::new()
    .max_connections(1)
    .acquire_timeout(Duration::from_secs(5))
    .connect(&database_url)
    .await
    .unwrap();
  let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
  let task_pool = cancellation_pool.clone();
  let operation_id = uuid::Uuid::new_v4().to_string();
  let task_operation_id = operation_id.clone();
  let task = tokio::spawn(async move {
    let mut held = PaymentConnection::try_acquire(
      &task_pool,
      vec![PaymentScope::source(namespace(), "cancelled-task").unwrap()],
    )
    .await
    .unwrap()
    .unwrap();
    let mut tx = held.begin().await.unwrap();
    let resource = PaymentScope::source(namespace(), "cancelled-task").unwrap();
    sqlx::query(
      "INSERT INTO payment_operations(id,provider,provider_namespace,operation_type,intent_id,primary_resource_key) \
       VALUES($1,'stripe',$2,'cancel_test',$1,$3)",
    )
    .bind(&task_operation_id)
    .bind(namespace())
    .bind(resource.as_str())
    .execute(&mut *tx)
    .await
    .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
      .fetch_one(&mut *tx)
      .await
      .unwrap();
    ready_tx.send(pid).unwrap();
    std::future::pending::<()>().await;
    tx.rollback().await.unwrap();
    drop(held);
  });
  let cancelled_pid = ready_rx.await.unwrap();
  task.abort();
  assert!(task.await.unwrap_err().is_cancelled());
  let mut replacement = PaymentConnection::try_acquire(
    &cancellation_pool,
    vec![PaymentScope::source(namespace(), "cancelled-task").unwrap()],
  )
  .await
  .unwrap()
  .unwrap();
  let replacement_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
    .fetch_one(replacement.connection())
    .await
    .unwrap();
  assert_ne!(cancelled_pid, replacement_pid);
  let operation_count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_operations WHERE id=$1")
    .bind(operation_id)
    .fetch_one(replacement.connection())
    .await
    .unwrap();
  assert_eq!(operation_count, 0);
}

#[tokio::test]
async fn lock_set_expansion_discards_old_snapshots() {
  let customer = PaymentScope::customer(namespace(), "cus-a").unwrap();
  let source = PaymentScope::source(namespace(), "sub-a").unwrap();
  let other = PaymentScope::source(namespace(), "sub-b").unwrap();
  assert_eq!(
    required_scope_expansion(&[customer, source.clone()], [other.clone(), source]),
    vec![other]
  );
  assert_eq!(
    PaymentScope::source(namespace(), "sub-lock-test")
      .unwrap()
      .advisory_key(),
    -2396923840413743975
  );
  assert!(PaymentScope::source(namespace(), " sub-with-space").is_err());
  assert!(PaymentScope::customer(namespace(), "customer-with-space ").is_err());

  for (customer, expected) in [
    (json!("cus_1"), ("cus_1", None)),
    (
      json!({"id":"cus_1","email":"owner@example.com","future_field":true}),
      ("cus_1", Some("owner@example.com")),
    ),
  ] {
    let session: super::stripe_client::StripeCheckoutSession = serde_json::from_value(json!({
      "id":"cs_1",
      "url":null,
      "customer":customer,
      "subscription":null,
      "status":null,
      "future_field":true
    }))
    .unwrap();
    let customer = session.customer.as_ref().unwrap();
    assert_eq!((customer.id(), customer.email()), expected);
  }
  assert!(
    serde_json::from_value::<super::stripe_client::StripeCheckoutSession>(json!({
      "customer":null
    }))
    .is_err()
  );
  let customer: super::stripe_client::StripeCustomer = serde_json::from_value(json!({
    "id": "cus_case",
    "email": "owner@example.invalid"
  }))
  .unwrap();
  assert!(customer.matches_email("Owner@Example.Invalid"));

  let response = |status, body: &str| MockResponse {
    status,
    body: body.to_string(),
    delay: Duration::ZERO,
  };
  let (stripe_endpoint, mut stripe_requests) = mock_http(vec![
    response(200, "{}"),
    response(200, r#"{"data":[{"id":"one"}],"has_more":true}"#),
    response(200, r#"{"data":[{"id":"two"}],"has_more":false}"#),
    response(401, "{}"),
    response(429, "{}"),
    response(500, "{}"),
    MockResponse {
      status: 200,
      body: "{}".to_string(),
      delay: Duration::from_secs(2),
    },
  ])
  .await;
  let stripe_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: "acct-test".to_string(),
    live: false,
  };
  let stripe = StripeClient::with_endpoint(&stripe_config, &stripe_endpoint).unwrap();
  let mut form = super::stripe_client::StripeForm::default();
  form.push(
    "phases[0][items][0][price]",
    super::stripe_client::StripeFormValue::Text("price_1".to_string()),
  );
  form.push("metadata[next_coupon]", super::stripe_client::StripeFormValue::Clear);
  let _: serde_json::Value = stripe.post("v1/test", &form, "stable-key").await.unwrap();
  let values = stripe
    .list_all::<serde_json::Value>("v1/items", &[("customer", "cus_1")])
    .await
    .unwrap();
  assert_eq!(values, vec![json!({"id": "one"}), json!({"id": "two"})]);
  let post = stripe_requests.recv().await.unwrap();
  assert!(post.starts_with("POST /v1/test HTTP/1.1"));
  assert!(post.to_ascii_lowercase().contains("stripe-version: 2025-02-24.acacia"));
  assert!(post.to_ascii_lowercase().contains("idempotency-key: stable-key"));
  assert!(post.contains("phases%5B0%5D%5Bitems%5D%5B0%5D%5Bprice%5D=price_1"));
  assert!(post.contains("metadata%5Bnext_coupon%5D="));
  assert!(!post.contains("omitted"));
  let first_page = stripe_requests.recv().await.unwrap();
  let second_page = stripe_requests.recv().await.unwrap();
  assert!(first_page.contains("customer=cus_1&limit=100"));
  assert!(second_page.contains("starting_after=one"));
  for (status, retryable, uncertain) in [(401, false, false), (429, true, false), (500, true, false)] {
    let error = stripe.get::<serde_json::Value>("v1/failure", &[]).await.unwrap_err();
    assert_eq!(error.status, Some(status));
    assert_eq!(error.retryable, retryable);
    assert_eq!(error.uncertain, uncertain);
  }
  let timeout = stripe.get::<serde_json::Value>("v1/timeout", &[]).await.unwrap_err();
  assert_eq!(timeout.code, "stripe_transport");
  assert!(timeout.retryable);
  let raw_body = br#"{"id":"evt_1","type":"customer.updated","created":1788681600,"api_version":"2025-02-24.acacia","livemode":false,"account":"acct-test","data":{"object":{}}}"#;
  let timestamp = Utc::now();
  let mut signed = timestamp.timestamp().to_string().into_bytes();
  signed.push(b'.');
  signed.extend_from_slice(raw_body);
  let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::digest::KeyInit>::new_from_slice(b"webhook-secret").unwrap();
  hmac::Mac::update(&mut mac, &signed);
  let signature = format!(
    "t={},v1={}",
    timestamp.timestamp(),
    hex::encode(hmac::Mac::finalize(mac).into_bytes())
  );
  stripe.verify_webhook(raw_body, &signature, timestamp).unwrap();
  assert!(
    stripe
      .verify_webhook(raw_body, &signature, timestamp + chrono::Duration::minutes(6))
      .is_err()
  );

  let invalid_webhook_pool = PgPoolOptions::new()
    .connect_lazy("postgresql://localhost/unused")
    .unwrap();
  for (field, value, expected) in [
    (
      "api_version",
      "2025-03-31.basil",
      "Stripe webhook payload version mismatch",
    ),
    ("account", "acct-other", "Stripe webhook namespace mismatch"),
  ] {
    let mut payload: serde_json::Value = serde_json::from_slice(raw_body).unwrap();
    payload[field] = json!(value);
    let body = serde_json::to_vec(&payload).unwrap();
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::digest::KeyInit>::new_from_slice(b"webhook-secret").unwrap();
    hmac::Mac::update(&mut mac, timestamp.timestamp().to_string().as_bytes());
    hmac::Mac::update(&mut mac, b".");
    hmac::Mac::update(&mut mac, &body);
    let signature = format!(
      "t={},v1={}",
      timestamp.timestamp(),
      hex::encode(hmac::Mac::finalize(mac).into_bytes())
    );
    let error = super::webhook::capture_stripe(&invalid_webhook_pool, &stripe, &body, &signature)
      .await
      .unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
  }

  let (revenuecat_endpoint, mut revenuecat_requests) = mock_http(vec![
    response(
      200,
      r#"{"items":[{"id":"one"}],"next_page":"/v2/projects/project/items?cursor=one"}"#,
    ),
    response(200, r#"{"items":[{"id":"two"}],"next_page":null}"#),
    response(401, "{}"),
    response(429, "{}"),
    response(500, "{}"),
    MockResponse {
      status: 200,
      body: "{}".to_string(),
      delay: Duration::from_secs(2),
    },
  ])
  .await;
  let revenuecat_config = RevenueCatRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("revenuecat-secret".to_string())),
    webhook_auth: Arc::new(Zeroizing::new("webhook-auth".to_string())),
    project_id: "project".to_string(),
    production: false,
    product_map: Default::default(),
  };
  let revenuecat = RevenueCatClient::with_endpoint(&revenuecat_config, &revenuecat_endpoint).unwrap();
  let values = revenuecat
    .list_all::<serde_json::Value>("v2/projects/project/items")
    .await
    .unwrap();
  assert_eq!(values, vec![json!({"id": "one"}), json!({"id": "two"})]);
  assert!(revenuecat_requests.recv().await.unwrap().contains("limit=100"));
  assert!(revenuecat_requests.recv().await.unwrap().contains("cursor=one"));
  for (status, retryable) in [(401, false), (429, true), (500, true)] {
    let error = revenuecat
      .list_all::<serde_json::Value>("v2/projects/project/failure")
      .await
      .unwrap_err();
    assert_eq!(error.status, Some(status));
    assert_eq!(error.retryable, retryable);
  }
  let timeout = revenuecat
    .list_all::<serde_json::Value>("v2/projects/project/timeout")
    .await
    .unwrap_err();
  assert_eq!(timeout.code, "revenuecat_transport");
  revenuecat.verify_webhook_auth("webhook-auth").unwrap();
  assert!(revenuecat.verify_webhook_auth("wrong").is_err());

  let (cycle_endpoint, _) = mock_http(vec![
    response(
      200,
      r#"{"items":[],"next_page":"/v2/projects/project/items?cursor=one"}"#,
    ),
    response(
      200,
      r#"{"items":[],"next_page":"/v2/projects/project/items?cursor=one"}"#,
    ),
  ])
  .await;
  assert!(
    RevenueCatClient::with_endpoint(&revenuecat_config, &cycle_endpoint)
      .unwrap()
      .list_all::<serde_json::Value>("v2/projects/project/items")
      .await
      .is_err()
  );
  let (origin_endpoint, _) = mock_http(vec![response(
    200,
    r#"{"items":[],"next_page":"https://attacker.invalid/v2/projects/project/items"}"#,
  )])
  .await;
  assert!(
    RevenueCatClient::with_endpoint(&revenuecat_config, &origin_endpoint)
      .unwrap()
      .list_all::<serde_json::Value>("v2/projects/project/items")
      .await
      .is_err()
  );

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let user = insert_user(&pool, &marker).await;
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
         external_customer_id,external_subscription_id,metadata)
       VALUES($1,'stripe',$2,$3,'user',$4,'pro','monthly','active',$5,$3,'{}')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&namespace)
  .bind(&source_id)
  .bind(&user)
  .bind(&customer_id)
  .execute(&pool)
  .await
  .unwrap();
  let competing_namespace = ProviderNamespace {
    provider: Provider::RevenueCat,
    environment: ProviderEnvironment::Sandbox,
    account: format!("{marker}-competing"),
  }
  .canonical_key()
  .unwrap();
  let competing_customer = format!("rc-customer-{marker}");
  let competing_source = format!("rc-source-{marker}");
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
         gives_access,external_customer_id,external_subscription_id,external_product_id,iap_store,external_ref,
         period_end,metadata)
       VALUES($1,'revenuecat',$2,$3,'user',$4,'pro','monthly','active',true,$5,$3,'product','app_store',$6,$7,'{}')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&competing_namespace)
  .bind(&competing_source)
  .bind(&user)
  .bind(&competing_customer)
  .bind(format!("store-{competing_source}"))
  .bind(Utc::now() + chrono::Duration::days(30))
  .execute(&pool)
  .await
  .unwrap();
  let customer_scope = PaymentScope::customer(&namespace, &customer_id).unwrap();
  let connection = PaymentConnection::try_acquire(&pool, vec![customer_scope])
    .await
    .unwrap()
    .unwrap();
  let complete = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Complete {
      verified_missing_revenuecat_sources: Default::default(),
    },
    &customer_id,
    Vec::new(),
  );
  let now = Utc::now().timestamp();
  let refreshed_subscription = json!({
    "id": source_id,
    "created": now - 3600,
    "customer": customer_id,
    "status": "active",
    "cancel_at_period_end": false,
    "current_period_start": now - 3600,
    "current_period_end": now + 86400,
    "trial_start": null,
    "trial_end": null,
    "canceled_at": null,
    "schedule": null,
    "items": { "data": [{
      "id": format!("si-{marker}"),
      "quantity": 1,
      "price": {
        "id": format!("price-{marker}"),
        "active": true,
        "lookup_key": "pro_monthly",
        "unit_amount": 1000,
        "currency": "usd",
        "recurring": { "interval": "month", "interval_count": 1 },
        "product": format!("prod-{marker}")
      }
    }], "has_more": false },
    "metadata": {}
  });
  let (refresh_endpoint, mut refresh_requests) = mock_http(vec![response(
    200,
    &json!({ "data": [refreshed_subscription], "has_more": false }).to_string(),
  )])
  .await;
  let refresh_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: marker.clone(),
    live: false,
  };
  let runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(&refresh_config, &refresh_endpoint).unwrap(),
    )),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  runtime.apply_with_connection(connection, complete).await.unwrap();
  assert!(
    refresh_requests
      .recv()
      .await
      .unwrap()
      .contains(&format!("customer=cus-{marker}"))
  );
  let status: String =
    sqlx::query_scalar("SELECT status FROM provider_subscriptions WHERE provider_namespace=$1 AND source_identity=$2")
      .bind(&namespace)
      .bind(&source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(status, "active");
  cleanup(&pool, &namespace, &marker).await;
  cleanup(&pool, &competing_namespace, &marker).await;
}

#[tokio::test]
async fn operation_intent_is_frozen_before_send_and_blocks_overlapping_work() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let source = PaymentScope::source(&namespace, &format!("sub-{marker}")).unwrap();
  let secondary = PaymentScope::source(&namespace, &format!("sub-{marker}-secondary")).unwrap();
  let third = PaymentScope::source(&namespace, &format!("sub-{marker}-third")).unwrap();
  let mut connection = PaymentConnection::try_acquire(&pool, vec![source.clone(), secondary.clone(), third.clone()])
    .await
    .unwrap()
    .unwrap();
  let intent = OperationIntent {
    namespace: provider_namespace.clone(),
    operation_type: "cancel_subscription".to_string(),
    intent_id: format!("intent-{marker}"),
    resources: vec![source, secondary.clone()],
    target_type: Some("user".to_string()),
    target_id: Some(format!("rfc12-user-{marker}")),
    steps: vec![
      PaymentStepState {
        key: "cancel".to_string(),
        request: PaymentStep::CancelSubscription {
          source_id: format!("sub-{marker}"),
        },
        first_sent_at: None,
        result: None,
      },
      PaymentStepState {
        key: "verify".to_string(),
        request: PaymentStep::VerifySource {
          source_id: format!("sub-{marker}-secondary"),
        },
        first_sent_at: None,
        result: None,
      },
    ],
  };
  let first: FrozenOperation = freeze_operation(&mut connection, &intent).await.unwrap();
  assert_eq!(freeze_operation(&mut connection, &intent).await.unwrap(), first);
  assert!(
    record_operation_step_result(&mut connection, &first.id, "cancel", json!({"ok": true}))
      .await
      .is_err()
  );
  assert!(
    mark_operation_step_sent(&mut connection, &first.id, "verify", chrono::Duration::hours(23))
      .await
      .is_err()
  );
  mark_operation_step_sent(&mut connection, &first.id, "cancel", chrono::Duration::hours(23))
    .await
    .unwrap();
  let sent = freeze_operation(&mut connection, &intent).await.unwrap();
  assert!(sent.steps[0].first_sent_at.is_some());
  record_operation_step_result(&mut connection, &first.id, "cancel", json!({"ok": true}))
    .await
    .unwrap();
  let recorded = freeze_operation(&mut connection, &intent).await.unwrap();
  assert_eq!(recorded.steps[0].result, Some(json!({"ok": true})));
  let changed_request = OperationIntent {
    steps: vec![
      PaymentStepState {
        request: PaymentStep::CancelSubscription {
          source_id: format!("sub-{marker}-changed"),
        },
        ..intent.steps[0].clone()
      },
      intent.steps[1].clone(),
    ],
    ..intent.clone()
  };
  assert!(freeze_operation(&mut connection, &changed_request).await.is_err());
  record_operation_step_result(&mut connection, &first.id, "cancel", json!({"ok": true}))
    .await
    .unwrap();
  assert!(
    record_operation_step_result(&mut connection, &first.id, "cancel", json!({"ok": false}))
      .await
      .is_err()
  );
  mark_operation_step_sent(&mut connection, &first.id, "verify", chrono::Duration::hours(23))
    .await
    .unwrap();
  record_operation_step_result(&mut connection, &first.id, "verify", json!({"ok": true}))
    .await
    .unwrap();
  let overlapping = OperationIntent {
    intent_id: format!("opposite-{marker}"),
    operation_type: "resume_subscription".to_string(),
    resources: vec![secondary, third],
    ..intent.clone()
  };
  assert!(freeze_operation(&mut connection, &overlapping).await.is_err());
  let (attempts, sent, replay_seconds): (i32, bool, i64) = sqlx::query_as(
    "SELECT attempt_count,first_sent_at IS NOT NULL,EXTRACT(EPOCH FROM replay_deadline-first_sent_at)::bigint FROM \
     payment_operations WHERE id=$1",
  )
  .bind(&first.id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!((attempts, sent, replay_seconds), (2, true, 23 * 60 * 60));
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;

  let account_marker = format!("{marker}-account");
  let account_user = insert_user(&pool, &account_marker).await;
  let account_customer = format!("cus-{account_marker}");
  let account_source = format!("sub-{account_marker}");
  let account_ai_source = format!("sub-ai-{account_marker}");
  let account_namespace = ProviderNamespace {
    provider: Provider::Stripe,
    environment: ProviderEnvironment::Test,
    account: account_marker.clone(),
  };
  let account_namespace_key = account_namespace.canonical_key().unwrap();
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
         external_customer_id,external_subscription_id,period_end,metadata)
       VALUES
         ($1,'stripe',$2,$3,'user',$4,'pro','monthly','active',$5,$3,clock_timestamp()+INTERVAL '30 days','{}'),
         ($6,'stripe',$2,$7,'user',$4,'ai','yearly','past_due',$5,$7,clock_timestamp()-INTERVAL '1 day','{}')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&account_namespace_key)
  .bind(&account_source)
  .bind(&account_user)
  .bind(&account_customer)
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&account_ai_source)
  .execute(&pool)
  .await
  .unwrap();
  let account_body = |source: &str| {
    json!({
      "id": source,
      "created": Utc::now().timestamp(),
      "customer": account_customer,
      "status": "canceled",
      "cancel_at_period_end": false,
      "current_period_start": Utc::now().timestamp(),
      "current_period_end": (Utc::now() + chrono::Duration::days(30)).timestamp(),
      "trial_start": null,
      "trial_end": null,
      "canceled_at": Utc::now().timestamp(),
      "schedule": null,
      "items": { "data": [], "has_more": false },
      "metadata": {}
    })
    .to_string()
  };
  let account_responses = [&account_source, &account_ai_source]
    .into_iter()
    .map(|source| MockResponse {
      status: 200,
      body: account_body(source),
      delay: Duration::ZERO,
    })
    .collect();
  let (account_endpoint, mut account_requests) = mock_http(account_responses).await;
  let account_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: account_marker.clone(),
    live: false,
  };
  let account_runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(&account_config, &account_endpoint).unwrap(),
    )),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  assert_eq!(
    account_runtime
      .execute_for_test(json!({ "action": "prepare_user_deletion", "userId": account_user }))
      .await
      .unwrap(),
    json!({ "prepared": 2 })
  );
  let frozen_steps: serde_json::Value = sqlx::query_scalar(
    "SELECT steps FROM payment_operations WHERE provider_namespace=$1 AND operation_type='account_delete_cancel'",
  )
  .bind(&account_namespace_key)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(frozen_steps.as_array().unwrap().len(), 2);
  for source in [&account_source, &account_ai_source] {
    assert!(frozen_steps.as_array().unwrap().iter().any(|step| {
      step["request"]["path"] == format!("v1/subscriptions/{}", super::stripe_client::encode_segment(source))
    }));
  }
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(&account_user)
    .execute(&pool)
    .await
    .unwrap();
  assert!(
    super::command::recover_one_stripe_operation(&account_runtime)
      .await
      .unwrap()
      .is_some()
  );
  let operation_status: String = sqlx::query_scalar(
    "SELECT status FROM payment_operations WHERE provider_namespace=$1 AND operation_type='account_delete_cancel'",
  )
  .bind(&account_namespace_key)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(operation_status, "completed");
  let account_requests = [
    account_requests.recv().await.unwrap(),
    account_requests.recv().await.unwrap(),
  ];
  for source in [&account_source, &account_ai_source] {
    assert!(account_requests.iter().any(|request| request.starts_with(&format!(
      "DELETE /v1/subscriptions/{} HTTP/1.1",
      super::stripe_client::encode_segment(source)
    ))));
  }

  let catalog_price = |lookup_key: &str, amount: i64, interval: Option<&str>| {
    json!({
      "id": format!("price-{lookup_key}"),
      "active": true,
      "lookup_key": lookup_key,
      "unit_amount": amount,
      "currency": "usd",
      "recurring": interval.map(|interval| json!({ "interval": interval, "interval_count": 1 })),
      "product": "product-test"
    })
  };
  let mut existing_catalog = vec![
    catalog_price("pro_yearly", 8100, Some("year")),
    catalog_price("pro_lifetime", 49900, None),
    catalog_price("ai_yearly", 10680, Some("year")),
    catalog_price("team_monthly", 1200, Some("month")),
    catalog_price("team_yearly", 12000, Some("year")),
    catalog_price("selfhostedteam_monthly", 1200, Some("month")),
    catalog_price("selfhostedteam_yearly", 12000, Some("year")),
  ];
  let created_price = catalog_price("pro_monthly", 799, Some("month"));
  let first_catalog_page = json!({ "data": existing_catalog, "has_more": false }).to_string();
  existing_catalog.push(created_price.clone());
  let complete_catalog_page = json!({ "data": existing_catalog, "has_more": false }).to_string();
  let (catalog_endpoint, mut catalog_requests) = mock_http(vec![
    MockResponse {
      status: 200,
      body: first_catalog_page,
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: created_price.to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: complete_catalog_page,
      delay: Duration::ZERO,
    },
  ])
  .await;
  let catalog_runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(&account_config, &catalog_endpoint).unwrap(),
    )),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  let provisioned = catalog_runtime
    .execute_for_test(json!({ "action": "provision_stripe_catalog" }))
    .await
    .unwrap();
  assert_eq!(
    provisioned
      .get("prices")
      .and_then(serde_json::Value::as_array)
      .unwrap()
      .iter()
      .filter(|price| price.get("created") == Some(&json!(true)))
      .count(),
    1
  );
  let list_request = catalog_requests.recv().await.unwrap();
  assert!(list_request.starts_with("GET /v1/prices?"));
  let create_request = catalog_requests.recv().await.unwrap();
  assert!(create_request.starts_with("POST /v1/prices HTTP/1.1"));
  assert!(create_request.contains("lookup_key=pro_monthly"));
  assert!(create_request.contains("recurring%5Binterval%5D=month"));
  assert!(create_request.contains("product_data%5Bname%5D=AFFiNE+Pro"));
  let replayed = catalog_runtime
    .execute_for_test(json!({ "action": "provision_stripe_catalog" }))
    .await
    .unwrap();
  assert!(
    replayed
      .get("prices")
      .and_then(serde_json::Value::as_array)
      .unwrap()
      .iter()
      .all(|price| price.get("created") == Some(&json!(false)))
  );
  assert!(catalog_requests.recv().await.unwrap().starts_with("GET /v1/prices?"));

  let legacy_user = insert_user(&pool, &format!("{account_marker}-legacy")).await;
  let legacy_customer = format!("cus-{account_marker}-legacy");
  sqlx::query("INSERT INTO user_stripe_customers(user_id,stripe_customer_id,provider_namespace) VALUES($1,$2,NULL)")
    .bind(&legacy_user)
    .bind(&legacy_customer)
    .execute(&pool)
    .await
    .unwrap();
  assert!(
    load_stripe_customer(&pool, &legacy_user, &account_namespace_key)
      .await
      .unwrap_err()
      .to_string()
      .contains("requires pre-repair")
  );
  let stored: Option<String> =
    sqlx::query_scalar("SELECT provider_namespace FROM user_stripe_customers WHERE user_id=$1")
      .bind(&legacy_user)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(stored.is_none());
  cleanup(&pool, &account_namespace_key, &account_marker).await;
}

#[tokio::test]
async fn snapshot_commit_is_atomic_and_transfer_moves_the_entitlement() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let user_a = insert_user(&pool, &marker).await;
  let user_b = insert_user(&pool, &format!("{marker}-b")).await;
  let source_scope = PaymentScope::source(&namespace, &source_id).unwrap();
  let other_source_id = format!("sub-{marker}-other");
  let other_source_scope = PaymentScope::source(&namespace, &other_source_id).unwrap();
  let customer_scope = PaymentScope::customer(&namespace, &customer_id).unwrap();
  let event_id = format!("event-{marker}");
  let lock_scopes = vec![
    customer_scope.clone(),
    source_scope.clone(),
    other_source_scope,
    PaymentScope::receipt(&namespace, &event_id).unwrap(),
    PaymentScope::cloud_target("user", &user_a, Plan::Pro).unwrap(),
    PaymentScope::cloud_target("user", &user_b, Plan::Pro).unwrap(),
    PaymentScope::cloud_target("user", &user_a, Plan::Ai).unwrap(),
  ];
  let mut connection = PaymentConnection::try_acquire(&pool, lock_scopes.clone())
    .await
    .unwrap()
    .unwrap();
  let first_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
    .fetch_one(connection.connection())
    .await
    .unwrap();
  let operation = OperationIntent {
    namespace: provider_namespace.clone(),
    operation_type: "sync_subscription".to_string(),
    intent_id: format!("intent-{marker}"),
    resources: vec![source_scope.clone()],
    target_type: Some("user".to_string()),
    target_id: Some(user_a.clone()),
    steps: vec![PaymentStepState {
      key: "verify".to_string(),
      request: PaymentStep::VerifySource {
        source_id: source_id.clone(),
      },
      first_sent_at: None,
      result: None,
    }],
  };
  let operation = freeze_operation(&mut connection, &operation).await.unwrap();
  mark_operation_step_sent(&mut connection, &operation.id, "verify", chrono::Duration::hours(23))
    .await
    .unwrap();
  record_operation_step_result(&mut connection, &operation.id, "verify", json!({"verified": true}))
    .await
    .unwrap();
  let webhook_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: marker.clone(),
    live: false,
  };
  let webhook_client = Arc::new(StripeClient::with_endpoint(&webhook_config, "http://127.0.0.1:1/").unwrap());
  let webhook_runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::clone(&webhook_client)),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  let raw_event = json!({
    "id": event_id,
    "type": "customer.updated",
    "created": Utc::now().timestamp(),
    "api_version": super::stripe_client::STRIPE_API_VERSION,
    "livemode": false,
    "account": marker,
    "data": { "object": { "object": "customer", "id": customer_id } }
  })
  .to_string();
  let timestamp = Utc::now().timestamp();
  let mut signed = format!("{timestamp}.").into_bytes();
  signed.extend_from_slice(raw_event.as_bytes());
  let mut signature = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(b"webhook-secret").unwrap();
  hmac::Mac::update(&mut signature, &signed);
  let signature = format!(
    "t={timestamp},v1={}",
    hex::encode(hmac::Mac::finalize(signature).into_bytes())
  );
  sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
    .bind(&marker)
    .bind(affine_doc_loader::build_full_doc("title", "body", &marker).unwrap())
    .execute(&pool)
    .await
    .unwrap();
  let (started, started_rx) = tokio::sync::oneshot::channel();
  let (release, mut release_rx) = tokio::sync::oneshot::channel::<()>();
  let projection_pool = pool.clone();
  let projection_doc = marker.clone();
  let projection = tokio::spawn(async move {
    project_current_doc(&projection_pool, &projection_doc, &projection_doc, move |_| {
      started.send(()).unwrap();
      let deadline = std::time::Instant::now() + Duration::from_secs(15);
      while matches!(
        release_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
      ) {
        assert!(
          std::time::Instant::now() < deadline,
          "payment did not complete while search was busy"
        );
        std::hint::spin_loop();
      }
      Ok(())
    })
    .await
  });
  tokio::time::timeout(Duration::from_secs(5), started_rx)
    .await
    .unwrap()
    .unwrap();
  let first_receipt = super::webhook::capture_stripe(&pool, &webhook_client, raw_event.as_bytes(), &signature)
    .await
    .unwrap();
  let duplicate_receipt = super::webhook::capture_stripe(&pool, &webhook_client, raw_event.as_bytes(), &signature)
    .await
    .unwrap();
  assert_eq!(first_receipt, duplicate_receipt);
  assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_some());
  sqlx::query(
    "UPDATE payment_events SET processing_status='failed',next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE \
     provider_namespace=$1 AND external_event_id=$2",
  )
  .bind(&namespace)
  .bind(&event_id)
  .execute(&pool)
  .await
  .unwrap();
  assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_some());
  let receipt_attempts: i32 = sqlx::query_scalar(
    "SELECT processing_attempts FROM payment_events WHERE provider_namespace=$1 AND external_event_id=$2",
  )
  .bind(&namespace)
  .bind(&event_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(receipt_attempts, 2);
  let mut first = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user_a, &customer_id, &source_id)],
  );
  first.trials.push(TrialSnapshot {
    target_type: "user".to_string(),
    target_id: user_a.clone(),
    plan: Plan::Ai,
    external_ref: Some(source_id.clone()),
    metadata: json!({}),
  });
  first.financial_facts.push(FinancialSnapshot {
    observed_at: Utc::now(),
    fact: FinancialFact {
      invoice: None,
      kind: FinancialKind::Refund,
      status: FinancialStatus::Pending,
    },
    external_id: format!("refund-{marker}"),
    source_id: Some(source_id.clone()),
    external_invoice_id: Some(format!("invoice-{marker}")),
    external_payment_id: None,
    amount: Some(1000),
    currency: Some("USD".to_string()),
    occurred_at: Some(Utc::now()),
    metadata: json!({}),
  });
  first.invoices.push(InvoiceSnapshot {
    external_id: format!("invoice-{marker}"),
    target_id: user_a.clone(),
    currency: "USD".to_string(),
    amount: 1000,
    status: "paid".to_string(),
    reason: None,
    last_payment_error: None,
    link: None,
  });
  first.licenses.push(LicenseSnapshot {
    key: format!("rfc12-{marker}-license"),
    workspace_id: None,
    revealed_at: None,
    validate_key: Some("validate".to_string()),
  });
  first.mails.push(MailSnapshot {
    mail_name: "PaymentSuccess".to_string(),
    mail_class: "payment".to_string(),
    dedupe_key: format!("rfc12-{marker}-mail"),
    recipient_email: format!("rfc12-{marker}@example.invalid"),
    recipient_user_id: Some(user_a.clone()),
    workspace_id: None,
    payload: json!({"source": source_id}),
  });
  first.captured_event_ids.push(event_id.clone());
  first.operation = Some(OperationCompletion {
    operation_id: operation.id.clone(),
    result: json!({"source": source_id}),
  });
  let replay = first.clone();
  first.claimed_attempt = Some((event_id.clone(), receipt_attempts));
  let applied: PaymentApplyResult = apply_payment_snapshot(&mut connection, first, Deployment::Cloud)
    .await
    .unwrap();
  assert_eq!(applied.targets.len(), 1);
  assert!(applied.owner_ids.is_empty());
  connection.release().await.unwrap();
  let processed_receipt = super::webhook::capture_stripe(&pool, &webhook_client, raw_event.as_bytes(), &signature)
    .await
    .unwrap();
  assert_eq!(processed_receipt.get("status"), Some(&json!("processed")));
  release.send(()).expect("payment completed after search stopped");
  projection.await.unwrap().unwrap().unwrap();
  sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1 AND guid=$1")
    .bind(&marker)
    .execute(&pool)
    .await
    .unwrap();
  assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_none());
  let mut connection = PaymentConnection::try_acquire(&pool, lock_scopes)
    .await
    .unwrap()
    .unwrap();
  let replay_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
    .fetch_one(connection.connection())
    .await
    .unwrap();
  assert_ne!(first_pid, replay_pid);
  apply_payment_snapshot(&mut connection, replay.clone(), Deployment::Cloud)
    .await
    .unwrap();
  let mut conflicting_replay = replay;
  conflicting_replay.operation.as_mut().unwrap().result = json!({"source": source_id, "changed": true});
  let conflicting_replay = match apply_payment_snapshot(&mut connection, conflicting_replay, Deployment::Cloud).await {
    Ok(_) => panic!("conflicting completed operation result was accepted"),
    Err(error) => error,
  };
  assert!(
    conflicting_replay
      .to_string()
      .contains("operation completion does not match")
  );
  let state: (String, String, String, i64, i64, i64, i64, i64) = sqlx::query_as(
    r#"SELECT
      (SELECT target_id FROM provider_subscriptions WHERE provider_namespace=$1),
      (SELECT status FROM entitlements WHERE subject_id LIKE $2),
      (SELECT processing_status FROM payment_events WHERE provider_namespace=$1),
      (SELECT count(*) FROM subscription_trial_usages WHERE target_id=$3),
      (SELECT count(*) FROM invoices WHERE provider_namespace=$1),
      (SELECT count(*) FROM licenses WHERE key LIKE $4),
      (SELECT count(*) FROM mail_deliveries WHERE dedupe_key LIKE $4),
      (SELECT count(*) FROM payment_operations WHERE provider_namespace=$1 AND status='completed')"#,
  )
  .bind(&namespace)
  .bind(format!("{namespace}%"))
  .bind(&user_a)
  .bind(format!("rfc12-{marker}%"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(
    (state.0, state.1, state.2),
    (user_a.clone(), "active".into(), "processed".into())
  );
  assert_eq!((state.3, state.4, state.5, state.6, state.7), (1, 1, 1, 1, 1));

  let poison_event = format!("evt-{marker}-poison");
  let healthy_event = format!("evt-{marker}-healthy");
  for (event_id, created_at) in [
    (&poison_event, Utc::now() - chrono::Duration::seconds(1)),
    (&healthy_event, Utc::now()),
  ] {
    sqlx::query(
      r#"INSERT INTO payment_events(
           id,provider,provider_namespace,event_type,external_event_id,occurred_at,metadata,created_at,updated_at)
         VALUES($1,'stripe',$2,'unsupported.event',$3,$4,'{}',$4,$4)"#,
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&namespace)
    .bind(event_id)
    .bind(created_at)
    .execute(&pool)
    .await
    .unwrap();
  }
  assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_some());
  sqlx::query("UPDATE payment_events SET processing_attempts=5 WHERE provider_namespace=$1 AND external_event_id=$2")
    .bind(&namespace)
    .bind(&poison_event)
    .execute(&pool)
    .await
    .unwrap();
  super::worker::fail_receipt(
    &webhook_runtime,
    &poison_event,
    &namespace,
    5,
    &crate::runtime::RuntimeError::invalid_state("unsupported payment event"),
  )
  .await;
  assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_some());
  let receipt_states: (String, String) = sqlx::query_as(
    "SELECT (SELECT processing_status FROM payment_events WHERE provider_namespace=$1 AND \
     external_event_id=$2),(SELECT processing_status FROM payment_events WHERE provider_namespace=$1 AND \
     external_event_id=$3)",
  )
  .bind(&namespace)
  .bind(&poison_event)
  .bind(&healthy_event)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(receipt_states, ("blocked".to_string(), "processing".to_string()));

  let mut timeout_tx = pool.begin().await.unwrap();
  sqlx::query("SET LOCAL statement_timeout='10ms'")
    .execute(&mut *timeout_tx)
    .await
    .unwrap();
  let timeout = sqlx::query("SELECT pg_sleep(0.1)")
    .execute(&mut *timeout_tx)
    .await
    .unwrap_err();
  timeout_tx.rollback().await.unwrap();
  let timeout = crate::runtime::RuntimeError::database("upsert entitlement", timeout);
  for (attempts, delay) in [(5, 80.0), (12, 300.0)] {
    sqlx::query(
      "UPDATE payment_events SET processing_status='processing',processing_attempts=$3 WHERE provider_namespace=$1 \
       AND external_event_id=$2",
    )
    .bind(&namespace)
    .bind(&healthy_event)
    .bind(attempts)
    .execute(&pool)
    .await
    .unwrap();
    super::worker::fail_receipt(&webhook_runtime, &healthy_event, &namespace, attempts, &timeout).await;
    let retry: (String, f64) = sqlx::query_as(
      "SELECT processing_status,extract(epoch FROM next_attempt_at-updated_at)::float8 FROM payment_events WHERE \
       provider_namespace=$1 AND external_event_id=$2",
    )
    .bind(&namespace)
    .bind(&healthy_event)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retry.0, "failed");
    assert!((retry.1 - delay).abs() < 1.0);
    assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_none());
    sqlx::query(
      "UPDATE payment_events SET next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE provider_namespace=$1 \
       AND external_event_id=$2",
    )
    .bind(&namespace)
    .bind(&healthy_event)
    .execute(&pool)
    .await
    .unwrap();
    assert!(super::worker::claim_receipt(&webhook_runtime).await.unwrap().is_some());
  }

  let permanent = sqlx::query("SELECT 1/0").execute(&pool).await.unwrap_err();
  super::worker::fail_receipt(
    &webhook_runtime,
    &healthy_event,
    &namespace,
    13,
    &crate::runtime::RuntimeError::database("invalid payment query", permanent),
  )
  .await;
  let blocked: (String, bool) = sqlx::query_as(
    "SELECT processing_status,next_attempt_at IS NULL FROM payment_events WHERE provider_namespace=$1 AND \
     external_event_id=$2",
  )
  .bind(&namespace)
  .bind(&healthy_event)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(blocked, ("blocked".to_string(), true));

  let dispute_time = Utc::now();
  let financial_snapshot = |status, occurred_at| {
    let mut next = snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![subscription(&user_a, &customer_id, &source_id)],
    );
    next.financial_facts.push(FinancialSnapshot {
      observed_at: occurred_at,
      fact: FinancialFact {
        invoice: None,
        kind: FinancialKind::Dispute,
        status,
      },
      external_id: format!("dispute-{marker}"),
      source_id: Some(source_id.clone()),
      external_invoice_id: None,
      external_payment_id: None,
      amount: Some(1000),
      currency: Some("USD".to_string()),
      occurred_at: Some(occurred_at),
      metadata: json!({}),
    });
    next
  };
  apply_payment_snapshot(
    &mut connection,
    financial_snapshot(FinancialStatus::Open, dispute_time),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let restricted: String = sqlx::query_scalar("SELECT status FROM entitlements WHERE subject_id LIKE $1")
    .bind(format!("{namespace}%"))
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(restricted, "expired");
  apply_payment_snapshot(
    &mut connection,
    financial_snapshot(FinancialStatus::Won, dispute_time + chrono::Duration::seconds(2)),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  apply_payment_snapshot(
    &mut connection,
    financial_snapshot(FinancialStatus::Open, dispute_time + chrono::Duration::seconds(1)),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let cleared: (String, String) = sqlx::query_as(
    "SELECT (SELECT status FROM entitlements WHERE subject_id LIKE $1),(SELECT status FROM payment_financial_facts \
     WHERE provider_namespace=$2 AND external_id=$3)",
  )
  .bind(format!("{namespace}%"))
  .bind(&namespace)
  .bind(format!("dispute-{marker}"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(cleared, ("active".to_string(), "won".to_string()));
  let equal_time_regression = apply_payment_snapshot(
    &mut connection,
    financial_snapshot(FinancialStatus::Open, dispute_time + chrono::Duration::seconds(2)),
    Deployment::Cloud,
  )
  .await
  .unwrap_err();
  assert!(equal_time_regression.to_string().contains("equal timestamp"));

  let financial_identity_snapshot = |financial_source: Option<String>, occurred_at| {
    let mut next = snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![subscription(&user_a, &customer_id, &source_id)],
    );
    next.financial_facts.push(FinancialSnapshot {
      observed_at: occurred_at,
      fact: FinancialFact {
        invoice: None,
        kind: FinancialKind::Dispute,
        status: FinancialStatus::Won,
      },
      external_id: format!("dispute-{marker}"),
      source_id: financial_source,
      external_invoice_id: None,
      external_payment_id: None,
      amount: Some(1000),
      currency: Some("USD".to_string()),
      occurred_at: Some(occurred_at),
      metadata: json!({}),
    });
    next
  };
  apply_payment_snapshot(
    &mut connection,
    financial_identity_snapshot(None, dispute_time + chrono::Duration::seconds(3)),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let conflicting_financial_source = match apply_payment_snapshot(
    &mut connection,
    financial_identity_snapshot(Some(other_source_id), dispute_time + chrono::Duration::seconds(4)),
    Deployment::Cloud,
  )
  .await
  {
    Ok(_) => panic!("financial fact source identity was reassigned"),
    Err(error) => error,
  };
  assert!(
    conflicting_financial_source
      .to_string()
      .contains("conflicting payment financial source identity")
  );
  let financial_source: String = sqlx::query_scalar(
    "SELECT source_identity FROM payment_financial_facts WHERE provider_namespace=$1 AND object_kind='dispute' AND \
     external_id=$2",
  )
  .bind(&namespace)
  .bind(format!("dispute-{marker}"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(financial_source, source_id);

  let refund_time = dispute_time + chrono::Duration::seconds(5);
  let refund_snapshot = |status| {
    let mut next = snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![subscription(&user_a, &customer_id, &source_id)],
    );
    next.financial_facts.push(FinancialSnapshot {
      observed_at: refund_time,
      fact: FinancialFact {
        invoice: None,
        kind: FinancialKind::Refund,
        status,
      },
      external_id: format!("equal-refund-{marker}"),
      source_id: Some(source_id.clone()),
      external_invoice_id: None,
      external_payment_id: None,
      amount: Some(1000),
      currency: Some("USD".to_string()),
      occurred_at: Some(refund_time),
      metadata: json!({}),
    });
    next
  };
  apply_payment_snapshot(
    &mut connection,
    refund_snapshot(FinancialStatus::Succeeded),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  assert!(
    apply_payment_snapshot(
      &mut connection,
      refund_snapshot(FinancialStatus::Failed),
      Deployment::Cloud,
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("equal timestamp")
  );

  let transferred = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user_b, &customer_id, &source_id)],
  );
  let transfer_error = apply_payment_snapshot(&mut connection, transferred, Deployment::Cloud)
    .await
    .unwrap_err();
  assert!(transfer_error.to_string().contains("ownership transfer evidence"));
  let targets: (String, String) = sqlx::query_as(
    "SELECT (SELECT target_id FROM provider_subscriptions WHERE provider_namespace=$1),(SELECT target_id FROM \
     entitlements WHERE subject_id LIKE $2)",
  )
  .bind(&namespace)
  .bind(format!("{namespace}%"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(targets, (user_a.clone(), user_a.clone()));
  connection.release().await.unwrap();

  let mut incomplete_lock_set = PaymentConnection::try_acquire(&pool, vec![customer_scope.clone()])
    .await
    .unwrap()
    .unwrap();
  let complete = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Complete {
      verified_missing_revenuecat_sources: Default::default(),
    },
    &customer_id,
    Vec::new(),
  );
  assert!(
    apply_payment_snapshot(&mut incomplete_lock_set, complete, Deployment::Cloud)
      .await
      .is_err()
  );
  incomplete_lock_set.release().await.unwrap();
  let mut complete_lock_set = PaymentConnection::try_acquire(
    &pool,
    vec![
      customer_scope,
      source_scope,
      PaymentScope::cloud_target("user", &user_a, Plan::Pro).unwrap(),
    ],
  )
  .await
  .unwrap()
  .unwrap();
  apply_payment_snapshot(
    &mut complete_lock_set,
    snapshot(
      provider_namespace,
      SnapshotCoverage::Complete {
        verified_missing_revenuecat_sources: Default::default(),
      },
      &customer_id,
      Vec::new(),
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let status: String = sqlx::query_scalar("SELECT status FROM entitlements WHERE subject_id LIKE $1")
    .bind(format!("{namespace}%"))
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(status, "revoked");
  complete_lock_set.release().await.unwrap();

  let now = Utc::now().timestamp();
  let stripe_subscription = json!({
    "id": source_id,
    "created": now - 3600,
    "customer": customer_id,
    "status": "active",
    "cancel_at_period_end": false,
    "current_period_start": now - 3600,
    "current_period_end": now + 86400,
    "trial_start": null,
    "trial_end": null,
    "canceled_at": null,
    "schedule": null,
    "items": {
      "data": [{
        "id": format!("si-{marker}"),
        "quantity": 1,
        "price": {
          "id": format!("price-{marker}"),
          "active": false,
          "lookup_key": "pro_yearly_old_tax_inclusive",
          "unit_amount": 1000,
          "currency": "usd",
          "recurring": { "interval": "year", "interval_count": 1 },
          "product": format!("prod-{marker}")
        }
      }],
      "has_more": false
    },
    "metadata": {}
  });
  let invoice_id = format!("open-invoice-{marker}");
  let stripe_invoice = json!({
    "id": invoice_id,
    "customer": customer_id,
    "status": "open",
    "currency": "usd",
    "total": 1000,
    "billing_reason": "subscription_cycle",
    "hosted_invoice_url": null,
    "created": now,
    "lines": { "data": [], "has_more": false },
    "parent": null,
    "subscription": source_id,
    "payment_intent": null,
    "last_finalization_error": null,
    "status_transitions": { "finalized_at": now }
  });
  let mut canceled_unmapped = stripe_subscription.clone();
  canceled_unmapped["id"] = json!(format!("unmapped-{source_id}"));
  canceled_unmapped["status"] = json!("canceled");
  canceled_unmapped["items"]["data"][0]["price"]["lookup_key"] = serde_json::Value::Null;
  canceled_unmapped["items"]["data"][0]["price"]["unit_amount"] = json!(0);
  let mut canceled_orphan = stripe_subscription.clone();
  canceled_orphan["id"] = json!(format!("orphan-{source_id}"));
  canceled_orphan["status"] = json!("canceled");
  canceled_orphan["items"]["data"][0]["price"]["lookup_key"] = json!("team_yearly");
  canceled_orphan["metadata"] = json!({"workspaceId": "deleted-workspace"});
  let mut expired_orphan = canceled_orphan.clone();
  expired_orphan["id"] = json!(format!("expired-orphan-{source_id}"));
  expired_orphan["status"] = json!("incomplete_expired");
  let (reconcile_endpoint, mut reconcile_requests) = mock_http(vec![
    MockResponse {
      status: 400,
      body: json!({"error":{"type":"invalid_request_error","code":"resource_missing"}}).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 400,
      body: json!({"error":{"type":"invalid_request_error","code":"resource_missing"}}).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: json!({ "data": [stripe_subscription.clone(), canceled_unmapped.clone(), canceled_orphan.clone(), expired_orphan.clone()], "has_more": false }).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: json!({ "data": [stripe_subscription.clone(), canceled_unmapped.clone(), canceled_orphan.clone(), expired_orphan.clone()], "has_more": false }).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 400,
      body: json!({"error":{"type":"invalid_request_error","code":"resource_missing"}}).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 400,
      body: json!({"error":{"type":"invalid_request_error","code":"resource_missing"}}).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: stripe_invoice.to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: stripe_subscription.to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: stripe_invoice.to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: stripe_subscription.to_string(),
      delay: Duration::ZERO,
    },
  ])
  .await;
  let reconcile_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: marker.clone(),
    live: false,
  };
  let reconcile_runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(&reconcile_config, &reconcile_endpoint).unwrap(),
    )),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  for _ in 0..2 {
    assert!(
      super::reconcile::reconcile_one_source(&reconcile_runtime)
        .await
        .unwrap()
        .is_none()
    );
    let error: Option<String> = sqlx::query_scalar(
      "SELECT payload->>'lastError' FROM runtime_states WHERE purpose='payment_reconcile_cursor:source' AND \
       lookup_key=$1",
    )
    .bind(&namespace)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(error.is_some());
  }
  assert!(
    super::reconcile::reconcile_one_source(&reconcile_runtime)
      .await
      .unwrap()
      .is_none()
  );
  check_and_expire_reconcile_cooldown(
    &reconcile_runtime,
    &namespace,
    "payment_reconcile_cursor:source",
    chrono::TimeDelta::minutes(30),
    super::reconcile::reconcile_one_source,
  )
  .await;
  assert!(
    super::reconcile::reconcile_one_source(&reconcile_runtime)
      .await
      .unwrap()
      .is_some()
  );
  assert!(
    super::reconcile::reconcile_one_source(&reconcile_runtime)
      .await
      .unwrap()
      .is_some()
  );
  assert!(
    super::reconcile::reconcile_one_source(&reconcile_runtime)
      .await
      .unwrap()
      .is_none()
  );
  sqlx::query(
    "UPDATE payment_financial_facts SET status='succeeded' WHERE provider_namespace=$1 AND object_kind='refund' AND \
     status='pending'",
  )
  .bind(&namespace)
  .execute(&pool)
  .await
  .unwrap();
  sqlx::query(
    r#"INSERT INTO payment_financial_facts(
         id,provider,provider_namespace,object_kind,external_id,source_identity,status,occurred_at,metadata)
       VALUES($1,'stripe',$2,'invoice',$3,$4,'open',clock_timestamp(),jsonb_build_object('observedAt',clock_timestamp()-INTERVAL '1 day'))"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&namespace)
  .bind(&invoice_id)
  .bind(&source_id)
  .execute(&pool)
  .await
  .unwrap();
  for _ in 0..2 {
    assert!(
      super::financial_reconcile::reconcile_one_financial(&reconcile_runtime)
        .await
        .is_err()
    );
    let error: Option<String> = sqlx::query_scalar(
      "SELECT payload->>'lastError' FROM runtime_states WHERE purpose='payment_reconcile_cursor:financial' AND \
       lookup_key=$1",
    )
    .bind(&namespace)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(error.is_some());
  }
  assert!(
    super::financial_reconcile::reconcile_one_financial(&reconcile_runtime)
      .await
      .unwrap()
      .is_none()
  );
  check_and_expire_reconcile_cooldown(
    &reconcile_runtime,
    &namespace,
    "payment_reconcile_cursor:financial",
    chrono::TimeDelta::minutes(5),
    super::financial_reconcile::reconcile_one_financial,
  )
  .await;
  assert!(
    super::financial_reconcile::reconcile_one_financial(&reconcile_runtime)
      .await
      .unwrap()
      .is_some()
  );
  assert!(
    super::financial_reconcile::reconcile_one_financial(&reconcile_runtime)
      .await
      .unwrap()
      .is_some()
  );
  assert!(
    super::financial_reconcile::reconcile_one_financial(&reconcile_runtime)
      .await
      .unwrap()
      .is_none()
  );
  let reconcile_operations: Vec<(String, i64)> = sqlx::query_as(
    "SELECT operation_type,count(*) FROM payment_operations WHERE provider_namespace=$1 AND operation_type LIKE \
     'reconcile_%' GROUP BY operation_type ORDER BY operation_type",
  )
  .bind(&namespace)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert!(reconcile_operations.is_empty());
  let cursor_generations: Vec<i64> = sqlx::query_scalar(
    "SELECT (payload->>'generation')::bigint FROM runtime_states WHERE purpose LIKE 'payment_reconcile_cursor:%' AND \
     lookup_key=$1 ORDER BY purpose",
  )
  .bind(&namespace)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(cursor_generations, vec![2, 2]);
  let requests = (0..10)
    .map(|_| reconcile_requests.try_recv().unwrap())
    .collect::<Vec<_>>();
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.starts_with("GET /v1/subscriptions?"))
      .count(),
    4
  );
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.starts_with(&format!("GET /v1/invoices/{invoice_id}?")))
      .count(),
    4
  );
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.starts_with(&format!("GET /v1/subscriptions/{source_id}?")))
      .count(),
    2
  );
  let stale_namespace = ProviderNamespace {
    provider: Provider::Stripe,
    environment: ProviderEnvironment::Test,
    account: format!("{marker}-previous"),
  }
  .canonical_key()
  .unwrap();
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
         external_customer_id,external_subscription_id,period_end,metadata,updated_at)
       VALUES($1,'stripe',$2,$3,'user',$4,'pro','lifetime','active',$5,$3,
              clock_timestamp()+INTERVAL '30 days','{}',clock_timestamp()+INTERVAL '1 minute')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&stale_namespace)
  .bind(format!("stale-{source_id}"))
  .bind(&user_a)
  .bind(format!("stale-{customer_id}"))
  .execute(&pool)
  .await
  .unwrap();
  let namespace_selection = match reconcile_runtime
    .execute_for_test(json!({
      "action": "mutate_subscription",
      "actorUserId": user_a,
      "targetType": "user",
      "targetId": user_a,
      "plan": "pro",
      "mutation": "invalid",
      "intentId": uuid::Uuid::new_v4().to_string(),
    }))
    .await
  {
    Ok(_) => panic!("subscription mutation selected the stale provider namespace"),
    Err(error) => error,
  };
  assert!(
    namespace_selection
      .to_string()
      .contains("unknown payment subscription mutation")
  );
  sqlx::query(
    "UPDATE provider_subscriptions SET recurring='lifetime' WHERE provider_namespace=$1 AND source_identity=$2",
  )
  .bind(&namespace)
  .bind(&source_id)
  .execute(&pool)
  .await
  .unwrap();
  let lifetime_mutation = match reconcile_runtime
    .execute_for_test(json!({
      "action": "mutate_subscription",
      "actorUserId": user_a,
      "targetType": "user",
      "targetId": user_a,
      "plan": "pro",
      "mutation": "cancel",
      "intentId": uuid::Uuid::new_v4().to_string(),
    }))
    .await
  {
    Ok(_) => panic!("lifetime subscription mutation was accepted"),
    Err(error) => error,
  };
  assert!(
    lifetime_mutation
      .to_string()
      .contains("cant_update_onetime_subscription")
  );
  cleanup(&pool, &stale_namespace, &marker).await;
  cleanup(&pool, &namespace, &marker).await;

  let license_marker = format!("{marker}-license");
  let license_namespace = ProviderNamespace {
    provider: Provider::Stripe,
    environment: ProviderEnvironment::Test,
    account: license_marker.clone(),
  };
  let license_namespace_key = license_namespace.canonical_key().unwrap();
  let license_config = StripeRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
    webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    account_id: license_marker.clone(),
    live: false,
  };
  let license_subscription = |legacy: bool, quantity| {
    let license_source = format!("sub-{license_marker}-{legacy}");
    let license_customer = format!("cus-{license_marker}-{legacy}");
    json!({
      "id": license_source,
      "created": now - 3600,
      "customer": license_customer,
      "status": "active",
      "cancel_at_period_end": false,
      "current_period_start": now - 3600,
      "current_period_end": now + 86400,
      "items": {"data": [{
        "id": format!("si-{license_marker}-{legacy}"),
        "quantity": quantity,
        "price": {
          "id": format!("price-{license_marker}"),
          "active": false,
          "lookup_key": "selfhostedteam_yearly",
          "unit_amount": 12000,
          "currency": "usd",
          "recurring": {"interval": "year", "interval_count": 1},
          "product": format!("prod-{license_marker}")
        }
      }], "has_more": false},
      "metadata": {}
    })
  };
  let mut responses: Vec<_> = (0..3)
    .map(|_| MockResponse {
      status: 200,
      body: r#"{"id":"bps_license","url":"https://billing.example/renew"}"#.into(),
      delay: Duration::ZERO,
    })
    .collect();
  responses.extend([5, 4].map(|quantity| MockResponse {
    status: 200,
    body: license_subscription(false, quantity).to_string(),
    delay: Duration::ZERO,
  }));
  let (portal_endpoint, mut portal_requests) = mock_http(responses).await;
  let license_runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(&license_config, &portal_endpoint).unwrap(),
    )),
    revenuecat: None,
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: None,
    mail_hash_key: [0; 32],
    license_issuer_private_key: Some(Arc::new(zeroize::Zeroizing::new(
      crate::entitlement::tests::TEST_PRIVATE_KEY.to_string(),
    ))),
    worker: tokio::sync::Mutex::new(None),
  };
  for legacy in [true, false] {
    let license_key = format!("rfc12-{license_marker}-{legacy}");
    let license_source = format!("sub-{license_marker}-{legacy}");
    let license_customer = format!("cus-{license_marker}-{legacy}");
    let observation =
      serde_json::from_value::<stripe_client::StripeSubscription>(license_subscription(legacy, 5)).unwrap();
    let stale_snapshot = super::snapshot::stripe_subscription_snapshot(
      &pool,
      license_runtime.stripe.as_deref().unwrap(),
      observation.clone(),
      Vec::new(),
      None,
    )
    .await
    .unwrap();
    let discarded_key = stale_snapshot.subscriptions[0].target_id.clone();
    assert!(uuid::Uuid::parse_str(&discarded_key).is_ok());
    sqlx::query("INSERT INTO licenses(key) VALUES($1)")
      .bind(&license_key)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      r#"INSERT INTO provider_subscriptions(
           id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
           quantity,external_customer_id,external_subscription_id,period_end,metadata)
         VALUES($1,'stripe',$2,$3,'instance',$4,$6,'yearly','active',5,$5,$3,
                clock_timestamp()+INTERVAL '30 days','{}')"#,
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&license_namespace_key)
    .bind(&license_source)
    .bind(&license_key)
    .bind(&license_customer)
    .bind(if legacy { "selfhostedteam" } else { "selfhost_team" })
    .execute(&pool)
    .await
    .unwrap();
    let stale_error = license_runtime.apply_snapshot(stale_snapshot).await.err().unwrap();
    assert!(
      stale_error
        .to_string()
        .contains("payment ownership transfer evidence does not match")
    );
    let discarded_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM licenses WHERE key=$1)")
      .bind(&discarded_key)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert!(!discarded_exists);
    let snapshot = super::snapshot::stripe_subscription_snapshot(
      &pool,
      license_runtime.stripe.as_deref().unwrap(),
      observation,
      Vec::new(),
      None,
    )
    .await
    .unwrap();
    assert_eq!(snapshot.subscriptions[0].target_id, license_key);
    assert_eq!(snapshot.subscriptions[0].quantity, Some(5.0));
    license_runtime.apply_snapshot(snapshot).await.unwrap();
    sqlx::query("UPDATE provider_subscriptions SET plan=$2 WHERE source_identity=$1")
      .bind(&license_source)
      .bind(if legacy { "selfhostedteam" } else { "selfhost_team" })
      .execute(&pool)
      .await
      .unwrap();
    let operation_id = uuid::Uuid::new_v4().to_string();
    let activated = license_runtime.execute_for_test(if legacy {
      json!({"action":"activate_legacy_license","licenseKey":license_key})
    } else {
      json!({"action":"activate_license","licenseKey":license_key,"workspaceId":"remote-workspace","operationId":operation_id})
    }).await.unwrap();
    let generation = activated["validateKey"].as_str().unwrap().to_string();
    sqlx::query(
      "INSERT INTO \
       payment_financial_facts(id,provider,provider_namespace,object_kind,external_id,source_identity,status,amount,\
       metadata) VALUES($1,'stripe',$2,'refund',$1,$3,'succeeded',1,'{}')",
    )
    .bind(format!("re-{license_source}"))
    .bind(&license_namespace_key)
    .bind(&license_source)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE payment_financial_facts SET occurred_at=clock_timestamp()-INTERVAL '90 days' WHERE id=$1")
      .bind(format!("re-{license_source}"))
      .execute(&pool)
      .await
      .unwrap();
    license_runtime.execute_for_test(if legacy {
      json!({"action":"check_legacy_license_health","licenseKey":license_key,"validateKey":generation})
    } else {
      json!({"action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace"})
    }).await.unwrap();
    sqlx::query("UPDATE payment_financial_facts SET occurred_at=NULL WHERE id=$1")
      .bind(format!("re-{license_source}"))
      .execute(&pool)
      .await
      .unwrap();
    let refunded = license_runtime.execute_for_test(if legacy {
      json!({"action":"check_legacy_license_health","licenseKey":license_key,"validateKey":generation})
    } else {
      json!({"action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace"})
    }).await.err().unwrap();
    assert_eq!(refunded.to_string(), "license_expired");
    let denied = license_runtime
      .execute_for_test(json!({
        "action":"update_quantity","targetType":"instance","targetId":license_key,
        "plan":"selfhost_team","quantity":6,"intentId":operation_id,
        "validateKey":(!legacy).then_some(&generation)
      }))
      .await
      .unwrap_err();
    assert_eq!(denied.to_string(), "license_expired");
    sqlx::query("DELETE FROM payment_financial_facts WHERE provider_namespace=$1 AND source_identity=$2")
      .bind(&license_namespace_key)
      .bind(&license_source)
      .execute(&pool)
      .await
      .unwrap();

    if legacy {
      assert_eq!(activated["license"]["plan"], "selfhostedteam");
      assert_eq!(activated["license"]["quantity"], 5);
      assert!(activated["license"]["endAt"].as_i64().unwrap() > Utc::now().timestamp_millis());
      for _ in 0..2 {
        let health = license_runtime
          .execute_for_test(json!({
            "action":"check_legacy_license_health","licenseKey":license_key,"validateKey":generation,
          }))
          .await
          .unwrap();
        assert_eq!(health["validateKey"], generation);
      }
      assert_eq!(
        license_runtime
          .license_customer_portal_url(&license_key, None)
          .await
          .unwrap(),
        "https://billing.example/renew"
      );
      assert!(portal_requests.recv().await.unwrap().contains(&license_customer));
      assert!(license_runtime.execute_for_test(json!({
        "action":"activate_license","licenseKey":license_key,"workspaceId":"remote-workspace","operationId":operation_id,
      })).await.is_err());
      assert!(license_runtime.execute_for_test(json!({
        "action":"check_license_health","licenseKey":license_key,"validateKey":operation_id,"workspaceId":"remote-workspace",
      })).await.is_err());
      let unbound: Option<String> = sqlx::query_scalar("SELECT workspace_id FROM licenses WHERE key=$1")
        .bind(&license_key)
        .fetch_one(&pool)
        .await
        .unwrap();
      assert!(unbound.is_none());
      let upgrade_lock = PaymentConnection::try_acquire(
        &pool,
        vec![PaymentScope::billing_target(&license_namespace_key, "instance", &license_key).unwrap()],
      )
      .await
      .unwrap()
      .unwrap();
      for command in [
        json!({"action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace"}),
        json!({"action":"update_quantity","targetType":"instance","targetId":license_key,"plan":"selfhost_team","quantity":5,"intentId":uuid::Uuid::new_v4().to_string()}),
      ] {
        assert_eq!(
          license_runtime
            .execute_for_test(command)
            .await
            .err()
            .unwrap()
            .to_string(),
          "payment_busy"
        );
      }
      drop(upgrade_lock);
      let constraint = format!("license_upgrade_{}", uuid::Uuid::new_v4().simple());
      sqlx::query(&format!(
        "ALTER TABLE licenses ADD CONSTRAINT {constraint} CHECK (key <> '{license_key}' OR workspace_id IS NULL) NOT \
         VALID"
      ))
      .execute(&pool)
      .await
      .unwrap();
      let failed = license_runtime.execute_for_test(json!({
        "action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace",
      })).await;
      sqlx::query(&format!("ALTER TABLE licenses DROP CONSTRAINT {constraint}"))
        .execute(&pool)
        .await
        .unwrap();
      assert!(failed.is_err());
      let binding: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT workspace_id,validate_key FROM licenses WHERE key=$1")
          .bind(&license_key)
          .fetch_one(&pool)
          .await
          .unwrap();
      assert_eq!(binding, (None, Some(generation.clone())));
    } else {
      assert_eq!(generation, operation_id);
    }
    for _ in 0..2 {
      let health = license_runtime.execute_for_test(json!({
        "action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace",
      })).await.unwrap();
      assert_eq!(health["validateKey"], generation);
      assert!(health["license"].as_str().is_some_and(|value| !value.is_empty()));
    }
    let binding: (Option<String>, Option<String>) =
      sqlx::query_as("SELECT workspace_id,validate_key FROM licenses WHERE key=$1")
        .bind(&license_key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(binding, (Some("remote-workspace".into()), Some(generation.clone())));
    for command in [
      json!({"action":"deactivate_legacy_license","licenseKey":license_key}),
      json!({"action":"check_legacy_license_health","licenseKey":license_key,"validateKey":generation}),
      json!({"action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"other-workspace"}),
      json!({"action":"update_quantity","targetType":"instance","targetId":license_key,"plan":"selfhost_team","quantity":5,"intentId":uuid::Uuid::new_v4().to_string()}),
      json!({"action":"update_recurring","targetType":"instance","targetId":license_key,"plan":"selfhost_team","recurring":"monthly","intentId":uuid::Uuid::new_v4().to_string()}),
      json!({"action":"deactivate_license","licenseKey":license_key,"validateKey":uuid::Uuid::new_v4().to_string()}),
    ] {
      assert!(license_runtime.execute_for_test(command).await.is_err());
    }
    assert!(
      license_runtime
        .license_customer_portal_url(&license_key, None)
        .await
        .is_err()
    );
    sqlx::query(
      "UPDATE provider_subscriptions SET period_end=clock_timestamp()-INTERVAL '1 day' WHERE source_identity=$1",
    )
    .bind(&license_source)
    .execute(&pool)
    .await
    .unwrap();
    let expired = license_runtime.execute_for_test(json!({
      "action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace",
    })).await.err().unwrap();
    assert_eq!(expired.to_string(), "license_expired");
    assert_eq!(
      license_runtime
        .license_customer_portal_url(&license_key, Some(&generation))
        .await
        .unwrap(),
      "https://billing.example/renew"
    );
    assert!(portal_requests.recv().await.unwrap().contains(&license_customer));
    sqlx::query(
      "UPDATE provider_subscriptions SET period_end=clock_timestamp()+INTERVAL '30 days' WHERE source_identity=$1",
    )
    .bind(&license_source)
    .execute(&pool)
    .await
    .unwrap();
    let renewed = license_runtime.execute_for_test(json!({
      "action":"check_license_health","licenseKey":license_key,"validateKey":generation,"workspaceId":"remote-workspace",
    })).await.unwrap();
    assert_eq!(renewed["validateKey"], generation);
    if !legacy {
      for (direction, goal, current) in [("expand", 2, 5), ("shrink", 6, 4)] {
        let result = license_runtime
          .execute_for_test(json!({
            "action":"update_quantity","targetType":"instance","targetId":license_key,
            "plan":"selfhost_team","quantity":goal,"direction":direction,
            "validateKey":generation,"intentId":uuid::Uuid::new_v4().to_string(),
          }))
          .await
          .unwrap();
        assert_eq!(result, json!({"status":"unchanged","quantity":current}));
        assert!(
          portal_requests
            .try_recv()
            .unwrap()
            .starts_with("GET /v1/subscriptions/")
        );
      }
    }
    assert_eq!(
      license_runtime
        .execute_for_test(json!({
          "action":"deactivate_license","licenseKey":license_key,"validateKey":generation,
        }))
        .await
        .unwrap(),
      json!({"status":"deactivated"})
    );
    let new_generation = uuid::Uuid::new_v4().to_string();
    license_runtime
      .execute_for_test(json!({
        "action":"activate_license","licenseKey":license_key,"workspaceId":"new-workspace","operationId":new_generation,
      }))
      .await
      .unwrap();
    assert!(
      license_runtime
        .execute_for_test(json!({
          "action":"deactivate_license","licenseKey":license_key,"validateKey":generation,
        }))
        .await
        .is_err()
    );
    let binding: (Option<String>, Option<String>) =
      sqlx::query_as("SELECT workspace_id,validate_key FROM licenses WHERE key=$1")
        .bind(&license_key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(binding, (Some("new-workspace".into()), Some(new_generation)));
  }
  cleanup(&pool, &license_namespace_key, &license_marker).await;
  let lifetime_marker = format!("{marker}-lifetime");
  let lifetime_user = insert_user(&pool, &lifetime_marker).await;
  let lifetime_customer = format!("cus-{lifetime_marker}");
  let lifetime_invoice_id = format!("in-{lifetime_marker}");
  let lifetime_source = format!("stripe_invoice:{lifetime_invoice_id}");
  let lifetime_namespace = self::provider_namespace(&lifetime_marker);
  let lifetime_namespace_key = lifetime_namespace.canonical_key().unwrap();
  sqlx::query("INSERT INTO user_stripe_customers(user_id,stripe_customer_id,provider_namespace) VALUES($1,$2,$3)")
    .bind(&lifetime_user)
    .bind(&lifetime_customer)
    .bind(&lifetime_namespace_key)
    .execute(&pool)
    .await
    .unwrap();
  let mut lifetime = subscription(&lifetime_user, &lifetime_customer, &lifetime_source);
  lifetime.recurring = SubscriptionRecurring::Lifetime;
  lifetime.period_end = None;
  let mut connection = PaymentConnection::try_acquire(
    &pool,
    vec![
      PaymentScope::customer(&lifetime_namespace_key, &lifetime_customer).unwrap(),
      PaymentScope::source(&lifetime_namespace_key, &lifetime_source).unwrap(),
      PaymentScope::cloud_target("user", &lifetime_user, Plan::Pro).unwrap(),
    ],
  )
  .await
  .unwrap()
  .unwrap();
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      lifetime_namespace.clone(),
      SnapshotCoverage::Single,
      &lifetime_customer,
      vec![lifetime],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      lifetime_namespace,
      SnapshotCoverage::Complete {
        verified_missing_revenuecat_sources: Default::default(),
      },
      &lifetime_customer,
      Vec::new(),
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let lifecycle: String = sqlx::query_scalar("SELECT status FROM provider_subscriptions WHERE provider_namespace=$1")
    .bind(&lifetime_namespace_key)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(lifecycle, "active");
  drop(connection);
  let mut lifetime_invoice = stripe_invoice.clone();
  lifetime_invoice["id"] = json!(lifetime_invoice_id);
  lifetime_invoice["customer"] = json!(lifetime_customer);
  lifetime_invoice["status"] = json!("paid");
  lifetime_invoice["total"] = json!(49999);
  lifetime_invoice["subscription"] = serde_json::Value::Null;
  lifetime_invoice["status_transitions"] = json!({"paid_at": now});
  let mut lifetime_price = stripe_subscription["items"]["data"][0]["price"].clone();
  lifetime_price["lookup_key"] = json!("pro_lifetime_legacy499");
  lifetime_price["recurring"] = serde_json::Value::Null;
  lifetime_price["unit_amount"] = json!(49999);
  lifetime_invoice["lines"] = json!({"data": [{"price": lifetime_price}], "has_more": false});
  let (endpoint, mut requests) = mock_http(vec![MockResponse {
    status: 200,
    body: lifetime_invoice.to_string(),
    delay: Duration::ZERO,
  }])
  .await;
  let runtime = PaymentRuntime {
    stripe: Some(Arc::new(
      StripeClient::with_endpoint(
        &StripeRuntimeConfig {
          account_id: lifetime_marker.clone(),
          ..reconcile_config
        },
        &endpoint,
      )
      .unwrap(),
    )),
    ..reconcile_runtime
  };
  super::reconcile::reconcile_one_source(&runtime).await.unwrap().unwrap();
  assert!(
    requests
      .recv()
      .await
      .unwrap()
      .starts_with(&format!("GET /v1/invoices/{lifetime_invoice_id}?"))
  );
  let entitlement: (String, Option<chrono::DateTime<Utc>>) =
    sqlx::query_as("SELECT status,expires_at FROM entitlements WHERE target_id=$1 AND source='cloud_subscription'")
      .bind(&lifetime_user)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(entitlement, ("active".into(), None));
  // A newer Pro fact must never replace the exact Lifetime source in the read
  // model.
  let monthly_source = format!("sub-{lifetime_marker}");
  sqlx::query(
    "INSERT INTO \
     provider_subscriptions(id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,\
     status,external_subscription_id,period_end,updated_at) \
     VALUES($1,'stripe',$2,$1,'user',$3,'pro','monthly','active',$1,statement_timestamp()+INTERVAL '1 \
     month',statement_timestamp()+INTERVAL '1 second')",
  )
  .bind(&monthly_source)
  .bind(&lifetime_namespace_key)
  .bind(&lifetime_user)
  .execute(&pool)
  .await
  .unwrap();
  let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &lifetime_user)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  let [subscription] = billing["subscriptions"].as_array().unwrap().as_slice() else {
    panic!("expected one canonical subscription: {billing}");
  };
  assert_eq!(subscription["plan"], "pro");
  assert_eq!(subscription["recurring"], "lifetime");
  assert_eq!(subscription["variant"], "onetime");
  assert!(subscription["nextBillAt"].is_null());
  assert_eq!(billing["conflicts"], json!([]));
  sqlx::query("DELETE FROM provider_subscriptions WHERE id=$1")
    .bind(&monthly_source)
    .execute(&pool)
    .await
    .unwrap();
  lifetime_invoice["total"] = json!(0);
  lifetime_invoice["status_transitions"] = json!({"paid_at": now + 1});
  for (discounts, granted) in [
    (json!([]), false),
    (json!([{"amount": 100, "discount": "di-unexpanded"}]), false),
    (
      json!([{"amount": 0, "discount": {"coupon": {"id": "grant", "metadata": {"affine_policy": "grant_v1"}}}}]),
      false,
    ),
    (
      json!([{"amount": 100, "discount": {"coupon": {"id": "grant", "metadata": {"affine_policy": "grant_v1"}}}}]),
      true,
    ),
    (
      json!([{"amount": 100, "discount": {"coupon": {"id": "grant", "metadata": {"affine_policy": "grant_v1"}}}}, {"amount": 1, "discount": {"coupon": {"id": "unmarked", "metadata": {}}}}]),
      false,
    ),
    (
      json!([{"amount": 100, "discount": {"coupon": {"id": "wrong", "metadata": {"affine_policy": "true"}}}}]),
      false,
    ),
  ] {
    let mut invoice = lifetime_invoice.clone();
    invoice["total_discount_amounts"] = discounts;
    let fact =
      super::stripe_snapshot::stripe_invoice_fact(&serde_json::from_value(invoice).unwrap(), None, Utc::now()).unwrap();
    assert_eq!(fact.fact.invoice.unwrap().promotional_grant, granted);
    assert_eq!(fact.metadata.get("couponGrant").is_some(), granted);
  }
  for (official, grant, refund_status, dispute_status, expected) in [
    (false, false, None, None, "revoked"),
    (false, true, None, None, "active"),
    (false, false, None, None, "active"),
    (true, false, None, None, "active"),
    (true, false, None, Some("warning_closed"), "active"),
    (true, false, None, Some("prevented"), "active"),
    (true, false, Some("pending"), None, "active"),
    (true, false, Some("succeeded"), Some("prevented"), "revoked"),
  ] {
    lifetime_invoice["total_discount_amounts"] = if grant {
      json!([{"amount": 49999, "discount": {"coupon": {"id": "approved", "metadata": {"affine_policy": "grant_v1"}}}}])
    } else {
      json!([])
    };
    if official {
      sqlx::query("UPDATE users SET email=$2 WHERE id=$1")
        .bind(&lifetime_user)
        .bind(format!("{lifetime_marker}@toeverything.info"))
        .execute(&pool)
        .await
        .unwrap();
    }
    let mut zero_snapshot = super::stripe_invoice_snapshot(
      &pool,
      runtime.stripe.as_deref().unwrap(),
      serde_json::from_value(lifetime_invoice.clone()).unwrap(),
      Vec::new(),
      Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(zero_snapshot.subscriptions[0].lifecycle, ProviderLifecycle::Active);
    if let Some(dispute_status) = dispute_status {
      super::push_stripe_dispute(
        &mut zero_snapshot,
        serde_json::from_value(json!({
          "id": format!("du-{lifetime_marker}"), "charge": format!("ch-{lifetime_marker}"),
          "amount": 1, "currency": "usd", "status": dispute_status, "created": now + 2,
          "payment_method_details": {"card": {"case_type": "block"}},
        }))
        .unwrap(),
        Utc::now(),
      )
      .unwrap();
    }
    if let Some(refund_status) = refund_status {
      super::push_stripe_refund(
        &mut zero_snapshot,
        serde_json::from_value(json!({
          "id": format!("re-{lifetime_marker}"), "amount": 1, "currency": "usd",
          "status": refund_status, "created": now + 2,
        }))
        .unwrap(),
        Utc::now(),
      )
      .unwrap();
    }
    let connection = PaymentConnection::try_acquire(
      &pool,
      vec![
        PaymentScope::customer(&lifetime_namespace_key, &lifetime_customer).unwrap(),
        PaymentScope::source(&lifetime_namespace_key, &lifetime_source).unwrap(),
        PaymentScope::cloud_target("user", &lifetime_user, Plan::Pro).unwrap(),
      ],
    )
    .await
    .unwrap()
    .unwrap();
    runtime.apply_with_connection(connection, zero_snapshot).await.unwrap();
    let status: String =
      sqlx::query_scalar("SELECT status FROM entitlements WHERE target_id=$1 AND source='cloud_subscription'")
        .bind(&lifetime_user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, expected);
  }
  let mut recurring = stripe_subscription.clone();
  let recurring_source = format!("sub-{lifetime_marker}");
  recurring["id"] = json!(recurring_source);
  recurring["customer"] = json!(lifetime_customer);
  let recurring_invoice_id = format!("in-recurring-{lifetime_marker}");
  recurring["latest_invoice"] = json!(recurring_invoice_id);
  lifetime_invoice["id"] = json!(recurring_invoice_id);
  lifetime_invoice["status"] = json!("uncollectible");
  recurring["pause_collection"] = json!({"behavior":"mark_uncollectible","resumes_at":null});
  lifetime_invoice["subscription"] = json!(recurring_source);
  let (endpoint, mut requests) = mock_http(vec![MockResponse {
    status: 200,
    body: lifetime_invoice.to_string(),
    delay: Duration::ZERO,
  }])
  .await;
  let client = StripeClient::with_endpoint(
    &StripeRuntimeConfig {
      account_id: lifetime_marker.clone(),
      ..webhook_config
    },
    &endpoint,
  )
  .unwrap();
  let mut complete = super::snapshot::stripe_customer_snapshot(
    &pool,
    &client,
    &lifetime_customer,
    vec![serde_json::from_value(recurring).unwrap()],
    None,
  )
  .await
  .unwrap();
  assert_eq!(complete.financial_facts.len(), 1);
  assert_eq!(complete.financial_facts[0].amount, Some(0));
  assert_eq!(
    complete.financial_facts[0].fact.invoice.unwrap().reason,
    affine_core::payment::InvoiceReason::SubscriptionCycle
  );
  assert!(
    requests
      .recv()
      .await
      .unwrap()
      .starts_with(&format!("GET /v1/invoices/{recurring_invoice_id}?"))
  );
  complete.coverage = SnapshotCoverage::Single;
  for (change, expected) in [(None, "revoked"), (Some(true), "active"), (Some(false), "active")] {
    if let Some(paused) = change {
      let pause = if paused {
        json!({"behavior":"mark_uncollectible","resumes_at":null})
      } else {
        serde_json::Value::Null
      };
      sqlx::query("INSERT INTO payment_events(id,provider,provider_namespace,event_type,external_event_id,occurred_at,metadata) VALUES($1,'stripe',$2,'customer.subscription.updated',$1,$3,$4)")
        .bind(format!("evt-{lifetime_marker}-{paused}"))
        .bind(&lifetime_namespace_key)
        .bind(chrono::DateTime::from_timestamp(now + if paused { -10 } else { 10 }, 0).unwrap())
        .bind(json!({"data":{"object":{"id":recurring_source,"pause_collection":pause},"previous_attributes":{"pause_collection":if paused { serde_json::Value::Null } else { json!({"behavior":"mark_uncollectible","resumes_at":null}) }}}}))
        .execute(&pool).await.unwrap();
    }
    runtime.apply_snapshot(complete.clone()).await.unwrap();
    let entitlement: String =
      sqlx::query_scalar("SELECT status FROM entitlements WHERE target_id=$1 AND metadata->>'stripeSubscriptionId'=$2")
        .bind(&lifetime_user)
        .bind(&recurring_source)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(entitlement, expected);
    let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &lifetime_user)
      .await
      .unwrap()
      .into_value()
      .unwrap();
    assert_eq!(billing["conflicts"], json!([]));
    if expected == "revoked" {
      assert_eq!(billing["subscriptions"], json!([]));
      assert_eq!(billing["manageable"][0]["plan"], "pro");
      assert_eq!(billing["manageable"][0]["sources"][0]["provider"], "stripe");
    } else {
      assert_eq!(billing["subscriptions"][0]["stripeSubscriptionId"], recurring_source);
      assert_eq!(billing["manageable"], json!([]));
    }
  }
  sqlx::query("DELETE FROM payment_events WHERE provider_namespace=$1")
    .bind(&lifetime_namespace_key)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query(
    "UPDATE payment_financial_facts SET metadata=jsonb_set(metadata,'{invoice,collectionAdjustment}','true') WHERE \
     provider_namespace=$1 AND external_id=$2",
  )
  .bind(&lifetime_namespace_key)
  .bind(&recurring_invoice_id)
  .execute(&pool)
  .await
  .unwrap();
  for (official, expected) in [(true, "active"), (true, "active"), (false, "revoked")] {
    sqlx::query("UPDATE users SET email=$2 WHERE id=$1")
      .bind(&lifetime_user)
      .bind(format!(
        "{lifetime_marker}@{}",
        if official { "affine.pro" } else { "example.com" }
      ))
      .execute(&pool)
      .await
      .unwrap();
    complete.financial_facts[0].observed_at = Utc::now();
    assert!(!complete.financial_facts[0].fact.invoice.unwrap().collection_adjustment);
    runtime.apply_snapshot(complete.clone()).await.unwrap();
    let status: String =
      sqlx::query_scalar("SELECT status FROM entitlements WHERE target_id=$1 AND metadata->>'stripeSubscriptionId'=$2")
        .bind(&lifetime_user)
        .bind(&recurring_source)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, expected);
    let stored: serde_json::Value =
      sqlx::query_scalar("SELECT metadata FROM payment_financial_facts WHERE provider_namespace=$1 AND external_id=$2")
        .bind(&lifetime_namespace_key)
        .bind(&recurring_invoice_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored["invoice"]["collectionAdjustment"], true);
  }
  sqlx::query("UPDATE users SET email=$2 WHERE id=$1")
    .bind(&lifetime_user)
    .bind(format!("{lifetime_marker}@affine.pro"))
    .execute(&pool)
    .await
    .unwrap();
  complete.financial_facts[0].external_id = format!("in-new-{lifetime_marker}");
  complete.financial_facts[0].external_invoice_id = Some(complete.financial_facts[0].external_id.clone());
  complete.financial_facts[0].observed_at = Utc::now();
  runtime.apply_snapshot(complete).await.unwrap();
  let status: String =
    sqlx::query_scalar("SELECT status FROM entitlements WHERE target_id=$1 AND metadata->>'stripeSubscriptionId'=$2")
      .bind(&lifetime_user)
      .bind(&recurring_source)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(status, "revoked");
  cleanup(&pool, &lifetime_namespace_key, &lifetime_marker).await;
}

#[tokio::test]
async fn failed_atomic_batch_rolls_back_and_incomplete_snapshot_writes_nothing() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let user = insert_user(&pool, &marker).await;
  let missing_user = format!("missing-rfc12-user-{marker}");
  let ownerless_workspace = format!("rfc12-ownerless-{marker}");
  let scopes = vec![
    PaymentScope::customer(&namespace, &customer_id).unwrap(),
    PaymentScope::source(&namespace, &source_id).unwrap(),
    PaymentScope::cloud_target("user", &user, Plan::Pro).unwrap(),
    PaymentScope::cloud_target("user", &missing_user, Plan::Pro).unwrap(),
    PaymentScope::cloud_target("workspace", &ownerless_workspace, Plan::Team).unwrap(),
    PaymentScope::receipt(&namespace, &format!("missing-event-{marker}")).unwrap(),
    PaymentScope::receipt(&namespace, &format!("blocked-event-{marker}")).unwrap(),
    PaymentScope::receipt(&namespace, &format!("processed-event-{marker}")).unwrap(),
  ];
  let mut connection = PaymentConnection::try_acquire(&pool, scopes).await.unwrap().unwrap();
  let incomplete = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Incomplete,
    &customer_id,
    vec![subscription(&user, &customer_id, &source_id)],
  );
  assert!(
    apply_payment_snapshot(&mut connection, incomplete, Deployment::Cloud)
      .await
      .is_err()
  );
  let mut missing_receipt = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user, &customer_id, &source_id)],
  );
  missing_receipt
    .captured_event_ids
    .push(format!("missing-event-{marker}"));
  let missing_receipt = match apply_payment_snapshot(&mut connection, missing_receipt, Deployment::Cloud).await {
    Ok(_) => panic!("payment snapshot without its inbox receipt was accepted"),
    Err(error) => error,
  };
  assert!(missing_receipt.to_string().contains("payment inbox receipt not found"));
  for (suffix, processing_status) in [("blocked", "blocked"), ("processed", "processed")] {
    sqlx::query(
      r#"INSERT INTO payment_events(id,provider,provider_namespace,event_type,external_event_id,processing_status)
         VALUES($1,'stripe',$2,'subscription.updated',$3,$4)"#,
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&namespace)
    .bind(format!("{suffix}-event-{marker}"))
    .bind(processing_status)
    .execute(&pool)
    .await
    .unwrap();
  }
  let mut blocked = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user, &customer_id, &source_id)],
  );
  blocked.captured_event_ids.push(format!("blocked-event-{marker}"));
  assert!(
    apply_payment_snapshot(&mut connection, blocked, Deployment::Cloud)
      .await
      .unwrap_err()
      .to_string()
      .contains("cannot be applied")
  );
  let mut stale = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user, &customer_id, &source_id)],
  );
  stale.captured_event_ids.push(format!("processed-event-{marker}"));
  let ignored = apply_payment_snapshot(&mut connection, stale, Deployment::Cloud)
    .await
    .unwrap();
  assert!(ignored.targets.is_empty());
  let missing_target = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&missing_user, &customer_id, &source_id)],
  );
  assert!(
    apply_payment_snapshot(&mut connection, missing_target, Deployment::Cloud)
      .await
      .unwrap_err()
      .to_string()
      .contains("user not found")
  );
  sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
    .bind(&ownerless_workspace)
    .execute(&pool)
    .await
    .unwrap();
  let ownerless_target = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![team_subscription(&ownerless_workspace, &customer_id, &source_id)],
  );
  assert!(
    apply_payment_snapshot(&mut connection, ownerless_target, Deployment::Cloud)
      .await
      .unwrap_err()
      .to_string()
      .contains("no active owner")
  );
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&ownerless_workspace)
    .execute(&pool)
    .await
    .unwrap();
  let mut failing = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![subscription(&user, &customer_id, &source_id)],
  );
  failing.trials.push(TrialSnapshot {
    target_type: "user".to_string(),
    target_id: user.clone(),
    plan: Plan::Ai,
    external_ref: None,
    metadata: json!({}),
  });
  failing.invoices.push(InvoiceSnapshot {
    external_id: format!("invoice-{marker}"),
    target_id: user.clone(),
    currency: "INVALID".to_string(),
    amount: 1000,
    status: "paid".to_string(),
    reason: None,
    last_payment_error: None,
    link: None,
  });
  assert!(
    apply_payment_snapshot(&mut connection, failing, Deployment::Cloud)
      .await
      .is_err()
  );
  let counts: (i64, i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM provider_subscriptions WHERE provider_namespace=$1),(SELECT count(*) FROM \
     entitlements WHERE subject_id LIKE $2),(SELECT count(*) FROM subscription_trial_usages WHERE target_id=$3)",
  )
  .bind(&namespace)
  .bind(format!("{namespace}%"))
  .bind(&user)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(counts, (0, 0, 0));

  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
}

#[tokio::test]
async fn payment_decision_clock_is_loaded_after_waiting_for_target_lock() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let user = insert_user(&pool, &marker).await;
  let mut subscription = subscription(&user, &customer_id, &source_id);
  subscription.lifecycle = ProviderLifecycle::PastDue;
  let period_end = subscription.period_end.unwrap();
  let scopes = vec![
    PaymentScope::customer(&namespace, &customer_id).unwrap(),
    PaymentScope::source(&namespace, &source_id).unwrap(),
    PaymentScope::cloud_target("user", &user, Plan::Pro).unwrap(),
  ];
  let mut connection = PaymentConnection::try_acquire(&pool, scopes.clone())
    .await
    .unwrap()
    .unwrap();
  let mut blocker = pool.begin().await.unwrap();
  sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
    .bind(&user)
    .fetch_one(&mut *blocker)
    .await
    .unwrap();
  let released = {
    let apply = apply_payment_snapshot(
      &mut connection,
      snapshot(
        provider_namespace,
        SnapshotCoverage::Single,
        &customer_id,
        vec![subscription],
      ),
      Deployment::Cloud,
    );
    tokio::pin!(apply);
    tokio::select! {
      _ = &mut apply => panic!("payment apply bypassed target lock"),
      _ = tokio::time::sleep(Duration::from_millis(150)) => {}
    }
    let released: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut *blocker)
      .await
      .unwrap();
    blocker.commit().await.unwrap();
    apply.as_mut().await.unwrap();
    released
  };
  let (validated_at, grace_until): (chrono::DateTime<Utc>, chrono::DateTime<Utc>) =
    sqlx::query_as("SELECT validated_at,grace_until FROM entitlements WHERE subject_id=$1")
      .bind(entitlement_subject(&namespace, &source_id))
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(validated_at >= released);
  assert!(grace_until.signed_duration_since(period_end).num_milliseconds().abs() <= 1);
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
}

#[tokio::test]
async fn payment_and_account_security_arrivals_follow_payment_then_user_order() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let user = insert_user(&pool, &marker).await;
  let scopes = || {
    vec![
      PaymentScope::customer(&namespace, &customer_id).unwrap(),
      PaymentScope::source(&namespace, &source_id).unwrap(),
      PaymentScope::cloud_target("user", &user, Plan::Pro).unwrap(),
    ]
  };

  let mut security_tx = pool.begin().await.unwrap();
  sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
    .bind(&user)
    .fetch_one(&mut *security_tx)
    .await
    .unwrap();
  let mut payment = PaymentConnection::try_acquire(&pool, scopes()).await.unwrap().unwrap();
  {
    let payment_apply = apply_payment_snapshot(
      &mut payment,
      snapshot(
        provider_namespace.clone(),
        SnapshotCoverage::Single,
        &customer_id,
        vec![subscription(&user, &customer_id, &source_id)],
      ),
      Deployment::Cloud,
    );
    tokio::pin!(payment_apply);
    tokio::select! {
      _ = &mut payment_apply => panic!("payment bypassed the user security lock"),
      _ = tokio::time::sleep(Duration::from_millis(150)) => {}
    }
    security_tx.commit().await.unwrap();
    payment_apply.await.unwrap();
  }
  payment.release().await.unwrap();

  let mut payment = PaymentConnection::try_acquire(&pool, scopes()).await.unwrap().unwrap();
  let mut payment_tx = payment.begin().await.unwrap();
  sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
    .bind(&user)
    .fetch_one(&mut *payment_tx)
    .await
    .unwrap();
  let security = async {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
      .bind(&user)
      .fetch_one(&mut *tx)
      .await
      .unwrap();
    tx.commit().await.unwrap();
  };
  tokio::pin!(security);
  tokio::select! {
    _ = &mut security => panic!("user security mutation bypassed the payment user lock"),
    _ = tokio::time::sleep(Duration::from_millis(150)) => {}
  }
  payment_tx.commit().await.unwrap();
  security.await;
  payment.release().await.unwrap();
  cleanup(&pool, &namespace, &marker).await;
}

#[tokio::test]
async fn workspace_subscription_downgrade_applies_seat_transition_atomically() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider_namespace = provider_namespace(&marker);
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let source_id = format!("sub-{marker}");
  let owner = insert_user(&pool, &marker).await;
  let admin = insert_user(&pool, &format!("{marker}-admin")).await;
  let workspace = insert_workspace(&pool, &marker, &owner).await;
  sqlx::query("INSERT INTO workspace_members(id,workspace_id,user_id,role,state) VALUES($1,$2,$3,'admin','active')")
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&workspace)
    .bind(&admin)
    .execute(&pool)
    .await
    .unwrap();
  let mut entitlement_tx = pool.begin().await.unwrap();
  assert_eq!(
    super::super::entitlement::resolve_workspace_entitlement(
      &mut entitlement_tx,
      Deployment::Cloud,
      &workspace,
      Utc::now(),
    )
    .await
    .unwrap()
    .plan,
    Plan::Free
  );
  entitlement_tx.rollback().await.unwrap();
  let scopes = vec![
    PaymentScope::customer(&namespace, &customer_id).unwrap(),
    PaymentScope::source(&namespace, &source_id).unwrap(),
    PaymentScope::cloud_target("workspace", &workspace, Plan::Team).unwrap(),
  ];
  let mut connection = PaymentConnection::try_acquire(&pool, scopes.clone())
    .await
    .unwrap()
    .unwrap();
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![team_subscription(&workspace, &customer_id, &source_id)],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let mut entitlement_tx = pool.begin().await.unwrap();
  assert_eq!(
    super::super::entitlement::resolve_workspace_entitlement(
      &mut entitlement_tx,
      Deployment::Cloud,
      &workspace,
      Utc::now(),
    )
    .await
    .unwrap()
    .plan,
    Plan::Team
  );
  entitlement_tx.rollback().await.unwrap();
  for (deployment, has_team) in [(Deployment::Cloud, true), (Deployment::SelfHosted, false)] {
    let billing = list_subscriptions(&pool, deployment, "workspace", &workspace)
      .await
      .unwrap()
      .into_value()
      .unwrap();
    assert_eq!(
      billing["subscriptions"].as_array().unwrap().len(),
      usize::from(has_team)
    );
    if has_team {
      assert_eq!(billing["subscriptions"][0]["stripeSubscriptionId"], source_id);
      assert_eq!(billing["subscriptions"][0]["plan"], "team");
    }
    assert_eq!(billing["conflicts"], json!([]));
    assert_eq!(billing["manageable"], json!([]));
  }
  let upgrade_mails: Vec<(String, String, String, serde_json::Value)> = sqlx::query_as(
    "SELECT recipient_user_id,mail_class,recipient_hash,payload FROM mail_deliveries WHERE workspace_id=$1 ORDER BY \
     recipient_user_id",
  )
  .bind(&workspace)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(upgrade_mails.len(), 2);
  for (recipient_id, mail_class, recipient_hash, payload) in &upgrade_mails {
    assert_eq!(mail_class, "workspace_lifecycle");
    assert_eq!(
      payload
        .pointer("/props/url/$$workspaceUrl")
        .and_then(serde_json::Value::as_str),
      Some(workspace.as_str())
    );
    assert_eq!(
      payload.pointer("/props/isOwner").and_then(serde_json::Value::as_bool),
      Some(recipient_id == &owner)
    );
    let email = if recipient_id == &owner {
      format!("rfc12-{marker}@example.invalid")
    } else {
      format!("rfc12-{marker}-admin@example.invalid")
    };
    let mut hash = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(&[0; 32]).unwrap();
    hmac::Mac::update(&mut hash, email.as_bytes());
    assert_eq!(recipient_hash, &hex::encode(hmac::Mac::finalize(hash).into_bytes()));
  }
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![team_subscription(&workspace, &customer_id, &source_id)],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let upgrade_mail_count: i64 = sqlx::query_scalar("SELECT count(*) FROM mail_deliveries WHERE workspace_id=$1")
    .bind(&workspace)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(upgrade_mail_count, 2);
  sqlx::query(
    "INSERT INTO workspace_invitations(id,workspace_id,normalized_email,status) VALUES($1,$2,$3,'waiting_seat')",
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&workspace)
  .bind(format!("rfc12-{marker}-invite@example.invalid"))
  .execute(&pool)
  .await
  .unwrap();
  let mut canceled = team_subscription(&workspace, &customer_id, &source_id);
  canceled.lifecycle = ProviderLifecycle::Canceled;
  sqlx::query(
    "CREATE OR REPLACE FUNCTION rfc12_fail_payment_transition() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE \
     EXCEPTION 'injected payment transition failure'; END $$",
  )
  .execute(&pool)
  .await
  .unwrap();
  sqlx::query("DROP TRIGGER IF EXISTS rfc12_fail_payment_transition ON workspace_members")
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query(
    "CREATE TRIGGER rfc12_fail_payment_transition BEFORE UPDATE OF role ON workspace_members FOR EACH ROW WHEN \
     (OLD.role='admin') EXECUTE FUNCTION rfc12_fail_payment_transition()",
  )
  .execute(&pool)
  .await
  .unwrap();
  let rejected = match apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![canceled.clone()],
    ),
    Deployment::Cloud,
  )
  .await
  {
    Ok(_) => panic!("payment transition failure did not roll back the batch"),
    Err(error) => error,
  };
  assert!(rejected.to_string().contains("injected payment transition failure"));
  drop(connection);
  sqlx::query("DROP TRIGGER rfc12_fail_payment_transition ON workspace_members")
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("DROP FUNCTION rfc12_fail_payment_transition()")
    .execute(&pool)
    .await
    .unwrap();
  let rolled_back: (String, String, i64, String) = sqlx::query_as(
    "SELECT (SELECT status FROM provider_subscriptions WHERE provider_namespace=$1),(SELECT status FROM entitlements \
     WHERE subject_id=$2),(SELECT count(*) FROM workspace_invitations WHERE workspace_id=$3),(SELECT role FROM \
     workspace_members WHERE workspace_id=$3 AND user_id=$4 AND state='active')",
  )
  .bind(&namespace)
  .bind(entitlement_subject(&namespace, &source_id))
  .bind(&workspace)
  .bind(&admin)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(
    rolled_back,
    ("active".to_string(), "active".to_string(), 1, "admin".to_string())
  );
  let mut connection = PaymentConnection::try_acquire(&pool, scopes).await.unwrap().unwrap();
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace,
      SnapshotCoverage::Single,
      &customer_id,
      vec![canceled],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let state: (String, i64, String) = sqlx::query_as(
    "SELECT (SELECT status FROM entitlements WHERE subject_id=$1),(SELECT count(*) FROM workspace_invitations WHERE \
     workspace_id=$2),(SELECT role FROM workspace_members WHERE workspace_id=$2 AND user_id=$3 AND state='active')",
  )
  .bind(entitlement_subject(&namespace, &source_id))
  .bind(&workspace)
  .bind(&admin)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(state, ("revoked".to_string(), 0, "member".to_string()));
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
  sqlx::query("DELETE FROM workspaces WHERE id=$1")
    .bind(&workspace)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(&admin)
    .execute(&pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn canonical_source_identity_conflict_cannot_be_adopted_across_namespaces() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let primary_namespace = provider_namespace(&marker);
  let namespace = primary_namespace.canonical_key().unwrap();
  let conflicting_namespace = provider_namespace(&format!("{marker}-other")).canonical_key().unwrap();
  let customer_id = format!("cus-{marker}");
  let conflicting_customer = format!("cus-{marker}-other");
  let source_id = format!("sub-{marker}");
  let user = insert_user(&pool, &marker).await;
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,
         external_customer_id,external_subscription_id,external_product_id,external_price_id,metadata)
       VALUES($1,'stripe',$2,$3,'user',$4,'pro','monthly','active',$5,$3,'product','price','{}')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&conflicting_namespace)
  .bind(&source_id)
  .bind(&user)
  .bind(&conflicting_customer)
  .execute(&pool)
  .await
  .unwrap();
  let mut connection = PaymentConnection::try_acquire(
    &pool,
    vec![
      PaymentScope::customer(&namespace, &customer_id).unwrap(),
      PaymentScope::customer(&conflicting_namespace, &conflicting_customer).unwrap(),
      PaymentScope::source(&namespace, &source_id).unwrap(),
      PaymentScope::source(&conflicting_namespace, &source_id).unwrap(),
      PaymentScope::cloud_target("user", &user, Plan::Pro).unwrap(),
    ],
  )
  .await
  .unwrap()
  .unwrap();
  let error = match apply_payment_snapshot(
    &mut connection,
    snapshot(
      primary_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![subscription(&user, &customer_id, &source_id)],
    ),
    Deployment::Cloud,
  )
  .await
  {
    Ok(_) => panic!("conflicting canonical source identity was adopted"),
    Err(error) => error,
  };
  assert!(
    error.to_string().contains("conflicting payment source identity"),
    "{error}"
  );
  let stored: (String, String) = sqlx::query_as(
    "SELECT provider_namespace,external_customer_id FROM provider_subscriptions WHERE provider='stripe' AND \
     external_subscription_id=$1",
  )
  .bind(&source_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(stored, (conflicting_namespace.clone(), conflicting_customer));
  for missing_namespace in [true, false] {
    let stored_namespace = (!missing_namespace).then_some(namespace.as_str());
    let stored_source = missing_namespace.then_some(source_id.as_str());
    sqlx::query(
      "UPDATE provider_subscriptions SET provider_namespace=$2,source_identity=$3 WHERE external_subscription_id=$1",
    )
    .bind(&source_id)
    .bind(stored_namespace)
    .bind(stored_source)
    .execute(&pool)
    .await
    .unwrap();
    let error = apply_payment_snapshot(
      &mut connection,
      snapshot(
        primary_namespace.clone(),
        SnapshotCoverage::Single,
        &customer_id,
        vec![subscription(&user, &customer_id, &source_id)],
      ),
      Deployment::Cloud,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("requires pre-repair"), "{error}");
    let unchanged: (Option<String>, Option<String>) = sqlx::query_as(
      "SELECT provider_namespace,source_identity FROM provider_subscriptions WHERE external_subscription_id=$1",
    )
    .bind(&source_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      unchanged,
      (stored_namespace.map(str::to_string), stored_source.map(str::to_string))
    );
  }
  sqlx::query("DELETE FROM provider_subscriptions WHERE external_subscription_id=$1")
    .bind(&source_id)
    .execute(&pool)
    .await
    .unwrap();
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
  cleanup(&pool, &conflicting_namespace, &marker).await;
}

#[tokio::test]
async fn revenuecat_access_and_missing_source_rules_fail_closed() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let stripe_namespace = provider_namespace(&format!("{marker}-stripe"));
  let provider_namespace = ProviderNamespace {
    provider: Provider::RevenueCat,
    environment: ProviderEnvironment::Sandbox,
    account: marker.clone(),
  };
  let namespace = provider_namespace.canonical_key().unwrap();
  let customer_id = format!("rc-customer-{marker}");
  let source_id = format!("rc-subscription-{marker}");
  let stripe_namespace_key = stripe_namespace.canonical_key().unwrap();
  let stripe_customer_id = format!("stripe-customer-{marker}");
  let stripe_source_id = format!("stripe-subscription-{marker}");
  let user = insert_user(&pool, &marker).await;
  let transferred_user = insert_user(&pool, &format!("{marker}-transferred")).await;
  let customer_scope = PaymentScope::customer(&namespace, &customer_id).unwrap();
  let source_scope = PaymentScope::source(&namespace, &source_id).unwrap();
  let mut connection = PaymentConnection::try_acquire(
    &pool,
    vec![
      customer_scope.clone(),
      source_scope.clone(),
      PaymentScope::customer(&stripe_namespace_key, &stripe_customer_id).unwrap(),
      PaymentScope::source(&stripe_namespace_key, &stripe_source_id).unwrap(),
      PaymentScope::cloud_target("user", &user, Plan::Ai).unwrap(),
      PaymentScope::cloud_target("user", &transferred_user, Plan::Ai).unwrap(),
    ],
  )
  .await
  .unwrap()
  .unwrap();
  let canonical_id = uuid::Uuid::new_v4().to_string();
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,external_customer_id,
         external_subscription_id,external_product_id,iap_store,external_ref,metadata)
       VALUES($1,'revenuecat',$2,$3,'user',$4,'ai','yearly','active',$5,$3,'rc-product','app_store',$6,'{}')"#,
  )
  .bind(&canonical_id).bind(&namespace).bind(&source_id).bind(&user).bind(&customer_id)
  .bind(format!("store-{source_id}")).execute(&pool).await.unwrap();
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![revenuecat_subscription(&user, &customer_id, &source_id)],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let identities: (String, String, String, String, i64) = sqlx::query_as(
    "SELECT id,source_identity,external_ref,(SELECT status FROM entitlements WHERE subject_id LIKE $2),(SELECT \
     count(*) FROM entitlements WHERE subject_id=$3) FROM provider_subscriptions WHERE provider_namespace=$1",
  )
  .bind(&namespace)
  .bind(format!("{namespace}%"))
  .bind(&source_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(identities.0, canonical_id);
  assert_eq!(identities.1, source_id);
  assert_ne!(identities.1, identities.2);
  assert_eq!(identities.3, "expired");
  assert_eq!(identities.4, 0);

  let mut retrying_rc = revenuecat_subscription(&user, &customer_id, &source_id);
  retrying_rc.lifecycle = ProviderLifecycle::InBillingRetry;
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![retrying_rc],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &user)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert_eq!(billing["subscriptions"], json!([]));
  assert_eq!(billing["conflicts"], json!([]));
  assert_eq!(
    billing["manageable"],
    json!([{
      "plan": "ai",
      "sources": [{"id": canonical_id, "provider": "revenuecat", "iapStore": "app_store", "recurring": "yearly"}],
    }])
  );

  let mut ended_rc = revenuecat_subscription(&user, &customer_id, &source_id);
  ended_rc.lifecycle = ProviderLifecycle::Expired;
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![ended_rc],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();

  let mut stripe_ai = subscription(&user, &stripe_customer_id, &stripe_source_id);
  stripe_ai.plan = Plan::Ai;
  stripe_ai.recurring = SubscriptionRecurring::Yearly;
  let mut stripe_trial = stripe_ai.clone();
  stripe_trial.lifecycle = ProviderLifecycle::Trialing;
  stripe_trial.trial_end = Some(Utc::now() + chrono::Duration::days(1));
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      stripe_namespace.clone(),
      SnapshotCoverage::Single,
      &stripe_customer_id,
      vec![stripe_trial],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  assert!(!has_paid_ai_subscription(&pool, &user).await.unwrap());
  stripe_ai.trial_end = Some(Utc::now() - chrono::Duration::seconds(1));
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      stripe_namespace.clone(),
      SnapshotCoverage::Single,
      &stripe_customer_id,
      vec![stripe_ai.clone()],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  assert!(has_paid_ai_subscription(&pool, &user).await.unwrap());
  let mut accessible_rc = revenuecat_subscription(&user, &customer_id, &source_id);
  accessible_rc.gives_access = Some(true);
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![accessible_rc],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let initial_winner: Vec<(String, String)> = sqlx::query_as(
    "SELECT metadata->>'providerNamespace',status FROM entitlements WHERE target_id=$1 AND \
     source='cloud_subscription' ORDER BY metadata->>'providerNamespace'",
  )
  .bind(&user)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(
    initial_winner,
    vec![
      (namespace.clone(), "expired".to_string()),
      (stripe_namespace_key.clone(), "active".to_string()),
    ]
  );
  let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &user)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert_eq!(billing["subscriptions"][0]["stripeSubscriptionId"], stripe_source_id);
  assert_eq!(billing["conflicts"][0]["plan"], "ai");
  assert_eq!(billing["conflicts"][0]["sources"].as_array().unwrap().len(), 2);
  assert!(has_paid_ai_subscription(&pool, &user).await.unwrap());
  let mut restricted_stripe = snapshot(
    stripe_namespace.clone(),
    SnapshotCoverage::Single,
    &stripe_customer_id,
    vec![stripe_ai],
  );
  restricted_stripe.financial_facts.push(FinancialSnapshot {
    observed_at: Utc::now(),
    fact: FinancialFact {
      invoice: None,
      kind: FinancialKind::Refund,
      status: FinancialStatus::Succeeded,
    },
    external_id: format!("stripe-refund-{marker}"),
    source_id: Some(stripe_source_id.clone()),
    external_invoice_id: None,
    external_payment_id: None,
    amount: Some(1000),
    currency: Some("USD".to_string()),
    occurred_at: Some(Utc::now()),
    metadata: json!({}),
  });
  for _ in 0..2 {
    apply_payment_snapshot(&mut connection, restricted_stripe.clone(), Deployment::Cloud)
      .await
      .unwrap();
    assert!(!has_paid_ai_subscription(&pool, &user).await.unwrap());
  }
  let restricted_winner: Vec<(String, String)> = sqlx::query_as(
    "SELECT metadata->>'providerNamespace',status FROM entitlements WHERE target_id=$1 AND \
     source='cloud_subscription' ORDER BY metadata->>'providerNamespace'",
  )
  .bind(&user)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(
    restricted_winner,
    vec![
      (namespace.clone(), "expired".to_string()),
      (stripe_namespace_key.clone(), "revoked".to_string()),
    ]
  );

  let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &user)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert_eq!(billing["subscriptions"], json!([]));
  assert_eq!(billing["conflicts"][0]["sources"].as_array().unwrap().len(), 2);

  let mut grace = revenuecat_subscription(&user, &customer_id, &source_id);
  grace.gives_access = Some(true);
  grace.lifecycle = ProviderLifecycle::InGracePeriod;
  apply_payment_snapshot(
    &mut connection,
    snapshot(
      provider_namespace.clone(),
      SnapshotCoverage::Single,
      &customer_id,
      vec![grace.clone()],
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let display: (String, serde_json::Value) =
    sqlx::query_as("SELECT status,metadata FROM entitlements WHERE source='cloud_subscription' AND subject_id=$1")
      .bind(entitlement_subject(&namespace, &source_id))
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(display.0, "expired");
  assert_eq!(display.1["conflictMember"], true);
  assert_eq!(display.1["provider"], "revenuecat");
  assert_eq!(display.1["recurring"], "yearly");
  assert!(display.1["variant"].is_null());
  assert!(display.1["stripeSubscriptionId"].is_null());

  grace.target_id = transferred_user.clone();
  let mut transfer = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Single,
    &customer_id,
    vec![grace],
  );
  transfer.ownership_transfers.push(RevenueCatOwnershipTransfer {
    source_id: source_id.clone(),
    customer_id: customer_id.clone(),
    old_target_type: "user".to_string(),
    old_target_id: user.clone(),
    new_target_type: "user".to_string(),
    new_target_id: transferred_user.clone(),
  });
  apply_payment_snapshot(&mut connection, transfer, Deployment::Cloud)
    .await
    .unwrap();
  let transferred_targets: (String, String, String) = sqlx::query_as(
    "SELECT (SELECT target_id FROM provider_subscriptions WHERE provider_namespace=$1),(SELECT target_id FROM \
     entitlements WHERE subject_id=$2),(SELECT status FROM entitlements WHERE subject_id=$2)",
  )
  .bind(&namespace)
  .bind(entitlement_subject(&namespace, &source_id))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(
    transferred_targets,
    (transferred_user.clone(), transferred_user, "grace".into())
  );
  sqlx::query("INSERT INTO cloud_subscription_bindings(user_id,plan_family,conflicted) VALUES($1,'pro',true)")
    .bind(&transferred_targets.0)
    .execute(&pool)
    .await
    .unwrap();
  for (start_offset, grace_offset, has_access) in [(-1, 1, true), (1, 2, false), (-2, -1, false)] {
    sqlx::query(
      "UPDATE entitlements SET starts_at=now()+$2*INTERVAL '1 day',
         expires_at=now()-INTERVAL '1 hour',grace_until=now()+$3*INTERVAL '1 day'
       WHERE subject_id=$1",
    )
    .bind(entitlement_subject(&namespace, &source_id))
    .bind(f64::from(start_offset))
    .bind(f64::from(grace_offset))
    .execute(&pool)
    .await
    .unwrap();
    let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &transferred_targets.0)
      .await
      .unwrap()
      .into_value()
      .unwrap();
    assert_eq!(
      billing["subscriptions"].as_array().unwrap().len(),
      usize::from(has_access)
    );
    assert_eq!(billing["conflicts"], json!([{"plan":"pro","sources":[]}]));
    if has_access {
      assert_eq!(billing["subscriptions"][0]["status"], "past_due");
    }
  }
  let binding: (String, String, bool) = sqlx::query_as(
    "SELECT bound_provider_namespace,bound_source_identity,conflicted FROM cloud_subscription_bindings WHERE \
     user_id=$1 AND plan_family='ai'",
  )
  .bind(&user)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(binding, (stripe_namespace_key.clone(), stripe_source_id, true));

  let unverified = snapshot(
    provider_namespace.clone(),
    SnapshotCoverage::Complete {
      verified_missing_revenuecat_sources: Default::default(),
    },
    &customer_id,
    Vec::new(),
  );
  assert!(
    apply_payment_snapshot(&mut connection, unverified, Deployment::Cloud)
      .await
      .is_err()
  );
  let verified = snapshot(
    provider_namespace,
    SnapshotCoverage::Complete {
      verified_missing_revenuecat_sources: [source_id.clone()].into(),
    },
    &customer_id,
    Vec::new(),
  );
  apply_payment_snapshot(&mut connection, verified, Deployment::Cloud)
    .await
    .unwrap();
  let status: String =
    sqlx::query_scalar("SELECT status FROM provider_subscriptions WHERE provider_namespace=$1 AND source_identity=$2")
      .bind(&namespace)
      .bind(&source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(status, "expired");
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
  cleanup(&pool, &stripe_namespace_key, &marker).await;

  let multi_marker = format!("{marker}-multi");
  let multi_user = insert_user(&pool, &multi_marker).await;
  let multi_namespace = ProviderNamespace {
    provider: Provider::RevenueCat,
    environment: ProviderEnvironment::Sandbox,
    account: multi_marker.clone(),
  };
  let multi_key = multi_namespace.canonical_key().unwrap();
  let shared_store = format!("store-{multi_marker}");
  let mut multi_sources = (0..2)
    .map(|index| {
      let mut source = revenuecat_subscription(&multi_user, &multi_user, &format!("rc-{multi_marker}-{index}"));
      source.gives_access = Some(true);
      source.external_ref = Some(shared_store.clone());
      source.external_product_id = Some(format!("rc-product-{index}"));
      source
    })
    .collect::<Vec<_>>();
  let mut scopes = vec![
    PaymentScope::customer(&multi_key, &multi_user).unwrap(),
    PaymentScope::cloud_target("user", &multi_user, Plan::Ai).unwrap(),
  ];
  scopes.extend(
    multi_sources
      .iter()
      .map(|source| PaymentScope::source(&multi_key, &source.source_id).unwrap()),
  );
  let mut multi_connection = PaymentConnection::try_acquire(&pool, scopes).await.unwrap().unwrap();
  apply_payment_snapshot(
    &mut multi_connection,
    snapshot(
      multi_namespace,
      SnapshotCoverage::Single,
      &multi_user,
      std::mem::take(&mut multi_sources),
    ),
    Deployment::Cloud,
  )
  .await
  .unwrap();
  let counts: (i64, i64, i64) = sqlx::query_as(
    "SELECT count(*),count(DISTINCT source_identity),count(DISTINCT external_ref) FROM provider_subscriptions WHERE \
     provider_namespace=$1",
  )
  .bind(&multi_key)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(counts, (2, 2, 1));
  let entitlement_counts: (i64, i64) = sqlx::query_as(
    "SELECT count(*),count(*) FILTER (WHERE status='active') FROM entitlements WHERE subject_id LIKE $1",
  )
  .bind(format!("{multi_key}%"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(entitlement_counts, (2, 1));
  drop(multi_connection);
  cleanup(&pool, &multi_key, &multi_marker).await;

  let provisional_marker = format!("{marker}-provisional");
  let provisional_user = insert_user(&pool, &provisional_marker).await;
  let provisional_source = format!("rc-source-{provisional_marker}");
  let transaction_id = format!("store-{provisional_marker}");
  let anonymous_customer = format!("$RCAnonymousID:{provisional_marker}");
  let anonymous_item = revenuecat_item(
    &anonymous_customer,
    &provisional_source,
    &format!("current-{transaction_id}"),
  );
  let confirmed_item = revenuecat_item(
    &provisional_user,
    &provisional_source,
    &format!("renewed-{transaction_id}"),
  );
  let page = |items: Vec<serde_json::Value>| json!({ "items": items, "next_page": null }).to_string();
  let (endpoint, mut requests) = mock_http(vec![
    MockResponse {
      status: 200,
      body: page(vec![anonymous_item]),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: page(Vec::new()),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: json!({ "was_created": false }).to_string(),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: page(Vec::new()),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: page(Vec::new()),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: page(vec![confirmed_item.clone()]),
      delay: Duration::ZERO,
    },
    MockResponse {
      status: 200,
      body: confirmed_item["entitlements"]["items"][0]["products"]["items"][0].to_string(),
      delay: Duration::ZERO,
    },
  ])
  .await;
  let config = RevenueCatRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("revenuecat-secret".to_string())),
    webhook_auth: Arc::new(Zeroizing::new("webhook-auth".to_string())),
    project_id: provisional_marker.clone(),
    production: false,
    product_map: [(
      "app.affine.pro.Annual".to_string(),
      crate::runtime::PaymentProductConfig {
        plan: "pro".to_string(),
        recurring: "yearly".to_string(),
      },
    )]
    .into(),
  };
  let revenuecat_client = Arc::new(RevenueCatClient::with_endpoint(&config, &endpoint).unwrap());
  let provisional_namespace = revenuecat_client.namespace().canonical_key().unwrap();
  let collision_marker = format!("{provisional_marker}-collision");
  let collision_user = insert_user(&pool, &collision_marker).await;
  let collision_namespace = ProviderNamespace {
    provider: Provider::RevenueCat,
    environment: ProviderEnvironment::Sandbox,
    account: format!("{provisional_marker}-previous"),
  }
  .canonical_key()
  .unwrap();
  sqlx::query(
    r#"INSERT INTO provider_subscriptions(
         id,provider,provider_namespace,source_identity,target_type,target_id,plan,recurring,status,gives_access,
         external_customer_id,external_subscription_id,external_product_id,iap_store,external_ref,period_end,metadata)
       VALUES($1,'revenuecat',$2,$3,'user',$4,'pro','yearly','active',true,$5,$3,'legacy-product','app_store',$6,
              clock_timestamp()+INTERVAL '30 days','{}')"#,
  )
  .bind(uuid::Uuid::new_v4().to_string())
  .bind(&collision_namespace)
  .bind(format!("legacy-{provisional_source}"))
  .bind(&collision_user)
  .bind(format!("legacy-{anonymous_customer}"))
  .bind(&transaction_id)
  .execute(&pool)
  .await
  .unwrap();
  let runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: None,
    revenuecat: Some(Arc::clone(&revenuecat_client)),
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: Some(config),
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  let revenuecat_event = json!({
    "event": {
      "id": format!("rc-event-{provisional_marker}"),
      "type": "INITIAL_PURCHASE",
      "environment": "SANDBOX",
      "event_timestamp_ms": Utc::now().timestamp_millis()
    }
  })
  .to_string();
  assert!(
    super::webhook::capture_revenuecat(&pool, &revenuecat_client, revenuecat_event.as_bytes(), "wrong",)
      .await
      .is_err()
  );
  let revenuecat_receipt =
    super::webhook::capture_revenuecat(&pool, &revenuecat_client, revenuecat_event.as_bytes(), "webhook-auth")
      .await
      .unwrap();
  assert_eq!(revenuecat_receipt.get("status"), Some(&json!("pending")));
  runtime
    .execute_for_test(json!({
      "action": "request_apply_revenuecat",
      "userId": provisional_user,
      "transactionId": transaction_id,
      "intentId": format!("rc-identify-{provisional_marker}")
    }))
    .await
    .unwrap();
  let provisional_state: (chrono::DateTime<Utc>, String) = sqlx::query_as(
    "SELECT period_end,(SELECT status FROM payment_operations WHERE provider_namespace=$1 AND \
     operation_type='revenuecat_identify') FROM provider_subscriptions WHERE provider_namespace=$1 AND \
     source_identity=$2",
  )
  .bind(&provisional_namespace)
  .bind(&provisional_source)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert!(provisional_state.0 <= Utc::now() + chrono::Duration::minutes(10));
  assert_eq!(provisional_state.1, "pending");
  assert!(
    super::command::recover_one_revenuecat_identify(&runtime)
      .await
      .unwrap()
      .is_none()
  );
  sqlx::query(
    "UPDATE payment_operations SET next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE provider_namespace=$1 \
     AND operation_type='revenuecat_identify'",
  )
  .bind(&provisional_namespace)
  .execute(&pool)
  .await
  .unwrap();
  assert!(
    super::command::recover_one_revenuecat_identify(&runtime)
      .await
      .unwrap()
      .is_some()
  );
  let confirmed_state: (chrono::DateTime<Utc>, String, String) = sqlx::query_as(
    "SELECT period_end,target_id,(SELECT status FROM payment_operations WHERE provider_namespace=$1 AND \
     operation_type='revenuecat_identify') FROM provider_subscriptions WHERE provider_namespace=$1 AND \
     source_identity=$2",
  )
  .bind(&provisional_namespace)
  .bind(&provisional_source)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert!(confirmed_state.0 > Utc::now() + chrono::Duration::days(300));
  assert_eq!(confirmed_state.1, provisional_user);
  assert_eq!(confirmed_state.2, "completed");
  let mut expired = confirmed_item;
  expired["status"] = json!("expired");
  expired["gives_access"] = json!(false);
  expired["entitlements"]["items"] = json!([]);
  let expired = super::snapshot::revenuecat_customer_snapshot(
    &pool,
    &revenuecat_client,
    runtime.revenuecat_config.as_ref().unwrap(),
    &provisional_user,
    vec![serde_json::from_value(expired).unwrap()],
    SnapshotCoverage::Single,
    Vec::new(),
  )
  .await
  .unwrap();
  runtime.apply_snapshot(expired).await.unwrap();
  let active: i64 =
    sqlx::query_scalar("SELECT count(*) FROM entitlements WHERE target_id=$1 AND status IN ('active','grace')")
      .bind(&provisional_user)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(active, 0);
  let mut sent = Vec::new();
  for _ in 0..7 {
    sent.push(requests.recv().await.unwrap());
  }
  assert_eq!(
    sent
      .iter()
      .filter(|request| request.starts_with("POST /v1/subscribers/identify HTTP/1.1"))
      .count(),
    1
  );
  cleanup(&pool, &collision_namespace, &collision_marker).await;
  cleanup(&pool, &provisional_namespace, &provisional_marker).await;
}

#[tokio::test]
async fn workspace_payment_freeze_rechecks_owner_after_transfer() {
  use super::super::{domain_command::lock_workspace, permission::PermissionAuthorizer};

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let owner = insert_user(&pool, &marker).await;
  let successor = insert_user(&pool, &format!("{marker}-next")).await;
  let workspace = insert_workspace(&pool, &marker, &owner).await;
  let provider = provider_namespace(&marker);
  let namespace = provider.canonical_key().unwrap();
  let scope = PaymentScope::cloud_target("workspace", &workspace, Plan::Team).unwrap();
  let mut connection = PaymentConnection::try_acquire(&pool, vec![scope.clone()])
    .await
    .unwrap()
    .unwrap();
  let intent = OperationIntent {
    namespace: provider,
    operation_type: "cancel".to_string(),
    intent_id: format!("workspace-payment-{marker}"),
    resources: vec![scope],
    target_type: Some("workspace".to_string()),
    target_id: Some(workspace.clone()),
    steps: vec![PaymentStepState {
      key: "cancel".to_string(),
      request: PaymentStep::CancelSubscription {
        source_id: format!("sub-{marker}"),
      },
      first_sent_at: None,
      result: None,
    }],
  };

  let mut transfer = pool.begin().await.unwrap();
  lock_workspace(&mut transfer, &workspace).await.unwrap();
  sqlx::query("UPDATE workspace_members SET user_id=$3 WHERE workspace_id=$1 AND user_id=$2 AND role='owner'")
    .bind(&workspace)
    .bind(&owner)
    .bind(&successor)
    .execute(&mut *transfer)
    .await
    .unwrap();

  let authorizer = PermissionAuthorizer::new(pool.clone(), Deployment::Cloud);
  let mut freeze = Box::pin(freeze_stripe_operation(
    &mut connection,
    &intent,
    Some((&authorizer, &owner)),
  ));
  assert!(
    tokio::time::timeout(Duration::from_millis(100), &mut freeze)
      .await
      .is_err()
  );
  transfer.commit().await.unwrap();
  assert!(
    freeze
      .await
      .unwrap_err()
      .to_string()
      .contains("workspace_payment_denied")
  );
  assert!(
    freeze_stripe_operation(&mut connection, &intent, Some((&authorizer, &successor)))
      .await
      .is_ok()
  );
  drop(connection);
  cleanup(&pool, &namespace, &marker).await;
  sqlx::query("DELETE FROM users WHERE id=$1")
    .bind(successor)
    .execute(&pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn purchase_attempts_survive_checkout_and_storekit_handoff() {
  use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

  use tokio::sync::Notify;

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else { return };
  let marker = uuid::Uuid::new_v4().to_string();
  let user_id = insert_user(&pool, &marker).await;
  let response = |body: serde_json::Value| MockResponse {
    status: 200,
    body: body.to_string(),
    delay: Duration::ZERO,
  };
  let open = json!({ "id": "cs_1", "url": "https://checkout.stripe.test/cs_1", "status": "open", "customer": "cus_1" });
  let expired = json!({ "id": "cs_1", "status": "expired", "customer": "cus_1" });
  let (stripe_endpoint, mut stripe_requests) = mock_http(vec![
    response(json!({ "data": [{
      "id": "price_1", "active": true, "lookup_key": "pro_yearly", "currency": "usd", "product": "prod_1",
      "recurring": { "interval": "year", "interval_count": 1 },
    }], "has_more": false })),
    response(open.clone()),
    response(open.clone()),
    response(open),
    response(expired.clone()),
    response(expired),
  ])
  .await;
  let stripe = Arc::new(
    StripeClient::with_endpoint(
      &StripeRuntimeConfig {
        api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
        webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
        account_id: marker.clone(),
        live: false,
      },
      &stripe_endpoint,
    )
    .unwrap(),
  );
  let stripe_namespace = stripe.namespace().canonical_key().unwrap();
  sqlx::query("INSERT INTO user_stripe_customers(user_id,stripe_customer_id,provider_namespace) VALUES($1,$2,$3)")
    .bind(&user_id)
    .bind(format!("cus-{marker}"))
    .bind(&stripe_namespace)
    .execute(&pool)
    .await
    .unwrap();
  let page = |items| response(json!({ "items": items, "next_page": null }));
  let transaction = "store-transaction";
  let source_id = format!("rc-{marker}");
  let mut current = revenuecat_item(&user_id, &source_id, "renewed-transaction");
  let mut stale_lookup = current.clone();
  stale_lookup["customer_id"] = json!("prior-customer");
  let mut future = current.clone();
  future["starts_at"] = json!((Utc::now() + chrono::Duration::days(1)).timestamp_millis());
  current["starts_at"] = json!(Utc::now().timestamp_millis());
  let mut expired = current.clone();
  expired["status"] = json!("expired");
  expired["gives_access"] = json!(false);
  expired["current_period_ends_at"] = json!(Utc::now().timestamp_millis() - 1);
  let refreshed_end = Utc::now() + chrono::Duration::days(400);
  let mut refreshed = current.clone();
  refreshed["current_period_ends_at"] = json!(refreshed_end.timestamp_millis());
  let provider_failure = || MockResponse {
    status: 500,
    ..page(Vec::new())
  };
  let (revenuecat_endpoint, mut revenuecat_requests) = mock_http(vec![
    provider_failure(),
    provider_failure(),
    response(json!({ "items": [], "next_page": "/invalid-project-page" })),
    page(Vec::new()),
    page(vec![current.clone()]),
    page(Vec::new()),
    page(Vec::new()),
    provider_failure(),
    page(vec![stale_lookup.clone()]),
    page(vec![stale_lookup.clone()]),
    page(vec![stale_lookup.clone()]),
    page(vec![future]),
    page(vec![stale_lookup.clone()]),
    page(vec![current.clone()]),
    page(vec![stale_lookup.clone()]),
    page(vec![current]),
    provider_failure(),
    page(vec![refreshed]),
    page(vec![stale_lookup.clone()]),
    page(vec![expired.clone()]),
    page(vec![stale_lookup.clone()]),
    page(vec![expired.clone()]),
    page(vec![stale_lookup]),
    page(vec![expired]),
  ])
  .await;
  let config = RevenueCatRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("revenuecat-secret".to_string())),
    webhook_auth: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    project_id: marker.clone(),
    production: false,
    product_map: [(
      "app.affine.pro.Annual".to_string(),
      crate::runtime::PaymentProductConfig {
        plan: "pro".to_string(),
        recurring: "yearly".to_string(),
      },
    )]
    .into(),
  };
  let revenuecat = Arc::new(RevenueCatClient::with_endpoint(&config, &revenuecat_endpoint).unwrap());
  let revenuecat_namespace = revenuecat.namespace().canonical_key().unwrap();
  let runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(stripe),
    revenuecat: Some(revenuecat),
    permits: Arc::new(tokio::sync::Semaphore::new(2)),
    deployment: Deployment::Cloud,
    revenuecat_config: Some(config),
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  let checkout = |intent: &str| {
    json!({
      "action": "create_checkout", "actorUserId": user_id, "targetType": "user", "targetId": user_id,
      "plan": "pro", "recurring": "yearly", "successUrl": "https://affine.test", "intentId": intent,
    })
  };
  let app_store = |action: &str, intent: Option<&str>, attempt: Option<&str>, transaction: Option<&str>| {
    json!({
      "action": "app_store_purchase", "purchaseAction": action, "userId": user_id, "productId": "app.affine.pro.Annual",
      "intentId": intent, "attemptId": attempt, "transactionId": transaction,
    })
  };
  let prepare = |intent| app_store("prepare", Some(intent), None, None);
  let expire = |id| json!({ "action": "expire_checkout", "userId": user_id, "plan": "pro", "attemptId": id });

  let refresh = || json!({ "action": "refresh_subscriptions", "userId": user_id });
  assert_eq!(
    runtime.execute_for_test(refresh()).await.unwrap(),
    json!({"subscriptions": [], "conflicts": [], "manageable": []})
  );
  assert!(
    revenuecat_requests
      .try_recv()
      .unwrap()
      .contains(&format!("/customers/{user_id}/subscriptions?"))
  );
  assert!(revenuecat_requests.try_recv().is_err());
  let family_scope = PaymentScope::cloud_target("user", &user_id, Plan::Pro).unwrap();
  let first = runtime.execute_for_test(checkout("stripe-1")).await.unwrap();
  assert_eq!(runtime.execute_for_test(checkout("stripe-2")).await.unwrap(), first);
  assert_eq!(
    runtime.execute_for_test(prepare("store-1")).await.unwrap()["status"],
    "processing"
  );
  let attempt = runtime
    .execute_for_test(json!({
      "action": "checkout_attempt", "userId": user_id, "plan": "pro",
    }))
    .await
    .unwrap();
  assert_eq!(runtime.execute_for_test(expire("old-attempt")).await.unwrap(), false);
  assert_eq!(
    runtime
      .execute_for_test(expire(attempt.as_str().unwrap()))
      .await
      .unwrap(),
    true
  );

  sqlx::query("UPDATE payment_operations SET status='waiting' WHERE id=$1")
    .bind(attempt.as_str())
    .execute(&pool)
    .await
    .unwrap();
  let observed_source = format!("admission-source-{marker}");
  let mut observed = revenuecat_subscription(&user_id, &user_id, &observed_source);
  observed.plan = Plan::Pro;
  observed.gives_access = Some(true);
  let rc_namespace = runtime.revenuecat.as_ref().unwrap().namespace().clone();
  runtime
    .apply_snapshot(snapshot(
      rc_namespace,
      SnapshotCoverage::Single,
      &user_id,
      vec![observed],
    ))
    .await
    .unwrap();
  assert!(
    runtime
      .execute_for_test(checkout("different-provider"))
      .await
      .err()
      .unwrap()
      .to_string()
      .contains("managed_by_app_store")
  );
  let observed_status: String = sqlx::query_scalar("SELECT status FROM payment_operations WHERE id=$1")
    .bind(attempt.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(observed_status, "waiting");
  sqlx::query("DELETE FROM provider_subscriptions WHERE source_identity=$1")
    .bind(&observed_source)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM entitlements WHERE subject_id=$1")
    .bind(entitlement_subject(&revenuecat_namespace, &observed_source))
    .execute(&pool)
    .await
    .unwrap();
  let customer_id = format!("cus-{marker}");
  let stripe_subscription = subscription(&user_id, &customer_id, &observed_source);
  let stripe_provider = runtime.stripe.as_ref().unwrap().namespace().clone();
  runtime
    .apply_snapshot(snapshot(
      stripe_provider,
      SnapshotCoverage::Single,
      &customer_id,
      vec![stripe_subscription],
    ))
    .await
    .unwrap();
  assert!(
    runtime
      .execute_for_test(checkout("expired-session"))
      .await
      .err()
      .unwrap()
      .to_string()
      .contains("subscription_already_exists")
  );
  let closed: String = sqlx::query_scalar("SELECT status FROM payment_operations WHERE id=$1")
    .bind(attempt.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(closed, "completed");
  sqlx::query("DELETE FROM provider_subscriptions WHERE source_identity=$1")
    .bind(&observed_source)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM entitlements WHERE subject_id=$1")
    .bind(entitlement_subject(&stripe_namespace, &observed_source))
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("DELETE FROM cloud_subscription_bindings WHERE user_id=$1")
    .bind(&user_id)
    .execute(&pool)
    .await
    .unwrap();

  let prepared = runtime.execute_for_test(prepare("store-1")).await.unwrap();
  assert_eq!(prepared["status"], "prepared");
  let attempt_id = prepared["attemptId"].as_str();
  assert_eq!(
    runtime.execute_for_test(prepare("store-2")).await.unwrap()["status"],
    "processing"
  );
  let claim = app_store("claim", None, attempt_id, None);
  assert_eq!(
    runtime.execute_for_test(claim.clone()).await.unwrap()["status"],
    "start"
  );
  assert_eq!(runtime.execute_for_test(claim).await.unwrap()["status"], "processing");
  assert!(
    runtime
      .execute_for_test(checkout("stripe-3"))
      .await
      .err()
      .unwrap()
      .to_string()
      .contains("purchase_in_progress")
  );
  sqlx::query("UPDATE payment_operations SET next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE id=$1")
    .bind(attempt_id)
    .execute(&pool)
    .await
    .unwrap();
  assert!(recover_app_store_purchase(&runtime).await.unwrap().is_none());
  let cancel = app_store("cancel", None, attempt_id, None);
  for _ in 0..2 {
    assert!(runtime.execute_for_test(cancel.clone()).await.is_err());
    assert_eq!(
      runtime.execute_for_test(prepare("store-2")).await.unwrap()["status"],
      "processing"
    );
  }
  assert_eq!(
    runtime.execute_for_test(cancel.clone()).await.unwrap()["status"],
    "canceled"
  );
  assert_eq!(
    runtime.execute_for_test(cancel.clone()).await.unwrap()["status"],
    "canceled"
  );
  assert_eq!(
    runtime
      .execute_for_test(app_store("cancel", None, Some("unmatched-attempt"), None))
      .await
      .unwrap(),
    json!({ "status": "processing" })
  );
  for _ in 0..3 {
    assert!(
      revenuecat_requests
        .try_recv()
        .unwrap()
        .contains(&format!("/customers/{user_id}/subscriptions?"))
    );
  }
  assert!(revenuecat_requests.try_recv().is_err());
  let prepared = runtime.execute_for_test(prepare("store-2")).await.unwrap();
  assert_eq!(runtime.execute_for_test(cancel).await.unwrap()["status"], "canceled");
  let attempt_id = prepared["attemptId"].as_str();
  assert_eq!(
    runtime
      .execute_for_test(app_store("claim", None, attempt_id, None))
      .await
      .unwrap()["status"],
    "start"
  );
  let load_attempt = |id: &str| {
    sqlx::query_as::<_, (String, Option<String>)>(
      "SELECT status,result->>'transactionId' FROM payment_operations WHERE id=$1",
    )
    .bind(id.to_string())
    .fetch_one(&pool)
  };

  #[derive(Default)]
  struct CancelInterleave {
    lock_pid: AtomicI32,
    paused: AtomicBool,
    reads: AtomicUsize,
    lock_released: Notify,
    resume_reacquire: Notify,
    release_observer: Notify,
  }
  let interleave = Arc::new(CancelInterleave::default());
  let cancel_pool = PgPoolOptions::new()
    .max_connections(2)
    .acquire_timeout(Duration::from_secs(5))
    .after_connect({
      let interleave = interleave.clone();
      move |connection, _| {
        let interleave = interleave.clone();
        Box::pin(async move {
          let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(connection)
            .await?;
          let _ = interleave
            .lock_pid
            .compare_exchange(0, pid, Ordering::Relaxed, Ordering::Relaxed);
          Ok(())
        })
      }
    })
    .after_release({
      let interleave = interleave.clone();
      move |connection, _| {
        let interleave = interleave.clone();
        Box::pin(async move {
          let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(connection)
            .await?;
          if pid == interleave.lock_pid.load(Ordering::Relaxed) {
            if !interleave.paused.swap(true, Ordering::Relaxed) {
              interleave.lock_released.notify_one();
              interleave.resume_reacquire.notified().await;
            }
          } else if interleave.reads.fetch_add(1, Ordering::Relaxed) == 2 {
            interleave.release_observer.notified().await;
          }
          Ok(true)
        })
      }
    })
    .connect_lazy_with(pool.connect_options().as_ref().clone());
  let cancel_runtime = PaymentRuntime {
    pool: cancel_pool,
    stripe: None,
    revenuecat: runtime.revenuecat.clone(),
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: runtime.revenuecat_config.clone(),
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  let wait_for_family_release = || async {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
      .bind(family_scope.advisory_key())
      .execute(&mut *tx)
      .await
      .unwrap();
    tx.commit().await.unwrap();
  };
  let submit_during_reacquire = async {
    interleave.lock_released.notified().await;
    wait_for_family_release().await;
    let submit = app_store("submit", None, attempt_id, Some(transaction));
    assert_eq!(
      runtime.execute_for_test(submit).await.unwrap(),
      json!({ "status": "processing", "attemptId": attempt_id })
    );
    assert_eq!(
      load_attempt(attempt_id.unwrap()).await.unwrap(),
      ("waiting".into(), Some(transaction.into()))
    );
    wait_for_family_release().await;
    interleave.release_observer.notify_one();
    interleave.resume_reacquire.notify_one();
  };
  let cancel = app_store("cancel", None, attempt_id, None);
  let (cancel_result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
    wait_for_family_release().await;
    tokio::join!(cancel_runtime.execute_for_test(cancel), submit_during_reacquire)
  })
  .await
  .expect("Cancel reacquires its locks after Submit records its transaction");
  assert_eq!(cancel_result.unwrap()["status"], "processing");
  assert_eq!(
    load_attempt(attempt_id.unwrap()).await.unwrap(),
    ("waiting".into(), Some(transaction.into()))
  );
  let customer_subscriptions = format!("/customers/{user_id}/subscriptions?");
  assert!(
    revenuecat_requests
      .try_recv()
      .unwrap()
      .contains(&customer_subscriptions)
  );
  assert!(
    revenuecat_requests
      .try_recv()
      .unwrap()
      .contains("store_subscription_identifier=")
  );
  assert!(
    revenuecat_requests
      .try_recv()
      .unwrap()
      .contains(&customer_subscriptions)
  );
  assert!(revenuecat_requests.try_recv().is_err());

  assert_eq!(
    runtime.execute_for_test(prepare("store-3")).await.unwrap()["status"],
    "processing"
  );
  assert_eq!(
    runtime
      .execute_for_test(app_store("cancel", None, attempt_id, None))
      .await
      .unwrap()["status"],
    "processing"
  );

  let retry = app_store("submit", None, attempt_id, Some(transaction));
  let unrelated = app_store("submit", None, attempt_id, Some("different-transaction"));
  assert_eq!(
    runtime.execute_for_test(unrelated).await.unwrap(),
    json!({ "status": "processing" })
  );
  assert_eq!(
    runtime
      .execute_for_test(app_store("submit", None, Some("unmatched-attempt"), Some(transaction)))
      .await
      .unwrap(),
    json!({ "status": "processing" })
  );
  assert_eq!(
    load_attempt(attempt_id.unwrap()).await.unwrap().1.as_deref(),
    Some(transaction)
  );
  assert!(runtime.execute_for_test(retry.clone()).await.is_err());
  assert_eq!(
    runtime.execute_for_test(retry.clone()).await.unwrap(),
    json!({ "status": "processing", "attemptId": attempt_id })
  );
  assert_eq!(load_attempt(attempt_id.unwrap()).await.unwrap().0, "waiting");
  assert_eq!(
    runtime.execute_for_test(retry.clone()).await.unwrap()["status"],
    "processing"
  );
  assert_eq!(load_attempt(attempt_id.unwrap()).await.unwrap().0, "waiting");

  sqlx::query(
    "UPDATE payment_operations SET first_sent_at=clock_timestamp()-INTERVAL '1 minute',
       next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE id=$1",
  )
  .bind(attempt_id)
  .execute(&pool)
  .await
  .unwrap();
  let constraint = format!("rfc181_completion_failure_{marker}").replace('-', "_");
  let waiting_id = attempt_id.unwrap();
  sqlx::query(&format!(
    "ALTER TABLE payment_operations ADD CONSTRAINT {constraint} CHECK (id <> '{waiting_id}' OR status <> 'completed') \
     NOT VALID"
  ))
  .execute(&pool)
  .await
  .unwrap();
  let mut committed_changes = PaymentApplyResult::default();
  let failed_completion = runtime.execute(retry.clone(), &mut committed_changes).await;
  sqlx::query(&format!("ALTER TABLE payment_operations DROP CONSTRAINT {constraint}"))
    .execute(&pool)
    .await
    .unwrap();
  assert!(
    failed_completion
      .err()
      .unwrap()
      .to_string()
      .contains("finish verified App Store purchase")
  );
  assert!(
    committed_changes
      .targets
      .iter()
      .any(|target| target.target_id == user_id)
  );
  assert_eq!(load_attempt(waiting_id).await.unwrap().0, "waiting");
  sqlx::query("UPDATE payment_operations SET next_attempt_at=clock_timestamp()-INTERVAL '1 second' WHERE id=$1")
    .bind(waiting_id)
    .execute(&pool)
    .await
    .unwrap();
  assert!(recover_app_store_purchase(&runtime).await.unwrap().is_some());
  assert_eq!(load_attempt(attempt_id.unwrap()).await.unwrap().0, "completed");
  let confirmed = runtime.execute_for_test(retry).await.unwrap();
  assert_eq!(confirmed["status"], "confirmed");
  assert_eq!(confirmed["attemptId"], json!(attempt_id));
  assert_eq!(
    runtime
      .execute_for_test(app_store("submit", None, attempt_id, Some("different-transaction")))
      .await
      .unwrap(),
    json!({ "status": "processing" })
  );
  assert_eq!(
    runtime
      .execute_for_test(app_store("cancel", None, attempt_id, None))
      .await
      .unwrap(),
    json!({ "status": "processing" })
  );
  let billing_before = runtime
    .list_subscriptions("user", &user_id)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert_eq!(billing_before["subscriptions"][0]["provider"], "revenuecat");
  assert_eq!(runtime.execute_for_test(refresh()).await.unwrap(), billing_before);
  let billing_after = runtime.execute_for_test(refresh()).await.unwrap();
  let renewed_end =
    chrono::DateTime::parse_from_rfc3339(billing_after["subscriptions"][0]["end"].as_str().unwrap()).unwrap();
  assert_eq!(renewed_end.timestamp_millis(), refreshed_end.timestamp_millis());
  let restore = || app_store("restore", None, None, Some(transaction));
  assert_eq!(runtime.execute_for_test(restore()).await.unwrap()["status"], "failed");

  let prepared = runtime.execute_for_test(prepare("store-3")).await.unwrap();
  let new_attempt = prepared["attemptId"].as_str();
  assert_eq!(
    runtime
      .execute_for_test(app_store("claim", None, new_attempt, None))
      .await
      .unwrap()["status"],
    "start"
  );
  assert_eq!(runtime.execute_for_test(restore()).await.unwrap()["status"], "failed");
  assert_eq!(
    load_attempt(new_attempt.unwrap()).await.unwrap(),
    ("waiting".into(), None)
  );
  sqlx::query("UPDATE payment_operations SET first_sent_at=clock_timestamp()-INTERVAL '1 minute' WHERE id=$1")
    .bind(new_attempt)
    .execute(&pool)
    .await
    .unwrap();
  let repeated = app_store("submit", None, new_attempt, Some(transaction));
  assert_eq!(runtime.execute_for_test(repeated).await.unwrap()["status"], "failed");
  assert_eq!(load_attempt(new_attempt.unwrap()).await.unwrap().0, "waiting");

  let requests: Vec<_> = std::iter::from_fn(|| stripe_requests.try_recv().ok()).collect();
  assert_eq!(requests.len(), 6);
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.starts_with("POST /v1/checkout/sessions "))
      .count(),
    1
  );
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.starts_with("POST /v1/checkout/sessions/cs_1/expire "))
      .count(),
    1
  );
  let requests: Vec<_> = std::iter::from_fn(|| revenuecat_requests.try_recv().ok()).collect();
  assert_eq!(requests.len(), 17);
  assert!(requests.iter().all(|request| !request.contains("/aliases")));
  assert_eq!(
    requests
      .iter()
      .filter(|request| request.contains(&format!("/customers/{user_id}/subscriptions?")))
      .count(),
    9
  );
  cleanup(&pool, &stripe_namespace, &marker).await;
  cleanup(&pool, &revenuecat_namespace, &marker).await;
}

#[tokio::test]
async fn operator_reconciliation_verifies_sources_and_commits_with_audit() {
  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else { return };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let user_id = insert_user(&pool, &marker).await;
  let stripe_customer = format!("cus-{marker}");
  let stripe_source = format!("sub-{marker}");
  let rc_source = format!("rc-{marker}");
  let transaction = format!("store-{marker}");
  let response = |body: serde_json::Value| MockResponse {
    status: 200,
    body: body.to_string(),
    delay: Duration::ZERO,
  };
  let invoice = format!("in-{marker}");
  let stripe_page = |status: &str, has_latest: bool| {
    let now = Utc::now().timestamp();
    let canceled = status == "canceled";
    response(json!({
      "data": [{
        "id": stripe_source, "customer": stripe_customer, "status": status, "created": now-86400,
        "latest_invoice": has_latest.then_some(&invoice),
        "current_period_start": now-86400, "current_period_end": if canceled { now-1 } else { now+86400 },
        "cancel_at_period_end": canceled, "canceled_at": canceled.then_some(now-1),
        "items": { "data": [{
          "id": "si_1", "price": { "id": "price_1", "active": true, "lookup_key": "pro_monthly",
            "currency": "usd", "product": "prod_1" }
        }], "has_more": false }
      }], "has_more": false
    }))
  };
  let invoices = |has_invoice, status: &str| {
    response(json!({
      "data": if has_invoice { vec![json!({
        "id": invoice, "customer": stripe_customer, "subscription": stripe_source, "status": status,
        "currency": "usd", "total": 1000, "billing_reason": "subscription_cycle",
        "created": Utc::now().timestamp() - 86400, "lines": { "data": [], "has_more": false }
      })] } else { Vec::new() },
      "has_more": false
    }))
  };
  let checkout_session = format!("cs-{marker}");
  let stripe_responses = [
    ("active", false, false),
    ("active", true, false),
    ("canceled", true, true),
    ("canceled", true, true),
    ("active", true, true),
    ("canceled", true, true),
  ]
  .into_iter()
  .flat_map(|(status, has_latest, has_invoice)| [stripe_page(status, has_latest), invoices(has_invoice, "paid")])
  .chain([
    stripe_page("canceled", true),
    invoices(true, "void"),
    response(json!({
      "id": checkout_session, "customer": stripe_customer, "status": "complete", "payment_status": "unpaid",
      "invoice": invoice, "subscription": stripe_source,
    })),
  ])
  .chain((0..8).flat_map(|_| [stripe_page("canceled", true), invoices(true, "void")]))
  .collect();
  let (stripe_endpoint, mut stripe_requests) = mock_http(stripe_responses).await;
  let stripe = Arc::new(
    StripeClient::with_endpoint(
      &StripeRuntimeConfig {
        api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
        webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
        account_id: marker.clone(),
        live: false,
      },
      &stripe_endpoint,
    )
    .unwrap(),
  );
  let rc_item = revenuecat_item(&user_id, &rc_source, &transaction);
  let ai_transaction = format!("ai-{transaction}");
  let ai_source = format!("ai-{rc_source}");
  let mut ai_item = revenuecat_item(&user_id, &ai_source, &ai_transaction);
  ai_item["entitlements"]["items"][0]["products"]["items"][0]["store_identifier"] = json!("app.affine.ai.Annual");
  let rc_page = |items| response(json!({ "items": items, "next_page": null }));
  let mut rc_responses = (0..6).map(|_| rc_page(vec![rc_item.clone()])).collect::<Vec<_>>();
  for _ in 0..2 {
    rc_responses.extend([rc_page(Vec::new()), rc_page(vec![rc_item.clone()])]);
  }
  let mut lookup_item = ai_item.clone();
  lookup_item["customer_id"] = json!("old-revenuecat-customer");
  lookup_item["store_subscription_identifier"] = json!("renewed-ai-transaction");
  let linked_pages = |item: &Value| {
    (0..2)
      .flat_map(|_| {
        [
          rc_page(vec![lookup_item.clone()]),
          rc_page(vec![rc_item.clone(), item.clone()]),
        ]
      })
      .collect::<Vec<_>>()
  };
  let mut renewed_ai_item = ai_item.clone();
  renewed_ai_item["current_period_ends_at"] = json!((Utc::now() + chrono::Duration::days(380)).timestamp_millis());
  rc_responses.extend(linked_pages(&ai_item));
  rc_responses.push(rc_page(Vec::new())); // Authenticated submission records the transaction before it is visible.
  rc_responses.extend(linked_pages(&renewed_ai_item));
  rc_responses.extend(linked_pages(&renewed_ai_item));
  let (rc_endpoint, mut rc_requests) = mock_http(rc_responses).await;
  let config = RevenueCatRuntimeConfig {
    api_key: Arc::new(Zeroizing::new("revenuecat-secret".to_string())),
    webhook_auth: Arc::new(Zeroizing::new("webhook-secret".to_string())),
    project_id: marker.clone(),
    production: false,
    product_map: [
      (
        "app.affine.pro.Annual".to_string(),
        crate::runtime::PaymentProductConfig {
          plan: "pro".to_string(),
          recurring: "yearly".to_string(),
        },
      ),
      (
        "app.affine.ai.Annual".to_string(),
        crate::runtime::PaymentProductConfig {
          plan: "ai".to_string(),
          recurring: "yearly".to_string(),
        },
      ),
    ]
    .into(),
  };
  let rc = Arc::new(RevenueCatClient::with_endpoint(&config, &rc_endpoint).unwrap());
  let stripe_namespace = stripe.namespace().canonical_key().unwrap();
  let rc_namespace = rc.namespace().canonical_key().unwrap();
  sqlx::query("INSERT INTO user_stripe_customers(user_id,stripe_customer_id,provider_namespace) VALUES($1,$2,$3)")
    .bind(&user_id)
    .bind(&stripe_customer)
    .bind(&stripe_namespace)
    .execute(&pool)
    .await
    .unwrap();
  let runtime = PaymentRuntime {
    pool: pool.clone(),
    stripe: Some(Arc::clone(&stripe)),
    revenuecat: Some(Arc::clone(&rc)),
    permits: Arc::new(tokio::sync::Semaphore::new(1)),
    deployment: Deployment::Cloud,
    revenuecat_config: Some(config),
    mail_hash_key: [0; 32],
    license_issuer_private_key: None,
    worker: tokio::sync::Mutex::new(None),
  };
  runtime
    .apply_snapshot(snapshot(
      stripe.namespace().clone(),
      SnapshotCoverage::Single,
      &stripe_customer,
      vec![subscription(&user_id, &stripe_customer, &stripe_source)],
    ))
    .await
    .unwrap();
  let stripe_only = runtime
    .execute_for_test(json!({ "action": "refresh_subscriptions", "userId": user_id }))
    .await
    .unwrap();
  assert_eq!(stripe_only["subscriptions"][0]["stripeSubscriptionId"], stripe_source);
  assert!(stripe_requests.try_recv().is_err());
  assert!(rc_requests.try_recv().is_err());
  let mut other_source = revenuecat_subscription(&user_id, &user_id, &rc_source);
  other_source.plan = Plan::Pro;
  other_source.gives_access = Some(true);
  other_source.external_ref = Some(transaction.clone());
  runtime
    .apply_snapshot(snapshot(
      rc.namespace().clone(),
      SnapshotCoverage::Single,
      &user_id,
      vec![other_source],
    ))
    .await
    .unwrap();

  let lookup = |id: &str| json!({ "action": "inspect_payment_reconciliation", "providerIdentity": id });
  let cases = runtime.execute_for_test(lookup(&transaction)).await.unwrap();
  assert_eq!(cases["cases"][0]["userId"], user_id);
  assert_eq!(cases["cases"][0]["boundSourceIdentity"], stripe_source);
  assert_eq!(cases["cases"][0]["sources"].as_array().unwrap().len(), 2);
  let request = |suffix: &str| {
    json!({
      "action": "reconcile_payment", "actorUserId": "operator", "userId": user_id, "planFamily": "pro",
      "requestId": format!("{marker}-{suffix}"), "evidence": "Confirmed both transaction histories"
    })
  };
  let first_request = request("active");
  let pending = runtime.execute_for_test(first_request.clone()).await.unwrap();
  assert_eq!(pending["status"], "pending");
  assert_eq!(pending["reason"], "multiple_sources");
  assert_eq!(pending["boundSourceIdentity"], stripe_source);
  assert_eq!(runtime.execute_for_test(first_request.clone()).await.unwrap(), pending);
  let mut different_operator = first_request;
  different_operator["actorUserId"] = json!("other-operator");
  assert!(runtime.execute_for_test(different_operator).await.is_err());

  assert!(
    runtime
      .execute_for_test(request("missing-invoice"))
      .await
      .err()
      .unwrap()
      .to_string()
      .contains("Stripe latest invoice absent from provider observations")
  );
  assert_eq!(
    runtime.execute_for_test(lookup(&transaction)).await.unwrap()["cases"][0]["conflicted"],
    true
  );

  let constraint = format!("rfc41_audit_failure_{marker}");
  sqlx::query(&format!(
    "ALTER TABLE payment_reconciliations ADD CONSTRAINT {constraint} CHECK (request_id NOT IN \
     ('{marker}-fail','{marker}-linked-fail')) NOT VALID"
  ))
  .execute(&pool)
  .await
  .unwrap();
  let failed = runtime.execute_for_test(request("fail")).await;
  assert!(
    failed
      .err()
      .unwrap()
      .to_string()
      .contains("record payment reconciliation")
  );
  let after_failure = runtime.execute_for_test(lookup(&transaction)).await.unwrap();
  assert_eq!(after_failure["cases"][0]["boundSourceIdentity"], stripe_source);
  assert!(
    after_failure["cases"][0]["sources"]
      .as_array()
      .unwrap()
      .iter()
      .all(|source| source["status"] == "active")
  );
  let active_source = || async {
    sqlx::query_scalar::<_, String>(
      "SELECT subject_id FROM entitlements WHERE target_id=$1 AND source='cloud_subscription' AND status='active'",
    )
    .bind(&user_id)
    .fetch_one(&pool)
    .await
    .unwrap()
  };
  assert_eq!(
    active_source().await,
    entitlement_subject(&stripe_namespace, &stripe_source)
  );

  let invoice_count = || async {
    sqlx::query_scalar::<_, i64>(
      "SELECT count(*) FROM payment_financial_facts WHERE provider_namespace=$1 AND external_id=$2",
    )
    .bind(&stripe_namespace)
    .bind(&invoice)
    .fetch_one(&pool)
    .await
    .unwrap()
  };
  assert_eq!(invoice_count().await, 0);
  let settled = runtime.execute_for_test(request("resolve")).await.unwrap();
  assert_eq!(invoice_count().await, 1);
  assert_eq!(settled["status"], "resolved");
  assert_eq!(settled["boundSourceIdentity"], rc_source);
  assert_eq!(active_source().await, entitlement_subject(&rc_namespace, &rc_source));
  let records: Vec<serde_json::Value> =
    sqlx::query_scalar("SELECT result FROM payment_reconciliations WHERE user_id=$1 ORDER BY request_id")
      .bind(&user_id)
      .fetch_all(&pool)
      .await
      .unwrap();
  assert_eq!(records.len(), 2);
  assert_eq!(records[1]["before"]["boundSourceIdentity"], stripe_source);
  assert_eq!(records[1]["after"]["boundSourceIdentity"], rc_source);
  assert_eq!(records[1]["providerObservations"].as_array().unwrap().len(), 2);

  let checkout_id = format!("checkout-{marker}");
  let checkout_scope = PaymentScope::cloud_target("user", &user_id, Plan::Pro).unwrap();
  sqlx::query(
    "INSERT INTO \
     payment_operations(id,provider,provider_namespace,operation_type,intent_id,primary_resource_key,resource_keys,\
     target_type,target_id,status,result)
     VALUES ($1,'stripe',$2,'purchase_checkout',$1,$3,ARRAY[$3],'user',$4,'waiting',$5)",
  )
  .bind(&checkout_id)
  .bind(&stripe_namespace)
  .bind(checkout_scope.as_str())
  .bind(&user_id)
  .bind(json!({"sessionId": checkout_session}))
  .execute(&pool)
  .await
  .unwrap();
  let mut expired = request("checkout");
  expired["attemptId"] = json!(checkout_id);
  let closed = runtime.execute_for_test(expired.clone()).await.unwrap();
  assert_eq!(closed["status"], "resolved");
  assert_eq!(closed["attemptStatus"], "completed");
  assert_eq!(runtime.execute_for_test(expired).await.unwrap(), closed);
  let checkout_audit: serde_json::Value =
    sqlx::query_scalar("SELECT result FROM payment_reconciliations WHERE request_id=$1")
      .bind(format!("{marker}-checkout"))
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(checkout_audit["attemptObservation"]["status"], "complete");
  assert_eq!(checkout_audit["attemptObservation"]["terminalEvidenceId"], invoice);
  assert_eq!(checkout_audit["after"]["attempts"][0]["status"], "completed");

  let app_store = |action: &str, attempt: Option<&str>| {
    json!({
      "action": "app_store_purchase", "purchaseAction": action, "userId": user_id,
      "productId": "app.affine.ai.Annual", "intentId": "ai-intent", "attemptId": attempt,
    })
  };
  let attempt = runtime.execute_for_test(app_store("prepare", None)).await.unwrap();
  let attempt_id = attempt["attemptId"].as_str().unwrap();
  assert_eq!(
    runtime
      .execute_for_test(app_store("claim", Some(attempt_id)))
      .await
      .unwrap()["status"],
    "start"
  );
  let cases = runtime.execute_for_test(lookup(attempt_id)).await.unwrap();
  assert_eq!(cases["cases"][0]["planFamily"], "ai");
  let mut unknown = request("unknown");
  unknown["planFamily"] = json!("ai");
  unknown["attemptId"] = json!(attempt_id);
  unknown["transactionId"] = json!("unknown-store-transaction");
  let unresolved = runtime.execute_for_test(unknown).await.unwrap();
  assert_eq!(unresolved["reason"], "attempt_unverified");
  assert_eq!(unresolved["attemptStatus"], "waiting");
  assert_eq!(
    runtime.execute_for_test(app_store("prepare", None)).await.unwrap()["status"],
    "processing"
  );
  sqlx::query("UPDATE payment_operations SET first_sent_at=clock_timestamp()-INTERVAL '1 minute' WHERE id=$1")
    .bind(attempt_id)
    .execute(&pool)
    .await
    .unwrap();
  let mut unlinked = request("unlinked");
  unlinked["planFamily"] = json!("ai");
  unlinked["attemptId"] = json!(attempt_id);
  unlinked["transactionId"] = json!(ai_transaction);
  let observed = runtime.execute_for_test(unlinked).await.unwrap();
  assert_eq!(observed["reason"], "attempt_unverified");
  assert_eq!(observed["attemptStatus"], "waiting");
  assert_eq!(observed["boundSourceIdentity"], ai_source);

  let mut submit = app_store("submit", Some(attempt_id));
  submit["transactionId"] = json!(ai_transaction);
  assert_eq!(runtime.execute_for_test(submit).await.unwrap()["status"], "processing");
  let mut rejected = request("linked-fail");
  rejected["planFamily"] = json!("ai");
  rejected["attemptId"] = json!(attempt_id);
  assert!(
    runtime
      .execute_for_test(rejected)
      .await
      .err()
      .unwrap()
      .to_string()
      .contains("record payment reconciliation")
  );
  sqlx::query(&format!(
    "ALTER TABLE payment_reconciliations DROP CONSTRAINT {constraint}"
  ))
  .execute(&pool)
  .await
  .unwrap();
  let rolled_back: (String, chrono::DateTime<Utc>, i64) = sqlx::query_as(
    "SELECT a.status,s.period_end,(SELECT count(*) FROM payment_reconciliations WHERE request_id=$3)
       FROM payment_operations a CROSS JOIN provider_subscriptions s WHERE a.id=$1 AND s.source_identity=$2",
  )
  .bind(attempt_id)
  .bind(&ai_source)
  .bind(format!("{marker}-linked-fail"))
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(rolled_back.0, "waiting");
  assert_eq!(
    rolled_back.1.timestamp_millis(),
    ai_item["current_period_ends_at"].as_i64().unwrap()
  );
  assert_eq!(rolled_back.2, 0);
  let mut confirmed = request("linked");
  confirmed["planFamily"] = json!("ai");
  confirmed["attemptId"] = json!(attempt_id);
  let verified = runtime.execute_for_test(confirmed).await.unwrap();
  assert_eq!(verified["status"], "resolved");
  assert_eq!(verified["attemptStatus"], "completed");
  assert_eq!(verified["boundSourceIdentity"], ai_source);
  let stripe_requests: Vec<_> = std::iter::from_fn(|| stripe_requests.try_recv().ok()).collect();
  assert_eq!(stripe_requests.len(), 31);
  assert_eq!(
    stripe_requests
      .iter()
      .filter(|request| request.starts_with("GET /v1/invoices?"))
      .count(),
    15
  );
  assert!(
    stripe_requests
      .iter()
      .all(|request| !request.starts_with("GET /v1/invoices/"))
  );
  assert_eq!(std::iter::from_fn(|| rc_requests.try_recv().ok()).count(), 23);

  sqlx::query("DELETE FROM payment_reconciliations WHERE user_id=$1")
    .bind(&user_id)
    .execute(&pool)
    .await
    .unwrap();
  cleanup(&pool, &stripe_namespace, &marker).await;
  cleanup(&pool, &rc_namespace, &marker).await;
}

#[tokio::test]
async fn stripe_team_invites_require_a_committed_seat_increase() {
  use crate::runtime::types::{RuntimeSeatReservationInput, RuntimeSeatReservationTarget};

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(backend) = super::super::tests::runtime_from_database_url().await.unwrap() else {
    return;
  };
  let pool = backend.pool().await.unwrap();

  for (period, scenario) in [
    ("monthly", "expand"),
    ("yearly", "pending"),
    ("yearly", "scheduled"),
    ("yearly", "schedule_failed"),
    ("monthly", "already_expanded"),
    ("monthly", "over_limit_removal"),
    ("monthly", "nonrenewing"),
  ] {
    let pending = scenario == "pending";
    let schedule_failed = scenario == "schedule_failed";
    let update = matches!(scenario, "expand" | "pending" | "scheduled" | "schedule_failed");
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let namespace = provider_namespace(&marker);
    let namespace_key = namespace.canonical_key().unwrap();
    let customer = format!("cus-{marker}");
    let sub_id = format!("sub-{marker}");
    let schedule_id = format!("schedule-{marker}");
    let owner = insert_user(&pool, &marker).await;
    let workspace = insert_workspace(&pool, &marker, &owner).await;
    if scenario == "over_limit_removal" || schedule_failed {
      let member = insert_user(&pool, &format!("{marker}-member")).await;
      sqlx::query(
        "INSERT INTO workspace_members(id,workspace_id,user_id,role,state) VALUES($1,$2,$3,'member','active')",
      )
      .bind(uuid::Uuid::new_v4().to_string())
      .bind(&workspace)
      .bind(member)
      .execute(&pool)
      .await
      .unwrap();
    }
    let mut initial = team_subscription(&workspace, &customer, &sub_id);
    initial.recurring = SubscriptionRecurring::parse(period).unwrap();
    initial.quantity = Some(if schedule_failed { 3.0 } else { 1.0 });
    let mut connection = PaymentConnection::try_acquire(
      &pool,
      vec![
        PaymentScope::source(&namespace_key, &sub_id).unwrap(),
        PaymentScope::customer(&namespace_key, &customer).unwrap(),
        PaymentScope::cloud_target("workspace", &workspace, Plan::Team).unwrap(),
      ],
    )
    .await
    .unwrap()
    .unwrap();
    apply_payment_snapshot(
      &mut connection,
      snapshot(namespace, SnapshotCoverage::Single, &customer, vec![initial]),
      Deployment::Cloud,
    )
    .await
    .unwrap();
    connection.release().await.unwrap();

    let now = Utc::now().timestamp();
    let scheduled = period == "yearly";
    let reply = |body: Value| MockResponse {
      status: 200,
      body: body.to_string(),
      delay: Duration::ZERO,
    };
    let subscription = |quantity, pending: bool| {
      reply(json!({
        "id": sub_id, "customer": customer, "status": "active", "created": now-60,
        "current_period_start": now-60, "current_period_end": now+86400, "cancel_at_period_end": scenario == "nonrenewing",
        "pending_update": pending.then(|| json!({"expires_at":now+86400})),
        "schedule": scheduled.then_some(&schedule_id),
        "items": {"data":[{"id":"si_team","quantity":quantity,"price":{
          "id":"price_team","lookup_key":format!("team_{period}"),"active":true,"currency":"usd","product":"prod_team"
        }}],"has_more":false}
      }))
    };
    let schedule = || {
      reply(json!({"id":schedule_id,"status":"active","subscription":sub_id,
        "current_phase":{"start_date":now-30,"end_date":now+86400},"phases":[
          {"start_date":now-60,"end_date":now-30,"items":[{"price":"price_team","quantity":1}]},
          {"start_date":now-30,"end_date":now+86400,"items":[{"price":"price_team","quantity":2}]},
          {"start_date":now+86400,"end_date":now+172800,"items":[{"price":"price_future","quantity":1}]}
        ]
      }))
    };
    let remote_quantity = if scenario == "already_expanded" || schedule_failed {
      3
    } else {
      1
    };
    let invoice_id = format!("in-{marker}");
    let invoice = || {
      reply(json!({
        "id":invoice_id,"customer":customer,"subscription":sub_id,"status":"paid",
        "billing_reason":"subscription_update","created":now,"currency":"usd","total":100,
        "lines":{"data":[],"has_more":false}
      }))
    };
    let mut responses = vec![subscription(remote_quantity, false)];
    if update {
      responses.push(subscription(if pending { 1 } else { 2 }, pending));
    }
    if scheduled {
      if pending {
        responses.push(subscription(2, false));
      }
      responses.extend([
        schedule(),
        if schedule_failed {
          MockResponse {
            status: 503,
            body: "{}".into(),
            delay: Duration::ZERO,
          }
        } else {
          reply(json!({}))
        },
      ]);
      if pending {
        responses.extend([
          subscription(2, false),
          invoice(),
          invoice(),
          invoice(),
          subscription(2, false),
        ]);
      }
    }
    let (endpoint, mut requests) = mock_http(responses).await;
    let stripe = StripeRuntimeConfig {
      api_key: Arc::new(Zeroizing::new("stripe-secret".into())),
      webhook_key: Arc::new(Zeroizing::new("webhook-secret".into())),
      account_id: marker.clone(),
      live: false,
    };
    {
      let mut config = backend.config.write().unwrap();
      let payment = &mut Arc::get_mut(&mut config).unwrap().payment;
      payment.enabled = true;
      payment.stripe = Some(stripe.clone());
    }
    let payment = Arc::new(PaymentRuntime {
      pool: pool.clone(),
      stripe: Some(Arc::new(StripeClient::with_endpoint(&stripe, &endpoint).unwrap())),
      revenuecat: None,
      permits: Arc::new(tokio::sync::Semaphore::new(8)),
      deployment: Deployment::Cloud,
      revenuecat_config: None,
      mail_hash_key: [0; 32],
      license_issuer_private_key: None,
      worker: tokio::sync::Mutex::new(None),
    });
    *backend.payment.lock().await = Some(payment.clone());
    let invite = if scenario == "over_limit_removal" || schedule_failed {
      let result = backend.sync_workspace_seats_after_removal_v1(workspace.clone()).await;
      if schedule_failed {
        assert!(result.unwrap_err().reason.contains("stripe_http"));
        let mut tx = pool.begin().await.unwrap();
        let quota = super::super::strict_quota::load_command_quota_in(&mut tx, Deployment::Cloud, &workspace, false)
          .await
          .unwrap()
          .unwrap();
        assert_eq!(quota.facts().grant.limits.seat_limit, 2);
        tx.rollback().await.unwrap();
      } else {
        result.unwrap();
      }
      None
    } else {
      Some(
        backend
          .reserve_workspace_seats_v1(RuntimeSeatReservationInput {
            workspace_id: workspace.clone(),
            actor_user_id: owner,
            targets: vec![RuntimeSeatReservationTarget {
              email: format!("rfc12-{marker}-invite@example.invalid"),
            }],
          })
          .await,
      )
    };
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM workspace_invitations WHERE workspace_id=$1")
      .bind(&workspace)
      .fetch_all(&pool)
      .await
      .unwrap();
    if pending {
      assert!(invite.unwrap().err().unwrap().reason.contains("seat_payment_pending"));
      assert!(statuses.is_empty());
    } else if schedule_failed {
      assert!(statuses.is_empty());
    } else if scenario == "nonrenewing" {
      assert!(!invite.unwrap().unwrap().allowed);
      assert!(statuses.is_empty());
    } else if scenario != "over_limit_removal" {
      let decision = invite.unwrap().unwrap();
      assert!(decision.allowed, "{period}: {:?}", decision.reason);
      assert_eq!(decision.reservations.len(), 1);
      assert_eq!(decision.reservations[0].status, "pending");
      assert_eq!(statuses, ["pending"]);
    }
    let operation: Option<(String, Value, bool)> = sqlx::query_as(
      "SELECT status,steps,COALESCE(next_attempt_at>now(),false) FROM payment_operations WHERE provider_namespace=$1",
    )
    .bind(&namespace_key)
    .fetch_optional(&pool)
    .await
    .unwrap();
    if update {
      let (status, steps, backed_off) = operation.unwrap();
      assert_eq!(steps.as_array().unwrap().len(), 1);
      assert_eq!(status, if schedule_failed { "pending" } else { "completed" });
      assert_eq!(backed_off, schedule_failed);
    } else {
      assert!(operation.is_none());
    }

    if pending {
      for (event, kind) in [
        ("applied", "customer.subscription.pending_update_applied"),
        ("delayed", "customer.subscription.updated"),
        ("invoice", "invoice.paid"),
      ] {
        let event_id = format!("{marker}-{event}");
        sqlx::query(
          "INSERT INTO \
           payment_events(id,provider,provider_namespace,external_event_id,event_type,metadata,processing_status)
           VALUES($1,'stripe',$2,$1,$3,$4,'pending')",
        )
        .bind(&event_id)
        .bind(&namespace_key)
        .bind(kind)
        .bind(json!({"data":{"object":if event == "invoice" {
          json!({"object":"invoice","id":invoice_id})
        } else {
          json!({"object":"subscription","id":sub_id,"customer":customer,"quantity":1})
        }}}))
        .execute(&pool)
        .await
        .unwrap();
        let receipt = super::worker::claim_receipt(&payment).await.unwrap().unwrap();
        let lock = PaymentConnection::try_acquire(&pool, vec![PaymentScope::source(&namespace_key, &sub_id).unwrap()])
          .await
          .unwrap()
          .unwrap();
        assert_eq!(
          super::worker::recover_receipt(&payment, &receipt)
            .await
            .unwrap_err()
            .to_string(),
          "payment_busy"
        );
        lock.release().await.unwrap();
        super::worker::recover_receipt(&payment, &receipt).await.unwrap();
        let (seats, receipt_state): (i32, String) = sqlx::query_as(
          "SELECT s.quantity,e.processing_status FROM provider_subscriptions s
           JOIN payment_events e ON e.external_event_id=$2 WHERE s.source_identity=$1",
        )
        .bind(&sub_id)
        .bind(&event_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((seats, receipt_state.as_str()), (2, "processed"));
      }
    }

    let requests = std::iter::from_fn(|| requests.try_recv().ok()).collect::<Vec<_>>();
    assert!(requests[0].starts_with("GET /v1/subscriptions/"));
    if update {
      assert!(requests[1].starts_with("POST /v1/subscriptions/"));
      assert!(requests[1].contains("items%5B0%5D%5Bquantity%5D=2"));
      assert!(requests[1].contains("payment_behavior=pending_if_incomplete"));
      assert!(requests[1].contains(if scheduled {
        "proration_behavior=always_invoice"
      } else {
        "proration_behavior=none"
      }));
    } else {
      assert_eq!(requests.len(), 1, "{scenario}");
    }
    if scheduled {
      let schedule_post = &requests[if pending { 4 } else { 3 }];
      assert!(schedule_post.starts_with("POST /v1/subscription_schedules/"));
      assert!(schedule_post.contains("phases%5B1%5D%5Bitems%5D%5B0%5D%5Bquantity%5D=2"));
      assert!(schedule_post.contains(&format!("phases%5B0%5D%5Bstart_date%5D={}", now - 30)));
      assert!(!schedule_post.contains("phases%5B2%5D"));
      if pending {
        assert!(schedule_post.contains(&format!("payment:receipt:{marker}-applied:schedule")));
        assert_eq!(requests.len(), 10);
        assert!(
          requests[6..9]
            .iter()
            .all(|request| request.starts_with("GET /v1/invoices/"))
        );
        assert!(requests[9].starts_with("GET /v1/subscriptions/"));
      }
    }
    cleanup(&pool, &namespace_key, &marker).await;
  }
}

#[tokio::test]
async fn stripe_ai_renewal_uses_current_period_financial_facts() {
  use affine_core::payment::{InvoiceFinancialFacts, InvoiceReason};
  use chrono::Duration;

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  let marker = uuid::Uuid::new_v4().simple().to_string();
  let provider = provider_namespace(&marker);
  let namespace = provider.canonical_key().unwrap();
  let user = insert_user(&pool, &marker).await;
  let customer = format!("cus-test-{marker}");
  let source = format!("sub-test-{marker}");
  let mut connection = PaymentConnection::try_acquire(
    &pool,
    vec![
      PaymentScope::customer(&namespace, &customer).unwrap(),
      PaymentScope::source(&namespace, &source).unwrap(),
      PaymentScope::cloud_target("user", &user, Plan::Ai).unwrap(),
    ],
  )
  .await
  .unwrap()
  .unwrap();

  let start = Utc::now() - Duration::minutes(5);
  let previous = start - Duration::days(30);
  let mut renewal = subscription(&user, &customer, &source);
  renewal.plan = Plan::Ai;
  renewal.recurring = SubscriptionRecurring::Yearly;
  renewal.period_start = Some(start);
  renewal.will_renew = Some(false);
  renewal.canceled_at = Some(start);
  let mut initial = renewal.clone();
  initial.period_start = Some(previous);
  let invoice = |id: &str, created_at, total, status| FinancialSnapshot {
    observed_at: created_at,
    fact: FinancialFact {
      invoice: Some(InvoiceFinancialFacts {
        promotional_grant: false,
        collection_adjustment: false,
        total: Some(total),
        reason: InvoiceReason::SubscriptionCycle,
        created_at,
        trial_start: None,
        trial_end: None,
      }),
      kind: FinancialKind::Invoice,
      status,
    },
    external_id: id.into(),
    source_id: Some(source.clone()),
    external_invoice_id: Some(id.into()),
    external_payment_id: None,
    amount: Some(i32::try_from(total).unwrap()),
    currency: Some("USD".into()),
    occurred_at: Some(created_at),
    metadata: json!({}),
  };
  let financial = |(kind, status), id: &str, invoice_id: &str, amount, at| FinancialSnapshot {
    observed_at: at,
    fact: FinancialFact {
      invoice: None,
      kind,
      status,
    },
    external_id: id.into(),
    source_id: Some(source.clone()),
    external_invoice_id: Some(invoice_id.into()),
    external_payment_id: None,
    amount: Some(amount),
    currency: Some("USD".into()),
    occurred_at: Some(at),
    metadata: json!({}),
  };
  let old_invoice = invoice("in-old", previous, 1000, FinancialStatus::Paid);
  let paid_invoice = invoice("in-current", start - Duration::minutes(45), 1000, FinancialStatus::Paid);
  let old_refund = || {
    financial(
      (FinancialKind::Refund, FinancialStatus::Succeeded),
      "re-old",
      "in-old",
      1000,
      start,
    )
  };
  let dispute = |status, at| financial((FinancialKind::Dispute, status), "dp-old", "in-old", 1000, at);
  for (label, subscription, facts, expected) in [
    (
      "original period refunded",
      initial,
      vec![old_refund(), old_invoice],
      "revoked",
    ),
    ("renewal", renewal.clone(), vec![paid_invoice], "active"),
    ("delayed refund replay", renewal.clone(), vec![old_refund()], "active"),
    (
      "historical dispute open",
      renewal.clone(),
      vec![dispute(FinancialStatus::Open, previous)],
      "expired",
    ),
    (
      "historical dispute won",
      renewal.clone(),
      vec![dispute(FinancialStatus::Won, start)],
      "active",
    ),
    (
      "stale dispute replay",
      renewal.clone(),
      vec![dispute(FinancialStatus::Open, previous)],
      "active",
    ),
    (
      "historical dispute lost this period",
      renewal.clone(),
      vec![dispute(FinancialStatus::Lost, start + Duration::seconds(1))],
      "revoked",
    ),
    (
      "historical invoice uncollectible",
      renewal.clone(),
      vec![
        dispute(FinancialStatus::Won, start + Duration::seconds(2)),
        invoice("in-uncollectible", previous, 1000, FinancialStatus::Uncollectible),
      ],
      "revoked",
    ),
    (
      "current partial refund",
      renewal,
      vec![
        FinancialSnapshot {
          observed_at: start,
          ..invoice("in-uncollectible", previous, 1000, FinancialStatus::Paid)
        },
        financial(
          (FinancialKind::Refund, FinancialStatus::Succeeded),
          "re-current",
          "in-current",
          1,
          start,
        ),
      ],
      "revoked",
    ),
  ] {
    let mut next = snapshot(
      provider.clone(),
      SnapshotCoverage::Single,
      &customer,
      vec![subscription],
    );
    next.financial_facts = facts;
    apply_payment_snapshot(&mut connection, next, Deployment::Cloud)
      .await
      .unwrap();
    let (status, paid_from): (String, Option<chrono::DateTime<Utc>>) =
      sqlx::query_as("SELECT status,(metadata->>'paidFrom')::timestamptz FROM entitlements WHERE subject_id=$1")
        .bind(super::projection::entitlement_subject(&namespace, &source))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, expected, "{label}");
    assert_eq!(paid_from.is_some(), expected == "active", "{label}");
    assert_eq!(
      has_paid_ai_subscription(&pool, &user).await.unwrap(),
      expected == "active",
      "{label}"
    );
    if expected == "active" {
      let billing = list_subscriptions(&pool, Deployment::Cloud, "user", &user)
        .await
        .unwrap()
        .into_value()
        .unwrap();
      assert_eq!(billing["subscriptions"].as_array().unwrap().len(), 1);
      assert!(billing["subscriptions"][0]["nextBillAt"].is_null());
    }
  }
  let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_financial_facts WHERE provider_namespace=$1")
    .bind(&namespace)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(count, 6);
  connection.release().await.unwrap();
  cleanup(&pool, &namespace, &marker).await;
}

#[tokio::test]
async fn cloud_projection_retires_only_safe_legacy_entitlements() {
  use chrono::Duration;

  let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
  let Some(pool) = pool().await else {
    return;
  };
  for (plan, projected_plan) in [(Plan::Pro, "pro"), (Plan::Pro, "lifetime_pro"), (Plan::Team, "team")] {
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let provider = provider_namespace(&marker);
    let namespace = provider.canonical_key().unwrap();
    let user = insert_user(&pool, &marker).await;
    let customer = format!("cus-test-{marker}");
    let target_type = if plan == Plan::Team { "workspace" } else { "user" };
    let target = if plan == Plan::Team {
      insert_workspace(&pool, &marker, &user).await
    } else {
      user
    };
    let source = if projected_plan == "lifetime_pro" {
      format!("stripe_invoice:in-test-{marker}")
    } else {
      format!("sub-test-{marker}")
    };
    let mut subscription = if plan == Plan::Team {
      team_subscription(&target, &customer, &source)
    } else {
      subscription(&target, &customer, &source)
    };
    if projected_plan == "lifetime_pro" {
      subscription.recurring = SubscriptionRecurring::Lifetime;
      subscription.period_end = None;
    }
    let mut connection = PaymentConnection::try_acquire(
      &pool,
      vec![
        PaymentScope::customer(&namespace, &customer).unwrap(),
        PaymentScope::source(&namespace, &source).unwrap(),
        PaymentScope::cloud_target(target_type, &target, plan).unwrap(),
      ],
    )
    .await
    .unwrap()
    .unwrap();
    let next = || {
      snapshot(
        provider.clone(),
        SnapshotCoverage::Single,
        &customer,
        vec![subscription.clone()],
      )
    };
    apply_payment_snapshot(&mut connection, next(), Deployment::Cloud)
      .await
      .unwrap();
    let (new_id, subscription_id): (String, String) =
      sqlx::query_as("SELECT id,metadata->>'providerSubscriptionId' FROM entitlements WHERE subject_id=$1")
        .bind(super::projection::entitlement_subject(&namespace, &source))
        .fetch_one(&pool)
        .await
        .unwrap();

    let now = Utc::now();
    for (name, status, expires, grace, mut metadata, source_type, retire) in [
      (
        "ts",
        "active",
        None,
        None,
        json!({"subscriptionId": subscription_id}),
        "cloud_subscription",
        true,
      ),
      (
        "backfill",
        "grace",
        None,
        Some(now + Duration::days(1)),
        json!({"providerSubscriptionId": subscription_id}),
        "cloud_subscription",
        true,
      ),
      (
        "both",
        "active",
        None,
        None,
        json!({"subscriptionId": subscription_id, "providerSubscriptionId": subscription_id}),
        "cloud_subscription",
        true,
      ),
      (
        "expired",
        "active",
        Some(now - Duration::days(1)),
        None,
        json!({}),
        "cloud_subscription",
        true,
      ),
      (
        "elapsed-grace",
        "grace",
        None,
        Some(now - Duration::days(1)),
        json!({}),
        "cloud_subscription",
        true,
      ),
      (
        "absent-grace",
        "grace",
        None,
        None,
        json!({}),
        "cloud_subscription",
        true,
      ),
      (
        "disagree",
        "active",
        None,
        None,
        json!({"subscriptionId": subscription_id, "providerSubscriptionId": "sub-other"}),
        "cloud_subscription",
        false,
      ),
      ("unknown", "active", None, None, json!({}), "cloud_subscription", false),
      (
        "namespaced",
        "active",
        None,
        None,
        json!({"providerNamespace": namespace, "subscriptionId": subscription_id}),
        "cloud_subscription",
        false,
      ),
      (
        "admin",
        "active",
        None,
        None,
        json!({"subscriptionId": subscription_id}),
        "admin_grant",
        false,
      ),
    ] {
      let id = format!("legacy-test-{marker}-{name}");
      metadata["fixture"] = json!(name);
      sqlx::query(
        "INSERT INTO \
         entitlements(id,target_type,target_id,source,subject_id,plan,status,quantity,expires_at,grace_until,metadata)
         VALUES($1,$2,$3,$4,$1,$5,$6,$7,$8,$9,$10)",
      )
      .bind(&id)
      .bind(target_type)
      .bind(&target)
      .bind(source_type)
      .bind(projected_plan)
      .bind(status)
      .bind((plan == Plan::Team).then_some(2))
      .bind(expires)
      .bind(grace)
      .bind(&metadata)
      .execute(&pool)
      .await
      .unwrap();

      apply_payment_snapshot(&mut connection, next(), Deployment::Cloud)
        .await
        .unwrap();
      let read_legacy = || {
        sqlx::query_as::<_, (String, Value, chrono::DateTime<Utc>)>(
          "SELECT status,metadata,updated_at FROM entitlements WHERE id=$1",
        )
        .bind(&id)
        .fetch_one(&pool)
      };
      let stored = read_legacy().await.unwrap();
      assert_eq!(stored.0, if retire { "expired" } else { status }, "{name}");
      assert_eq!(stored.1["fixture"], name);
      for (key, value) in metadata.as_object().unwrap() {
        assert_eq!(&stored.1[key], value);
      }
      if retire {
        assert_eq!(stored.1["supersededBy"], new_id);
        assert_eq!(stored.1["supersededFrom"], status);
        assert!(stored.1["supersededAt"].is_string());
      } else {
        assert!(stored.1.get("supersededBy").is_none());
      }
      apply_payment_snapshot(&mut connection, next(), Deployment::Cloud)
        .await
        .unwrap();
      assert_eq!(read_legacy().await.unwrap(), stored);
    }
    let billing = list_subscriptions(&pool, Deployment::Cloud, target_type, &target)
      .await
      .unwrap()
      .into_value()
      .unwrap();
    assert_eq!(billing["subscriptions"].as_array().unwrap().len(), 1);
    assert_eq!(billing["manageable"], json!([]));
    if plan == Plan::Team {
      assert_eq!(billing["subscriptions"][0]["quantity"], 2);
    }

    let id = format!("legacy-test-{marker}-restricted");
    sqlx::query(
      "INSERT INTO entitlements(id,target_type,target_id,source,subject_id,plan,status,metadata)
       VALUES($1,$2,$3,'cloud_subscription',$1,$4,'active',jsonb_build_object('providerSubscriptionId',$5::text))",
    )
    .bind(&id)
    .bind(target_type)
    .bind(&target)
    .bind(projected_plan)
    .bind(&subscription_id)
    .execute(&pool)
    .await
    .unwrap();
    let at = if projected_plan == "lifetime_pro" {
      now - Duration::days(30)
    } else {
      now
    };
    let mut refunded = next();
    refunded.financial_facts.push(FinancialSnapshot {
      observed_at: now,
      fact: FinancialFact {
        invoice: None,
        kind: FinancialKind::Refund,
        status: FinancialStatus::Succeeded,
      },
      external_id: "re-test".into(),
      source_id: Some(source.clone()),
      external_invoice_id: None,
      external_payment_id: None,
      amount: Some(1),
      currency: Some("USD".into()),
      occurred_at: Some(at),
      metadata: json!({}),
    });
    apply_payment_snapshot(&mut connection, refunded, Deployment::Cloud)
      .await
      .unwrap();
    let states: (String, String) = sqlx::query_as(
      "SELECT (SELECT status FROM entitlements WHERE id=$1),(SELECT status FROM entitlements WHERE id=$2)",
    )
    .bind(&id)
    .bind(&new_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(states, ("active".into(), "revoked".into()));
    connection.release().await.unwrap();
    sqlx::query("DELETE FROM entitlements WHERE id LIKE $1")
      .bind(format!("legacy-test-{marker}-%"))
      .execute(&pool)
      .await
      .unwrap();
    if plan == Plan::Team {
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(&target)
        .execute(&pool)
        .await
        .unwrap();
    }
    cleanup(&pool, &namespace, &marker).await;
  }
}
