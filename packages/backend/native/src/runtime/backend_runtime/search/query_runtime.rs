use std::{
  collections::{BTreeMap, BTreeSet},
  sync::atomic::Ordering,
};

use sqlx::Row;
use tokio::time::Instant;

use super::{
  ActiveGeneration, AuthorizedSearchScope, BOOST_AVAILABLE_AT, DocReadScope, LegacyWorkspace,
  PERMISSION_BOOST_AVAILABLE_AT, RuntimeAggregateRequest, RuntimeSearchRequest, SearchActor, SearchRuntime,
  SearchTable, candidates, compile, compile_aggregate, is_ordinary_workspace_doc, load_legacy_workspace,
  retain_visible_nodes, workspace_lifecycle_completed,
};
use crate::runtime::{RuntimeError, RuntimeResult};

const SEARCH_CANDIDATE_PAGE_BUDGET: usize = 3;

impl SearchRuntime {
  pub(in crate::runtime::backend_runtime) async fn search_authorized(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    request: RuntimeSearchRequest,
  ) -> RuntimeResult<serde_json::Value> {
    for attempt in 0..=1 {
      let scope = self
        .authorizer
        .authorize_search(
          &SearchActor::User {
            user_id: actor_user_id.to_string(),
          },
          workspace_id,
        )
        .await?;
      let legacy = self.legacy_query_view(workspace_id).await?;
      let mut request = request.clone();
      if let Some(legacy) = &legacy {
        translate_legacy_query_ids(legacy, &mut request.queries);
      }
      let request = request.into_search_request()?;
      let (generation, required_permission_version) = self.query_gate(workspace_id, legacy.is_none()).await?;
      let dsl = compile(&request, &scope)?;
      let result = self
        .execute_visible_search(&generation, actor_user_id, &scope, legacy.as_ref(), request.table, dsl)
        .await?;
      if self
        .query_snapshot_is_current(workspace_id, generation.id, required_permission_version)
        .await?
      {
        return Ok(result);
      }
      if attempt == 1 {
        return Err(RuntimeError::SearchPermissionSyncing);
      }
    }
    unreachable!()
  }

  pub(super) async fn execute_visible_search(
    &self,
    generation: &ActiveGeneration,
    actor_user_id: &str,
    scope: &AuthorizedSearchScope,
    legacy: Option<&LegacyWorkspace>,
    table: SearchTable,
    mut dsl: serde_json::Value,
  ) -> RuntimeResult<serde_json::Value> {
    let limit = dsl.get("size").and_then(serde_json::Value::as_u64).unwrap_or(10) as usize;
    let mut result = serde_json::json!({"total":0,"nodes":[],"nextCursor":null});
    for _ in 0..SEARCH_CANDIDATE_PAGE_BUDGET {
      let mut page = self.execute_search(generation, table, dsl.clone()).await?;
      self
        .retain_canonically_visible(generation, actor_user_id, scope, legacy, &mut page)
        .await?;
      let next_cursor = page.get("nextCursor").cloned().unwrap_or(serde_json::Value::Null);
      let nodes = page
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| RuntimeError::invalid_state("invalid provider response"))?;
      result["nodes"]
        .as_array_mut()
        .expect("search result nodes are initialized")
        .append(nodes);
      let returned = result["nodes"]
        .as_array()
        .expect("search result nodes are initialized")
        .len();
      result["total"] = serde_json::json!(returned);
      result["nextCursor"] = next_cursor.clone();
      let Some(cursor) = next_cursor.as_str() else {
        break;
      };
      if returned >= limit || limit == 0 {
        break;
      }
      dsl
        .as_object_mut()
        .expect("compiled search DSL is an object")
        .remove("from");
      dsl["cursor"] = serde_json::json!(cursor);
      dsl["size"] = serde_json::json!(limit - returned);
    }
    Ok(result)
  }

  pub(super) async fn retain_canonically_visible(
    &self,
    generation: &ActiveGeneration,
    actor_user_id: &str,
    scope: &AuthorizedSearchScope,
    legacy: Option<&LegacyWorkspace>,
    result: &mut serde_json::Value,
  ) -> RuntimeResult<()> {
    let workspace_id = &scope.workspace_id;
    let candidate_tuples = candidates(result)?;
    let doc_ids = candidate_tuples
      .iter()
      .filter(|candidate| is_ordinary_workspace_doc(workspace_id, &candidate.doc_id))
      .map(|candidate| candidate.doc_id.clone())
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect::<Vec<_>>();
    if doc_ids.is_empty() {
      return retain_visible_nodes(result, &BTreeSet::new());
    }
    let legacy_visible = legacy.map(LegacyWorkspace::active_doc_ids);
    let rows = sqlx::query(
      r#"SELECT state.doc_id,state.published_source_version,state.published_permission_version
         FROM search_projection.document_states state
         LEFT JOIN workspace_pages page
           ON page.workspace_id=state.workspace_id AND page.page_id=state.doc_id
         WHERE state.generation_id=$1 AND state.workspace_id=$2
           AND state.doc_id=ANY($3) AND state.published_source_exists
           AND ($4 OR page.lifecycle_state IS NULL)
           AND (EXISTS(SELECT 1 FROM snapshots source WHERE source.workspace_id=state.workspace_id AND source.guid=state.doc_id)
             OR EXISTS(SELECT 1 FROM updates source WHERE source.workspace_id=state.workspace_id AND source.guid=state.doc_id))
           AND state.last_error IS NULL"#,
    )
    .bind(generation.id)
    .bind(workspace_id)
    .bind(&doc_ids)
    .bind(legacy.is_some())
    .fetch_all(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("load published search document states", error))?;
    let mut published = rows
      .into_iter()
      .map(|row| {
        let doc_id: String = row
          .try_get("doc_id")
          .map_err(|error| RuntimeError::database("decode published search document", error))?;
        let source_version: i64 = row
          .try_get("published_source_version")
          .map_err(|error| RuntimeError::database("decode published search source version", error))?;
        let permission_version: i64 = row
          .try_get("published_permission_version")
          .map_err(|error| RuntimeError::database("decode published search permission version", error))?;
        Ok((doc_id, (source_version, permission_version)))
      })
      .collect::<RuntimeResult<BTreeMap<_, _>>>()?;
    if let Some(ids) = &legacy_visible {
      published.retain(|id, _| ids.contains(id));
    }
    let current_doc_ids = candidate_tuples
      .iter()
      .filter(|candidate| {
        published.get(&candidate.doc_id) == Some(&(candidate.source_version, candidate.permission_version))
      })
      .map(|candidate| candidate.doc_id.clone())
      .collect::<BTreeSet<_>>();
    let missing_published = candidate_tuples
      .iter()
      .filter(|candidate| !published.contains_key(&candidate.doc_id))
      .count() as u64;
    let projection_mismatch = candidate_tuples
      .iter()
      .filter(|candidate| {
        published
          .get(&candidate.doc_id)
          .is_some_and(|tuple| *tuple != (candidate.source_version, candidate.permission_version))
      })
      .count() as u64;
    let readable = if matches!(scope.docs, DocReadScope::ProjectedAcl(_)) {
      self
        .authorizer
        .filter_readable_docs(workspace_id, actor_user_id, current_doc_ids.iter().cloned().collect())
        .await?
    } else {
      current_doc_ids.clone()
    };
    self
      .observability
      .missing_published
      .fetch_add(missing_published, Ordering::Relaxed);
    self
      .observability
      .projection_mismatch
      .fetch_add(projection_mismatch, Ordering::Relaxed);
    self.observability.canonical_permission.fetch_add(
      current_doc_ids.len().saturating_sub(readable.len()) as u64,
      Ordering::Relaxed,
    );
    let visible = candidate_tuples
      .into_iter()
      .filter(|candidate| {
        readable.contains(&candidate.doc_id)
          && published.get(&candidate.doc_id) == Some(&(candidate.source_version, candidate.permission_version))
      })
      .collect::<BTreeSet<_>>();
    retain_visible_nodes(result, &visible)?;
    Ok(())
  }

  pub(in crate::runtime::backend_runtime) async fn aggregate_authorized(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    request: RuntimeAggregateRequest,
  ) -> RuntimeResult<serde_json::Value> {
    for attempt in 0..=1 {
      let scope = self
        .authorizer
        .authorize_search(
          &SearchActor::User {
            user_id: actor_user_id.to_string(),
          },
          workspace_id,
        )
        .await?;
      let legacy = self.legacy_query_view(workspace_id).await?;
      let mut request = request.clone();
      if let Some(legacy) = &legacy {
        translate_legacy_query_ids(legacy, &mut request.queries);
      }
      let request = request.into_aggregate_request()?;
      let (generation, required_permission_version) = self.query_gate(workspace_id, legacy.is_none()).await?;
      let dsl = compile_aggregate(&request, &scope)?;
      let mut result = self.execute_aggregate(&generation, request.table, dsl).await?;
      self
        .retain_canonically_visible(&generation, actor_user_id, &scope, legacy.as_ref(), &mut result)
        .await?;
      if self
        .query_snapshot_is_current(workspace_id, generation.id, required_permission_version)
        .await?
      {
        return Ok(result);
      }
      if attempt == 1 {
        return Err(RuntimeError::SearchPermissionSyncing);
      }
    }
    unreachable!()
  }

  async fn legacy_query_view(&self, workspace_id: &str) -> RuntimeResult<Option<LegacyWorkspace>> {
    load_legacy_workspace(&self.pool, workspace_id).await
  }

  async fn execute_search(
    &self,
    generation: &ActiveGeneration,
    table: SearchTable,
    dsl: serde_json::Value,
  ) -> RuntimeResult<serde_json::Value> {
    let started = Instant::now();
    let result = if let Some(remote) = &self.remote {
      remote.search(generation.physical_table(table)?, dsl).await
    } else if !self.embedded.has_generation(generation.id).await {
      Err(RuntimeError::SearchIndexNotReady)
    } else {
      match serde_json::to_string(&dsl).map_err(|error| RuntimeError::json("encode embedded search", error)) {
        Ok(dsl) => match self
          .embedded
          .search_for_generation(generation.id, table.as_str().to_string(), dsl)
          .await
        {
          Ok(result) => {
            serde_json::from_str(&result).map_err(|error| RuntimeError::json("decode embedded search", error))
          }
          Err(error) => Err(error.into()),
        },
        Err(error) => Err(error),
      }
    };
    self.observe_provider_request(started);
    if matches!(&result, Err(RuntimeError::SearchProviderUnavailable)) {
      self.provider_needs_recheck.store(true, Ordering::Relaxed);
    }
    result
  }

  async fn execute_aggregate(
    &self,
    generation: &ActiveGeneration,
    table: SearchTable,
    dsl: serde_json::Value,
  ) -> RuntimeResult<serde_json::Value> {
    let started = Instant::now();
    let result = if let Some(remote) = &self.remote {
      remote.aggregate(generation.physical_table(table)?, dsl).await
    } else if !self.embedded.has_generation(generation.id).await {
      Err(RuntimeError::SearchIndexNotReady)
    } else {
      match serde_json::to_string(&dsl).map_err(|error| RuntimeError::json("encode embedded aggregate", error)) {
        Ok(dsl) => match self
          .embedded
          .aggregate_for_generation(generation.id, table.as_str().to_string(), dsl)
          .await
        {
          Ok(result) => {
            serde_json::from_str(&result).map_err(|error| RuntimeError::json("decode embedded aggregate", error))
          }
          Err(error) => Err(error.into()),
        },
        Err(error) => Err(error),
      }
    };
    self.observe_provider_request(started);
    if matches!(&result, Err(RuntimeError::SearchProviderUnavailable)) {
      self.provider_needs_recheck.store(true, Ordering::Relaxed);
    }
    let mut value: serde_json::Value = result?;
    if let Some(buckets) = value.get_mut("buckets").and_then(serde_json::Value::as_array_mut) {
      for bucket in buckets {
        let hits = bucket
          .as_object_mut()
          .and_then(|bucket| bucket.remove("hits"))
          .unwrap_or_else(|| serde_json::json!([]));
        bucket["hits"] = serde_json::json!({"nodes":hits});
      }
    }
    Ok(value)
  }

  fn observe_provider_request(&self, started: Instant) {
    self.observability.provider_requests.fetch_add(1, Ordering::Relaxed);
    self.observability.provider_latency_micros.fetch_add(
      started.elapsed().as_micros().min(u64::MAX as u128) as u64,
      Ordering::Relaxed,
    );
  }

  async fn query_gate(&self, workspace_id: &str, inventory_active: bool) -> RuntimeResult<(ActiveGeneration, i64)> {
    if inventory_active {
      let mut connection = self
        .pool
        .acquire()
        .await
        .map_err(|error| RuntimeError::database("load search migration boundary", error))?;
      if !workspace_lifecycle_completed(&mut connection, workspace_id).await? {
        return Err(RuntimeError::SearchIndexNotReady);
      }
    }
    let (generation, is_building) = self.queryable_generation().await?;
    let row = sqlx::query(
      r#"SELECT covered,required_permission_version,applied_permission_version,last_error
         FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2"#,
    )
    .bind(generation.id)
    .bind(workspace_id)
    .fetch_optional(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("load search workspace gate", error))?;
    let Some(row) = row else {
      if is_building {
        self
          .boost_workspace_for_query(generation.id, workspace_id, BOOST_AVAILABLE_AT, true)
          .await;
      }
      return Err(RuntimeError::SearchIndexNotReady);
    };
    let covered: bool = row
      .try_get("covered")
      .map_err(|error| RuntimeError::database("decode search coverage", error))?;
    let required: i64 = row
      .try_get("required_permission_version")
      .map_err(|error| RuntimeError::database("decode search required permission", error))?;
    let applied: i64 = row
      .try_get("applied_permission_version")
      .map_err(|error| RuntimeError::database("decode search applied permission", error))?;
    let last_error: Option<String> = row
      .try_get("last_error")
      .map_err(|error| RuntimeError::database("decode search workspace error", error))?;
    if last_error.is_some() {
      return Err(RuntimeError::SearchIndexFailed(
        "search_workspace_reconcile_failed".to_string(),
      ));
    }
    if !covered {
      if is_building {
        self
          .boost_workspace_for_query(generation.id, workspace_id, BOOST_AVAILABLE_AT, false)
          .await;
      }
      return Err(RuntimeError::SearchIndexNotReady);
    }
    if required > applied {
      if is_building {
        self
          .boost_workspace_for_query(generation.id, workspace_id, PERMISSION_BOOST_AVAILABLE_AT, false)
          .await;
      }
      return Err(RuntimeError::SearchPermissionSyncing);
    }
    Ok((generation, required))
  }

  async fn boost_workspace_for_query(
    &self,
    generation_id: uuid::Uuid,
    workspace_id: &str,
    boost_at: &str,
    row_missing: bool,
  ) {
    if row_missing {
      let _ = sqlx::query(
        r#"INSERT INTO search_projection.workspace_states
             (generation_id, workspace_id, target_root_revision, available_at)
           SELECT $1, $2, nextval('search_projection.source_mutation_version'), $3::timestamptz
           WHERE EXISTS (SELECT 1 FROM workspaces WHERE id=$2)
             AND EXISTS (
               SELECT 1 FROM search_projection.generations
               WHERE id=$1 AND state='building' AND scan_high_water_sid IS NOT NULL
             )
             AND NOT EXISTS (
               SELECT 1 FROM search_projection.workspace_states
               WHERE generation_id=$1 AND workspace_id=$2
             )
           ON CONFLICT DO NOTHING"#,
      )
      .bind(generation_id)
      .bind(workspace_id)
      .bind(boost_at)
      .execute(&self.pool)
      .await;
      return;
    }
    let _ = sqlx::query(
      r#"UPDATE search_projection.workspace_states state
         SET available_at=LEAST(state.available_at, $3::timestamptz),
             pending_scope=CASE
               WHEN state.pending_scope <> 'none' THEN state.pending_scope
               WHEN NOT state.covered THEN 'workspace'
               WHEN NOT EXISTS (
                 SELECT 1 FROM search_projection.document_states document
                 WHERE document.generation_id=state.generation_id
                   AND document.workspace_id=state.workspace_id
                   AND document.last_error IS NULL
                   AND document.target_permission_version <> document.published_permission_version
               ) THEN 'workspace'
               ELSE state.pending_scope END,
             updated_at=now()
         WHERE state.generation_id=$1 AND state.workspace_id=$2
           AND state.last_error IS NULL
           AND (NOT state.covered OR state.required_permission_version > state.applied_permission_version)
           AND state.available_at > $3::timestamptz"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(boost_at)
    .execute(&self.pool)
    .await;
  }

  pub(super) async fn query_snapshot_is_current(
    &self,
    workspace_id: &str,
    generation_id: uuid::Uuid,
    permission_version: i64,
  ) -> RuntimeResult<bool> {
    sqlx::query_scalar(
      r#"SELECT EXISTS(
           SELECT 1 FROM search_projection.generations generation
           JOIN search_projection.workspace_states state ON state.generation_id=generation.id
           WHERE generation.id=$1 AND state.workspace_id=$2
             AND generation.state IN ('building','active')
             AND state.covered=true
             AND state.last_error IS NULL
             AND state.required_permission_version=$3
             AND state.applied_permission_version >= $3
         )"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(permission_version)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("recheck search query snapshot", error))
  }
}

fn translate_legacy_query_ids(legacy: &LegacyWorkspace, queries: &mut [super::types::RuntimeSearchQuery]) {
  for query in queries {
    if matches!(query.field.as_deref(), Some("doc_id" | "docId"))
      && let Some(id) = query.match_value.as_mut()
      && let Some(physical) = legacy.aliases.get(id)
    {
      *id = physical.clone();
    }
  }
}
