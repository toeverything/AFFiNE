use affine_core::payment::{SubscriptionMutation, SubscriptionRecurring, validate_subscription_mutation};
use serde_json::Value;

use super::{
  schedule::{quantity_fields, validate_subscription},
  *,
};
use crate::{
  license::SeatQuantityDirection,
  runtime::backend_runtime::payment::{
    PaymentProviderError, StripeClient,
    stripe_client::{STRIPE_API_VERSION, StripeExpandedId},
  },
};

pub(super) enum QuantityChange {
  Exact(u32, Option<SeatQuantityDirection>),
  OccupiedPlus(u32),
}

pub(in crate::runtime::backend_runtime) async fn elastic_cloud_subscription(
  connection: &mut sqlx::PgConnection,
  workspace_id: &str,
  now: chrono::DateTime<chrono::Utc>,
) -> RuntimeResult<Option<String>> {
  sqlx::query_scalar(
    "SELECT s.external_subscription_id
     FROM (SELECT source, metadata FROM entitlements
       WHERE target_type='workspace' AND target_id=$1 AND plan='team' AND status='active'
         AND source IN ('cloud_subscription','admin_grant')
         AND (starts_at IS NULL OR starts_at<=$2) AND (expires_at IS NULL OR expires_at>$2)
         AND (quantity IS NULL OR quantity BETWEEN 1 AND 100000)
       ORDER BY updated_at DESC LIMIT 1) e
     JOIN provider_subscriptions s ON s.id=e.metadata->>'providerSubscriptionId'
       AND s.provider_namespace=e.metadata->>'providerNamespace'
     WHERE e.source='cloud_subscription' AND e.metadata->>'selected'='true'
       AND e.metadata->>'financialRestriction'='none'
       AND s.provider='stripe' AND s.target_type='workspace' AND s.target_id=$1 AND s.plan='team'
       AND s.status IN ('active','trialing') AND s.will_renew AND s.canceled_at IS NULL
       AND (s.period_end IS NULL OR s.period_end>$2)",
  )
  .bind(workspace_id)
  .bind(now)
  .fetch_optional(connection)
  .await
  .map_err(|error| RuntimeError::database("load renewable Team subscription", error))
}

impl PaymentRuntime {
  pub(in crate::runtime::backend_runtime::payment) async fn sync_cloud_workspace_seats(
    &self,
    changes: &mut super::super::PaymentApplyResult,
    workspace_id: &str,
    extra_seats: u32,
  ) -> RuntimeResult<bool> {
    let target = SubscriptionTarget {
      target_type: "workspace".into(),
      target_id: workspace_id.into(),
      plan: "team".into(),
    };
    let result = self
      .update_quantity(
        changes,
        None,
        &target,
        QuantityChange::OccupiedPlus(extra_seats),
        &uuid::Uuid::new_v4().to_string(),
      )
      .await;
    match result {
      Ok(result) if result["status"] == "payment_pending" => Err(RuntimeError::invalid_state("seat_payment_pending")),
      Ok(result) => Ok(!result.is_null()),
      Err(RuntimeError::InvalidState(message))
        if matches!(
          message.as_str(),
          "subscription_not_found" | "subscription_is_not_renewable"
        ) =>
      {
        Ok(false)
      }
      Err(error) => Err(error),
    }
  }

  pub(super) async fn update_quantity(
    &self,
    changes: &mut super::super::PaymentApplyResult,
    validate_key: Option<&str>,
    target: &SubscriptionTarget,
    change: QuantityChange,
    intent_id: &str,
  ) -> RuntimeResult<Value> {
    let (target_type, target_id) = (target.target_type.as_str(), target.target_id.as_str());
    validate_target(target_type, target_id)?;
    validate_intent(intent_id)?;
    if matches!(change, QuantityChange::Exact(..)) && target_type != "instance" {
      return Err(RuntimeError::invalid_input("exact seat quantity requires a license"));
    }
    let plan = parse_plan(&target.plan)?;
    let billing_target = billing_target(target_type)?;
    let stripe = self.stripe()?;
    let namespace = stripe.namespace().clone();
    let namespace_key = canonical_namespace(&namespace)?;
    self
      .with_locked_stripe_subscription(
        &namespace_key,
        target_type,
        target_id,
        plan,
        async |connection, locked| {
          let quantity = match change {
            QuantityChange::Exact(quantity, _) => quantity,
            QuantityChange::OccupiedPlus(extra) => {
              if elastic_cloud_subscription(connection.connection(), target_id, chrono::Utc::now())
                .await?
                .as_deref()
                != Some(&locked.subscription_id)
              {
                return Ok(Value::Null);
              }
              let occupied =
                super::super::super::strict_quota::occupied_seats(connection.connection(), target_id).await?;
              let goal = (occupied + i64::from(extra)).max(1);
              u32::try_from(goal).map_err(|_| RuntimeError::invalid_input("invalid seat quantity"))?
            }
          };
          if target_type == "instance" {
            assert_license_access(connection.connection(), target_id, validate_key).await?;
            let mut tx = connection.begin().await?;
            license::active_license_subscription(&mut tx, target_id, &namespace_key).await?;
            tx.commit()
              .await
              .map_err(|error| RuntimeError::database("check license seat eligibility", error))?;
          }
          let recurring = locked
            .recurring
            .as_deref()
            .and_then(SubscriptionRecurring::parse)
            .ok_or_else(|| RuntimeError::invalid_state("payment subscription recurring is invalid"))?;
          validate_subscription_mutation(
            plan,
            billing_target,
            recurring,
            locked.canceled_at.is_some(),
            SubscriptionMutation::ChangeQuantity(quantity),
          )
          .map_err(subscription_mutation_error)?;
          let remote = stripe
            .subscription(&locked.subscription_id)
            .await
            .map_err(provider_runtime_error)?;
          if remote.cancel_at_period_end
            || remote.canceled_at.is_some()
            || !matches!(remote.status.as_str(), "active" | "trialing")
          {
            return Err(RuntimeError::invalid_state("subscription_is_not_renewable"));
          }
          if remote.pending_update.is_some() {
            return Ok(json!({ "status": "payment_pending" }));
          }
          let [item] = remote.items.data.as_slice() else {
            return Err(RuntimeError::invalid_state(
              "payment subscription items are not canonical",
            ));
          };
          let current = item
            .quantity
            .and_then(|value| i64::try_from(value).ok())
            .ok_or_else(|| RuntimeError::invalid_state("payment subscription quantity is missing"))?;
          let goal = i64::from(quantity);
          let update = match change {
            QuantityChange::Exact(_, None) => current != goal,
            QuantityChange::Exact(_, Some(direction)) => direction.changes_quantity(current, goal),
            QuantityChange::OccupiedPlus(extra) => {
              SeatQuantityDirection::for_seat_change(extra).changes_quantity(current, goal)
            }
          };
          if !update {
            let snapshot = stripe_subscription_snapshot(&self.pool, stripe, remote, Vec::new(), None).await?;
            changes.extend(self.apply_in_connection(connection, snapshot).await?);
            return Ok(json!({ "status": "unchanged", "quantity": current }));
          }
          let intent = stripe_operation(
            namespace,
            "update_quantity",
            intent_id,
            locked.resources,
            Some((target_type, target_id)),
            &format!("v1/subscriptions/{}", encode_segment(&remote.id)),
            vec![
              text_field("items[0][id]", &item.id),
              text_field("items[0][quantity]", quantity.to_string()),
              text_field("payment_behavior", "pending_if_incomplete"),
              text_field(
                "proration_behavior",
                if recurring == SubscriptionRecurring::Yearly {
                  "always_invoice"
                } else {
                  "none"
                },
              ),
            ],
          );
          match self.execute_locked_stripe_operation(connection, intent, None).await? {
            OperationExecution::Completed(result) => Ok(result),
            OperationExecution::Sent { operation_id, response } => {
              let subscription: StripeSubscription = serde_json::from_value(response)
                .map_err(|error| RuntimeError::json("invalid Stripe subscription response", error))?;
              let (result, snapshot) = self
                .quantity_snapshot(connection, &operation_id, subscription, plan, changes)
                .await?;
              changes.extend(self.apply_in_connection(connection, snapshot).await?);
              Ok(result)
            }
          }
        },
      )
      .await
  }

  pub(super) async fn quantity_snapshot(
    &self,
    connection: &mut PaymentConnection,
    operation_id: &str,
    subscription: StripeSubscription,
    plan: Plan,
    changes: &mut super::super::PaymentApplyResult,
  ) -> RuntimeResult<(Value, PaymentSnapshot)> {
    let stripe = self.stripe()?;
    if subscription.pending_update.is_some() {
      let result = json!({ "status": "payment_pending" });
      let snapshot = empty_snapshot(
        stripe.namespace().clone(),
        Some(subscription.customer.id().into()),
        operation_id.into(),
        result.clone(),
      );
      return Ok((result, snapshot));
    }
    let result = subscription_result(&subscription, plan);
    if subscription.schedule.is_some() {
      let snapshot = stripe_subscription_snapshot(&self.pool, stripe, subscription.clone(), Vec::new(), None).await?;
      changes.extend(self.apply_in_connection(connection, snapshot).await?);
      if let Err(error) =
        sync_schedule_quantity(stripe, &subscription, &format!("payment:{operation_id}:schedule")).await
      {
        record_operation_error(connection, operation_id, error.code, error.retryable, false).await?;
        return Err(provider_runtime_error(error));
      }
      let completion = empty_snapshot(
        stripe.namespace().clone(),
        Some(subscription.customer.id().into()),
        operation_id.into(),
        result.clone(),
      );
      return Ok((result, completion));
    }
    let snapshot = stripe_subscription_snapshot(
      &self.pool,
      stripe,
      subscription,
      Vec::new(),
      Some(OperationCompletion {
        operation_id: operation_id.into(),
        result: result.clone(),
      }),
    )
    .await?;
    Ok((result, snapshot))
  }
}

pub(in crate::runtime::backend_runtime::payment) async fn sync_schedule_quantity(
  stripe: &StripeClient,
  subscription: &StripeSubscription,
  idempotency_key: &str,
) -> std::result::Result<(), PaymentProviderError> {
  let Some(schedule_id) = subscription.schedule.as_ref().map(StripeExpandedId::id) else {
    return Ok(());
  };
  let invalid_schedule = || PaymentProviderError {
    code: "invalid_stripe_subscription_schedule",
    status: None,
    request_id: None,
    retryable: false,
    uncertain: false,
  };
  let schedule = stripe.subscription_schedule(schedule_id).await?;
  validate_subscription(&schedule, &subscription.id).map_err(|_| invalid_schedule())?;
  let quantity = subscription
    .items
    .data
    .first()
    .and_then(|item| item.quantity)
    .ok_or_else(invalid_schedule)?;
  let fields = quantity_fields(&schedule, quantity).map_err(|_| invalid_schedule())?;
  if !fields.is_empty() {
    stripe
      .post_frozen::<Value>(
        &format!("v1/subscription_schedules/{}", encode_segment(schedule_id)),
        STRIPE_API_VERSION,
        &fields,
        idempotency_key,
      )
      .await?;
  }
  Ok(())
}
