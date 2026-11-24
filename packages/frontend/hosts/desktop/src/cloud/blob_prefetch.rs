//! Off-lock background catalog seeding and local CRDT image-ref scanning for Desktop Native.

use std::sync::{Arc, Mutex};

use affine_client::{SqliteWorkspaceStore, WorkspaceSession, space_sync::BlobPrefetchPolicy};
use blocksuite_playground_doc::crdt_v1::{
    TRUSTED_INTEGRATION_MAX_STEPS, extract_image_blob_keys_from_updates_v1_with_budget,
};
use tokio::{runtime::Handle, task::JoinHandle};

/// Number of persisted SQLite documents scanned per off-lock batch during cold start.
const COLD_SCAN_BATCH_DOCS: usize = 24;

/// Configure Desktop Native prefetch policy on `session`.
pub(super) fn configure_desktop_prefetch(session: &mut WorkspaceSession) {
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
}

/// Seed `LocalBlobCatalog` once off-lock and scan persisted SQLite documents in small batches
/// (`16-32` docs) using `get_docs_readonly_batch` without touching `sqlite/doc.rs`.
pub(super) fn spawn_desktop_prefetch_bootstrap(
    store: Arc<SqliteWorkspaceStore>,
    session: Arc<Mutex<WorkspaceSession>>,
    sockets: Arc<Mutex<super::sockets::SocketHost>>,
    runtime: &Handle,
) -> JoinHandle<()> {
    runtime.spawn(async move {
        if let Ok(sizes) = store.storage().list_active_blob_sizes().await
            && let Ok(mut guard) = session.lock()
        {
            guard.seed_local_blob_catalog(sizes);
        }
        loop {
            let batch_ids = {
                let Ok(mut guard) = session.lock() else {
                    break;
                };
                guard.unindexed_prefetch_doc_ids(COLD_SCAN_BATCH_DOCS)
            };
            if batch_ids.is_empty() {
                break;
            }
            let Ok(docs) = store.storage().get_docs_readonly_batch(&batch_ids).await else {
                break;
            };
            let mut extracted: Vec<(String, Option<Result<Vec<String>, ()>>)> =
                Vec::with_capacity(batch_ids.len());
            for doc_id in batch_ids {
                let status = docs.get(&doc_id).map(|record| {
                    extract_image_blob_keys_from_updates_v1_with_budget(
                        [record.bin.as_slice()],
                        TRUSTED_INTEGRATION_MAX_STEPS,
                    )
                    .map_err(|_| ())
                });
                extracted.push((doc_id, status));
            }
            {
                let Ok(mut guard) = session.lock() else {
                    break;
                };
                for (doc_id, status) in extracted {
                    match status {
                        Some(Ok(keys)) => {
                            guard.seed_cold_doc_image_blob_refs_if_absent(&doc_id, keys);
                        }
                        Some(Err(())) | None => {
                            guard.mark_doc_local_missing_checked(&doc_id);
                        }
                    }
                }
            }
            tokio::task::yield_now().await;
        }
        if let Some(wake) = sockets.lock().ok().and_then(|s| s.wake()) {
            wake.wake();
        }
    })
}
