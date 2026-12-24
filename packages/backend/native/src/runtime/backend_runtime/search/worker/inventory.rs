use std::collections::BTreeMap;

use sqlx::Row;

use super::{
  DOCUMENT_PROJECTION_FAILED, LEASE_SECONDS, ProjectionExpectation, RECONCILE_BATCH, WorkspacePhase,
  WorkspaceReconcileContext, WorkspaceStep, is_ordinary_workspace_doc, load_workspace_doc_states_in,
  provider_projection_matches, renew_workspace_lease, upsert_document,
};
use crate::runtime::{RuntimeError, RuntimeResult, backend_runtime::legacy_workspace::load_legacy_active_doc_ids};

pub(super) const DOCUMENT_BATCH_SQL: &str = r#"WITH active_document AS (
       SELECT unnest($5::text[]) AS doc_id
     ), candidate AS (
       SELECT doc_id,true AS active_member FROM active_document
       UNION ALL
       SELECT state.doc_id,false
       FROM search_projection.document_states state
       WHERE state.generation_id=$2 AND state.workspace_id=$1
         AND NOT state.doc_id=ANY($5::text[])
     )
     SELECT candidate.doc_id,candidate.active_member
     FROM candidate
     WHERE ($3::text IS NULL OR candidate.doc_id > $3)
     ORDER BY candidate.doc_id LIMIT $4"#;

struct DocumentTarget {
  source_version: i64,
  source_exists: bool,
  permission_version: i64,
  failed: bool,
  published: bool,
}

#[derive(Clone, Copy)]
pub(super) enum DocumentReconcilePhase {
  Documents,
  Source,
}

impl DocumentReconcilePhase {
  fn progress(self, after_doc_id: Option<String>) -> WorkspacePhase {
    match self {
      Self::Documents => WorkspacePhase::Documents { after_doc_id },
      Self::Source => WorkspacePhase::Source { after_doc_id },
    }
  }
}

async fn active_documents(pool: &sqlx::PgPool, workspace_id: &str) -> RuntimeResult<BTreeMap<String, Option<i64>>> {
  if let Some((ids, _)) = load_legacy_active_doc_ids(pool, workspace_id).await? {
    return Ok(
      ids
        .into_iter()
        .filter(|id| is_ordinary_workspace_doc(workspace_id, id))
        .map(|id| (id, None))
        .collect(),
    );
  }
  let mut connection = pool
    .acquire()
    .await
    .map_err(|error| RuntimeError::database("acquire workspace membership connection", error))?;
  Ok(
    load_workspace_doc_states_in(&mut connection, workspace_id)
      .await?
      .into_iter()
      .filter(|doc| doc.lifecycle.is_none() && is_ordinary_workspace_doc(workspace_id, &doc.doc_id))
      .map(|doc| (doc.doc_id, Some(doc.timestamp.timestamp_millis())))
      .collect(),
  )
}

async fn converge_document_membership(
  connection: &mut sqlx::PgConnection,
  generation_id: uuid::Uuid,
  workspace_id: &str,
  doc_id: &str,
  active_member: bool,
) -> RuntimeResult<DocumentTarget> {
  let updated = if active_member {
    sqlx::query(
      r#"INSERT INTO search_projection.document_states AS state (
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,target_permission_version
         )
         SELECT $1,$2,$3,nextval('search_projection.source_mutation_version'),true,required_permission_version
         FROM search_projection.workspace_states
         WHERE generation_id=$1 AND workspace_id=$2
         ON CONFLICT(generation_id,workspace_id,doc_id) DO UPDATE SET
           target_source_version=CASE WHEN NOT state.target_source_exists
             THEN EXCLUDED.target_source_version ELSE state.target_source_version END,
           target_source_exists=true,
           target_permission_version=GREATEST(state.target_permission_version,EXCLUDED.target_permission_version),
           claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL,
           last_error=CASE WHEN NOT state.target_source_exists THEN NULL ELSE state.last_error END,
           available_at=CASE WHEN NOT state.target_source_exists OR state.last_error IS NULL
             THEN now() ELSE state.available_at END,
           updated_at=now()
         WHERE NOT state.target_source_exists OR state.target_permission_version < EXCLUDED.target_permission_version
         RETURNING target_source_version,target_source_exists,target_permission_version,last_error,
           target_source_version=published_source_version AND target_source_exists=published_source_exists
             AND target_permission_version=published_permission_version AS published"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|error| RuntimeError::database("converge live search document membership", error))?
  } else {
    sqlx::query(
      r#"UPDATE search_projection.document_states
         SET target_source_version=nextval('search_projection.source_mutation_version'),
             target_source_exists=false,
             claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL,
             last_error=NULL, available_at=now(), updated_at=now()
         WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=$3 AND target_source_exists
         RETURNING target_source_version,target_source_exists,target_permission_version,last_error,
           target_source_version=published_source_version AND target_source_exists=published_source_exists
             AND target_permission_version=published_permission_version AS published"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|error| RuntimeError::database("converge removed search document membership", error))?
  };
  let row = match updated {
    Some(row) => row,
    None => sqlx::query(
      r#"SELECT target_source_version,target_source_exists,target_permission_version,last_error,
                target_source_version=published_source_version AND target_source_exists=published_source_exists
                  AND target_permission_version=published_permission_version AS published
         FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=$3"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(doc_id)
    .fetch_one(connection)
    .await
    .map_err(|error| RuntimeError::database("load unchanged search document membership", error))?,
  };
  decode_target(row)
}

fn decode_target(row: sqlx::postgres::PgRow) -> RuntimeResult<DocumentTarget> {
  let last_error: Option<String> = row
    .try_get("last_error")
    .map_err(|error| RuntimeError::database("decode search document failure", error))?;
  Ok(DocumentTarget {
    source_version: row
      .try_get("target_source_version")
      .map_err(|error| RuntimeError::database("decode search document source version", error))?,
    source_exists: row
      .try_get("target_source_exists")
      .map_err(|error| RuntimeError::database("decode search document source existence", error))?,
    permission_version: row
      .try_get("target_permission_version")
      .map_err(|error| RuntimeError::database("decode search document permission version", error))?,
    failed: last_error.as_deref() == Some(DOCUMENT_PROJECTION_FAILED),
    published: row
      .try_get("published")
      .map_err(|error| RuntimeError::database("decode search document publication status", error))?,
  })
}

pub(super) async fn reconcile_documents(
  context: &WorkspaceReconcileContext<'_>,
  permission_version: i64,
  after_doc_id: Option<String>,
  phase: DocumentReconcilePhase,
) -> RuntimeResult<WorkspaceStep> {
  let active_documents = active_documents(context.pool, context.workspace_id).await?;
  let mut transaction = context
    .pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin document membership reconciliation", error))?;
  let claimed = sqlx::query(
    "UPDATE search_projection.workspace_states SET lease_expires_at=clock_timestamp()+make_interval(secs=>$4) WHERE \
     generation_id=$1 AND workspace_id=$2 AND claim_fence=$3 AND lease_expires_at > clock_timestamp()",
  )
  .bind(context.generation.id)
  .bind(context.workspace_id)
  .bind(context.fence)
  .bind(LEASE_SECONDS)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("fence document membership reconciliation", error))?;
  if claimed.rows_affected() == 0 {
    return Ok(WorkspaceStep::Continue(phase.progress(after_doc_id)));
  }
  let active_doc_ids = active_documents.keys().cloned().collect::<Vec<_>>();
  let rows = sqlx::query(DOCUMENT_BATCH_SQL)
    .bind(context.workspace_id)
    .bind(context.generation.id)
    .bind(&after_doc_id)
    .bind(RECONCILE_BATCH + 1)
    .bind(&active_doc_ids)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("load active search document batch", error))?;
  let complete = rows.len() <= RECONCILE_BATCH as usize;
  let mut after_doc_id = after_doc_id;
  let mut targets = Vec::with_capacity(rows.len());
  for row in rows.into_iter().take(RECONCILE_BATCH as usize) {
    let doc_id: String = row
      .try_get("doc_id")
      .map_err(|error| RuntimeError::database("decode active search document", error))?;
    let active_member: bool = row
      .try_get("active_member")
      .map_err(|error| RuntimeError::database("decode active membership", error))?;
    let target = converge_document_membership(
      &mut transaction,
      context.generation.id,
      context.workspace_id,
      &doc_id,
      active_member,
    )
    .await?;
    targets.push((doc_id, target));
  }
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit document membership reconciliation", error))?;
  for (doc_id, target) in targets {
    if !renew_workspace_lease(context.pool, context.generation.id, context.workspace_id, context.fence).await? {
      return Ok(WorkspaceStep::Continue(phase.progress(after_doc_id)));
    }
    if target.failed || (target.published && !target.source_exists) {
      after_doc_id = Some(doc_id);
      continue;
    }
    let matches = if target.published {
      let source_updated_at = active_documents.get(&doc_id).copied().flatten();
      match provider_projection_matches(
        context.pool,
        context.embedded,
        context.remote,
        context.generation,
        ProjectionExpectation {
          workspace_id: context.workspace_id,
          doc_id: &doc_id,
          source_version: target.source_version,
          permission_version: target.permission_version.max(permission_version),
        },
        source_updated_at,
        matches!(phase, DocumentReconcilePhase::Source) && source_updated_at.is_some(),
      )
      .await
      {
        Ok(matches) => matches,
        Err(error) if error.is_permanent_search_source() => false,
        Err(error) => return Err(error),
      }
    } else {
      false
    };
    if !matches {
      upsert_document(
        context.pool,
        context.embedded,
        context.remote,
        context.generation,
        context.workspace_id,
        &doc_id,
      )
      .await?;
    }
    after_doc_id = Some(doc_id);
  }
  if complete {
    Ok(WorkspaceStep::Complete)
  } else {
    Ok(WorkspaceStep::Continue(phase.progress(after_doc_id)))
  }
}

#[cfg(test)]
mod tests {
  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn scope_quarantine_preserves_lightweight_inventory() -> anyhow::Result<()> {
    use crate::runtime::{
      backend_runtime::legacy_workspace::{load_legacy_workspace, load_root_scope_metadata},
      migrations::DATABASE_TEST_LOCK,
    };
    let _guard = DATABASE_TEST_LOCK.lock().await;
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let workspace = format!("scope-quarantine-{}", uuid::Uuid::new_v4());
    let root = y_octo::Doc::with_client(1);
    let mut meta = root.get_or_create_map("meta")?;
    let pages = (0..1001)
      .map(|n| serde_json::json!({"id":format!("page-{n}"),"tags":["shared"]}))
      .collect::<Vec<_>>();
    meta.insert(
      "pages".into(),
      serde_json::from_value::<y_octo::Any>(serde_json::json!(pages))?,
    )?;
    let options = vec![serde_json::json!({"id":"shared","value":"tag"}); 1000];
    meta.insert(
      "properties".into(),
      serde_json::from_value::<y_octo::Any>(serde_json::json!({"tags":{"options":options}}))?,
    )?;
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,updated_at,blob) VALUES($1,$1,to_timestamp(1),$2)")
      .bind(&workspace)
      .bind(root.encode_update_v1()?)
      .execute(&pool)
      .await?;
    assert!(matches!(load_legacy_workspace(&pool, &workspace).await,
      Err(RuntimeError::SearchSourceInvalid(reason)) if reason.contains("scope_resource_limit")));
    assert!(matches!(load_root_scope_metadata(&pool, &workspace).await,
      Err(RuntimeError::SearchSourceInvalid(reason)) if reason.contains("quarantined: scope_resource_limit")));
    assert_eq!(
      sqlx::query_scalar::<_, String>(
        "SELECT metadata->>'errorCode' FROM storage_reconciliation_checkpoints WHERE kind='legacy_root_quarantine' \
         AND scope=$1"
      )
      .bind(&workspace)
      .fetch_one(&pool)
      .await?,
      "scope_resource_limit"
    );
    let (active, _) = load_legacy_active_doc_ids(&pool, &workspace)
      .await?
      .expect("legacy mode");
    let inventory = active_documents(&pool, &workspace).await?;
    assert_eq!(active.len(), 1001);
    assert_eq!(
      inventory.keys().cloned().collect::<std::collections::BTreeSet<_>>(),
      active
    );
    for sql in [
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='legacy_root_quarantine' AND scope=$1",
      "DELETE FROM snapshots WHERE workspace_id=$1",
      "DELETE FROM workspaces WHERE id=$1",
    ] {
      sqlx::query(sql).bind(&workspace).execute(&pool).await?;
    }
    Ok(())
  }

  use sqlx::PgPool;
  use uuid::Uuid;

  use super::{RuntimeError, active_documents, converge_document_membership, load_legacy_active_doc_ids};
  use crate::runtime::{backend_runtime::search::SEARCH_TEST_LOCK, migrations::migrate_search_tables};

  #[tokio::test]
  async fn unchanged_membership_preserves_document_row() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let mut transaction = pool.begin().await.unwrap();
    let generation = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(generation)
    .execute(&mut *transaction)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,required_permission_version) \
       VALUES($1,'workspace',4)",
    )
    .bind(generation)
    .execute(&mut *transaction)
    .await
    .unwrap();
    for active in [true, false] {
      let first = converge_document_membership(&mut transaction, generation, "workspace", "doc", active)
        .await
        .unwrap();
      assert_eq!(first.source_exists, active);
      sqlx::query("UPDATE search_projection.document_states SET updated_at='2026-01-01 UTC' WHERE generation_id=$1")
        .bind(generation)
        .execute(&mut *transaction)
        .await
        .unwrap();
      let second = converge_document_membership(&mut transaction, generation, "workspace", "doc", active)
        .await
        .unwrap();
      assert_eq!(second.source_version, first.source_version);
      assert_eq!(second.permission_version, 4);
      assert!(
        sqlx::query_scalar::<_, bool>(
          "SELECT updated_at='2026-01-01 UTC' FROM search_projection.document_states WHERE generation_id=$1",
        )
        .bind(generation)
        .fetch_one(&mut *transaction)
        .await
        .unwrap()
      );
    }
    transaction.rollback().await.unwrap();
  }
}
