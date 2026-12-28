use chrono::TimeDelta;
use sqlx::Row;

use super::{
  PaymentApplyResult, PaymentConnection, PaymentRuntime, PaymentScope, PaymentSnapshot, reconcile::ReconcileCursor,
};
use crate::runtime::{RuntimeError, RuntimeResult};

const CURSOR_PURPOSE: &str = "payment_reconcile_cursor:financial";

const ROUND_COOLDOWN: TimeDelta = TimeDelta::minutes(5);

struct FinancialCandidate {
  namespace: String,
  object_kind: String,
  external_id: String,
  source_id: Option<String>,
  cursor: ReconcileCursor,
  next_cursor: ReconcileCursor,
}

pub(super) async fn reconcile_one_financial(runtime: &PaymentRuntime) -> RuntimeResult<Option<PaymentApplyResult>> {
  let Some(client) = runtime.stripe.as_ref() else {
    return Ok(None);
  };
  let namespace = client
    .namespace()
    .canonical_key()
    .map_err(|_| RuntimeError::invalid_state("invalid Stripe provider namespace"))?;
  let Some(mut candidate) = financial_candidate(runtime, &namespace).await? else {
    return Ok(None);
  };
  let result = reconcile_financial(runtime, &candidate).await;
  candidate.next_cursor.last_error = result.as_ref().err().map(ToString::to_string);
  candidate
    .cursor
    .advance_if_unchanged(
      &runtime.pool,
      CURSOR_PURPOSE,
      &candidate.namespace,
      &candidate.next_cursor,
    )
    .await?;
  result.map(Some)
}

async fn reconcile_financial(
  runtime: &PaymentRuntime,
  candidate: &FinancialCandidate,
) -> RuntimeResult<PaymentApplyResult> {
  let namespace = &candidate.namespace;
  let mut resources = vec![PaymentScope::financial(
    namespace,
    &candidate.object_kind,
    &candidate.external_id,
  )?];
  if let Some(source_id) = candidate.source_id.as_deref() {
    resources.push(PaymentScope::source(namespace, source_id)?);
  }
  let connection = PaymentConnection::try_acquire(&runtime.pool, resources)
    .await?
    .ok_or_else(|| RuntimeError::invalid_state("payment_busy"))?;
  connection
    .with_release(async |connection| {
      let snapshot = recover_financial(runtime, candidate).await?;
      runtime.apply_in_connection(connection, snapshot).await
    })
    .await
}

async fn recover_financial(runtime: &PaymentRuntime, candidate: &FinancialCandidate) -> RuntimeResult<PaymentSnapshot> {
  let client = runtime
    .stripe
    .as_ref()
    .ok_or_else(|| RuntimeError::invalid_state("Stripe payment provider is not configured"))?;
  let observed_at = chrono::Utc::now();
  let snapshot = match candidate.object_kind.as_str() {
    "invoice" => {
      let invoice = client
        .invoice(&candidate.external_id)
        .await
        .map_err(provider_runtime_error)?;
      super::stripe_invoice_snapshot(&runtime.pool, client, invoice, Vec::new(), observed_at).await?
    }
    "refund" => {
      let refund = client
        .refund(&candidate.external_id)
        .await
        .map_err(provider_runtime_error)?;
      let charge_id = refund
        .charge
        .as_ref()
        .map(|charge| charge.id())
        .ok_or_else(|| RuntimeError::invalid_state("Stripe refund has no charge"))?;
      let charge = client.charge(charge_id).await.map_err(provider_runtime_error)?;
      let invoice_id = charge
        .invoice
        .as_ref()
        .map(|invoice| invoice.id())
        .ok_or_else(|| RuntimeError::invalid_state("Stripe refund charge has no invoice"))?;
      let invoice = client.invoice(invoice_id).await.map_err(provider_runtime_error)?;
      let mut snapshot =
        super::stripe_invoice_snapshot(&runtime.pool, client, invoice, Vec::new(), observed_at).await?;
      super::push_stripe_refund(&mut snapshot, refund, observed_at)?;
      snapshot
    }
    "dispute" => {
      let dispute = client
        .dispute(&candidate.external_id)
        .await
        .map_err(provider_runtime_error)?;
      let charge = client
        .charge(dispute.charge.id())
        .await
        .map_err(provider_runtime_error)?;
      let invoice_id = charge
        .invoice
        .as_ref()
        .map(|invoice| invoice.id())
        .ok_or_else(|| RuntimeError::invalid_state("Stripe dispute charge has no invoice"))?;
      let invoice = client.invoice(invoice_id).await.map_err(provider_runtime_error)?;
      let mut snapshot =
        super::stripe_invoice_snapshot(&runtime.pool, client, invoice, Vec::new(), observed_at).await?;
      super::push_stripe_dispute(&mut snapshot, dispute, observed_at)?;
      snapshot
    }
    _ => return Err(RuntimeError::invalid_state("unknown stored payment financial object")),
  };
  Ok(snapshot)
}

async fn financial_candidate(runtime: &PaymentRuntime, namespace: &str) -> RuntimeResult<Option<FinancialCandidate>> {
  let token_hash = super::super::token_hash(namespace);
  let Some((mut tx, cursor, now)) =
    ReconcileCursor::lock_ready(&runtime.pool, CURSOR_PURPOSE, namespace, &token_hash).await?
  else {
    return Ok(None);
  };
  let key = cursor.after.as_deref().unwrap_or_default();
  let comparison = if cursor.after.is_none() {
    ">"
  } else if cursor.overlap_pending {
    "="
  } else {
    ">"
  };
  let query = format!(
    r#"SELECT object_kind,external_id,source_identity FROM payment_financial_facts
       WHERE provider_namespace=$1
         AND ((object_kind='invoice' AND status='open') OR (object_kind='refund' AND status='pending') OR (object_kind='dispute' AND status='open'))
         AND (object_kind || ':' || external_id) {comparison} $2
       ORDER BY object_kind,external_id LIMIT 1"#,
  );
  let mut row = sqlx::query(&query)
    .bind(namespace)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("load payment financial candidate", error))?;
  let mut overlap_pass = cursor.overlap_pending;
  if row.is_none() && cursor.overlap_pending {
    row = sqlx::query(
      r#"SELECT object_kind,external_id,source_identity FROM payment_financial_facts
         WHERE provider_namespace=$1
           AND ((object_kind='invoice' AND status='open') OR (object_kind='refund' AND status='pending') OR (object_kind='dispute' AND status='open'))
           AND (object_kind || ':' || external_id) > $2
         ORDER BY object_kind,external_id LIMIT 1"#,
    )
      .bind(namespace)
      .bind(key)
      .fetch_optional(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("advance payment financial candidate overlap", error))?;
    overlap_pass = false;
  }
  let Some(row) = row else {
    cursor
      .wrap(tx, CURSOR_PURPOSE, &token_hash, now + ROUND_COOLDOWN)
      .await?;
    return Ok(None);
  };
  let object_kind: String = row.get("object_kind");
  let external_id: String = row.get("external_id");
  let next_cursor = cursor.next(format!("{object_kind}:{external_id}"), !overlap_pass);
  ReconcileCursor::commit(tx).await?;
  Ok(Some(FinancialCandidate {
    namespace: namespace.to_string(),
    object_kind,
    external_id,
    source_id: row.get("source_identity"),
    cursor,
    next_cursor,
  }))
}

fn provider_runtime_error(error: super::PaymentProviderError) -> RuntimeError {
  RuntimeError::invalid_state(error.code)
}
