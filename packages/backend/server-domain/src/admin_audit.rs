//! Administrator set guard and the `admin_audit_logs` ledger.
//!
//! A revoke, ban or delete takes the exclusive `admin-set` transaction lock
//! before it checks the target, so concurrent removals never remove the last
//! active administrator. Each administrator grant, revoke, ban and delete adds
//! one audit row in the transaction of the write. Audit rows hold ids, the
//! action and field names, never secret values.

use serde_json::Value;
use server_types::DomainError;
use sqlx::{Postgres, Transaction};

use crate::users::ADMIN_FEATURE_NAME;

/// SQL predicate for an active administrator row `u` of `users`.
const ACTIVE_ADMIN_PREDICATE: &str = "u.disabled = false AND EXISTS (
  SELECT 1 FROM user_features f
  WHERE f.user_id = u.id AND f.name = $1 AND f.activated = true
    AND (f.expired_at IS NULL OR f.expired_at > clock_timestamp()))";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdminAuditAction {
  UserAdminGrant,
  UserAdminRevoke,
  UserBan,
  UserDelete,
}

impl AdminAuditAction {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::UserAdminGrant => "user.admin.grant",
      Self::UserAdminRevoke => "user.admin.revoke",
      Self::UserBan => "user.ban",
      Self::UserDelete => "user.delete",
    }
  }
}

/// Serializes the writes that can remove an administrator.
pub(crate) async fn lock_admin_set_in_tx(tx: &mut Transaction<'_, Postgres>) -> Result<(), DomainError> {
  sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('admin-set', 0))")
    .execute(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("lock admin set: {e}")))?;
  Ok(())
}

/// Fails when `target_id` is the last active administrator. The final check of
/// a removal runs under `lock_admin_set_in_tx`.
pub(crate) async fn guard_admin_removal_in_tx(
  tx: &mut Transaction<'_, Postgres>,
  target_id: &str,
) -> Result<(), DomainError> {
  let last_admin: bool = sqlx::query_scalar(&format!(
    "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 AND {ACTIVE_ADMIN_PREDICATE})
        AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id <> $2 AND {ACTIVE_ADMIN_PREDICATE})"
  ))
  .bind(ADMIN_FEATURE_NAME)
  .bind(target_id)
  .fetch_one(&mut **tx)
  .await
  .map_err(|e| DomainError::Internal(format!("check last admin: {e}")))?;
  if last_admin {
    return Err(DomainError::Forbidden("cannot_remove_last_admin".to_owned()));
  }
  Ok(())
}

pub(crate) async fn insert_admin_audit_log_in_tx(
  tx: &mut Transaction<'_, Postgres>,
  actor_id: &str,
  action: AdminAuditAction,
  target_id: &str,
  detail: Value,
) -> Result<(), DomainError> {
  sqlx::query("INSERT INTO admin_audit_logs (actor_user_id, action, target_id, detail) VALUES ($1, $2, $3, $4)")
    .bind(actor_id)
    .bind(action.as_str())
    .bind(target_id)
    .bind(detail)
    .execute(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("insert admin audit log: {e}")))?;
  Ok(())
}
