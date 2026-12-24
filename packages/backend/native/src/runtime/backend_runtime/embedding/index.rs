use sqlx::PgPool;
use uuid::Uuid;

use super::{EmbeddingTarget, RuntimeError, RuntimeResult, WorkspaceEmbeddingState};

pub(super) async fn sync_workspace(
  pool: &PgPool,
  workspace_id: &str,
  enabled: bool,
  target: Option<EmbeddingTarget>,
) -> RuntimeResult<(WorkspaceEmbeddingState, bool)> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("sync embedding workspace transaction failed", error))?;
  sqlx::query(
    r#"
    INSERT INTO embedding_workspace_states (workspace_id, runtime_state)
    VALUES ($1, 'unavailable')
    ON CONFLICT (workspace_id) DO NOTHING
    "#,
  )
  .bind(workspace_id)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("create embedding workspace state failed", error))?;
  let current = sqlx::query_as::<_, WorkspaceEmbeddingState>(
    "SELECT workspace_id, active_index_id, index_epoch, runtime_state, reason_code FROM embedding_workspace_states \
     WHERE workspace_id=$1 FOR UPDATE",
  )
  .bind(workspace_id)
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding workspace state failed", error))?;
  let old_index = current.active_index_id;

  let (active_index, runtime_state, reason_code, probe_due) = if !enabled {
    (None, "disabled", Some("workspace_embedding_disabled"), false)
  } else if let Some(target) = target {
    let activation = sqlx::query_as::<_, (Uuid, bool)>(
      r#"
      INSERT INTO embedding_indexes (
        id, workspace_id, fingerprint, route_source, provider, model_id,
        endpoint_fingerprint, contract_version, health_status
      )
      VALUES ($1, $2, $3, $4, $5, $6, $7, 1, CASE WHEN $4 = 'managed' THEN 'ready' ELSE 'pending' END)
      ON CONFLICT (workspace_id, fingerprint) DO UPDATE
      SET inactive_at = NULL, activated_at = now(), updated_at = now(),
          health_status = CASE
            WHEN embedding_indexes.route_source = 'managed' AND embedding_indexes.health_status = 'pending'
            THEN 'ready' ELSE embedding_indexes.health_status END,
          probe_lease_owner = CASE
            WHEN embedding_indexes.route_source = 'managed' AND embedding_indexes.health_status = 'pending'
            THEN NULL ELSE embedding_indexes.probe_lease_owner END,
          probe_lease_until = CASE
            WHEN embedding_indexes.route_source = 'managed' AND embedding_indexes.health_status = 'pending'
            THEN NULL ELSE embedding_indexes.probe_lease_until END
      WHERE embedding_indexes.inactive_at IS NOT NULL
      RETURNING id, route_source = 'byok'
        AND (probe_lease_until IS NULL OR probe_lease_until <= statement_timestamp())
        AND (health_status = 'pending' OR (health_status = 'retry_wait'
          AND (next_probe_at IS NULL OR next_probe_at <= statement_timestamp())))
      "#,
    )
    .bind(Uuid::new_v4())
    .bind(workspace_id)
    .bind(&target.fingerprint)
    .bind(target.route_source)
    .bind(target.provider)
    .bind(target.model_id)
    .bind(target.endpoint_fingerprint)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("upsert embedding index failed", error))?;
    let (id, probe_due) = if let Some(activation) = activation {
      activation
    } else {
      let id = sqlx::query_scalar("SELECT id FROM embedding_indexes WHERE workspace_id=$1 AND fingerprint=$2")
        .bind(workspace_id)
        .bind(&target.fingerprint)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| RuntimeError::database("load embedding index failed", error))?;
      (id, false)
    };
    (Some(id), "active", None, probe_due)
  } else {
    (None, "unavailable", Some("embedding_route_unavailable"), false)
  };

  if old_index != active_index {
    if let Some(old_index) = old_index {
      sqlx::query("UPDATE embedding_indexes SET inactive_at = now(), updated_at = now() WHERE id = $1")
        .bind(old_index)
        .execute(&mut *transaction)
        .await
        .map_err(|error| RuntimeError::database("deactivate embedding index failed", error))?;
    }
    if let Some(active_index) = active_index {
      sqlx::query(
        r#"
        INSERT INTO embedding_projections (source_id, index_id, status, priority, last_error_code)
        SELECT id, $2,
          CASE
            WHEN source_kind = 'document' AND document_projection->>'skipReason' IS NOT NULL THEN 'failed'
            ELSE 'pending'
          END,
          CASE source_kind WHEN 'artifact' THEN 200 ELSE 100 END,
          CASE
            WHEN source_kind = 'document' THEN document_projection->>'skipReason'
            ELSE NULL
          END
        FROM embedding_sources
        WHERE workspace_id = $1 AND deleted_at IS NULL
        ON CONFLICT (source_id, index_id) DO NOTHING
        "#,
      )
      .bind(workspace_id)
      .bind(active_index)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("reconcile embedding projections failed", error))?;
    }
  }

  let state = if old_index == active_index
    && current.runtime_state == runtime_state
    && current.reason_code.as_deref() == reason_code
  {
    current
  } else {
    sqlx::query_as::<_, WorkspaceEmbeddingState>(
      r#"
      UPDATE embedding_workspace_states
      SET active_index_id = $2,
          index_epoch = index_epoch + CASE WHEN active_index_id IS DISTINCT FROM $2 THEN 1 ELSE 0 END,
          runtime_state = $3,
          reason_code = $4,
          changed_at = now()
      WHERE workspace_id = $1
      RETURNING workspace_id, active_index_id, index_epoch, runtime_state, reason_code
      "#,
    )
    .bind(workspace_id)
    .bind(active_index)
    .bind(runtime_state)
    .bind(reason_code)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("update embedding workspace state failed", error))?
  };
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("sync embedding workspace commit failed", error))?;
  Ok((state, probe_due))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::runtime::backend_runtime::embedding::{claim_index_probe, store};

  fn target(fingerprint: &str) -> EmbeddingTarget {
    EmbeddingTarget {
      fingerprint: fingerprint.to_string(),
      route_source: "byok".to_string(),
      provider: "openai".to_string(),
      model_id: "embedding-model".to_string(),
      endpoint_fingerprint: "endpoint".to_string(),
    }
  }

  async fn probe_facts(pool: &PgPool, indexes: &[Uuid]) -> Vec<serde_json::Value> {
    sqlx::query_scalar("SELECT to_jsonb(fact) FROM embedding_indexes fact WHERE id=ANY($1) ORDER BY id")
      .bind(indexes)
      .fetch_all(pool)
      .await
      .unwrap()
  }

  async fn edit_indexes(pool: &PgPool, ids: &[Uuid], fields: &str) -> anyhow::Result<()> {
    sqlx::query(&format!("UPDATE embedding_indexes SET {fields} WHERE id=ANY($1)"))
      .bind(ids)
      .execute(pool)
      .await?;
    Ok(())
  }

  #[tokio::test]
  async fn managed_probes_fence_stale_leases_and_recover_only_unlocked_route_peers() -> anyhow::Result<()> {
    use sqlx::Executor;

    use super::super::release_index_probe;

    let Ok(url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&url).await?;
    assert!(
      crate::runtime::migrations::migrate_embedding_tables(&pool)
        .await
        .enabled
    );
    let mut route = target(&Uuid::new_v4().to_string());
    route.route_source = "managed".into();
    let workspaces = [(); 7].map(|()| Uuid::new_v4().to_string());
    let mut ids = Vec::new();
    for workspace in &workspaces {
      let (state, due) = sync_workspace(&pool, workspace, true, Some(route.clone())).await?;
      assert!(!due);
      ids.push(state.active_index_id.unwrap());
    }
    assert!(
      probe_facts(&pool, &ids)
        .await
        .iter()
        .all(|fact| fact["health_status"] == "ready")
    );
    let [first, peer, staggered, future, legacy, leased, locked]: [Uuid; 7] = ids.clone().try_into().unwrap();
    sqlx::query(
      "UPDATE embedding_indexes SET health_status=fixture.status,
      next_probe_at=now()+fixture.delay * interval '1 second'
      FROM unnest($1::uuid[],ARRAY[-20,-10,3600,86400,0,86400,7200],
        ARRAY['retry_wait','retry_wait','retry_wait','retry_wait','pending','retry_wait','retry_wait']) \
       fixture(id,delay,status)
      WHERE embedding_indexes.id=fixture.id",
    )
    .bind(&ids)
    .execute(&pool)
    .await?;
    pool
      .execute(
        "INSERT INTO runtime_states(purpose,token_hash,payload,expires_at)
      VALUES('embedding:control','pause','{}',now()+interval '1 hour')",
      )
      .await?;
    let facts = || probe_facts(&pool, &ids);
    let before = facts().await;
    let claim = |owner| claim_index_probe(&pool, owner);
    assert!(claim("paused").await?.is_none());
    assert!(store::gc(&pool, false, true).await?.normalized.is_none());
    assert_eq!(facts().await, before);
    pool
      .execute("DELETE FROM runtime_states WHERE purpose='embedding:control' AND token_hash='pause'")
      .await?;
    let (left, right) = tokio::try_join!(claim("left"), claim("right"))?;
    assert_ne!(left.is_some(), right.is_some());
    let stale = left.or(right).unwrap();
    assert_eq!((stale.id, stale.route_source.as_str()), (first, "managed"));
    let active_lease = "probe_lease_owner='peer',probe_lease_until=now()+interval '1 hour'";
    edit_indexes(
      &pool,
      &[first],
      "probe_lease_until=now()-interval '1 second',failure_count=12",
    )
    .await?;
    edit_indexes(&pool, &[leased], active_lease).await?;
    assert!(claim("blocked").await?.is_none());
    let before = facts().await;
    store::complete_index_probe(&pool, &stale).await?;
    store::fail_index_probe(&pool, &stale, "provider_unavailable", true).await?;
    release_index_probe(&pool, &stale).await?;
    assert_eq!(facts().await, before);

    edit_indexes(&pool, &[leased], "probe_lease_owner=NULL,probe_lease_until=NULL").await?;
    let current = claim("current").await?.unwrap();
    assert_eq!(current.id, first);
    let untouched = probe_facts(&pool, &[future, locked]).await;
    let mut blocker = pool.begin().await?;
    sqlx::query("SELECT id FROM embedding_indexes WHERE id=$1 FOR UPDATE")
      .bind(locked)
      .execute(&mut *blocker)
      .await?;
    store::fail_index_probe(&pool, &current, "provider_unavailable", true).await?;
    assert_eq!(probe_facts(&pool, &[future, locked]).await, untouched);
    let deadline = probe_facts(&pool, &[first]).await[0]["next_probe_at"].clone();
    for fact in probe_facts(&pool, &[peer, staggered]).await {
      assert_eq!(fact["last_error_code"], "provider_unavailable");
      assert_eq!(fact["failure_count"], 0);
      assert!(fact["next_probe_at"].as_str().unwrap() < deadline.as_str().unwrap());
    }
    assert!(claim("backed-off").await?.is_none());
    edit_indexes(
      &pool,
      &[first, peer, staggered],
      "next_probe_at=next_probe_at-interval '8 hours'",
    )
    .await?;
    let recovered = claim("recovered").await?.unwrap();
    assert!([peer, staggered].contains(&recovered.id));
    edit_indexes(&pool, &[leased], active_lease).await?;
    let untouched = probe_facts(&pool, &[leased, locked, legacy]).await;
    store::complete_index_probe(&pool, &recovered).await?;
    blocker.rollback().await?;
    assert_eq!(probe_facts(&pool, &[leased, locked, legacy]).await, untouched);
    for fact in probe_facts(&pool, &[first, peer, staggered, future]).await {
      assert_eq!(fact["health_status"], "ready");
      assert_eq!(fact["failure_count"], 0);
      let cleared = [
        "next_probe_at",
        "probe_lease_owner",
        "probe_lease_until",
        "last_error_code",
      ];
      assert!(cleared.into_iter().all(|key| fact[key].is_null()));
    }
    store::gc(&pool, false, true).await?;
    assert_eq!(probe_facts(&pool, &[legacy]).await[0]["health_status"], "ready");
    cleanup(&pool, &workspaces).await?;
    Ok(())
  }

  async fn cleanup(pool: &PgPool, workspaces: &[String]) -> anyhow::Result<()> {
    for table in ["embedding_workspace_states", "embedding_indexes"] {
      sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id=ANY($1)"))
        .bind(workspaces)
        .execute(pool)
        .await?;
    }
    Ok(())
  }

  #[tokio::test]
  async fn byok_index_switch_is_idempotent_and_probe_release_preserves_backoff() -> anyhow::Result<()> {
    use super::super::release_index_probe;
    let Ok(url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&url).await?;
    assert!(
      crate::runtime::migrations::migrate_embedding_tables(&pool)
        .await
        .enabled
    );
    let workspace = Uuid::new_v4().to_string();
    let sync = |fingerprint| sync_workspace(&pool, &workspace, true, Some(target(fingerprint)));
    let (first, due) = sync("a").await?;
    let id = first.active_index_id.unwrap();
    assert!(due);
    let versions = || {
      sqlx::query_scalar::<_, String>(
        "SELECT state.xmin::text || ':' || idx.xmin::text FROM embedding_workspace_states state
       JOIN embedding_indexes idx ON idx.id=state.active_index_id WHERE state.workspace_id=$1",
      )
      .bind(&workspace)
      .fetch_one(&pool)
    };
    let before = versions().await?;
    let (same, due) = sync("a").await?;
    assert_eq!(
      (same.active_index_id, same.index_epoch, due),
      (Some(id), first.index_epoch, false)
    );
    assert_eq!(versions().await?, before);
    let claim = |owner| claim_index_probe(&pool, owner);
    let probe = claim("cancelled").await?.unwrap();
    release_index_probe(&pool, &probe).await?;
    let facts = || async { probe_facts(&pool, &[id]).await.remove(0) };
    assert_eq!(facts().await["failure_count"], 0);
    let probe = claim("failed").await?.unwrap();
    store::fail_index_probe(&pool, &probe, "provider_unavailable", true).await?;
    assert_eq!(facts().await["health_status"], "retry_wait");
    edit_indexes(&pool, &[id], "next_probe_at=NULL").await?;
    let retry = claim("retry").await?.unwrap();
    edit_indexes(&pool, &[id], "next_probe_at=now()+interval '1 hour'").await?;
    release_index_probe(&pool, &retry).await?;
    assert!(facts().await["probe_lease_until"].is_null());
    assert!(claim("early").await?.is_none());
    edit_indexes(&pool, &[id], "next_probe_at=NULL").await?;
    store::complete_index_probe(&pool, &claim("recovery").await?.unwrap()).await?;
    assert_eq!(facts().await["health_status"], "ready");

    let (second, due) = sync("b").await?;
    assert!(due);
    assert_ne!(second.active_index_id, Some(id));
    assert_eq!(second.index_epoch, first.index_epoch + 1);
    let (restored, due) = sync("a").await?;
    assert_eq!(
      (restored.active_index_id, restored.index_epoch, due),
      (Some(id), second.index_epoch + 1, false)
    );
    let (restored, due) = sync("b").await?;
    assert_eq!((restored.active_index_id, due), (second.active_index_id, true));
    let (disabled, _) = sync_workspace(&pool, &workspace, false, None).await?;
    assert_eq!(
      (disabled.runtime_state.as_str(), disabled.active_index_id),
      ("disabled", None)
    );
    cleanup(&pool, &[workspace]).await
  }
}
