//! Imported media of the shell that the bridge writes to SQLite.

#[cfg(not(target_family = "wasm"))]
use affine_client::{ClientError, ClientResult, SqliteWorkspaceStore};
#[cfg(not(target_family = "wasm"))]
use std::sync::Arc;

use super::MobileWorkspaceBridge;
use crate::state::WorkspaceData;

impl MobileWorkspaceBridge {
    /// Queue the imported media of `ws` that SQLite does not hold yet.
    pub(crate) fn queue_local_blobs(&mut self, ws: &WorkspaceData) {
        for (key, blob) in ws.local_blobs() {
            if !self.stored_blobs.contains(key) && !self.pending_blobs.contains_key(key) {
                self.pending_blobs.insert(
                    key.clone(),
                    affine_client::enable_cloud::SourceBlob {
                        mime: blob.mime.clone(),
                        bytes: blob.bytes.as_ref().clone(),
                    },
                );
            }
        }
    }

    /// Store the blob if it is new. The upload queue includes blobs without a peer receipt.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn persist_picked_blob(
        &self,
        host: &affine_client::SqliteSyncHost,
        record: &affine_client::IngestedBlobRecord,
        bytes: Arc<Vec<u8>>,
        peer: &str,
    ) -> ClientResult<bool> {
        let awaiting_removal = self.rejected_picked_blobs.contains(&record.key);
        host.save_local_with(|runtime, store| {
            runtime.block_on(async {
                if store.storage().has_active_blob(&record.key).await? {
                    return Ok(awaiting_removal);
                }
                // Only a preview holds another reference to the bytes.
                let blob = affine_store::sqlite::SetBlob {
                    key: record.key.clone(),
                    data: Arc::unwrap_or_clone(bytes),
                    mime: record.mime_type.clone(),
                };
                store.storage().set_blob_for_peer(peer, blob).await?;
                Ok(true)
            })
        })
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn keep_picked_blob(&mut self, key: String) {
        self.rejected_picked_blobs.remove(&key);
        self.pending_blobs.remove(&key);
        self.stored_blobs.insert(key);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn discard_picked_blob(
        &mut self,
        host: &affine_client::SqliteSyncHost,
        key: String,
        now_ms: i64,
    ) {
        let discarded = host.save_local_with(|runtime, store| {
            runtime
                .block_on(store.storage().delete_blob(&key, true, now_ms))
                .map_err(ClientError::from)
        });
        if discarded.is_ok() {
            self.rejected_picked_blobs.remove(&key);
        } else {
            self.rejected_picked_blobs.insert(key);
        }
    }

    /// Write the queued media to SQLite. A blob that fails stays queued for the next write.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn store_pending_blobs(
        &mut self,
        store: &SqliteWorkspaceStore,
    ) -> ClientResult<()> {
        // Remove rejected blobs before a sync tick can list uploads.
        while let Some(key) = self.rejected_picked_blobs.first() {
            store.storage().delete_blob(key, true, 0).await?;
            self.rejected_picked_blobs.pop_first();
        }
        while let Some((key, blob)) = self.pending_blobs.pop_first() {
            let set = affine_store::sqlite::SetBlob {
                key: key.clone(),
                data: blob.bytes.clone(),
                mime: blob.mime.clone(),
            };
            if let Err(err) = store.storage().set_blob(set).await {
                self.pending_blobs.insert(key, blob);
                return Err(ClientError::Store(err.to_string()));
            }
            self.stored_blobs.insert(key);
        }
        Ok(())
    }

    /// Write the queued media and the session mutations to SQLite.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn commit_to_store(
        &mut self,
        store: &SqliteWorkspaceStore,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.store_pending_blobs(store).await?;
        store
            .flush_session_mutations(&mut self.session, None, now_ms)
            .await
    }
}
