use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use server_db::{begin_pool_tx, commit_pool_tx};
use sqlx::{PgPool, Row};

use super::document::upsert_documents;
use super::workspace_state::{WorkspacePhase, renew_workspace_lease};
use super::{RECONCILE_BATCH, WorkspaceReconcileContext, WorkspaceStep};
use crate::embedded::EmbeddedSearchIndex;
use crate::error::{SearchError, SearchResult};
use crate::generation::ActiveGeneration;
use crate::projection::project_document;
use crate::provider::{SearchProvider, projection_external_id};
use crate::types::SearchTable;

const WORKSPACE_GC_BATCH: usize = 100;
const GENERATION_GC_BATCH: usize = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrphanGcFence {
  WorkspaceExists,
  LeaseDeferred,
  Ready(i64),
}

pub async fn sweep_generation_orphans(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&dyn SearchProvider>,
  generation: &ActiveGeneration,
) -> SearchResult<()> {
  let (table, cursor): (String, Option<String>) =
    sqlx::query_as("SELECT gc_table, gc_cursor FROM search_projection.generations WHERE id = $1")
      .bind(generation.id)
      .fetch_one(pool)
      .await
      .map_err(|error| SearchError::database("load search generation GC progress", error))?;
  let table = match table.as_str() {
    "doc" => SearchTable::Doc,
    "block" => SearchTable::Block,
    _ => return Err(SearchError::invalid_state("invalid search generation GC table")),
  };
  let mut dsl = json!({
    "query": {"match_all": {}},
    "fields": ["workspace_id"],
    "size": GENERATION_GC_BATCH,
    "sort": provider_page_sort(table, remote.is_some())
  });
  if let Some(cursor) = cursor.as_deref() {
    dsl["cursor"] = json!(cursor);
  }
  let result = search_provider(embedded, remote, generation, table, dsl).await?;
  let workspace_ids = result
    .get("nodes")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(|node| provider_field_string(node, "workspace_id"))
    .collect::<HashSet<_>>();
  let existing = sqlx::query_scalar::<_, String>("SELECT id FROM workspaces WHERE id = ANY($1)")
    .bind(workspace_ids.iter().cloned().collect::<Vec<_>>())
    .fetch_all(pool)
    .await
    .map_err(|error| SearchError::database("load canonical workspaces for generation GC", error))?
    .into_iter()
    .collect::<HashSet<_>>();
  for workspace_id in workspace_ids.difference(&existing) {
    let source_version_high_water = match capture_orphan_gc_high_water(pool, workspace_id).await? {
      OrphanGcFence::WorkspaceExists => continue,
      OrphanGcFence::LeaseDeferred => return Ok(()),
      OrphanGcFence::Ready(high_water) => high_water,
    };
    match remote {
      Some(provider) => {
        provider
          .gc_workspace(
            generation.physical_table(table)?,
            workspace_id,
            source_version_high_water,
            WORKSPACE_GC_BATCH,
          )
          .await?;
      }
      None => {
        embedded
          .gc_workspace_for_generation(
            generation.id,
            table.as_str(),
            workspace_id,
            source_version_high_water,
            WORKSPACE_GC_BATCH,
          )
          .await?;
      }
    }
  }
  let next_cursor = result.get("nextCursor").and_then(Value::as_str);
  let (next_table, next_cursor) = match next_cursor {
    Some(cursor) => (table.as_str(), Some(cursor)),
    None if table == SearchTable::Doc => (SearchTable::Block.as_str(), None),
    None => (SearchTable::Doc.as_str(), None),
  };
  sqlx::query("UPDATE search_projection.generations SET gc_table = $2, gc_cursor = $3 WHERE id = $1")
    .bind(generation.id)
    .bind(next_table)
    .bind(next_cursor)
    .execute(pool)
    .await
    .map_err(|error| SearchError::database("persist search generation GC progress", error))?;
  Ok(())
}

/// Captures a per-workspace orphan GC high-water `source_version` fence under
/// the single-workspace exclusive advisory lock `search-projection-ws:<workspace_id>`.
/// Returns [`OrphanGcFence::LeaseDeferred`] when the lockless lease is not safely
/// fenced beyond the 30-second bridge window, [`OrphanGcFence::WorkspaceExists`]
/// when the workspace currently exists, or [`OrphanGcFence::Ready`] with the
/// captured high-water version.
pub async fn capture_orphan_gc_high_water(pool: &PgPool, workspace_id: &str) -> SearchResult<OrphanGcFence> {
  let mut transaction = begin_pool_tx(pool)
    .await
    .map_err(|error| SearchError::database("begin workspace orphan GC fence", error))?;
  sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('search-projection-ws:' || $1, 0))")
    .bind(workspace_id)
    .execute(&mut *transaction)
    .await
    .map_err(|error| SearchError::database("lock workspace orphan GC fence", error))?;
  let lease_safe: bool = sqlx::query_scalar(
    r#"SELECT EXISTS (
         SELECT 1 FROM storage_reconciliation_checkpoints
         WHERE kind = 'search_projection_lockless_v2'
           AND scope = 'global'
           AND status = 'active'
           AND metadata->>'fenced' = 'true'
           AND (metadata->>'lease_expires_at')::timestamptz > clock_timestamp() + interval '30 seconds'
       )"#,
  )
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| SearchError::database("verify lockless_v2 lease for orphan GC", error))?;
  if !lease_safe {
    commit_pool_tx(transaction)
      .await
      .map_err(|error| SearchError::database("commit deferred workspace orphan GC fence", error))?;
    return Ok(OrphanGcFence::LeaseDeferred);
  }
  let workspace_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
    .bind(workspace_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| SearchError::database("confirm orphan workspace", error))?;
  let fence = if workspace_exists {
    OrphanGcFence::WorkspaceExists
  } else {
    let high_water: i64 = sqlx::query_scalar("SELECT nextval('search_projection.source_mutation_version')")
      .fetch_one(&mut *transaction)
      .await
      .map_err(|error| SearchError::database("capture orphan GC high water", error))?;
    OrphanGcFence::Ready(high_water)
  };
  commit_pool_tx(transaction)
    .await
    .map_err(|error| SearchError::database("commit workspace orphan GC fence", error))?;
  Ok(fence)
}

pub(super) async fn sweep_deleted_workspace(
  context: &WorkspaceReconcileContext<'_>,
  table: SearchTable,
  quiet: bool,
) -> SearchResult<WorkspaceStep> {
  if !renew_workspace_lease(context.pool, context.generation.id, context.workspace_id, context.fence).await? {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Deleted { table, quiet }));
  }
  let source_version_high_water = match capture_orphan_gc_high_water(context.pool, context.workspace_id).await? {
    OrphanGcFence::WorkspaceExists => return Ok(WorkspaceStep::Complete),
    OrphanGcFence::LeaseDeferred => return Ok(WorkspaceStep::Continue(WorkspacePhase::Deleted { table, quiet })),
    OrphanGcFence::Ready(high_water) => high_water,
  };
  let may_have_more = match context.remote {
    Some(provider) => {
      provider
        .gc_workspace(
          context.generation.physical_table(table)?,
          context.workspace_id,
          source_version_high_water,
          WORKSPACE_GC_BATCH,
        )
        .await?
    }
    None => {
      context
        .embedded
        .gc_workspace_for_generation(
          context.generation.id,
          table.as_str(),
          context.workspace_id,
          source_version_high_water,
          WORKSPACE_GC_BATCH,
        )
        .await?
    }
  };
  if may_have_more {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Deleted { table, quiet }));
  }
  if table == SearchTable::Doc {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Deleted {
      table: SearchTable::Block,
      quiet,
    }));
  }
  if !quiet {
    return Ok(WorkspaceStep::Quiet(WorkspacePhase::Deleted {
      table: SearchTable::Doc,
      quiet: true,
    }));
  }
  Ok(WorkspaceStep::Complete)
}

pub(super) async fn reconcile_stale_provider_rows(
  context: &WorkspaceReconcileContext<'_>,
  table: SearchTable,
  cursor: Option<String>,
) -> SearchResult<WorkspaceStep> {
  let pool = context.pool;
  let embedded = context.embedded;
  let remote = context.remote;
  let generation = context.generation;
  let workspace_id = context.workspace_id;
  let workspace_fence = context.fence;
  let (doc_ids, next_cursor) =
    provider_document_page(embedded, remote, generation, workspace_id, table, cursor.as_deref()).await?;
  let doc_ids = doc_ids.into_iter().collect::<HashSet<_>>();
  let rows = sqlx::query(
    r#"SELECT state.doc_id, state.published_source_version, state.published_permission_version,
              state.published_source_exists
       FROM search_projection.document_states state
       WHERE state.generation_id = $1 AND state.workspace_id = $2 AND state.doc_id = ANY($3)
         AND state.target_source_version = state.published_source_version
         AND state.target_source_exists = state.published_source_exists
         AND state.target_permission_version = state.published_permission_version"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .bind(doc_ids.iter().cloned().collect::<Vec<_>>())
  .fetch_all(pool)
  .await
  .map_err(|error| SearchError::database("load published tuples for search history GC", error))?;
  let published = rows
    .into_iter()
    .map(|row| {
      Ok((
        row
          .try_get::<String, _>("doc_id")
          .map_err(|error| SearchError::database("decode search history document", error))?,
        (
          row
            .try_get::<i64, _>("published_source_version")
            .map_err(|error| SearchError::database("decode search history source version", error))?,
          row
            .try_get::<i64, _>("published_permission_version")
            .map_err(|error| SearchError::database("decode search history permission version", error))?,
          row
            .try_get::<bool, _>("published_source_exists")
            .map_err(|error| SearchError::database("decode search history source existence", error))?,
        ),
      ))
    })
    .collect::<SearchResult<HashMap<_, _>>>()?;
  let mut repairs = Vec::new();
  for doc_id in doc_ids {
    if !renew_workspace_lease(pool, generation.id, workspace_id, workspace_fence).await? {
      return Ok(WorkspaceStep::Continue(WorkspacePhase::Stale { table, cursor }));
    }
    if let Some((source_version, permission_version, true)) = published.get(&doc_id).copied() {
      let _ = gc_provider_document_history(
        embedded,
        remote,
        generation,
        table,
        ProjectionExpectation {
          workspace_id,
          doc_id: &doc_id,
          source_version,
          permission_version,
        },
      )
      .await;
    } else {
      repairs.push(doc_id);
    }
  }
  upsert_documents(context, repairs, true).await?;
  if let Some(next_cursor) = next_cursor {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Stale {
      table,
      cursor: Some(next_cursor),
    }));
  }
  if table == SearchTable::Doc {
    return Ok(WorkspaceStep::Continue(WorkspacePhase::Stale {
      table: SearchTable::Block,
      cursor: None,
    }));
  }
  Ok(WorkspaceStep::Complete)
}

async fn gc_provider_document_history(
  embedded: &EmbeddedSearchIndex,
  remote: Option<&dyn SearchProvider>,
  generation: &ActiveGeneration,
  table: SearchTable,
  published: ProjectionExpectation<'_>,
) -> SearchResult<()> {
  let ProjectionExpectation {
    workspace_id,
    doc_id,
    source_version,
    permission_version,
  } = published;
  match remote {
    Some(provider) => {
      provider
        .gc_document_history(
          generation.physical_table(table)?,
          workspace_id,
          doc_id,
          source_version,
          permission_version,
          WORKSPACE_GC_BATCH,
        )
        .await
    }
    None => {
      embedded
        .gc_document_history_for_generation(
          generation.id,
          table.as_str(),
          workspace_id,
          doc_id,
          (source_version, permission_version),
          WORKSPACE_GC_BATCH,
        )
        .await
    }
  }
}

async fn provider_document_page(
  embedded: &EmbeddedSearchIndex,
  remote: Option<&dyn SearchProvider>,
  generation: &ActiveGeneration,
  workspace_id: &str,
  table: SearchTable,
  cursor: Option<&str>,
) -> SearchResult<(Vec<String>, Option<String>)> {
  let mut dsl = json!({
    "query": {"term": {"workspace_id": {"value": workspace_id}}},
    "fields": ["doc_id"],
    "size": RECONCILE_BATCH,
    "sort": provider_page_sort(table, remote.is_some())
  });
  if let Some(cursor) = cursor {
    dsl["cursor"] = json!(cursor);
  }
  let result = search_provider(embedded, remote, generation, table, dsl).await?;
  let doc_ids = result
    .get("nodes")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(|node| provider_field_string(node, "doc_id"))
    .collect();
  let next_cursor = result.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
  Ok((doc_ids, next_cursor))
}

fn provider_page_sort(table: SearchTable, remote: bool) -> Value {
  if !remote {
    return json!(["doc_id", "id"]);
  }
  let mut fields = vec!["workspace_id", "doc_id", "source_version", "permission_version"];
  if table == SearchTable::Block {
    fields.push("block_id");
  }
  json!(
    fields
      .into_iter()
      .map(|field| json!({field: "asc"}))
      .collect::<Vec<_>>()
  )
}

fn provider_field_string(node: &Value, field: &str) -> Option<String> {
  node
    .pointer(&format!("/fields/{field}/0"))
    .and_then(Value::as_str)
    .or_else(|| node.pointer(&format!("/_source/{field}")).and_then(Value::as_str))
    .map(str::to_owned)
}

async fn search_provider(
  embedded: &EmbeddedSearchIndex,
  remote: Option<&dyn SearchProvider>,
  generation: &ActiveGeneration,
  table: SearchTable,
  dsl: Value,
) -> SearchResult<Value> {
  match remote {
    Some(remote) => remote.search(generation.physical_table(table)?, dsl).await,
    None => embedded.search_for_generation(generation.id, table.as_str(), dsl).await,
  }
}

pub(super) struct ProjectionExpectation<'a> {
  pub workspace_id: &'a str,
  pub doc_id: &'a str,
  pub source_version: i64,
  pub permission_version: i64,
}

pub(super) async fn provider_projection_matches(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&dyn SearchProvider>,
  generation: &ActiveGeneration,
  expected: ProjectionExpectation<'_>,
) -> SearchResult<bool> {
  let ProjectionExpectation {
    workspace_id,
    doc_id,
    source_version,
    permission_version,
  } = expected;
  let dsl = json!({
    "_source": ["source_version", "permission_version"],
    "fields": ["source_version", "permission_version"],
    "query": {"bool": {"must": [
      {"term": {"workspace_id": {"value": workspace_id}}},
      {"term": {"doc_id": {"value": doc_id}}},
      {"term": {"source_version": {"value": source_version}}},
      {"term": {"permission_version": {"value": permission_version}}}
    ]}},
    "size": 1,
  });
  let result = search_provider(embedded, remote, generation, SearchTable::Doc, dsl).await?;
  let Some(node) = result
    .get("nodes")
    .and_then(Value::as_array)
    .and_then(|nodes| nodes.first())
  else {
    return Ok(false);
  };
  let Some(provider_source_version) = provider_field_i64(node, "source_version") else {
    return Ok(false);
  };
  let Some(provider_permission_version) = provider_field_i64(node, "permission_version") else {
    return Ok(false);
  };
  if provider_source_version != source_version || provider_permission_version != permission_version {
    return Ok(false);
  }

  let generation_id = generation.id.to_string();
  if remote.is_some() {
    let id = projection_external_id(
      SearchTable::Doc,
      &generation_id,
      workspace_id,
      doc_id,
      None,
      source_version,
      permission_version,
    )?;
    if node.get("id").and_then(Value::as_str) != Some(&id) {
      return Ok(false);
    }
  }

  let Some((_, blocks)) = project_document(pool, workspace_id, doc_id).await? else {
    return Ok(false);
  };
  let mut expected_ids = HashSet::with_capacity(blocks.len());
  for block in &blocks {
    let block_id = block.payload.get("block_id").and_then(Value::as_str);
    let id = if remote.is_some() {
      projection_external_id(
        SearchTable::Block,
        &generation_id,
        workspace_id,
        doc_id,
        block_id,
        source_version,
        permission_version,
      )?
    } else {
      block_id
        .ok_or_else(|| SearchError::invalid_state("Missing projection block ID"))?
        .to_owned()
    };
    expected_ids.insert(id);
  }
  let expected_total = expected_ids.len() as u64;
  let mut cursor = None;
  loop {
    let mut dsl = json!({
        "_source": ["block_id", "source_version", "permission_version"],
        "fields": ["block_id", "source_version", "permission_version"],
        "query": {"bool": {"must": [
          {"term": {"workspace_id": {"value": workspace_id}}},
          {"term": {"doc_id": {"value": doc_id}}},
          {"term": {"source_version": {"value": source_version}}},
          {"term": {"permission_version": {"value": permission_version}}}
        ]}},
        "size": RECONCILE_BATCH,
        "sort": provider_page_sort(SearchTable::Block, remote.is_some()),
    });
    if let Some(cursor) = &cursor {
      dsl["cursor"] = json!(cursor);
    }
    let block_result = search_provider(embedded, remote, generation, SearchTable::Block, dsl).await?;
    if block_result.get("total").and_then(Value::as_u64) != Some(expected_total) {
      return Ok(false);
    }
    let Some(nodes) = block_result.get("nodes").and_then(Value::as_array) else {
      return Ok(false);
    };
    for node in nodes {
      let id = if remote.is_some() {
        node.get("id").and_then(Value::as_str).map(str::to_owned)
      } else {
        provider_field_string(node, "block_id")
      };
      if provider_field_i64(node, "source_version") != Some(source_version)
        || provider_field_i64(node, "permission_version") != Some(permission_version)
        || !id.is_some_and(|id| expected_ids.remove(&id))
      {
        return Ok(false);
      }
    }
    if expected_ids.is_empty() {
      return Ok(true);
    }
    let next_cursor = block_result
      .get("nextCursor")
      .and_then(Value::as_str)
      .map(str::to_owned);
    if nodes.is_empty() || next_cursor.is_none() || next_cursor == cursor {
      return Ok(false);
    }
    cursor = next_cursor;
  }
}

fn provider_field_i64(node: &Value, field: &str) -> Option<i64> {
  node
    .pointer(&format!("/fields/{field}/0"))
    .and_then(Value::as_i64)
    .or_else(|| node.pointer(&format!("/_source/{field}")).and_then(Value::as_i64))
}
