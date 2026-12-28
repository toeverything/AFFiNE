mod comments;
mod execute;
mod history;
mod lifecycle;
mod members;
mod publish;
mod replies;
mod roles;

use affine_core::access_control::{CommandAuthorizationDecision, DomainCommand};
use chrono::{DateTime, Utc};
use comments::{load_target, lock_target, value};
pub(super) use execute::execute;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::{InvalidationHintV1, SourceIdentity, load_command_quota_in, permission::PermissionAuthorizer};
pub(super) use super::{
  append_updates_in, ensure_migration_active, is_ordinary_workspace_doc, load_current_doc_in,
  lock_permission_generation, validate_doc_updates,
};
use crate::runtime::{RuntimeError, RuntimeResult};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommentNotification {
  doc_title: String,
  doc_mode: String,
  #[serde(default)]
  mentions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub(super) enum DomainCommandInputV1 {
  CreateComment {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    content: Value,
    #[serde(flatten)]
    notification: CommentNotification,
  },
  UpdateComment {
    actor_user_id: String,
    id: String,
    content: Value,
  },
  ResolveComment {
    actor_user_id: String,
    id: String,
    resolved: bool,
  },
  DeleteComment {
    actor_user_id: String,
    id: String,
  },
  CreateReply {
    actor_user_id: String,
    comment_id: String,
    content: Value,
    #[serde(flatten)]
    notification: CommentNotification,
  },
  UpdateReply {
    actor_user_id: String,
    id: String,
    content: Value,
  },
  DeleteReply {
    actor_user_id: String,
    id: String,
  },
  PublishDoc {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    mode: i16,
  },
  UnpublishDoc {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
  },
  ApplyDocLifecycle {
    #[serde(flatten)]
    input: DocLifecycleInput,
  },
  AppendRootUpdate {
    actor_user_id: String,
    workspace_id: String,
    update: String,
    assert_permission: bool,
    expected_permission_generation: Option<i64>,
  },
  RecoverDoc {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    timestamp: chrono::DateTime<chrono::Utc>,
  },
  TransitionWorkspaceRole {
    actor_user_id: String,
    workspace_id: String,
    target_user_id: String,
    new_role: String,
  },
  TransitionDocRole {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    target_user_id: String,
    new_role: Option<String>,
  },
  GrantDocRoles {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    target_user_ids: Vec<String>,
    new_role: String,
  },
  SetDocDefaultRole {
    actor_user_id: String,
    workspace_id: String,
    doc_id: String,
    new_role: String,
  },
  RevokeWorkspaceMember {
    actor_user_id: String,
    workspace_id: String,
    target_user_id: String,
  },
  LeaveWorkspace {
    actor_user_id: String,
    workspace_id: String,
  },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DocLifecycleInput {
  actor_user_id: String,
  workspace_id: String,
  doc_id: String,
  lifecycle: DocLifecycle,
  logical_doc_id: Option<String>,
  #[serde(default)]
  require_deleted: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DocLifecycle {
  Trash,
  Restore,
  Delete,
}

pub(super) async fn authorize_domain(
  authorizer: &PermissionAuthorizer,
  transaction: &mut Transaction<'_, Postgres>,
  actor_user_id: &str,
  workspace_id: &str,
  doc_id: Option<&str>,
  command: &DomainCommand,
) -> RuntimeResult<CommandAuthorizationDecision> {
  lock_workspace_storage_shared(transaction, workspace_id).await?;
  authorize_domain_after_storage_lock(authorizer, transaction, actor_user_id, workspace_id, doc_id, command).await
}

pub(super) async fn authorize_domain_after_storage_lock(
  authorizer: &PermissionAuthorizer,
  transaction: &mut Transaction<'_, Postgres>,
  actor_user_id: &str,
  workspace_id: &str,
  doc_id: Option<&str>,
  command: &DomainCommand,
) -> RuntimeResult<CommandAuthorizationDecision> {
  lock_domain_workspace(transaction, workspace_id).await?;
  let quota = if command.effect().requires_quota_guard() {
    load_command_quota_in(transaction, authorizer.deployment, workspace_id, true).await?
  } else {
    None
  };
  lock_permission_facts(transaction, actor_user_id, workspace_id, doc_id).await?;
  authorizer
    .authorize_command_in(
      transaction,
      actor_user_id,
      workspace_id,
      doc_id,
      command,
      quota.as_ref().map(|quota| quota.facts()),
    )
    .await
}

pub(super) async fn authorize_doc_creation_in(
  authorizer: &PermissionAuthorizer,
  transaction: &mut Transaction<'_, Postgres>,
  actor_user_id: &str,
  workspace_id: &str,
  doc_id: &str,
  expected_generation: Option<i64>,
) -> RuntimeResult<bool> {
  lock_domain_workspace(transaction, workspace_id).await?;
  let quota = load_command_quota_in(transaction, authorizer.deployment, workspace_id, true).await?;
  lock_permission_facts(transaction, actor_user_id, workspace_id, Some(doc_id)).await?;
  lock_permission_generation(transaction, workspace_id, expected_generation).await?;
  let bindings: bool = sqlx::query_scalar(
    "SELECT EXISTS(SELECT 1 FROM doc_access_policies WHERE workspace_id=$1 AND doc_id=$2) OR EXISTS(SELECT 1 FROM \
     doc_grants WHERE workspace_id=$1 AND doc_id=$2)",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_one(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("load initial document permission bindings", error))?;
  let mut commands = vec![DomainCommand::CreateDoc];
  if bindings {
    commands.push(DomainCommand::UpdateDoc { doc_id: doc_id.into() });
  }
  authorizer
    .authorize_commands_in(
      transaction,
      actor_user_id,
      workspace_id,
      Some(doc_id),
      &commands,
      quota.as_ref().map(|quota| quota.facts()),
    )
    .await?;
  Ok(!bindings)
}

pub(super) async fn lock_workspace(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
) -> RuntimeResult<()> {
  lock_workspace_storage_shared(transaction, workspace_id).await?;
  lock_domain_workspace(transaction, workspace_id).await
}

async fn lock_domain_workspace(transaction: &mut Transaction<'_, Postgres>, workspace_id: &str) -> RuntimeResult<()> {
  let key = format!("domain:workspace:{workspace_id}");
  loop {
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(&key)
      .fetch_one(&mut **transaction)
      .await
      .map_err(|error| RuntimeError::database("lock domain workspace", error))?;
    if locked {
      return Ok(());
    }
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
  }
}

pub(in crate::runtime) async fn lock_workspace_storage_shared(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
) -> RuntimeResult<()> {
  super::super::lock_workspace_storage_shared_transaction(transaction, workspace_id).await
}

pub(in crate::runtime) async fn invalidate_doc_blob_projection(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
  embedding_schema_ready: bool,
) -> RuntimeResult<()> {
  invalidate_doc_blob_projection_with_history(transaction, workspace_id, doc_id, embedding_schema_ready, None).await
}

pub(in crate::runtime) async fn invalidate_doc_blob_projection_with_history(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
  embedding_schema_ready: bool,
  evicted_history_micros: Option<i64>,
) -> RuntimeResult<()> {
  sqlx::query(
    "INSERT INTO doc_blob_ref_projections AS p
       (workspace_id,doc_id,parser_version,status,source_fingerprint)
     VALUES ($1,$2,$3,'pending',$4 || '|g:' || COALESCE($6,'0'))
     ON CONFLICT (workspace_id,doc_id) DO UPDATE SET
       parser_version=EXCLUDED.parser_version,status='pending',indexed_at=NULL,error_code=NULL,error_summary=NULL,
       updated_at=clock_timestamp(),
       source_fingerprint=$4 || '|g:' || CASE
         WHEN p.parser_version=$3 AND $6 IS NULL
           THEN COALESCE(NULLIF(split_part(split_part(p.source_fingerprint,'|g:',2),'|',1),''),'0')
         ELSE COALESCE($6,'0')
       END || COALESCE(CASE WHEN p.parser_version=$3 THEN (
         SELECT '|h:' || string_agg(entry, ',' ORDER BY ord)
         FROM unnest(string_to_array(split_part(p.source_fingerprint,'|h:',2),',')) WITH ORDINALITY h(entry,ord)
         WHERE $5::text IS NULL OR split_part(entry,':',1) <> $5
       ) END,'')",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .bind(crate::runtime::storage_runtime::doc_blob_refs::PARSER_VERSION)
  .bind(format!("dirty:{}", uuid::Uuid::new_v4().simple()))
  .bind(evicted_history_micros.map(|value| value.to_string()))
  .bind(evicted_history_micros.map(|_| uuid::Uuid::new_v4().simple().to_string()))
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("invalidate document blob projection", error))?;
  if embedding_schema_ready {
    sqlx::query(
      "UPDATE embedding_sources SET deleted_at=clock_timestamp(),updated_at=clock_timestamp() WHERE workspace_id=$1 \
       AND source_kind='document' AND source_key=$2",
    )
    .bind(workspace_id)
    .bind(doc_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("invalidate document embedding source", error))?;
  }
  if workspace_id == doc_id {
    sqlx::query("UPDATE workspaces SET last_check_embeddings='1970-01-01T00:00:00Z' WHERE id=$1")
      .bind(workspace_id)
      .execute(&mut **transaction)
      .await
      .map_err(|error| RuntimeError::database("invalidate workspace embedding reconciliation", error))?;
  }
  Ok(())
}

pub(super) async fn try_lock_workspace_doc_update(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<bool> {
  sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
    .bind(format!("workspace-doc-update:{workspace_id}/{doc_id}"))
    .fetch_one(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("lock workspace document update", error))
}

pub(super) async fn lock_workspace_doc_update(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<()> {
  loop {
    let locked = try_lock_workspace_doc_update(transaction, workspace_id, doc_id).await?;
    if locked {
      return Ok(());
    }
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
  }
}

pub(in crate::runtime) async fn next_workspace_doc_update_timestamp(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<DateTime<Utc>> {
  sqlx::query_scalar(
    "SELECT GREATEST(date_trunc('milliseconds',clock_timestamp()),COALESCE(max(timestamp)+interval '1 \
     millisecond','epoch')) FROM (SELECT updated_at AS timestamp FROM snapshots WHERE workspace_id=$1 AND guid=$2 \
     UNION ALL SELECT created_at AS timestamp FROM updates WHERE workspace_id=$1 AND guid=$2) source",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_one(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("load workspace document update clock", error))
}

async fn lock_permission_facts(
  transaction: &mut Transaction<'_, Postgres>,
  actor_user_id: &str,
  workspace_id: &str,
  doc_id: Option<&str>,
) -> RuntimeResult<()> {
  sqlx::query("SELECT id FROM workspaces WHERE id=$1 FOR UPDATE")
    .bind(workspace_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("lock permission workspace", error))?;
  sqlx::query("SELECT workspace_id FROM workspace_access_policies WHERE workspace_id=$1 FOR UPDATE")
    .bind(workspace_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("lock workspace access policy", error))?;
  sqlx::query("SELECT user_id FROM workspace_members WHERE workspace_id=$1 AND user_id=$2 FOR UPDATE")
    .bind(workspace_id)
    .bind(actor_user_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("lock actor workspace membership", error))?;
  if let Some(doc_id) = doc_id {
    lock_doc_permission_facts(transaction, actor_user_id, workspace_id, doc_id).await?;
  }
  Ok(())
}

async fn lock_doc_permission_facts(
  transaction: &mut Transaction<'_, Postgres>,
  actor_user_id: &str,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<()> {
  sqlx::query("SELECT doc_id FROM doc_access_policies WHERE workspace_id=$1 AND doc_id=$2 FOR UPDATE")
    .bind(workspace_id)
    .bind(doc_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("lock doc access policy", error))?;
  sqlx::query(
    "SELECT principal_id FROM doc_grants WHERE workspace_id=$1 AND doc_id=$2 AND principal_type='user' AND \
     principal_id=$3 FOR UPDATE",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .bind(actor_user_id)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("lock actor doc grant", error))?;
  Ok(())
}

#[cfg(test)]
mod test_support {
  use sqlx::PgPool;

  pub(super) async fn owner_workspace() -> Option<(PgPool, String, String)> {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").ok()?).await.unwrap();
    crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
    assert!(
      crate::runtime::migrations::migrate_embedding_tables(&pool)
        .await
        .enabled
    );
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let user_id = format!("domain-owner-{suffix}");
    let workspace_id = format!("domain-workspace-{suffix}");
    sqlx::query(
      "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,'Domain \
       Owner',$2,true,now(),false)",
    )
    .bind(&user_id)
    .bind(format!("domain-owner-{suffix}@example.com"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role,state) VALUES($1,$2,'owner','active')")
      .bind(&workspace_id)
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
    Some((pool, workspace_id, user_id))
  }
}

#[cfg(test)]
mod tests {
  use affine_core::access_control::DomainCommand;
  use sqlx::Executor;

  use super::*;
  use crate::runtime::{Deployment, backend_runtime::permission::PermissionAuthorizer};

  #[tokio::test]
  async fn quota_commands_wait_for_the_workspace_prefix_before_row_locks() {
    let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
    let Some((pool, workspace_id, actor_user_id)) = test_support::owner_workspace().await else {
      return;
    };
    let mut holder = pool.begin().await.unwrap();
    lock_workspace(&mut holder, &workspace_id).await.unwrap();

    let command = {
      let pool = pool.clone();
      let workspace_id = workspace_id.clone();
      tokio::spawn(async move {
        let authorizer = PermissionAuthorizer::new(pool.clone(), Deployment::Cloud);
        let mut transaction = pool.begin().await.unwrap();
        let result = authorize_domain(
          &authorizer,
          &mut transaction,
          &actor_user_id,
          &workspace_id,
          None,
          &DomainCommand::CreateDoc,
        )
        .await;
        transaction.rollback().await.unwrap();
        result
      })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!command.is_finished());

    let mut probe = pool.begin().await.unwrap();
    probe.execute("SET LOCAL lock_timeout='100ms'").await.unwrap();
    sqlx::query("SELECT id FROM workspaces WHERE id=$1 FOR UPDATE")
      .bind(&workspace_id)
      .execute(&mut *probe)
      .await
      .unwrap();
    probe.rollback().await.unwrap();
    holder.commit().await.unwrap();
    assert!(command.await.unwrap().is_ok());
  }
}

pub(super) async fn invalidate_workspace_inventory_in(
  transaction: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
) -> RuntimeResult<()> {
  sqlx::query(
    "UPDATE search_projection.workspace_states SET \
     target_root_revision=nextval('search_projection.source_mutation_version'),pending_scope='workspace',\
     progress=NULL,claim_fence=nextval('search_projection.claim_fence'),lease_owner=NULL,lease_expires_at=NULL,\
     last_error=NULL,available_at=CASE WHEN covered THEN '1970-01-01 12:00:00+00'::timestamptz ELSE now() \
     END,updated_at=now() WHERE workspace_id=$1",
  )
  .bind(workspace_id)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("invalidate workspace search inventory", error))?;
  Ok(())
}
