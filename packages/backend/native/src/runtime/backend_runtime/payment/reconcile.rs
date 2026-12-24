use affine_core::{access_control::Plan, payment::Provider};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;

use super::{
  PaymentApplyResult, PaymentConnection, PaymentRuntime, PaymentScope, PaymentSnapshot, SnapshotCoverage,
  parse_stored_plan,
};
use crate::runtime::{RuntimeError, RuntimeResult};

const CURSOR_PURPOSE: &str = "payment_reconcile_cursor:source";
const ROUND_COOLDOWN: TimeDelta = TimeDelta::minutes(30);
const SOURCE_AT: &str = r#"SELECT provider::text AS provider,source_identity,external_customer_id,target_type,target_id,plan
  FROM provider_subscriptions WHERE provider_namespace=$1 AND source_identity=$2
  ORDER BY source_identity LIMIT 1"#;
const SOURCE_AFTER: &str = r#"SELECT provider::text AS provider,source_identity,external_customer_id,target_type,target_id,plan
  FROM provider_subscriptions WHERE provider_namespace=$1 AND source_identity>$2
  ORDER BY source_identity LIMIT 1"#;
const FIRST_SOURCE: &str = r#"SELECT provider::text AS provider,source_identity,external_customer_id,target_type,target_id,plan
  FROM provider_subscriptions WHERE provider_namespace=$1 AND source_identity IS NOT NULL
  ORDER BY source_identity LIMIT 1"#;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReconcileCursor {
  pub(super) after: Option<String>,
  pub(super) overlap_pending: bool,
  pub(super) generation: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub(super) last_error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub(super) resume_at: Option<DateTime<Utc>>,
}

impl ReconcileCursor {
  pub(super) async fn lock_ready<'a>(
    pool: &'a sqlx::PgPool,
    purpose: &str,
    namespace: &str,
    token_hash: &str,
  ) -> RuntimeResult<Option<(sqlx::Transaction<'a, sqlx::Postgres>, Self, DateTime<Utc>)>> {
    sqlx::query(
      "INSERT INTO runtime_states(purpose,token_hash,lookup_key,payload,expires_at)
       VALUES($1,$2,$3,$4,clock_timestamp()+INTERVAL '10 years') ON CONFLICT DO NOTHING",
    )
    .bind(purpose)
    .bind(token_hash)
    .bind(namespace)
    .bind(json!(Self::default()))
    .execute(pool)
    .await
    .map_err(|error| RuntimeError::database("initialize payment reconcile cursor", error))?;
    let mut tx = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin payment reconcile cursor", error))?;
    let (payload, now): (serde_json::Value, DateTime<Utc>) = sqlx::query_as(
      "SELECT payload, clock_timestamp() FROM runtime_states WHERE purpose=$1 AND token_hash=$2 FOR UPDATE",
    )
    .bind(purpose)
    .bind(token_hash)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("lock payment reconcile cursor", error))?;
    let cursor: Self =
      serde_json::from_value(payload).map_err(|error| RuntimeError::json("decode payment reconcile cursor", error))?;
    if cursor.resume_at.is_some_and(|resume_at| resume_at > now) {
      Self::commit(tx).await?;
      return Ok(None);
    }
    Ok(Some((tx, cursor, now)))
  }

  pub(super) async fn wrap(
    self,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    purpose: &str,
    token_hash: &str,
    resume_at: DateTime<Utc>,
  ) -> RuntimeResult<()> {
    let wrapped = Self {
      generation: self.generation + 1,
      last_error: self.last_error,
      resume_at: Some(resume_at),
      ..Self::default()
    };
    wrapped.write(&mut tx, purpose, token_hash).await?;
    Self::commit(tx).await
  }

  pub(super) fn next(&self, after: String, overlap_pending: bool) -> Self {
    Self {
      after: Some(after),
      overlap_pending,
      generation: self.generation,
      ..Self::default()
    }
  }

  pub(super) async fn advance_if_unchanged(
    &self,
    pool: &sqlx::PgPool,
    purpose: &str,
    namespace: &str,
    next: &Self,
  ) -> RuntimeResult<()> {
    let token_hash = super::super::token_hash(namespace);
    let mut tx = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin payment reconcile cursor advance", error))?;
    let current: serde_json::Value =
      sqlx::query_scalar("SELECT payload FROM runtime_states WHERE purpose=$1 AND token_hash=$2 FOR UPDATE")
        .bind(purpose)
        .bind(&token_hash)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("lock payment reconcile cursor advance", error))?;
    if current == json!(self) {
      next.write(&mut tx, purpose, &token_hash).await?;
    }
    Self::commit(tx).await
  }

  async fn write(&self, connection: &mut sqlx::PgConnection, purpose: &str, token_hash: &str) -> RuntimeResult<()> {
    sqlx::query(
      "UPDATE runtime_states SET payload=$3,updated_at=clock_timestamp(),expires_at=clock_timestamp()+INTERVAL '10        years' WHERE purpose=$1 AND token_hash=$2",
    )
    .bind(purpose).bind(token_hash).bind(json!(self)).execute(connection).await
    .map_err(|error| RuntimeError::database("write payment reconcile cursor", error))?;
    Ok(())
  }

  pub(super) async fn commit(tx: sqlx::Transaction<'_, sqlx::Postgres>) -> RuntimeResult<()> {
    tx.commit()
      .await
      .map_err(|error| RuntimeError::database("commit payment reconcile cursor", error))
  }
}

struct SourceCandidate {
  provider: Provider,
  namespace: String,
  source_id: String,
  customer_id: Option<String>,
  target_type: String,
  target_id: String,
  plan: Plan,
  cursor: ReconcileCursor,
  next_cursor: ReconcileCursor,
}

pub(super) async fn reconcile_one_source(runtime: &PaymentRuntime) -> RuntimeResult<Option<PaymentApplyResult>> {
  let namespaces = [
    runtime.stripe.as_ref().map(|client| client.namespace()),
    runtime.revenuecat.as_ref().map(|client| client.namespace()),
  ];
  let mut changes: Option<PaymentApplyResult> = None;
  for namespace in namespaces.into_iter().flatten() {
    let namespace = namespace
      .canonical_key()
      .map_err(|_| RuntimeError::invalid_state("invalid payment provider namespace"))?;
    let Some(mut candidate) = source_candidate(runtime, &namespace).await? else {
      continue;
    };
    match reconcile_source(runtime, &candidate).await {
      Ok(Some(result)) => changes.get_or_insert_default().extend(result),
      Ok(None) => {}
      Err(error) => candidate.next_cursor.last_error = Some(error.to_string()),
    }
    candidate
      .cursor
      .advance_if_unchanged(
        &runtime.pool,
        CURSOR_PURPOSE,
        &candidate.namespace,
        &candidate.next_cursor,
      )
      .await?;
  }
  Ok(changes)
}

async fn source_candidate(runtime: &PaymentRuntime, namespace: &str) -> RuntimeResult<Option<SourceCandidate>> {
  let token_hash = super::super::token_hash(namespace);
  let Some((mut tx, cursor, now)) =
    ReconcileCursor::lock_ready(&runtime.pool, CURSOR_PURPOSE, namespace, &token_hash).await?
  else {
    return Ok(None);
  };
  let (row, overlap_pass) = if let Some(after) = cursor.after.as_deref() {
    if cursor.overlap_pending {
      let overlap = sqlx::query(SOURCE_AT)
        .bind(namespace)
        .bind(after)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("load payment reconcile source overlap", error))?;
      if overlap.is_some() {
        (overlap, true)
      } else {
        (
          sqlx::query(SOURCE_AFTER)
            .bind(namespace)
            .bind(after)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|error| RuntimeError::database("advance payment reconcile source overlap", error))?,
          false,
        )
      }
    } else {
      (
        sqlx::query(SOURCE_AFTER)
          .bind(namespace)
          .bind(after)
          .fetch_optional(&mut *tx)
          .await
          .map_err(|error| RuntimeError::database("load payment reconcile source", error))?,
        false,
      )
    }
  } else {
    (
      sqlx::query(FIRST_SOURCE)
        .bind(namespace)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("load first payment reconcile source", error))?,
      false,
    )
  };
  let Some(row) = row else {
    cursor
      .wrap(tx, CURSOR_PURPOSE, &token_hash, now + ROUND_COOLDOWN)
      .await?;
    return Ok(None);
  };
  let source_id: String = row.get("source_identity");
  let next_cursor = cursor.next(source_id.clone(), !overlap_pass);
  let provider = Provider::parse(row.get::<String, _>("provider").as_str())
    .ok_or_else(|| RuntimeError::invalid_state("unknown stored payment provider"))?;
  let plan = parse_stored_plan(row.get::<String, _>("plan").as_str())
    .ok_or_else(|| RuntimeError::invalid_state("unknown stored payment plan"))?;
  let candidate = SourceCandidate {
    provider,
    namespace: namespace.to_string(),
    source_id,
    customer_id: row.get("external_customer_id"),
    target_type: row.get("target_type"),
    target_id: row.get("target_id"),
    plan,
    cursor,
    next_cursor,
  };
  ReconcileCursor::commit(tx).await?;
  Ok(Some(candidate))
}

async fn reconcile_source(
  runtime: &PaymentRuntime,
  candidate: &SourceCandidate,
) -> RuntimeResult<Option<PaymentApplyResult>> {
  let mut resources = vec![PaymentScope::source(&candidate.namespace, &candidate.source_id)?];
  resources.push(PaymentScope::subscription_target(
    &candidate.namespace,
    &candidate.target_type,
    &candidate.target_id,
    candidate.plan,
  )?);
  if let Some(customer_id) = candidate.customer_id.as_deref() {
    resources.push(PaymentScope::customer(&candidate.namespace, customer_id)?);
  }
  let connection = PaymentConnection::try_acquire(&runtime.pool, resources)
    .await?
    .ok_or_else(|| RuntimeError::invalid_state("payment_busy"))?;
  connection
    .with_release(async |connection| {
      let snapshot = match candidate.provider {
        Provider::Stripe => reconcile_stripe(runtime, candidate).await?,
        Provider::RevenueCat => reconcile_revenuecat(runtime, candidate).await?,
      };
      runtime.apply_in_connection(connection, snapshot).await.map(Some)
    })
    .await
}

async fn reconcile_stripe(runtime: &PaymentRuntime, candidate: &SourceCandidate) -> RuntimeResult<PaymentSnapshot> {
  let client = runtime
    .stripe
    .as_ref()
    .ok_or_else(|| RuntimeError::invalid_state("Stripe payment provider is not configured"))?;
  let snapshot = if let Some(invoice_id) = candidate.source_id.strip_prefix("stripe_invoice:") {
    let invoice = client
      .invoice(invoice_id)
      .await
      .map_err(|error| RuntimeError::invalid_state(error.code))?;
    super::stripe_invoice_snapshot(&runtime.pool, client, invoice, Vec::new(), chrono::Utc::now()).await?
  } else if let Some(customer_id) = candidate.customer_id.as_deref() {
    let subscriptions = client
      .customer_subscriptions(customer_id)
      .await
      .map_err(|error| RuntimeError::invalid_state(error.code))?;
    super::snapshot::stripe_customer_snapshot(&runtime.pool, client, customer_id, subscriptions, None).await?
  } else {
    let subscription = client
      .subscription(&candidate.source_id)
      .await
      .map_err(|error| RuntimeError::invalid_state(error.code))?;
    super::snapshot::stripe_subscription_snapshot(&runtime.pool, client, subscription, Vec::new(), None).await?
  };
  Ok(snapshot)
}

async fn reconcile_revenuecat(runtime: &PaymentRuntime, candidate: &SourceCandidate) -> RuntimeResult<PaymentSnapshot> {
  let client = runtime
    .revenuecat
    .as_ref()
    .ok_or_else(|| RuntimeError::invalid_state("RevenueCat payment provider is not configured"))?;
  let config = runtime
    .revenuecat_config
    .as_ref()
    .ok_or_else(|| RuntimeError::invalid_state("RevenueCat payment provider is not configured"))?;
  let customer_id = candidate
    .customer_id
    .as_deref()
    .ok_or_else(|| RuntimeError::invalid_state("RevenueCat source has no customer identity"))?;
  let subscriptions = client
    .customer_subscriptions(customer_id)
    .await
    .map_err(|error| RuntimeError::invalid_state(error.code))?;
  let verified =
    super::worker::verified_missing_revenuecat_sources(runtime, client, customer_id, &subscriptions).await?;
  let snapshot = super::snapshot::revenuecat_customer_snapshot(
    &runtime.pool,
    client,
    config,
    customer_id,
    subscriptions,
    SnapshotCoverage::Complete {
      verified_missing_revenuecat_sources: verified,
    },
    Vec::new(),
  )
  .await?;
  Ok(snapshot)
}
