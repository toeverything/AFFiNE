// compat(data): sync-lazy-root-doc-lifecycle-migration -- migrates legacy root-doc meta.pages trash flags into workspace_pages
//! Lazy migration of the legacy workspace root doc `meta.pages` identities and
//! trash flags into `workspace_pages`, run once per workspace.

use serde_json::json;
use server_db::WorkloadTier;
use server_domain::doc_meta::{
  LegacyRootDecodeError, LifecycleRootMigrationOutcome, check_lifecycle_root_bytes_in,
  extract_legacy_root_pages_with_limits, merge_and_decode_lifecycle_root_pages,
};

use super::{
  LegacyRootPage, SyncError, SyncStorage, WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS, compute_source_revision,
  invalidate_workspace_inventory_in, load_workspace_doc_parts_in, lock_workspace_doc_update,
  lock_workspace_storage_exclusive,
};

pub(super) type LifecycleRootDecodeError = LegacyRootDecodeError;

/// Extracts legacy `{ id, trash }` entries from a workspace root doc's
/// `meta.pages` array, matching `packages/backend/native/src/doc/mod.rs`.
pub fn extract_workspace_lifecycle_root_pages(bytes: &[u8]) -> Result<Vec<LegacyRootPage>, SyncError> {
  extract_workspace_lifecycle_root_pages_with_limits(bytes, WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS).map_err(|err| {
    match err {
      LifecycleRootDecodeError::ResourceLimit(detail) => {
        SyncError::DocUpdateInvalid(format!("root doc decode exceeded read limits: {detail}"))
      }
      LifecycleRootDecodeError::InvalidMetadata(detail) => {
        SyncError::DocUpdateInvalid(format!("root doc decode failed: {detail}"))
      }
    }
  })
}

pub(super) fn extract_workspace_lifecycle_root_pages_with_limits(
  bytes: &[u8],
  limits: y_octo::ReadLimits,
) -> Result<Vec<LegacyRootPage>, LifecycleRootDecodeError> {
  extract_legacy_root_pages_with_limits(bytes, limits).map(|pages| {
    pages
      .into_iter()
      .map(|p| LegacyRootPage {
        doc_id: p.doc_id,
        trashed: p.trashed,
      })
      .collect()
  })
}

impl SyncStorage {
  /// Ensures `storage_reconciliation_checkpoints` contains a completed
  /// `workspace_doc_lifecycle` checkpoint for `workspace_id`, migrating any
  /// legacy `meta.pages` document identities & trash flags from the workspace
  /// root doc before marking `completed` (1:1 with `workspace_state.rs`).
  pub async fn ensure_workspace_lifecycle(&self, workspace_id: &str, protocol_version: u8) -> Result<(), SyncError> {
    self
      .ensure_workspace_lifecycle_with_limits(
        workspace_id,
        protocol_version,
        WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS,
      )
      .await
  }

  pub(super) async fn ensure_workspace_lifecycle_with_limits(
    &self,
    workspace_id: &str,
    protocol_version: u8,
    limits: y_octo::ReadLimits,
  ) -> Result<(), SyncError> {
    let mut tx = self.db.begin_tiered(WorkloadTier::InteractiveWrite).await?;

    let globally_active: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints \
       WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global' AND status = 'active')",
    )
    .fetch_one(&mut **tx.tx_mut())
    .await?;

    if globally_active && protocol_version == 1 {
      return Err(SyncError::BadRequest("Sync protocol upgrade required.".into()));
    }
    if !globally_active && protocol_version == 2 {
      return Err(SyncError::BadRequest("Workspace lifecycle not active.".into()));
    }
    if protocol_version != 2 {
      tx.commit().await?;
      return Ok(());
    }

    let already_completed: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints \
       WHERE kind = 'workspace_doc_lifecycle' AND scope = $1 AND status = 'completed')",
    )
    .bind(workspace_id)
    .fetch_one(&mut **tx.tx_mut())
    .await?;

    if already_completed {
      tx.commit().await?;
      return Ok(());
    }

    // Exclusive workspace storage lock -> root doc lock -> workspace KEY SHARE.
    lock_workspace_storage_exclusive(tx.tx_mut(), workspace_id).await?;
    lock_workspace_doc_update(tx.tx_mut(), workspace_id, workspace_id).await?;

    let still_active: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints \
       WHERE kind = 'workspace_doc_lifecycle_activation' AND scope = 'global' AND status = 'active')",
    )
    .fetch_one(&mut **tx.tx_mut())
    .await?;
    if !still_active {
      return Err(SyncError::BadRequest("Workspace lifecycle not active.".into()));
    }

    let workspace_exists: Option<String> = sqlx::query_scalar("SELECT id FROM workspaces WHERE id = $1 FOR KEY SHARE")
      .bind(workspace_id)
      .fetch_optional(&mut **tx.tx_mut())
      .await?;
    if workspace_exists.is_none() {
      tx.commit().await?;
      return Ok(());
    }

    // Re-check under exclusive lock.
    let recheck: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints \
       WHERE kind = 'workspace_doc_lifecycle' AND scope = $1 AND status = 'completed')",
    )
    .bind(workspace_id)
    .fetch_one(&mut **tx.tx_mut())
    .await?;
    if recheck {
      tx.commit().await?;
      return Ok(());
    }

    if let Err(detail) = check_lifecycle_root_bytes_in(tx.tx_mut(), workspace_id, limits.max_input_bytes)
      .await
      .map_err(|e| SyncError::Internal(e.to_string()))?
    {
      return Err(SyncError::Internal(format!(
        "workspace lifecycle root doc exceeded read limits: {detail}"
      )));
    }

    let parts = load_workspace_doc_parts_in(tx.tx_mut(), workspace_id, workspace_id).await?;
    let source_rev = compute_source_revision(&parts);

    let (root_status, deduped_pages): (&'static str, Vec<(String, bool)>) = if parts.is_empty() {
      ("absent", Vec::new())
    } else {
      let ws_id = workspace_id.to_owned();
      let blobs: Vec<Vec<u8>> = parts.into_iter().map(|p| p.blob).collect();
      tokio::task::spawn_blocking(
        move || match merge_and_decode_lifecycle_root_pages(&ws_id, None, blobs, limits) {
          LifecycleRootMigrationOutcome::Completed { root_status, pages } => Ok((root_status, pages)),
          LifecycleRootMigrationOutcome::ResourceLimit(detail) => Err(SyncError::Internal(format!(
            "workspace lifecycle root doc exceeded read limits: {detail}"
          ))),
        },
      )
      .await
      .map_err(|e| SyncError::Internal(format!("root lifecycle decode task failed: {e}")))??
    };

    let (doc_ids, trashed): (Vec<String>, Vec<bool>) = deduped_pages.into_iter().unzip();

    if !doc_ids.is_empty() {
      sqlx::query(
        r#"
        INSERT INTO updates(workspace_id, guid, blob, created_at)
        SELECT $1, input.doc_id, $3, date_trunc('milliseconds', clock_timestamp())
        FROM unnest($2::text[]) input(doc_id)
        LEFT JOIN workspace_pages page
          ON page.workspace_id = $1 AND page.page_id = input.doc_id
        WHERE page.lifecycle_state IS DISTINCT FROM 'deleted'
          AND NOT EXISTS (SELECT 1 FROM snapshots WHERE workspace_id = $1 AND guid = input.doc_id)
          AND NOT EXISTS (SELECT 1 FROM updates WHERE workspace_id = $1 AND guid = input.doc_id)
        "#,
      )
      .bind(workspace_id)
      .bind(&doc_ids)
      .bind(&[0u8, 0][..])
      .execute(&mut **tx.tx_mut())
      .await?;

      sqlx::query(
        r#"
        INSERT INTO workspace_pages(workspace_id, page_id, lifecycle_state, lifecycle_changed_at)
        SELECT $1, input.doc_id, 'trashed', date_trunc('milliseconds', clock_timestamp())
        FROM unnest($2::text[], $3::bool[]) input(doc_id, trashed)
        WHERE input.trashed
        ON CONFLICT (workspace_id, page_id) DO UPDATE SET
          lifecycle_state = 'trashed',
          lifecycle_changed_at = EXCLUDED.lifecycle_changed_at
        WHERE workspace_pages.lifecycle_changed_at IS NULL
          AND workspace_pages.lifecycle_state IS DISTINCT FROM 'deleted'
        "#,
      )
      .bind(workspace_id)
      .bind(&doc_ids)
      .bind(&trashed)
      .execute(&mut **tx.tx_mut())
      .await?;
    }

    invalidate_workspace_inventory_in(tx.tx_mut(), workspace_id, &self.search_projection_ready).await?;

    let metadata = json!({
      "protocolVersion": 2,
      "rootStatus": root_status,
      "sourceRevision": source_rev,
    });

    sqlx::query(
      r#"
      INSERT INTO storage_reconciliation_checkpoints
        (kind, scope, status, cursor, metadata, completed_at, updated_at)
      VALUES
        ('workspace_doc_lifecycle', $1, 'completed', '{}'::jsonb, $2, clock_timestamp(), clock_timestamp())
      ON CONFLICT (kind, scope) DO UPDATE SET
        status = 'completed',
        metadata = EXCLUDED.metadata,
        completed_at = EXCLUDED.completed_at,
        updated_at = EXCLUDED.updated_at
      "#,
    )
    .bind(workspace_id)
    .bind(metadata)
    .execute(&mut **tx.tx_mut())
    .await?;

    tx.commit().await?;
    Ok(())
  }
}
