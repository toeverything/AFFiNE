//! Imported media of the shell that the bridge writes to SQLite.

#[cfg(not(target_family = "wasm"))]
use affine_client::{ClientError, ClientResult, SqliteWorkspaceStore};

use super::MobileWorkspaceBridge;
use crate::state::WorkspaceData;

impl MobileWorkspaceBridge {
    /// Queue the imported media of `ws` that SQLite does not hold yet.
    pub(crate) fn queue_local_blobs(&mut self, ws: &WorkspaceData) {
        for (key, blob) in ws.local_blobs() {
            if !self.stored_blobs.contains(key) && !self.pending_blobs.contains_key(key) {
                self.pending_blobs.insert(key.clone(), blob.clone());
            }
        }
    }

    /// Write the queued media to SQLite. A blob that fails stays queued for the next write.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn store_pending_blobs(
        &mut self,
        store: &SqliteWorkspaceStore,
    ) -> ClientResult<()> {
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
