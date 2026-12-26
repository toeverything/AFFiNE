use super::{
  ActiveLicenseSubscription, DateTime, PaymentConnection, PaymentRuntime, PaymentScope, Row, RuntimeError,
  RuntimeResult, Utc, Value, active_license_subscription, canonical_namespace, json, license_connection,
  validate_identity, validate_uuid,
};

// Retire this protocol only after support for v0.27.4 clients ends. A workspace
// binding belongs to the signed protocol and cannot be changed by legacy calls.
impl PaymentRuntime {
  pub(in crate::runtime::backend_runtime::payment::command) async fn activate_legacy_license(
    &self,
    license_key: &str,
  ) -> RuntimeResult<Value> {
    validate_identity(license_key, "license")?;
    let namespace = canonical_namespace(self.stripe()?.namespace())?;
    let connection = license_connection(self, license_key, &namespace).await?;
    connection
      .with_release(async |connection| {
        let mut tx = connection.begin().await?;
        let subscription = active_license_subscription(&mut tx, license_key, &namespace).await?;
        let validate_key = uuid::Uuid::new_v4().to_string();
        let updated = sqlx::query(
          "UPDATE licenses SET installed_at=clock_timestamp(),validate_key=$2 WHERE key=$1 AND workspace_id IS NULL \
           AND installed_at IS NULL AND validate_key IS NULL",
        )
        .bind(license_key)
        .bind(&validate_key)
        .execute(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("activate legacy license", error))?;
        if updated.rows_affected() != 1 {
          return Err(RuntimeError::invalid_state("invalid_license"));
        }
        let response = legacy_response(subscription, validate_key)?;
        tx.commit()
          .await
          .map_err(|error| RuntimeError::database("commit legacy activation", error))?;
        Ok(response)
      })
      .await
  }

  pub(in crate::runtime::backend_runtime::payment::command) async fn check_legacy_license_health(
    &self,
    license_key: &str,
    validate_key: &str,
  ) -> RuntimeResult<Value> {
    validate_identity(license_key, "license").map_err(|_| RuntimeError::invalid_state("license_not_found"))?;
    let namespace = canonical_namespace(self.stripe()?.namespace())?;
    let connection = license_connection(self, license_key, &namespace).await?;
    connection
      .with_release(async |connection| {
        let mut tx = connection.begin().await?;
        let license = sqlx::query("SELECT workspace_id,installed_at,validate_key FROM licenses WHERE key=$1 FOR SHARE")
          .bind(license_key)
          .fetch_optional(&mut *tx)
          .await
          .map_err(|error| RuntimeError::database("read legacy license binding", error))?
          .ok_or_else(|| RuntimeError::invalid_state("license_not_found"))?;
        if license.get::<Option<String>, _>("workspace_id").is_some() {
          return Err(RuntimeError::invalid_state("license_protocol_upgraded"));
        }
        let subscription = active_license_subscription(&mut tx, license_key, &namespace).await?;
        if validate_uuid(validate_key, "license validate key").is_err()
          || license.get::<Option<DateTime<Utc>>, _>("installed_at").is_none()
          || license.get::<Option<String>, _>("validate_key").as_deref() != Some(validate_key)
        {
          return Err(RuntimeError::invalid_state("invalid_validate_key"));
        }
        let response = legacy_response(subscription, validate_key.to_string())?;
        tx.commit()
          .await
          .map_err(|error| RuntimeError::database("commit legacy health check", error))?;
        Ok(response)
      })
      .await
  }

  pub(in crate::runtime::backend_runtime::payment::command) async fn deactivate_legacy_license(
    &self,
    license_key: &str,
  ) -> RuntimeResult<Value> {
    validate_identity(license_key, "license")?;
    let namespace = canonical_namespace(self.stripe()?.namespace())?;
    let connection = PaymentConnection::try_acquire(
      &self.pool,
      vec![PaymentScope::billing_target(&namespace, "instance", license_key)?],
    )
    .await?
    .ok_or_else(|| RuntimeError::invalid_state("payment_busy"))?;
    connection
      .with_release(async |connection| {
        let mut tx = connection.begin().await?;
        let updated =
          sqlx::query("UPDATE licenses SET installed_at=NULL,validate_key=NULL WHERE key=$1 AND workspace_id IS NULL")
            .bind(license_key)
            .execute(&mut *tx)
            .await
            .map_err(|error| RuntimeError::database("deactivate legacy license", error))?;
        if updated.rows_affected() != 1 {
          let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM licenses WHERE key=$1)")
            .bind(license_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| RuntimeError::database("read legacy license for deactivation", error))?;
          return Err(RuntimeError::invalid_state(if exists {
            "license_protocol_upgraded"
          } else {
            "license_not_found"
          }));
        }
        tx.commit()
          .await
          .map_err(|error| RuntimeError::database("commit legacy deactivation", error))?;
        Ok(json!({ "success": true }))
      })
      .await
  }
}

fn legacy_response(subscription: ActiveLicenseSubscription, validate_key: String) -> RuntimeResult<Value> {
  let end = subscription
    .period_end
    .ok_or_else(|| RuntimeError::invalid_state("license_expiration_missing"))?;
  Ok(json!({
    "validateKey": validate_key,
    "license": {
      "plan": "selfhostedteam",
      "recurring": subscription.recurring,
      "quantity": subscription.quantity,
      "endAt": end.timestamp_millis(),
    },
  }))
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use zeroize::Zeroizing;

  use super::*;
  use crate::runtime::{Deployment, PaymentRuntimeConfig, StripeRuntimeConfig};

  #[tokio::test]
  async fn missing_legacy_license_takes_precedence_over_validate_key() -> anyhow::Result<()> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let fixture = uuid::Uuid::new_v4().to_string();
    let runtime = PaymentRuntime::new(
      &database_url,
      &PaymentRuntimeConfig {
        enabled: true,
        stripe: Some(StripeRuntimeConfig {
          api_key: Arc::new(Zeroizing::new("stripe-secret".to_string())),
          webhook_key: Arc::new(Zeroizing::new("webhook-secret".to_string())),
          account_id: format!("acct_fixture_{fixture}"),
          live: false,
        }),
        revenuecat: None,
      },
      Deployment::Cloud,
      "fake-mail-hash-seed",
    )
    .await?;

    let placeholder = format!("test-license-{fixture}");
    for license in [placeholder.as_str(), fixture.as_str()] {
      for validate_key in ["", "malformed", fixture.as_str()] {
        let error = runtime
          .check_legacy_license_health(license, validate_key)
          .await
          .unwrap_err();
        assert_eq!(error.to_string(), "license_not_found");
      }
    }
    let error = runtime.deactivate_legacy_license(&placeholder).await.unwrap_err();
    assert_eq!(error.to_string(), "license_not_found");
    Ok(())
  }
}
