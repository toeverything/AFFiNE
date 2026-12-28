use std::collections::{BTreeMap, HashMap, HashSet};

use sqlx::Row;

use super::{
  DOCUMENT_PROJECTION_FAILED, LEASE_SECONDS, ProjectionExpectation, RECONCILE_BATCH, WorkspacePhase,
  WorkspaceReconcileContext, WorkspaceStep, is_ordinary_workspace_doc, load_workspace_doc_states_in,
  provider_projection_matches, publish_documents_batch, renew_workspace_lease, upsert_document,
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

#[derive(Clone, Copy, Debug)]
pub(super) struct DocumentTarget {
  pub(super) source_version: i64,
  pub(super) source_exists: bool,
  pub(super) permission_version: i64,
  pub(super) failed: bool,
  pub(super) published: bool,
}

pub(super) struct WorkspaceActiveInventory {
  pub(super) docs: BTreeMap<String, Option<i64>>,
  pub(super) is_legacy: bool,
}

pub(super) async fn load_workspace_active_inventory(
  pool: &sqlx::PgPool,
  workspace_id: &str,
) -> RuntimeResult<WorkspaceActiveInventory> {
  if let Some((ids, _)) = load_legacy_active_doc_ids(pool, workspace_id).await? {
    return Ok(WorkspaceActiveInventory {
      docs: ids
        .into_iter()
        .filter(|id| is_ordinary_workspace_doc(workspace_id, id))
        .map(|id| (id, None))
        .collect(),
      is_legacy: true,
    });
  }
  let mut connection = pool
    .acquire()
    .await
    .map_err(|error| RuntimeError::database("acquire workspace membership connection", error))?;
  Ok(WorkspaceActiveInventory {
    docs: load_workspace_doc_states_in(&mut connection, workspace_id)
      .await?
      .into_iter()
      .filter(|doc| doc.lifecycle.is_none() && is_ordinary_workspace_doc(workspace_id, &doc.doc_id))
      .map(|doc| (doc.doc_id, Some(doc.timestamp.timestamp_millis())))
      .collect(),
    is_legacy: false,
  })
}

/// Filter legacy `meta.pages` doc IDs down to those that actually have a row in
/// `snapshots` or `updates`, preventing ghost references from becoming
/// `search_document_projection_failed` rows.
pub(super) async fn filter_existing_sources_batch(
  pool: &sqlx::PgPool,
  docs: &[(String, String)],
) -> RuntimeResult<HashSet<(String, String)>> {
  if docs.is_empty() {
    return Ok(HashSet::new());
  }
  let ws_ids = docs.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let doc_ids = docs.iter().map(|(_, doc)| doc.clone()).collect::<Vec<_>>();
  let rows = sqlx::query_as::<_, (String, String)>(
    r#"WITH requested AS (
         SELECT DISTINCT workspace_id, doc_id
         FROM unnest($1::text[], $2::text[]) AS t(workspace_id, doc_id)
       )
       SELECT r.workspace_id, r.doc_id
       FROM requested r
       WHERE EXISTS (SELECT 1 FROM snapshots s WHERE s.workspace_id=r.workspace_id AND s.guid=r.doc_id)
          OR EXISTS (SELECT 1 FROM updates u WHERE u.workspace_id=r.workspace_id AND u.guid=r.doc_id)"#,
  )
  .bind(&ws_ids)
  .bind(&doc_ids)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("filter existing search document sources", error))?;
  Ok(rows.into_iter().collect())
}

pub(super) struct ConvergedDocumentPage {
  pub(super) fenced: bool,
  pub(super) complete: bool,
  pub(super) last_doc_id: Option<String>,
  pub(super) targets: Vec<(String, DocumentTarget)>,
}

pub(super) async fn converge_workspace_document_page(
  pool: &sqlx::PgPool,
  generation_id: uuid::Uuid,
  workspace_id: &str,
  fence: i64,
  live_doc_ids: &[String],
  after_doc_id: Option<&str>,
  batch_limit: i64,
) -> RuntimeResult<ConvergedDocumentPage> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin document membership reconciliation", error))?;
  let claimed = sqlx::query(
    "UPDATE search_projection.workspace_states SET lease_expires_at=clock_timestamp()+make_interval(secs=>$4) WHERE \
     generation_id=$1 AND workspace_id=$2 AND claim_fence=$3 AND lease_expires_at > clock_timestamp()",
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .bind(LEASE_SECONDS)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("fence document membership reconciliation", error))?;
  if claimed.rows_affected() == 0 {
    transaction
      .rollback()
      .await
      .map_err(|error| RuntimeError::database("rollback unfenced membership reconciliation", error))?;
    return Ok(ConvergedDocumentPage {
      fenced: false,
      complete: false,
      last_doc_id: after_doc_id.map(str::to_string),
      targets: Vec::new(),
    });
  }
  let rows = sqlx::query(DOCUMENT_BATCH_SQL)
    .bind(workspace_id)
    .bind(generation_id)
    .bind(after_doc_id)
    .bind(batch_limit + 1)
    .bind(live_doc_ids)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("load active search document batch", error))?;
  let complete = rows.len() <= batch_limit as usize;
  let mut ordered_ids = Vec::with_capacity(rows.len().min(batch_limit as usize));
  let mut active_ids = Vec::new();
  let mut inactive_ids = Vec::new();
  for row in rows.into_iter().take(batch_limit as usize) {
    let doc_id: String = row
      .try_get("doc_id")
      .map_err(|error| RuntimeError::database("decode active search document", error))?;
    let active_member: bool = row
      .try_get("active_member")
      .map_err(|error| RuntimeError::database("decode active membership", error))?;
    if active_member {
      active_ids.push(doc_id.clone());
    } else {
      inactive_ids.push(doc_id.clone());
    }
    ordered_ids.push(doc_id);
  }

  let mut target_map: HashMap<String, DocumentTarget> = HashMap::with_capacity(ordered_ids.len());
  if !active_ids.is_empty() {
    let upserted = sqlx::query(
      r#"INSERT INTO search_projection.document_states AS state (
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,target_permission_version
         )
         SELECT $1,$2,u.doc_id,nextval('search_projection.source_mutation_version'),true,ws.required_permission_version
         FROM unnest($3::text[]) AS u(doc_id)
         JOIN search_projection.workspace_states ws
           ON ws.generation_id=$1 AND ws.workspace_id=$2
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
         RETURNING doc_id,target_source_version,target_source_exists,target_permission_version,last_error,
           target_source_version=published_source_version AND target_source_exists=published_source_exists
             AND target_permission_version=published_permission_version AS published"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(&active_ids)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("batch converge live search document membership", error))?;
    for row in upserted {
      let doc_id: String = row
        .try_get("doc_id")
        .map_err(|error| RuntimeError::database("decode converged live doc_id", error))?;
      target_map.insert(doc_id, decode_target(row)?);
    }
  }
  if !inactive_ids.is_empty() {
    let removed = sqlx::query(
      r#"UPDATE search_projection.document_states
         SET target_source_version=nextval('search_projection.source_mutation_version'),
             target_source_exists=false,
             claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL,
             last_error=NULL, available_at=now(), updated_at=now()
         WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=ANY($3::text[]) AND target_source_exists
         RETURNING doc_id,target_source_version,target_source_exists,target_permission_version,last_error,
           target_source_version=published_source_version AND target_source_exists=published_source_exists
             AND target_permission_version=published_permission_version AS published"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(&inactive_ids)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("batch converge removed search document membership", error))?;
    for row in removed {
      let doc_id: String = row
        .try_get("doc_id")
        .map_err(|error| RuntimeError::database("decode converged removed doc_id", error))?;
      target_map.insert(doc_id, decode_target(row)?);
    }
  }

  let missing_ids = ordered_ids
    .iter()
    .filter(|doc_id| !target_map.contains_key(*doc_id))
    .cloned()
    .collect::<Vec<_>>();
  if !missing_ids.is_empty() {
    let unchanged = sqlx::query(
      r#"SELECT doc_id,target_source_version,target_source_exists,target_permission_version,last_error,
                target_source_version=published_source_version AND target_source_exists=published_source_exists
                  AND target_permission_version=published_permission_version AS published
         FROM search_projection.document_states
         WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=ANY($3::text[])"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(&missing_ids)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("load unchanged search document membership batch", error))?;
    for row in unchanged {
      let doc_id: String = row
        .try_get("doc_id")
        .map_err(|error| RuntimeError::database("decode unchanged doc_id", error))?;
      target_map.insert(doc_id, decode_target(row)?);
    }
  }

  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit document membership reconciliation", error))?;

  let last_doc_id = ordered_ids.last().cloned().or_else(|| after_doc_id.map(str::to_string));
  let targets = ordered_ids
    .into_iter()
    .filter_map(|doc_id| target_map.remove(&doc_id).map(|target| (doc_id, target)))
    .collect();
  Ok(ConvergedDocumentPage {
    fenced: true,
    complete,
    last_doc_id,
    targets,
  })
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
) -> RuntimeResult<WorkspaceStep> {
  let inventory = load_workspace_active_inventory(context.pool, context.workspace_id).await?;
  let mut live_doc_ids = inventory.docs.keys().cloned().collect::<Vec<_>>();
  if inventory.is_legacy && !live_doc_ids.is_empty() {
    let pairs = live_doc_ids
      .iter()
      .map(|doc_id| (context.workspace_id.to_string(), doc_id.clone()))
      .collect::<Vec<_>>();
    let existing = filter_existing_sources_batch(context.pool, &pairs).await?;
    live_doc_ids.retain(|doc_id| existing.contains(&(context.workspace_id.to_string(), doc_id.clone())));
  }

  let page = converge_workspace_document_page(
    context.pool,
    context.generation.id,
    context.workspace_id,
    context.fence,
    &live_doc_ids,
    after_doc_id.as_deref(),
    RECONCILE_BATCH,
  )
  .await?;
  if !page.fenced {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Source { after_doc_id }));
  }

  let mut docs_to_publish = Vec::new();
  let mut docs_to_repair = Vec::new();
  let mut cursor = after_doc_id;

  for (doc_id, target) in page.targets {
    if target.failed || (target.published && !target.source_exists) {
      cursor = Some(doc_id);
      continue;
    }
    if !target.published {
      docs_to_publish.push((context.workspace_id.to_string(), doc_id.clone()));
      cursor = Some(doc_id);
      continue;
    }
    if !renew_workspace_lease(context.pool, context.generation.id, context.workspace_id, context.fence).await? {
      return Ok(WorkspaceStep::Continue(WorkspacePhase::Source { after_doc_id: cursor }));
    }
    let source_updated_at = inventory.docs.get(&doc_id).copied().flatten();
    let matches = match provider_projection_matches(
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
      source_updated_at.is_some(),
    )
    .await
    {
      Ok(matches) => matches,
      Err(error) if error.is_permanent_search_source() => false,
      Err(error) => return Err(error),
    };
    if !matches {
      docs_to_repair.push(doc_id.clone());
    }
    cursor = Some(doc_id);
  }

  if !docs_to_publish.is_empty() {
    if !renew_workspace_lease(context.pool, context.generation.id, context.workspace_id, context.fence).await? {
      return Ok(WorkspaceStep::Continue(WorkspacePhase::Source { after_doc_id: cursor }));
    }
    publish_documents_batch(
      context.pool,
      context.embedded,
      context.remote,
      context.generation,
      context.observability,
      &docs_to_publish,
    )
    .await?;
  }

  for doc_id in docs_to_repair {
    if !renew_workspace_lease(context.pool, context.generation.id, context.workspace_id, context.fence).await? {
      return Ok(WorkspaceStep::Continue(WorkspacePhase::Source { after_doc_id: cursor }));
    }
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

  if page.complete {
    Ok(WorkspaceStep::Complete)
  } else {
    Ok(WorkspaceStep::Continue(WorkspacePhase::Source {
      after_doc_id: page.last_doc_id.or(cursor),
    }))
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
    let inventory = load_workspace_active_inventory(&pool, &workspace).await?.docs;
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

  use super::{
    RuntimeError, converge_workspace_document_page, load_legacy_active_doc_ids, load_workspace_active_inventory,
  };
  use crate::runtime::{backend_runtime::search::SEARCH_TEST_LOCK, migrations::migrate_search_tables};

  #[tokio::test]
  async fn unchanged_membership_preserves_document_row() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let generation = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(generation)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO \
       search_projection.workspace_states(generation_id,workspace_id,required_permission_version,claim_fence,\
       lease_expires_at) VALUES($1,'workspace',4,1,now()+interval '5 minutes')",
    )
    .bind(generation)
    .execute(&pool)
    .await
    .unwrap();
    for active in [true, false] {
      let live_docs = if active { vec!["doc".to_string()] } else { Vec::new() };
      let first_page = converge_workspace_document_page(&pool, generation, "workspace", 1, &live_docs, None, 10)
        .await
        .unwrap();
      let first = &first_page.targets[0].1;
      assert_eq!(first.source_exists, active);
      sqlx::query("UPDATE search_projection.document_states SET updated_at='2026-01-01 UTC' WHERE generation_id=$1")
        .bind(generation)
        .execute(&pool)
        .await
        .unwrap();
      let second_page = converge_workspace_document_page(&pool, generation, "workspace", 1, &live_docs, None, 10)
        .await
        .unwrap();
      let second = &second_page.targets[0].1;
      assert_eq!(second.source_version, first.source_version);
      assert_eq!(second.permission_version, 4);
      assert!(
        sqlx::query_scalar::<_, bool>(
          "SELECT updated_at='2026-01-01 UTC' FROM search_projection.document_states WHERE generation_id=$1",
        )
        .bind(generation)
        .fetch_one(&pool)
        .await
        .unwrap()
      );
    }
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation)
      .execute(&pool)
      .await
      .unwrap();
  }
}
