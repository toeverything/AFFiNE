use super::*;

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn embedding_health(&self) -> Result<EmbeddingHealth> {
    let mut health = self
      .embedding_health
      .read()
      .map(|health| health.clone())
      .map_err(|_| napi_error("embedding health lock poisoned"))?;
    if health.enabled {
      let paused = if health.worker_running {
        self
          .embedding_telemetry
          .paused
          .load(std::sync::atomic::Ordering::Relaxed)
      } else {
        let cold_pause = embedding::WorkerSettings::cold_pause_from_environment().map_err(to_napi_error)?;
        cold_pause
          || embedding::database_paused(&self.pool().await.map_err(to_napi_error)?)
            .await
            .map_err(to_napi_error)?
      };
      if paused {
        health.state = "paused".to_string();
        health.reason = Some("ops_paused".to_string());
      }
    }
    Ok(health)
  }

  #[napi]
  pub fn embedding_enabled(&self) -> bool {
    self.embedding_health.read().is_ok_and(|health| health.enabled)
  }

  #[napi]
  pub fn embedding_worker_metrics(&self) -> types::RuntimeEmbeddingWorkerMetrics {
    self.embedding_telemetry.snapshot()
  }

  #[napi]
  pub fn set_embedding_metrics_enabled(&self, enabled: bool) {
    self.embedding_telemetry.set_enabled(enabled);
  }

  #[napi]
  pub async fn sync_embedding_state(
    &self,
    input: types::SyncEmbeddingStateInput,
  ) -> Result<types::RuntimeEmbeddingWorkspaceState> {
    let priority = input.priority.unwrap_or(100);
    if !(0..=1000).contains(&priority) {
      return Err(napi_error("embedding_priority_invalid"));
    }
    if input
      .wait_for_ready_ms
      .is_some_and(|wait_ms| wait_ms == 0 || wait_ms > 120_000)
    {
      return Err(napi_error("embedding_wait_timeout_invalid"));
    }
    let embedding = self.embedding_service().await?;
    let target = if input.enabled {
      match self.resolve_background_embedding_target(&input.workspace_id).await {
        Ok(target) => Some(embedding::EmbeddingTarget {
          fingerprint: target.fingerprint,
          route_source: target.route_source.to_string(),
          provider: target.provider,
          model_id: target.model_id,
          endpoint_fingerprint: target.endpoint_fingerprint,
        }),
        Err(RuntimeError::InvalidState(reason) | RuntimeError::InvalidInput(reason))
          if matches!(
            reason.as_str(),
            "embedding_route_unavailable"
              | "no_compatible_target"
              | "managed_preset_unavailable"
              | "byok_disabled"
              | "copilot_disabled"
          ) =>
        {
          None
        }
        Err(error) => return Err(to_napi_error(error)),
      }
    } else {
      None
    };
    let state = embedding
      .sync_workspace(&input.workspace_id, input.enabled, target)
      .await
      .map_err(to_napi_error)?;
    if let Some(documents) = input.documents {
      if input.wait_for_ready_ms.is_some() && state.active_index_id.is_none() {
        return Err(napi_error("embedding_selected_sources_unavailable"));
      }
      embedding
        .sync_documents(&input.workspace_id, &documents, priority)
        .await
        .map_err(to_napi_error)?;
      if let Some(wait_ms) = input.wait_for_ready_ms {
        embedding
          .wait_for_documents(
            &input.workspace_id,
            &documents,
            Duration::from_millis(u64::from(wait_ms)),
          )
          .await
          .map_err(to_napi_error)?;
      }
    }

    Ok(types::RuntimeEmbeddingWorkspaceState {
      workspace_id: state.workspace_id,
      active_index_id: state.active_index_id.map(|id| id.to_string()),
      index_epoch: state.index_epoch,
      runtime_state: state.runtime_state,
      reason_code: state.reason_code,
    })
  }

  #[napi]
  pub async fn embedding_queue_sample(&self) -> Result<types::RuntimeEmbeddingQueueSample> {
    let embedding = self.embedding_service().await?;
    let (expired_leases, oldest_pending_seconds) = embedding.queue_sample().await.map_err(to_napi_error)?;
    Ok(types::RuntimeEmbeddingQueueSample {
      expired_leases,
      oldest_pending_seconds,
    })
  }

  #[napi]
  pub async fn embedding_workspace_progress(&self, workspace_id: String) -> Result<types::RuntimeEmbeddingProgress> {
    let (total, embedded) = embedding::workspace_progress(&self.pool().await?, &workspace_id)
      .await
      .map_err(to_napi_error)?;
    Ok(types::RuntimeEmbeddingProgress { total, embedded })
  }

  #[napi]
  pub async fn put_workspace_artifact(
    &self,
    input: types::PutWorkspaceArtifactInput,
    body: Buffer,
  ) -> Result<types::RuntimeWorkspaceArtifact> {
    artifact::ArtifactService::new(
      self.pool().await?,
      self.object_storage()?,
      self.embedding_schema_ready()?,
    )
    .put(input, body.to_vec())
    .await
    .map_err(to_napi_error)
  }

  #[napi]
  pub async fn ensure_workspace_blob_artifact(
    &self,
    input: types::EnsureWorkspaceBlobArtifactInput,
  ) -> Result<types::RuntimeWorkspaceArtifact> {
    artifact::ArtifactService::new(
      self.pool().await?,
      self.object_storage()?,
      self.embedding_schema_ready()?,
    )
    .alias_blob(input)
    .await
    .map_err(to_napi_error)
  }

  #[napi]
  pub async fn cleanup_unreferenced_artifacts(&self, limit: i64) -> Result<i64> {
    self.require_background()?;
    if limit <= 0 {
      return Err(napi_error("artifact cleanup limit must be positive"));
    }
    artifact::ArtifactService::new(
      self.pool().await?,
      self.object_storage()?,
      self.embedding_schema_ready()?,
    )
    .cleanup(limit)
    .await
    .map_err(to_napi_error)
  }

  #[napi]
  pub async fn set_artifact_library_owned(
    &self,
    workspace_id: String,
    artifact_id: String,
    library_owned: bool,
    display_name: Option<String>,
  ) -> Result<types::RuntimeWorkspaceArtifact> {
    artifact::ArtifactService::new(
      self.pool().await?,
      self.object_storage()?,
      self.embedding_schema_ready()?,
    )
    .set_library_owned(&workspace_id, &artifact_id, library_owned, display_name)
    .await
    .map_err(to_napi_error)
  }

  #[napi]
  pub async fn compile_turn_scope(&self, input: types::CompileScopeInput) -> Result<types::RuntimeTurnScopeSnapshot> {
    scope_compiler::ScopeCompiler::with_telemetry(
      self.pool().await?,
      self.config()?.deployment,
      self.permission_telemetry.clone(),
    )
    .compile(input)
    .await
    .map_err(to_napi_error)
  }

  #[napi]
  pub async fn read_embedding_source_content(
    &self,
    input: types::ReadEmbeddingSourceContentInput,
  ) -> Result<types::RuntimeEmbeddingSourceContent> {
    self
      .embedding_service()
      .await?
      .read_source_content(&input)
      .await
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn match_embedding_candidates(
    &self,
    input: types::MatchEmbeddingCandidatesInput,
  ) -> Result<Vec<types::RuntimeEmbeddingCandidate>> {
    self
      .embedding_service()
      .await?
      .match_candidates(&input)
      .await
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn cancel_embedding_candidate_request(&self, request_id: String) -> Result<()> {
    self
      .embedding_service()
      .await?
      .cancel_candidate_request(&request_id)
      .map_err(to_napi_error)
  }
}
