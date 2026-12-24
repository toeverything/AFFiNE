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
use document::upsert_document;
use inventory::{DocumentReconcilePhase, reconcile_documents};
pub(super) use workspace::{WorkspaceReconcileOutcome, reconcile_workspace};
use workspace_state::{
  WorkspacePhase, checkpoint_workspace, checkpoint_workspace_after, claim_workspace, complete_workspace,
  delete_workspace_state, mark_workspace_failed, release_workspace_lease, renew_workspace_lease,
};

use super::{
  ActiveGeneration, DOCUMENT_PROJECTION_FAILED, ProjectionInput, SearchChange, SearchProvider, SearchTable,
  WORKSPACE_RECONCILE_FAILED, begin_generation_write, is_ordinary_workspace_doc, load_legacy_workspace_in,
  load_workspace_doc_states_in, project_document, projection_external_id, provider_payload,
  workspace_lifecycle_active_in,
};
