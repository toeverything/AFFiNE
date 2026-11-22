//! SPIs that add document grants or change workspace member roles.
//!
//! The community server enforces existing grants and roles and can revoke
//! them. It does not add grants or promote members.

use chrono::{DateTime, Utc};
use server_types::DomainError;

/// Workspace member or open invitation after a role change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberRoleRecord {
  pub id: String,
  pub workspace_id: String,
  pub user_id: String,
  pub role: String,
  pub state: String,
  pub source: String,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

/// Role arguments use the database names, such as `reader` or `manager`.
#[async_trait::async_trait]
pub trait DocGrantSpi: Send + Sync + 'static {
  async fn grant_doc_roles(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    doc_id: &str,
    target_user_ids: Vec<String>,
    role: &str,
  ) -> Result<(), DomainError>;

  /// Changes the role of one user. The role `owner` transfers the ownership.
  async fn update_doc_role(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    doc_id: &str,
    target_user_id: &str,
    role: &str,
  ) -> Result<(), DomainError>;

  async fn set_doc_default_role(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    doc_id: &str,
    role: &str,
  ) -> Result<(), DomainError>;
}

#[async_trait::async_trait]
pub trait MemberRoleSpi: Send + Sync + 'static {
  /// Changes the role (`admin` or `member`) of an active member or of an open invitation.
  async fn update_member_role(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    target_user_id: &str,
    role: &str,
  ) -> Result<MemberRoleRecord, DomainError>;
}
