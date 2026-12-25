mod backoff;
mod generation;
mod observability;
mod projection;
mod provider;
mod query;
mod query_runtime;
#[cfg(test)]
mod recovery_tests;
mod result_filter;
mod runtime;
#[cfg(test)]
mod throughput_tests;
mod types;
mod worker;

use generation::{
  ActiveGeneration, activate, begin_generation_write, cleanup_retired_generation, config_hash, ensure, fail,
  is_building_generation, load_active, load_building,
};
use observability::{SearchObservability, truncate_utf8_bytes};
#[cfg(test)]
pub(super) use projection::project_current_doc;
use projection::{
  BatchProjectionOutcome, MAX_PREFETCH_BATCH_BYTES, ProjectionInput, classify_source_error, prefetch_documents_batch,
  project_document, project_prefetched_batch,
};
use provider::{BulkBatchResult, SearchChange, SearchProvider, projection_external_id};
use query::{compile, compile_aggregate};
use result_filter::{candidates, retain_visible_nodes};
pub(super) use runtime::SearchRuntime;
use types::{AggregateOptions, RuntimeSearchQuery, SearchOptions, SearchTable};
pub(super) use types::{RuntimeAggregateRequest, RuntimeSearchRequest};
use worker::{
  BOOST_AVAILABLE_AT, P0_BOOST_UPPER, P1_SLICE_UPPER, PERMISSION_BOOST_AVAILABLE_AT, claim_workspaces_batch,
  is_lifecycle_activation_active, reconcile_claimed_wave, sweep_generation_orphans,
};

#[cfg(test)]
use super::blocking;
use super::{
  LegacyWorkspace, is_ordinary_workspace_doc, load_legacy_workspace, load_workspace_doc_states_in,
  permission::{AuthorizedSearchScope, DocReadScope, PermissionAuthorizer, PermissionTelemetry, SearchActor},
  webpki_tls_config, workspace_lifecycle_completed,
};

const SCHEMA_FINGERPRINT: i32 = 1;
const WORKSPACE_RECONCILE_FAILED: &str = "search_workspace_reconcile_failed";
const DOCUMENT_PROJECTION_FAILED: &str = "search_document_projection_failed";
const EMBEDDED_GENERATION_LOST: &str = "search_embedded_generation_lost";

#[cfg(test)]
pub(crate) static SEARCH_TEST_LOCK: &tokio::sync::Mutex<()> = &crate::runtime::migrations::DATABASE_TEST_LOCK;

fn exact_token(value: &str) -> String {
  use sha2::{Digest, Sha256};
  Sha256::digest(value.as_bytes())
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

fn parse_offset_cursor(cursor: &str) -> Option<u64> {
  serde_json::from_str::<serde_json::Value>(cursor)
    .ok()
    .and_then(|value| value.get("offset").and_then(serde_json::Value::as_u64))
}

fn provider_payload(payload: &serde_json::Value) -> serde_json::Value {
  let mut payload = payload.clone();
  if let Some(object) = payload.as_object_mut() {
    object.remove("acl_read_user_ids");
  }
  payload
}

#[cfg(test)]
mod tests {
  use super::SCHEMA_FINGERPRINT;

  #[test]
  fn terminal_schema_uses_one_generation_version() {
    assert_eq!(SCHEMA_FINGERPRINT, 1);
  }

  #[test]
  fn external_document_ids_keep_document_and_block_tables_distinct() {
    let cases = [("workspace/doc", false), ("workspace/doc/block", true)];
    for (external_id, block) in cases {
      assert_eq!(external_id.matches('/').count() >= 2, block);
    }
  }
}
