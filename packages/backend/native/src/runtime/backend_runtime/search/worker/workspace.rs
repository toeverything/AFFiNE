use std::{
  collections::HashMap,
  time::{Duration, Instant},
};

use sqlx::{PgPool, Row};

use super::{
  ActiveGeneration, DOCUMENT_LEASE_SECONDS, RECONCILE_BATCH, SearchObservability, SearchProvider, SearchTable,
  WorkspaceClaim, WorkspacePhase, WorkspaceReconcileContext, WorkspaceStep, checkpoint_workspace,
  checkpoint_workspace_after, claim_workspace, complete_workspaces_batch, converge_workspace_document_page,
  delete_workspace_state, filter_existing_sources_batch, load_workspace_active_inventory, mark_workspace_failed,
  publish_documents_batch, reconcile_documents, reconcile_stale_provider_rows, release_workspace_leases_batch,
  sweep_deleted_workspace,
};
use crate::{
  runtime::{RuntimeError, RuntimeResult},
  search_index::EmbeddedSearchIndex,
};

const MAX_DOCS_PER_CLAIM: usize = 256;
const WAVE_MAX_DOCS: usize = 128;
const SCAN_INVENTORY_SUBBATCH: usize = 16;

const DUE_DOCUMENT_PUBLICATION_BATCH_SQL: &str = r#"SELECT doc_id
     FROM search_projection.document_states
     WHERE generation_id=$1 AND workspace_id=$2 AND available_at <= now()
       AND last_error IS NULL
       AND (lease_expires_at IS NULL OR lease_expires_at <= now())
       AND (target_source_version <> published_source_version
         OR target_source_exists <> published_source_exists
         OR target_permission_version <> published_permission_version)
       AND ($3::text IS NULL OR doc_id > $3)
     ORDER BY doc_id LIMIT $4"#;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::runtime::backend_runtime::search) enum WorkspaceReconcileOutcome {
  Unclaimed,
  Progress,
  DeferredDelete,
}

#[derive(Default, Debug)]
pub(in crate::runtime::backend_runtime::search) struct WaveReconcileOutcome {
  pub(in crate::runtime::backend_runtime::search) reconciled: usize,
  pub(in crate::runtime::backend_runtime::search) deferred_deletes: u64,
}

#[allow(dead_code)]
pub(in crate::runtime::backend_runtime::search) async fn reconcile_workspace(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  workspace_id: &str,
) -> RuntimeResult<WorkspaceReconcileOutcome> {
  reconcile_workspace_with_budget(
    pool,
    embedded,
    remote,
    generation,
    workspace_id,
    false,
    Instant::now() + Duration::from_secs(20),
    None,
  )
  .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::runtime::backend_runtime::search) async fn reconcile_workspace_with_budget(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  workspace_id: &str,
  is_building: bool,
  deadline: Instant,
  observability: Option<&SearchObservability>,
) -> RuntimeResult<WorkspaceReconcileOutcome> {
  sqlx::query(
    r#"INSERT INTO search_projection.workspace_states(generation_id,workspace_id)
       VALUES ($1,$2) ON CONFLICT DO NOTHING"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("ensure search workspace state", error))?;

  let Some(claim) = claim_workspace(pool, generation.id, workspace_id).await? else {
    return Ok(WorkspaceReconcileOutcome::Unclaimed);
  };
  let outcome = reconcile_claimed_wave(
    pool,
    embedded,
    remote,
    generation,
    vec![claim],
    is_building,
    deadline,
    observability,
  )
  .await?;
  if outcome.deferred_deletes > 0 {
    Ok(WorkspaceReconcileOutcome::DeferredDelete)
  } else if outcome.reconciled > 0 {
    Ok(WorkspaceReconcileOutcome::Progress)
  } else {
    Ok(WorkspaceReconcileOutcome::Unclaimed)
  }
}

/// Reconciles a pre-claimed batch of workspaces in a wave, coalescing document
/// publications across small workspaces into a single cross-document batch
/// write while preserving single-workspace handling for special phases
/// (`Deleted`, `active` `Source` anti-entropy, and `Stale` history GC).
#[allow(clippy::too_many_arguments)]
pub(in crate::runtime::backend_runtime::search) async fn reconcile_claimed_wave(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  claims: Vec<WorkspaceClaim>,
  is_building: bool,
  deadline: Instant,
  observability: Option<&SearchObservability>,
) -> RuntimeResult<WaveReconcileOutcome> {
  if claims.is_empty() {
    return Ok(WaveReconcileOutcome::default());
  }
  let mut outcome = WaveReconcileOutcome::default();
  let mut fast_claims = Vec::new();
  let mut special_claims = Vec::new();

  for claim in claims {
    let is_fast = match &claim.progress.phase {
      WorkspacePhase::Documents { .. } => true,
      WorkspacePhase::Publications { .. } => true,
      WorkspacePhase::Source { .. } => !claim.covered,
      WorkspacePhase::Stale { .. } => !claim.covered && !claim.has_republish_or_delete_history,
      WorkspacePhase::Deleted { .. } => false,
    };
    if is_fast {
      fast_claims.push(claim);
    } else {
      special_claims.push(claim);
    }
  }

  let mut held_leases: HashMap<String, i64> = fast_claims
    .iter()
    .chain(special_claims.iter())
    .map(|claim| (claim.workspace_id.clone(), claim.fence))
    .collect();

  let wave_result: RuntimeResult<()> = async {
    if !fast_claims.is_empty() {
      let fast_reconciled = run_fast_wave(
        pool,
        embedded,
        remote,
        generation,
        fast_claims,
        is_building,
        deadline,
        observability,
        &mut held_leases,
      )
      .await?;
      outcome.reconciled += fast_reconciled;
    }

    for claim in special_claims {
      if outcome.reconciled > 0 && Instant::now() >= deadline {
        break;
      }
      let ws_id = claim.workspace_id.clone();
      let fence = claim.fence;
      let context = WorkspaceReconcileContext {
        pool,
        embedded,
        remote,
        generation,
        workspace_id: &ws_id,
        fence,
        observability,
      };
      match reconcile_claimed_workspace(&context, claim, deadline).await {
        Ok(WorkspaceReconcileOutcome::Progress) => {
          held_leases.remove(&ws_id);
          outcome.reconciled += 1;
        }
        Ok(WorkspaceReconcileOutcome::Unclaimed) => {
          held_leases.remove(&ws_id);
        }
        Ok(WorkspaceReconcileOutcome::DeferredDelete) => {
          held_leases.remove(&ws_id);
          outcome.deferred_deletes += 1;
        }
        Err(error) => return Err(error),
      }
    }
    Ok(())
  }
  .await;

  if !held_leases.is_empty() {
    let remaining = held_leases.into_iter().collect::<Vec<_>>();
    let _ = release_workspace_leases_batch(pool, generation.id, &remaining).await;
  }

  wave_result?;
  Ok(outcome)
}

enum FastClaimAction {
  Complete(WorkspaceClaim),
  Checkpoint(WorkspaceClaim, WorkspacePhase),
  RunStale(WorkspaceClaim),
}

#[allow(clippy::too_many_arguments)]
async fn flush_fast_wave_chunk(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  observability: Option<&SearchObservability>,
  pending_pub_docs: &mut Vec<(String, String)>,
  actions: &mut Vec<FastClaimAction>,
  stale_followups: &mut Vec<WorkspaceClaim>,
  held_leases: &mut HashMap<String, i64>,
  reconciled_count: &mut usize,
) -> RuntimeResult<()> {
  let mut docs_published = 0u64;
  if !pending_pub_docs.is_empty() {
    let stats = publish_documents_batch(pool, embedded, remote, generation, observability, pending_pub_docs).await?;
    docs_published = stats.published as u64;
    pending_pub_docs.clear();
  }
  if actions.is_empty() {
    if docs_published > 0
      && let Some(obs) = observability
    {
      obs.record_progress(0, docs_published);
    }
    return Ok(());
  }

  let complete_started = Instant::now();
  let mut to_complete = Vec::new();
  for action in actions.drain(..) {
    match action {
      FastClaimAction::Complete(claim) => {
        to_complete.push((
          claim.workspace_id,
          claim.progress.captured_root_revision,
          claim.progress.captured_permission_version,
          claim.fence,
        ));
      }
      FastClaimAction::Checkpoint(claim, next_phase) => {
        checkpoint_workspace(
          pool,
          generation.id,
          &claim.workspace_id,
          claim.fence,
          claim.progress.with_phase(next_phase).value(),
        )
        .await?;
        held_leases.remove(&claim.workspace_id);
        *reconciled_count += 1;
      }
      FastClaimAction::RunStale(claim) => {
        stale_followups.push(claim);
      }
    }
  }

  let mut converged = 0u64;
  if !to_complete.is_empty() {
    converged = complete_workspaces_batch(pool, generation.id, &to_complete).await?;
    for (ws_id, _, _, _) in &to_complete {
      held_leases.remove(ws_id);
    }
    *reconciled_count += to_complete.len();
  }

  if let Some(obs) = observability {
    obs.stages.complete.record(complete_started.elapsed());
    obs.record_progress(converged, docs_published);
  }
  Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_fast_wave(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  claims: Vec<WorkspaceClaim>,
  is_building: bool,
  deadline: Instant,
  observability: Option<&SearchObservability>,
  held_leases: &mut HashMap<String, i64>,
) -> RuntimeResult<usize> {
  let mut pending_pub_docs: Vec<(String, String)> = Vec::new();
  let mut actions: Vec<FastClaimAction> = Vec::new();
  let mut stale_followups: Vec<WorkspaceClaim> = Vec::new();
  let mut reconciled_count = 0usize;

  // Separate claims that need active_documents inventory scan vs pure
  // publication drain / stuck convergence.
  let mut scan_claims = Vec::new();
  let mut non_scan_claims = Vec::new();

  for claim in claims {
    match &claim.progress.phase {
      WorkspacePhase::Documents { .. } => scan_claims.push(claim),
      WorkspacePhase::Publications {
        scan_workspace: true, ..
      } => scan_claims.push(claim),
      WorkspacePhase::Source { .. } | WorkspacePhase::Stale { .. } if !claim.has_any_document_states => {
        scan_claims.push(claim);
      }
      _ => non_scan_claims.push(claim),
    }
  }

  // Handle non-scan fast claims (Publications with scan_workspace=false, stuck
  // Source/Stale with document_states).
  for claim in non_scan_claims {
    if reconciled_count > 0 && Instant::now() >= deadline {
      break;
    }
    let after_pub = match &claim.progress.phase {
      WorkspacePhase::Publications {
        after_publication_doc_id,
        ..
      } => after_publication_doc_id.clone(),
      _ => None,
    };
    let pub_rows = sqlx::query(DUE_DOCUMENT_PUBLICATION_BATCH_SQL)
      .bind(generation.id)
      .bind(&claim.workspace_id)
      .bind(&after_pub)
      .bind(RECONCILE_BATCH + 1)
      .fetch_all(pool)
      .await
      .map_err(|error| RuntimeError::database("load wave due search document publications", error))?;
    let complete = pub_rows.len() <= RECONCILE_BATCH as usize;
    let mut last_pub_id = after_pub;
    for row in pub_rows.into_iter().take(RECONCILE_BATCH as usize) {
      let doc_id: String = row
        .try_get("doc_id")
        .map_err(|error| RuntimeError::database("decode wave due document publication", error))?;
      pending_pub_docs.push((claim.workspace_id.clone(), doc_id.clone()));
      last_pub_id = Some(doc_id);
    }
    if !complete {
      actions.push(FastClaimAction::Checkpoint(
        claim,
        WorkspacePhase::Publications {
          after_publication_doc_id: last_pub_id,
          resume_after_doc_id: None,
          scan_workspace: false,
        },
      ));
    } else if claim.has_republish_or_delete_history && matches!(claim.progress.phase, WorkspacePhase::Source { .. }) {
      actions.push(FastClaimAction::RunStale(claim));
    } else {
      actions.push(FastClaimAction::Complete(claim));
    }

    if pending_pub_docs.len() >= WAVE_MAX_DOCS {
      flush_fast_wave_chunk(
        pool,
        embedded,
        remote,
        generation,
        observability,
        &mut pending_pub_docs,
        &mut actions,
        &mut stale_followups,
        held_leases,
        &mut reconciled_count,
      )
      .await?;
    }
  }

  // Drain scan_claims continuously in bounded inventory sub-batches, flushing
  // every WAVE_MAX_DOCS instead of dropping remaining claimed workspaces.
  let mut scan_iter = scan_claims.into_iter().peekable();
  while scan_iter.peek().is_some() {
    if reconciled_count > 0 && Instant::now() >= deadline {
      break;
    }
    let inv_started = Instant::now();
    let mut loaded_inventories = Vec::with_capacity(SCAN_INVENTORY_SUBBATCH);
    let mut legacy_pairs_to_check = Vec::new();
    for claim in scan_iter.by_ref().take(SCAN_INVENTORY_SUBBATCH) {
      match load_workspace_active_inventory(pool, &claim.workspace_id).await {
        Ok(inventory) => {
          if inventory.is_legacy {
            for doc_id in inventory.docs.keys() {
              legacy_pairs_to_check.push((claim.workspace_id.clone(), doc_id.clone()));
            }
          }
          loaded_inventories.push((claim, inventory));
        }
        Err(error) if error.is_permanent_search_source() => {
          mark_workspace_failed(pool, generation.id, &claim.workspace_id, claim.fence).await?;
          held_leases.remove(&claim.workspace_id);
          reconciled_count += 1;
        }
        Err(error) => return Err(error),
      }
    }

    let existing_legacy_sources = if !legacy_pairs_to_check.is_empty() {
      filter_existing_sources_batch(pool, &legacy_pairs_to_check).await?
    } else {
      std::collections::HashSet::new()
    };

    if let Some(obs) = observability {
      obs.stages.inventory.record(inv_started.elapsed());
    }

    for (claim, inventory) in loaded_inventories {
      if reconciled_count > 0 && Instant::now() >= deadline {
        break;
      }
      let (mut after_doc_id, initial_after_pub) = match &claim.progress.phase {
        WorkspacePhase::Documents { after_doc_id } => (after_doc_id.clone(), None),
        WorkspacePhase::Publications {
          after_publication_doc_id,
          resume_after_doc_id,
          ..
        } => (resume_after_doc_id.clone(), after_publication_doc_id.clone()),
        _ => (None, None),
      };

      // If entering via Publications with scan_workspace=true, drain pending
      // due docs first.
      if matches!(claim.progress.phase, WorkspacePhase::Publications { .. }) {
        let pub_rows = sqlx::query(DUE_DOCUMENT_PUBLICATION_BATCH_SQL)
          .bind(generation.id)
          .bind(&claim.workspace_id)
          .bind(&initial_after_pub)
          .bind(RECONCILE_BATCH + 1)
          .fetch_all(pool)
          .await
          .map_err(|error| RuntimeError::database("load wave publications before scan", error))?;
        let pub_complete = pub_rows.len() <= RECONCILE_BATCH as usize;
        let mut last_pub_id = initial_after_pub;
        for row in pub_rows.into_iter().take(RECONCILE_BATCH as usize) {
          let doc_id: String = row
            .try_get("doc_id")
            .map_err(|error| RuntimeError::database("decode wave publication doc_id", error))?;
          pending_pub_docs.push((claim.workspace_id.clone(), doc_id.clone()));
          last_pub_id = Some(doc_id);
        }
        if !pub_complete {
          actions.push(FastClaimAction::Checkpoint(
            claim,
            WorkspacePhase::Publications {
              after_publication_doc_id: last_pub_id,
              resume_after_doc_id: after_doc_id,
              scan_workspace: true,
            },
          ));
          if pending_pub_docs.len() >= WAVE_MAX_DOCS {
            flush_fast_wave_chunk(
              pool,
              embedded,
              remote,
              generation,
              observability,
              &mut pending_pub_docs,
              &mut actions,
              &mut stale_followups,
              held_leases,
              &mut reconciled_count,
            )
            .await?;
          }
          continue;
        }
      }

      let mut live_doc_ids = inventory.docs.keys().cloned().collect::<Vec<_>>();
      if inventory.is_legacy && !live_doc_ids.is_empty() {
        live_doc_ids.retain(|doc_id| existing_legacy_sources.contains(&(claim.workspace_id.clone(), doc_id.clone())));
      }

      let mut docs_for_ws = 0usize;
      let mut finished_scan = false;
      let mut lost_fence = false;

      loop {
        let remaining_ws_budget = MAX_DOCS_PER_CLAIM.saturating_sub(docs_for_ws);
        if remaining_ws_budget == 0 {
          break;
        }
        let page_limit = (remaining_ws_budget as i64).min(RECONCILE_BATCH);
        let page = converge_workspace_document_page(
          pool,
          generation.id,
          &claim.workspace_id,
          claim.fence,
          &live_doc_ids,
          after_doc_id.as_deref(),
          page_limit,
        )
        .await?;
        if !page.fenced {
          lost_fence = true;
          break;
        }
        for (doc_id, target) in &page.targets {
          if !target.failed && !target.published {
            pending_pub_docs.push((claim.workspace_id.clone(), doc_id.clone()));
          }
        }
        docs_for_ws += page.targets.len();
        after_doc_id = page.last_doc_id;
        if pending_pub_docs.len() >= WAVE_MAX_DOCS {
          flush_fast_wave_chunk(
            pool,
            embedded,
            remote,
            generation,
            observability,
            &mut pending_pub_docs,
            &mut actions,
            &mut stale_followups,
            held_leases,
            &mut reconciled_count,
          )
          .await?;
        }
        if page.complete {
          finished_scan = true;
          break;
        }
        if Instant::now() >= deadline {
          break;
        }
      }

      if lost_fence {
        held_leases.remove(&claim.workspace_id);
        continue;
      }

      if !finished_scan {
        actions.push(FastClaimAction::Checkpoint(
          claim,
          WorkspacePhase::Documents { after_doc_id },
        ));
      } else if claim.has_republish_or_delete_history {
        actions.push(FastClaimAction::RunStale(claim));
      } else if !claim.covered || is_building || !claim.had_prior_publications {
        // Fresh uncovered build or building generation with no
        // overwrites/deletes: skip Source and Stale.
        actions.push(FastClaimAction::Complete(claim));
      } else {
        actions.push(FastClaimAction::RunStale(claim));
      }

      if pending_pub_docs.len() >= WAVE_MAX_DOCS {
        flush_fast_wave_chunk(
          pool,
          embedded,
          remote,
          generation,
          observability,
          &mut pending_pub_docs,
          &mut actions,
          &mut stale_followups,
          held_leases,
          &mut reconciled_count,
        )
        .await?;
      }
    }
  }

  flush_fast_wave_chunk(
    pool,
    embedded,
    remote,
    generation,
    observability,
    &mut pending_pub_docs,
    &mut actions,
    &mut stale_followups,
    held_leases,
    &mut reconciled_count,
  )
  .await?;

  // Finish any workspaces needing lightweight Stale cleanup inside the same
  // claim if within deadline.
  for claim in stale_followups {
    let ws_id = claim.workspace_id.clone();
    let fence = claim.fence;
    if Instant::now() >= deadline {
      checkpoint_workspace(
        pool,
        generation.id,
        &ws_id,
        fence,
        claim
          .progress
          .with_phase(WorkspacePhase::Stale {
            table: SearchTable::Doc,
            cursor: None,
          })
          .value(),
      )
      .await?;
      held_leases.remove(&ws_id);
      reconciled_count += 1;
      continue;
    }
    let stale_claim = WorkspaceClaim {
      progress: claim.progress.with_phase(WorkspacePhase::Stale {
        table: SearchTable::Doc,
        cursor: None,
      }),
      ..claim
    };
    let context = WorkspaceReconcileContext {
      pool,
      embedded,
      remote,
      generation,
      workspace_id: &ws_id,
      fence,
      observability,
    };
    if let WorkspaceReconcileOutcome::Progress = reconcile_claimed_workspace(&context, stale_claim, deadline).await? {
      reconciled_count += 1;
    }
    held_leases.remove(&ws_id);
  }

  Ok(reconciled_count)
}

async fn reconcile_claimed_workspace(
  context: &WorkspaceReconcileContext<'_>,
  claim: WorkspaceClaim,
  deadline: Instant,
) -> RuntimeResult<WorkspaceReconcileOutcome> {
  let WorkspaceReconcileContext {
    pool,
    generation,
    workspace_id,
    observability,
    ..
  } = *context;

  // Keep Deleted workspace quiet-sweep stepping one stage per call to preserve
  // quiet period semantics.
  if let WorkspacePhase::Deleted { table, quiet } = claim.progress.phase.clone() {
    let step = match sweep_deleted_workspace(context, table, quiet).await {
      Err(RuntimeError::SearchProviderUnavailable) => {
        checkpoint_workspace_after(
          pool,
          generation.id,
          workspace_id,
          claim.fence,
          claim.progress.value(),
          60,
        )
        .await?;
        return Ok(WorkspaceReconcileOutcome::DeferredDelete);
      }
      result => result?,
    };
    match step {
      WorkspaceStep::Continue(progress) => {
        checkpoint_workspace(
          pool,
          generation.id,
          workspace_id,
          claim.fence,
          claim.progress.with_phase(progress).value(),
        )
        .await?;
      }
      WorkspaceStep::Quiet(progress) => {
        checkpoint_workspace_after(
          pool,
          generation.id,
          workspace_id,
          claim.fence,
          claim.progress.with_phase(progress).value(),
          DOCUMENT_LEASE_SECONDS,
        )
        .await?;
      }
      WorkspaceStep::Complete => {
        delete_workspace_state(pool, generation.id, workspace_id, claim.fence).await?;
      }
    }
    return Ok(WorkspaceReconcileOutcome::Progress);
  }

  let mut phase = claim.progress.phase.clone();
  let mut docs_processed = 0usize;
  let mut made_progress = false;

  loop {
    if made_progress && Instant::now() >= deadline {
      checkpoint_workspace(
        pool,
        generation.id,
        workspace_id,
        claim.fence,
        claim.progress.with_phase(phase).value(),
      )
      .await?;
      return Ok(WorkspaceReconcileOutcome::Progress);
    }

    match phase {
      WorkspacePhase::Deleted { .. } | WorkspacePhase::Publications { .. } | WorkspacePhase::Documents { .. } => {
        unreachable!("handled in wave fast-path or before loop")
      }

      WorkspacePhase::Source { after_doc_id } => {
        // Covered workspace running periodic active anti-entropy.
        match reconcile_documents(context, claim.progress.captured_permission_version, after_doc_id).await {
          Ok(WorkspaceStep::Continue(next_phase)) => {
            docs_processed += RECONCILE_BATCH as usize;
            made_progress = true;
            if docs_processed >= MAX_DOCS_PER_CLAIM || Instant::now() >= deadline {
              checkpoint_workspace(
                pool,
                generation.id,
                workspace_id,
                claim.fence,
                claim.progress.with_phase(next_phase).value(),
              )
              .await?;
              return Ok(WorkspaceReconcileOutcome::Progress);
            }
            phase = next_phase;
            continue;
          }
          Ok(WorkspaceStep::Quiet(_)) => unreachable!("source reconciliation does not schedule a quiet period"),
          Ok(WorkspaceStep::Complete) => {}
          Err(error) if error.is_permanent_search_source() => {
            mark_workspace_failed(pool, generation.id, workspace_id, claim.fence).await?;
            return Ok(WorkspaceReconcileOutcome::Progress);
          }
          Err(error) => return Err(error),
        }

        if claim.had_prior_publications {
          phase = WorkspacePhase::Stale {
            table: SearchTable::Doc,
            cursor: None,
          };
          made_progress = true;
        } else {
          let converged = complete_workspaces_batch(
            pool,
            generation.id,
            &[(
              workspace_id.to_string(),
              claim.progress.captured_root_revision,
              claim.progress.captured_permission_version,
              claim.fence,
            )],
          )
          .await?;
          if let Some(obs) = observability {
            obs.record_progress(converged, 0);
          }
          return Ok(WorkspaceReconcileOutcome::Progress);
        }
      }

      WorkspacePhase::Stale { table, cursor } => {
        match reconcile_stale_provider_rows(context, table, cursor).await? {
          WorkspaceStep::Continue(next_phase) => {
            made_progress = true;
            if Instant::now() >= deadline {
              checkpoint_workspace(
                pool,
                generation.id,
                workspace_id,
                claim.fence,
                claim.progress.with_phase(next_phase).value(),
              )
              .await?;
              return Ok(WorkspaceReconcileOutcome::Progress);
            }
            phase = next_phase;
            continue;
          }
          WorkspaceStep::Quiet(_) => unreachable!("stale reconciliation does not schedule a quiet period"),
          WorkspaceStep::Complete => {}
        }
        let converged = complete_workspaces_batch(
          pool,
          generation.id,
          &[(
            workspace_id.to_string(),
            claim.progress.captured_root_revision,
            claim.progress.captured_permission_version,
            claim.fence,
          )],
        )
        .await?;
        if let Some(obs) = observability {
          obs.record_progress(converged, 0);
        }
        return Ok(WorkspaceReconcileOutcome::Progress);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use serde_json::{Value, json};
  use sqlx::PgPool;
  use uuid::Uuid;
  use y_octo::Doc;

  use super::{super::workspace_state::WorkspaceProgress, *};
  use crate::runtime::{backend_runtime::search::SEARCH_TEST_LOCK, migrations::migrate_search_tables};

  #[tokio::test]
  async fn deleted_workspace_waits_for_quiet_sweep_before_dropping_state() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let workspace_id = format!("deleted-workspace-{suffix}");
    let doc_id = format!("doc-{suffix}");
    let generation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest)
         VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1,'{}')"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO search_projection.workspace_states(generation_id,workspace_id) VALUES($1,$2)")
      .bind(generation_id)
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let embedded = Arc::new(EmbeddedSearchIndex::default());
    embedded.prepare_generation(generation_id).await;
    let projection = json!({
      "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":doc_id,
      "source_version":1,"permission_version":1,"title":"late"
    });
    embedded
      .write_for_generation(generation_id, "doc".to_string(), json!([projection]).to_string())
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let generation = ActiveGeneration {
      id: generation_id,
      manifest: json!({}),
    };
    assert!(
      reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
        .await
        .unwrap()
        == WorkspaceReconcileOutcome::Progress
    );
    assert!(
      reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
        .await
        .unwrap()
        == WorkspaceReconcileOutcome::Progress
    );
    let quiet: bool = sqlx::query_scalar(
      "SELECT progress->>'quiet'='true' AND available_at > now() FROM search_projection.workspace_states WHERE \
       generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(quiet);

    let late_projection = json!({
      "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":doc_id,
      "source_version":1,"permission_version":1,"title":"late"
    });
    embedded
      .write_for_generation(generation_id, "doc".to_string(), json!([late_projection]).to_string())
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.workspace_states SET available_at=now() WHERE generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
      reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
        .await
        .unwrap()
        == WorkspaceReconcileOutcome::Progress
    );
    assert!(
      reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
        .await
        .unwrap()
        == WorkspaceReconcileOutcome::Progress
    );
    let state_exists: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2)",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!state_exists);
    let result: Value = serde_json::from_str(
      &embedded
        .search_for_generation(
          generation_id,
          "doc".to_string(),
          json!({"query":{"term":{"workspace_id":{"value":workspace_id}}},"size":10}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 0);

    let race_workspace_id = format!("recreated-during-sweep-{suffix}");
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&race_workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO search_projection.workspace_states(generation_id,workspace_id) VALUES($1,$2)")
      .bind(generation_id)
      .bind(&race_workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    embedded
      .write_for_generation(
        generation_id,
        "doc".to_string(),
        json!([{
          "generation_id":generation_id.to_string(),"workspace_id":race_workspace_id,"doc_id":"old",
          "source_version":1,"permission_version":1,"title":"old incarnation"
        }])
        .to_string(),
      )
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&race_workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('search-projection-generation', 0))")
      .execute(&mut *blocker)
      .await
      .unwrap();
    let sweep_pool = sqlx::postgres::PgPoolOptions::new()
      .max_connections(1)
      .connect(&database_url)
      .await
      .unwrap();
    let sweep_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
      .fetch_one(&sweep_pool)
      .await
      .unwrap();
    let sweep_embedded = Arc::clone(&embedded);
    let sweep_generation = generation.clone();
    let sweep_workspace_id = race_workspace_id.clone();
    let sweep = tokio::spawn(async move {
      reconcile_workspace(
        &sweep_pool,
        &sweep_embedded,
        None,
        &sweep_generation,
        &sweep_workspace_id,
      )
      .await
      .unwrap()
    });
    // Wait for the sweep's first lock attempt before sending another snapshot
    // writer.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
      loop {
        let attempted: bool = sqlx::query_scalar(
          "SELECT query = 'ROLLBACK' OR wait_event IS NOT DISTINCT FROM 'advisory' FROM pg_stat_activity WHERE pid=$1",
        )
        .bind(sweep_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        if attempted {
          break;
        }
        assert!(!sweep.is_finished());
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      }
    })
    .await
    .unwrap();
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '1s'")
      .execute(&mut *writer)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,'unrelated',decode('00','hex'),now())",
    )
    .bind(format!("other-{suffix}"))
    .execute(&mut *writer)
    .await
    .unwrap();
    writer.rollback().await.unwrap();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&race_workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    blocker.commit().await.unwrap();
    assert_eq!(sweep.await.unwrap(), WorkspaceReconcileOutcome::Progress);
    let result: Value = serde_json::from_str(
      &embedded
        .search_for_generation(
          generation_id,
          "doc".to_string(),
          json!({"query":{"term":{"workspace_id":{"value":race_workspace_id}}},"size":10}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 1);
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&race_workspace_id)
      .execute(&pool)
      .await
      .unwrap();

    let source_version_high_water = super::super::anti_entropy::capture_orphan_gc_high_water(&pool, &workspace_id)
      .await
      .unwrap()
      .unwrap();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let mut recreated_writer = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('search-projection-generation', 0))")
      .execute(&mut *recreated_writer)
      .await
      .unwrap();
    let recreated_source_version: i64 =
      sqlx::query_scalar("SELECT nextval('search_projection.source_mutation_version')")
        .fetch_one(&mut *recreated_writer)
        .await
        .unwrap();
    recreated_writer.commit().await.unwrap();
    assert!(recreated_source_version > source_version_high_water);
    let old_projection = json!({
      "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":format!("{doc_id}-old"),
      "source_version":source_version_high_water,"permission_version":1,"title":"old incarnation"
    });
    let recreated_projection = json!({
      "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":doc_id,
      "source_version":recreated_source_version,"permission_version":1,"title":"recreated"
    });
    embedded
      .write_for_generation(
        generation_id,
        "doc".to_string(),
        json!([old_projection, recreated_projection]).to_string(),
      )
      .await
      .unwrap();
    embedded
      .gc_workspace_for_generation(generation_id, "doc", &workspace_id, source_version_high_water, 100)
      .await
      .unwrap();
    let result: Value = serde_json::from_str(
      &embedded
        .search_for_generation(
          generation_id,
          "doc".to_string(),
          json!({"query":{"term":{"workspace_id":{"value":workspace_id}}},"fields":["source_version"],"size":10})
            .to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(
      result["nodes"][0]["fields"]["source_version"],
      json!([recreated_source_version])
    );
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();

    let post_finalize_projections = (0..125)
      .map(|index| {
        json!({
          "generation_id":generation_id.to_string(),"workspace_id":workspace_id,
          "doc_id":format!("{doc_id}-{index:03}"),
          "source_version":1,"permission_version":1,"title":"post-finalize"
        })
      })
      .collect::<Vec<_>>();
    embedded
      .write_for_generation(
        generation_id,
        "doc".to_string(),
        json!(post_finalize_projections).to_string(),
      )
      .await
      .unwrap();
    for _ in 0..5 {
      super::super::sweep_generation_orphans(&pool, &embedded, None, &generation)
        .await
        .unwrap();
    }
    let result: Value = serde_json::from_str(
      &embedded
        .search_for_generation(
          generation_id,
          "doc".to_string(),
          json!({"query":{"term":{"workspace_id":{"value":workspace_id}}},"size":10}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 0);
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let recreated_projection = json!({
      "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":doc_id,
      "source_version":2,"permission_version":1,"title":"recreated"
    });
    embedded
      .write_for_generation(
        generation_id,
        "doc".to_string(),
        json!([recreated_projection]).to_string(),
      )
      .await
      .unwrap();
    super::super::sweep_generation_orphans(&pool, &embedded, None, &generation)
      .await
      .unwrap();
    super::super::sweep_generation_orphans(&pool, &embedded, None, &generation)
      .await
      .unwrap();
    let result: Value = serde_json::from_str(
      &embedded
        .search_for_generation(
          generation_id,
          "doc".to_string(),
          json!({"query":{"term":{"workspace_id":{"value":workspace_id}}},"size":10}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["total"], 1);
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn migrated_idle_workspace_checks_metadata_before_loading_document_bytes() -> anyhow::Result<()> {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    crate::runtime::migrations::migrate_runtime_tables(&pool).await?;
    migrate_search_tables(&pool).await?;
    let generation = ActiveGeneration {
      id: Uuid::new_v4(),
      manifest: json!({"doc":"doc","block":"block"}),
    };
    let workspace = format!("idle-projection-{}", generation.id);
    let timestamp = 1_767_225_600_000_i64;
    let lifecycle = "kind='workspace_doc_lifecycle_activation' AND scope='global'";
    let activated = sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status)
      VALUES('workspace_doc_lifecycle_activation','global','active') ON CONFLICT DO NOTHING",
    )
    .execute(&pool)
    .await?
    .rows_affected()
      == 1;
    sqlx::query(
      "WITH workspace AS (INSERT INTO workspaces(id) VALUES($2) RETURNING id),
      checkpoint AS (INSERT INTO storage_reconciliation_checkpoints(kind,scope,status)
        SELECT 'workspace_doc_lifecycle',id,'completed' FROM workspace),
      generation AS (INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
        VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1) RETURNING id),
      snapshot AS (INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
        VALUES($2,'doc',decode('ff','hex'),to_timestamp($3::bigint / 1000.0))),
      state AS (INSERT INTO search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope)
        SELECT generation.id,workspace.id,true,'none' FROM workspace,generation)
      INSERT INTO search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,
        target_source_exists,published_source_version,published_source_exists)
      SELECT generation.id,workspace.id,'doc',7,true,7,true FROM workspace,generation",
    )
    .bind(generation.id)
    .bind(&workspace)
    .bind(timestamp)
    .execute(&pool)
    .await?;

    let embedded = EmbeddedSearchIndex::new();
    embedded.prepare_generation(generation.id).await;
    let published = json!([{"generation_id":generation.id.to_string(),"workspace_id":workspace,"doc_id":"doc",
      "source_version":7,"permission_version":0,"updated_at":timestamp,"title":"published"}]);
    embedded
      .write_for_generation(generation.id, "doc".into(), published.to_string())
      .await?;
    let reconcile = || reconcile_workspace(&pool, &embedded, None, &generation, &workspace);
    let failure = || {
      sqlx::query_scalar::<_, Option<String>>(
        "SELECT last_error FROM search_projection.document_states WHERE generation_id=$1 AND doc_id='doc'",
      )
      .bind(generation.id)
      .fetch_one(&pool)
    };
    let idle = || {
      sqlx::query_scalar::<_, bool>(
        "SELECT progress IS NULL AND available_at>=updated_at+interval '24 hours'
        AND available_at<updated_at+interval '25 hours' FROM search_projection.workspace_states
        WHERE generation_id=$1 AND workspace_id=$2",
      )
      .bind(generation.id)
      .bind(&workspace)
      .fetch_one(&pool)
    };
    for _ in 0..6 {
      assert_eq!(reconcile().await?, WorkspaceReconcileOutcome::Progress);
      if idle().await? {
        break;
      }
    }
    assert!(idle().await?);
    assert_eq!(failure().await?, None);

    sqlx::query(
      "WITH update AS (INSERT INTO updates(workspace_id,guid,blob,created_at)
         VALUES($2,'doc',decode('ff','hex'),to_timestamp($3::bigint / 1000.0)+interval '1 second'))
       UPDATE search_projection.workspace_states SET available_at=now() WHERE generation_id=$1",
    )
    .bind(generation.id)
    .bind(&workspace)
    .bind(timestamp)
    .execute(&pool)
    .await?;
    assert_eq!(reconcile().await?, WorkspaceReconcileOutcome::Progress);
    assert_eq!(
      failure().await?.as_deref(),
      Some(super::super::DOCUMENT_PROJECTION_FAILED)
    );

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation.id)
      .execute(&pool)
      .await?;
    for (table, key) in [
      ("updates", "workspace_id"),
      ("snapshots", "workspace_id"),
      ("storage_reconciliation_checkpoints", "scope"),
      ("workspaces", "id"),
    ] {
      sqlx::query(&format!("DELETE FROM {table} WHERE {key}=$1"))
        .bind(&workspace)
        .execute(&pool)
        .await?;
    }
    if activated {
      sqlx::query(&format!(
        "DELETE FROM storage_reconciliation_checkpoints WHERE {lifecycle}"
      ))
      .execute(&pool)
      .await?;
    }
    Ok(())
  }

  #[tokio::test]
  async fn permanent_document_failures_are_isolated_and_recover_after_source_mutation() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle_activation','global','active') ON CONFLICT(kind,scope) DO UPDATE SET \
       status='active'",
    )
    .execute(&pool)
    .await
    .unwrap();
    crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    sqlx::query("DELETE FROM search_projection.generations")
      .execute(&pool)
      .await
      .unwrap();

    for (phase_name, phase, corrupt_update) in [
      (
        "publications",
        WorkspacePhase::Publications {
          after_publication_doc_id: None,
          resume_after_doc_id: None,
          scan_workspace: false,
        },
        false,
      ),
      ("documents", WorkspacePhase::Documents { after_doc_id: None }, true),
      ("source", WorkspacePhase::Source { after_doc_id: None }, false),
    ] {
      let suffix = Uuid::new_v4().simple().to_string();
      let generation_id = Uuid::new_v4();
      let workspace_id = format!("source-failure-{phase_name}-{suffix}");
      let doc_id = format!("doc-{suffix}");
      let good_doc_id = format!("good-{suffix}");
      sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
        .bind(&workspace_id)
        .execute(&pool)
        .await
        .unwrap();
      sqlx::query(
        "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
         VALUES('workspace_doc_lifecycle',$1,'completed')",
      )
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
      let doc_blob = if corrupt_update {
        affine_doc_loader::build_full_doc("title", "body", &doc_id).unwrap()
      } else if phase_name == "source" {
        let doc = Doc::default();
        let mut blocks = doc.get_or_create_map("blocks").unwrap();
        for (id, child) in [("a", "b"), ("b", "a")] {
          let mut block = doc.create_map().unwrap();
          let mut children = doc.create_array().unwrap();
          children.push(child).unwrap();
          block.insert("sys:id".into(), id).unwrap();
          block.insert("sys:flavour".into(), "affine:paragraph").unwrap();
          block
            .insert("sys:children".into(), y_octo::Value::Array(children))
            .unwrap();
          blocks.insert(id.to_string(), y_octo::Value::Map(block)).unwrap();
        }
        doc.encode_update_v1().unwrap()
      } else {
        vec![0]
      };
      let root_blob = affine_doc_loader::add_doc_to_root_doc(Vec::new(), &doc_id, None).unwrap();
      let root_delta = affine_doc_loader::add_doc_to_root_doc(root_blob.clone(), &good_doc_id, None).unwrap();
      let mut root = Doc::default();
      root.apply_update_from_binary_v1(&root_blob).unwrap();
      root.apply_update_from_binary_v1(&root_delta).unwrap();
      let root_blob = root.encode_update_v1().unwrap();
      let good_blob = affine_doc_loader::build_full_doc("good", "searchable", &good_doc_id).unwrap();
      sqlx::query(
        r#"INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
           VALUES($1,$1,$3,now()),($1,$2,$4,now()),($1,$5,$6,now())"#,
      )
      .bind(&workspace_id)
      .bind(&doc_id)
      .bind(root_blob)
      .bind(doc_blob)
      .bind(&good_doc_id)
      .bind(good_blob)
      .execute(&pool)
      .await
      .unwrap();
      if corrupt_update {
        sqlx::query("INSERT INTO updates(workspace_id,guid,blob,created_at) VALUES($1,$2,decode('00','hex'),now())")
          .bind(&workspace_id)
          .bind(&doc_id)
          .execute(&pool)
          .await
          .unwrap();
      }
      sqlx::query(
        r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest)
           VALUES($1,'embedded','building',decode(repeat('00',32),'hex'),1,$2)"#,
      )
      .bind(generation_id)
      .bind(json!({}))
      .execute(&pool)
      .await
      .unwrap();
      let progress = WorkspaceProgress::new(0, 0, phase).value();
      sqlx::query(
        r#"INSERT INTO search_projection.workspace_states(
             generation_id,workspace_id,pending_scope,progress
           ) VALUES($1,$2,'workspace',$3)"#,
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .bind(progress)
      .execute(&pool)
      .await
      .unwrap();
      if phase_name == "publications" {
        sqlx::query(
          r#"INSERT INTO search_projection.document_states(
               generation_id,workspace_id,doc_id,target_source_version,target_source_exists
             ) VALUES($1,$2,$3,1,true)"#,
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&doc_id)
        .execute(&pool)
        .await
        .unwrap();
      }
      let embedded = EmbeddedSearchIndex::default();
      embedded.prepare_generation(generation_id).await;
      let generation = ActiveGeneration {
        id: generation_id,
        manifest: json!({}),
      };

      let old_claim = claim_workspace(&pool, generation_id, &workspace_id)
        .await
        .unwrap()
        .unwrap();
      sqlx::query(
        "UPDATE search_projection.workspace_states SET claim_fence=nextval('search_projection.claim_fence') WHERE \
         generation_id=$1 AND workspace_id=$2",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
      let count_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      let stale_context = WorkspaceReconcileContext {
        pool: &pool,
        embedded: &embedded,
        remote: None,
        generation: &generation,
        workspace_id: &workspace_id,
        fence: old_claim.fence,
        observability: None,
      };
      reconcile_documents(&stale_context, 0, None).await.unwrap();
      let count_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(
        count_before, count_after,
        "stale membership worker must not create targets"
      );
      sqlx::query(
        "UPDATE search_projection.workspace_states SET lease_expires_at=NULL,lease_owner=NULL WHERE generation_id=$1 \
         AND workspace_id=$2",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();

      assert!(
        reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
          .await
          .unwrap()
          == WorkspaceReconcileOutcome::Progress
      );
      let workspace: (bool, Option<String>) = sqlx::query_as(
        "SELECT covered,last_error FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_ne!(
        workspace.1.as_deref(),
        Some("search_workspace_reconcile_failed"),
        "{phase_name}"
      );
      let document_failure: Option<String> = sqlx::query_scalar(
        "SELECT last_error FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
         doc_id=$3",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .bind(&doc_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(
        document_failure.as_deref(),
        Some("search_document_projection_failed"),
        "{phase_name}"
      );
      if phase_name != "publications" {
        let good_published: bool = sqlx::query_scalar(
          "SELECT published_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND \
           workspace_id=$2 AND doc_id=$3",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&good_doc_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(good_published, "{phase_name}");
      }

      let repaired = affine_doc_loader::build_full_doc("repaired", "searchable", &doc_id).unwrap();
      sqlx::query("DELETE FROM updates WHERE workspace_id=$1 AND guid=$2")
        .bind(&workspace_id)
        .bind(&doc_id)
        .execute(&pool)
        .await
        .unwrap();
      sqlx::query("UPDATE snapshots SET blob=$3,updated_at=now() WHERE workspace_id=$1 AND guid=$2")
        .bind(&workspace_id)
        .bind(&doc_id)
        .bind(repaired)
        .execute(&pool)
        .await
        .unwrap();
      for _ in 0..4 {
        let _ = reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
          .await
          .unwrap();
      }
      let repaired_state: (bool, Option<String>) = sqlx::query_as(
        "SELECT published_source_exists,last_error FROM search_projection.document_states WHERE generation_id=$1 AND \
         workspace_id=$2 AND doc_id=$3",
      )
      .bind(generation_id)
      .bind(&workspace_id)
      .bind(&doc_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(repaired_state, (true, None), "{phase_name}");

      if phase_name == "documents" {
        let orphan_doc_id = format!("orphan-{suffix}");
        let orphan_blob =
          affine_doc_loader::build_full_doc("unclassified", "body establishes identity", &orphan_doc_id).unwrap();
        sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
          .bind(&workspace_id)
          .bind(&orphan_doc_id)
          .bind(orphan_blob)
          .execute(&pool)
          .await
          .unwrap();
        for _ in 0..4 {
          let _ = reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
            .await
            .unwrap();
        }
        let orphan_published: bool = sqlx::query_scalar(
          "SELECT published_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND \
           workspace_id=$2 AND doc_id=$3",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&orphan_doc_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(orphan_published);
        let update_only = format!("update-only-{suffix}");
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO updates(workspace_id,guid,blob,created_at) VALUES($1,$2,$3,clock_timestamp())")
          .bind(&workspace_id)
          .bind(&update_only)
          .bind(affine_doc_loader::build_full_doc("update only", "persisted identity", &update_only).unwrap())
          .execute(&mut *transaction)
          .await
          .unwrap();
        crate::runtime::backend_runtime::domain_command::invalidate_workspace_inventory_in(
          &mut transaction,
          &workspace_id,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        for _ in 0..8 {
          let _ = reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
            .await
            .unwrap();
        }
        let published: (bool, Option<String>) = sqlx::query_as(
          "SELECT published_source_exists,last_error FROM search_projection.document_states WHERE generation_id=$1 \
           AND workspace_id=$2 AND doc_id=$3",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&update_only)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(published, (true, None));
      }

      sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
        .bind(generation_id)
        .execute(&pool)
        .await
        .unwrap();
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(&workspace_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    let partial_root = Doc::default();
    let mut partial_meta = partial_root.get_or_create_map("meta").unwrap();
    partial_meta.insert("name".into(), "before").unwrap();
    let prefix_state = partial_root.get_state_vector();
    partial_meta.insert("name".into(), "after").unwrap();
    let partial = partial_root.encode_state_as_update_v1(&prefix_state).unwrap();
    let invalid_shape = Doc::default();
    invalid_shape
      .get_or_create_map("meta")
      .unwrap()
      .insert("pages".into(), "invalid")
      .unwrap();
    let invalid_shape = invalid_shape.encode_update_v1().unwrap();
    for (phase_name, phase) in [
      ("documents", WorkspacePhase::Documents { after_doc_id: None }),
      ("source", WorkspacePhase::Source { after_doc_id: None }),
      (
        "stale",
        WorkspacePhase::Stale {
          table: SearchTable::Doc,
          cursor: None,
        },
      ),
    ] {
      for (failure_name, root_blob) in [
        ("missing", None),
        ("partial", Some(partial.clone())),
        ("invalid_shape", Some(invalid_shape.clone())),
        ("invalid_encoding", Some(vec![0xff])),
      ] {
        let generation_id = Uuid::new_v4();
        let workspace_id = format!("root-{phase_name}-{failure_name}-{}", Uuid::new_v4().simple());
        sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
          .bind(&workspace_id)
          .execute(&pool)
          .await
          .unwrap();
        sqlx::query(
          "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
           VALUES('workspace_doc_lifecycle',$1,'completed')",
        )
        .bind(&workspace_id)
        .execute(&pool)
        .await
        .unwrap();
        if let Some(blob) = root_blob {
          sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
            .bind(&workspace_id)
            .bind(blob)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
          "INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest) \
           VALUES($1,'embedded','building',decode(repeat('00',32),'hex'),1,'{}')",
        )
        .bind(generation_id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
          "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,pending_scope,progress) \
           VALUES($1,$2,'workspace',$3)",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(WorkspaceProgress::new(0, 0, phase.clone()).value())
        .execute(&pool)
        .await
        .unwrap();
        let embedded = EmbeddedSearchIndex::default();
        embedded.prepare_generation(generation_id).await;
        let generation = ActiveGeneration {
          id: generation_id,
          manifest: json!({}),
        };
        assert!(
          reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
            .await
            .unwrap()
            == WorkspaceReconcileOutcome::Progress,
          "{phase_name}/{failure_name}"
        );
        let failure: Option<String> = sqlx::query_scalar(
          "SELECT last_error FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(failure, None, "{phase_name}/{failure_name}");
        let body_id = format!("body-{}", Uuid::new_v4().simple());
        let body = affine_doc_loader::build_full_doc("visible", "root independent body", &body_id).unwrap();
        sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
          .bind(&workspace_id)
          .bind(&body_id)
          .bind(body)
          .execute(&pool)
          .await
          .unwrap();
        for _ in 0..8 {
          let _ = reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
            .await
            .unwrap();
        }
        let published: bool = sqlx::query_scalar(
          "SELECT published_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND \
           workspace_id=$2 AND doc_id=$3",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&body_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(published, "{phase_name}/{failure_name} must publish persisted bodies");
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query(
          "INSERT INTO workspace_pages(workspace_id,page_id,lifecycle_state,lifecycle_changed_at) \
           VALUES($1,$2,'trashed',now())",
        )
        .bind(&workspace_id)
        .bind(&body_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
        crate::runtime::backend_runtime::domain_command::invalidate_workspace_inventory_in(
          &mut transaction,
          &workspace_id,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        for _ in 0..8 {
          let _ = reconcile_workspace(&pool, &embedded, None, &generation, &workspace_id)
            .await
            .unwrap();
        }
        let published: bool = sqlx::query_scalar(
          "SELECT published_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND \
           workspace_id=$2 AND doc_id=$3",
        )
        .bind(generation_id)
        .bind(&workspace_id)
        .bind(&body_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!published, "{phase_name}/{failure_name} must withdraw SQL trash");
        sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
          .bind(generation_id)
          .execute(&pool)
          .await
          .unwrap();
        sqlx::query("DELETE FROM workspaces WHERE id=$1")
          .bind(&workspace_id)
          .execute(&pool)
          .await
          .unwrap();
      }
    }
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
  }

  #[tokio::test]
  async fn corrupt_legacy_root_snapshot_fails_workspace_once_and_allows_next_workspace() {
    let _guard = crate::runtime::backend_runtime::SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
    crate::runtime::migrations::migrate_search_tables(&pool).await.unwrap();
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();

    let suffix = Uuid::new_v4().simple().to_string();
    let corrupt_ws = format!("corrupt-root-ws-{suffix}");
    let healthy_ws = format!("healthy-root-ws-{suffix}");
    let doc_id = format!("healthy-doc-{suffix}");
    let generation_id = Uuid::new_v4();

    for ws in [&corrupt_ws, &healthy_ws] {
      sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
        .bind(ws)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
      .bind(&corrupt_ws)
      .bind(vec![0xff_u8])
      .execute(&pool)
      .await
      .unwrap();
    let healthy_root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), &doc_id, None).unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
      .bind(&healthy_ws)
      .bind(healthy_root)
      .execute(&pool)
      .await
      .unwrap();
    let healthy_body = affine_doc_loader::build_full_doc("Healthy", "searchable text", &doc_id).unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,now())")
      .bind(&healthy_ws)
      .bind(&doc_id)
      .bind(healthy_body)
      .execute(&pool)
      .await
      .unwrap();

    sqlx::query(
      "INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version,manifest) \
       VALUES($1,'embedded','building',decode(repeat('00',32),'hex'),1,'{}')",
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    for ws in [&corrupt_ws, &healthy_ws] {
      sqlx::query(
        "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,pending_scope,progress) \
         VALUES($1,$2,'workspace',$3)",
      )
      .bind(generation_id)
      .bind(ws)
      .bind(WorkspaceProgress::new(0, 0, WorkspacePhase::Documents { after_doc_id: None }).value())
      .execute(&pool)
      .await
      .unwrap();
    }

    let embedded = EmbeddedSearchIndex::default();
    embedded.prepare_generation(generation_id).await;
    let generation = ActiveGeneration {
      id: generation_id,
      manifest: json!({}),
    };

    assert!(
      reconcile_workspace(&pool, &embedded, None, &generation, &corrupt_ws)
        .await
        .unwrap()
        == WorkspaceReconcileOutcome::Progress
    );
    let corrupt_state: (Option<String>, bool) = sqlx::query_as(
      "SELECT last_error, available_at = 'infinity'::timestamptz FROM search_projection.workspace_states WHERE \
       generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&corrupt_ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      corrupt_state,
      (
        Some(crate::runtime::backend_runtime::search::WORKSPACE_RECONCILE_FAILED.to_string()),
        true
      )
    );

    for _ in 0..8 {
      let _ = reconcile_workspace(&pool, &embedded, None, &generation, &healthy_ws)
        .await
        .unwrap();
    }
    let published: bool = sqlx::query_scalar(
      "SELECT published_source_exists FROM search_projection.document_states WHERE generation_id=$1 AND \
       workspace_id=$2 AND doc_id=$3",
    )
    .bind(generation_id)
    .bind(&healthy_ws)
    .bind(&doc_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(published);

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    for ws in [&corrupt_ws, &healthy_ws] {
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(ws)
        .execute(&pool)
        .await
        .unwrap();
    }
  }
}
