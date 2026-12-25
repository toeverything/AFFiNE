mod anti_entropy;
mod document;
mod inventory;
mod workspace;
mod workspace_state;

pub(super) const DOCUMENT_LEASE_SECONDS: i64 = 300;
pub(super) const LEASE_SECONDS: i64 = 300;
pub(super) const RECONCILE_BATCH: i64 = 100;

struct WorkspaceReconcileContext<'a> {
  pool: &'a sqlx::PgPool,
  embedded: &'a crate::search_index::EmbeddedSearchIndex,
  remote: Option<&'a SearchProvider>,
  generation: &'a ActiveGeneration,
  workspace_id: &'a str,
  fence: i64,
  observability: Option<&'a SearchObservability>,
}

enum WorkspaceStep {
  Continue(WorkspacePhase),
  Quiet(WorkspacePhase),
  Complete,
}

pub(super) use anti_entropy::sweep_generation_orphans;
use anti_entropy::{
  ProjectionExpectation, provider_projection_matches, reconcile_stale_provider_rows, sweep_deleted_workspace,
};
use document::{publish_documents_batch, upsert_document};
use inventory::{
  converge_workspace_document_page, filter_existing_sources_batch, load_workspace_active_inventory, reconcile_documents,
};
pub(super) use workspace::reconcile_claimed_wave;
pub(super) use workspace_state::{
  BOOST_AVAILABLE_AT, P0_BOOST_UPPER, P1_SLICE_UPPER, PERMISSION_BOOST_AVAILABLE_AT, WorkspaceClaim,
  claim_workspaces_batch, complete_workspaces_batch, is_lifecycle_activation_active, release_workspace_leases_batch,
};
use workspace_state::{
  WorkspacePhase, checkpoint_workspace, checkpoint_workspace_after, claim_workspace, delete_workspace_state,
  mark_workspace_failed, renew_workspace_lease,
};

use super::{
  ActiveGeneration, BatchProjectionOutcome, BulkBatchResult, DOCUMENT_PROJECTION_FAILED, MAX_PREFETCH_BATCH_BYTES,
  ProjectionInput, SearchChange, SearchObservability, SearchProvider, SearchTable, WORKSPACE_RECONCILE_FAILED,
  begin_generation_write, classify_source_error, is_ordinary_workspace_doc, load_workspace_doc_states_in,
  prefetch_documents_batch, project_document, project_prefetched_batch, projection_external_id, provider_payload,
  truncate_utf8_bytes,
};
