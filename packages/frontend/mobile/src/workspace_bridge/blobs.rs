//! Imported media of the shell that the bridge writes to SQLite.

#[cfg(not(target_family = "wasm"))]
use affine_client::{
    ClientError, ClientResult, SqliteSyncHost, SqliteWorkspaceStore,
    doc_sync::SyncWake,
    space_sync::{BlobSyncAccess, BlobSyncQueue, LocalBlobReader, sniff_blob_mime, tick_waker},
};
#[cfg(not(target_family = "wasm"))]
use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Waker,
};

use super::MobileWorkspaceBridge;
use crate::state::WorkspaceData;

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
pub(super) struct CloudBlobUploads {
    restored: bool,
    written: BTreeSet<String>,
}

#[cfg(not(target_family = "wasm"))]
pub(crate) struct CloudBlobSync {
    queue: BlobSyncQueue,
    ports: crate::host_sync_bridge::CloudBlobPorts,
    waker: Waker,
    store: SqliteSyncHost,
    projected: Option<(String, u64, u64)>,
}

#[cfg(not(target_family = "wasm"))]
impl CloudBlobSync {
    pub(crate) fn new(
        ports: crate::host_sync_bridge::CloudBlobPorts,
        wake: SyncWake,
        store: SqliteSyncHost,
    ) -> Self {
        Self {
            queue: BlobSyncQueue::new(),
            ports,
            waker: tick_waker(wake),
            store,
            projected: None,
        }
    }

    /// Advance the pass. A new receipt or download needs a SQLite flush.
    pub(crate) fn poll(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        access: BlobSyncAccess,
        visible: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let session = Mutex::new(bridge.session_mut());
        let report = self.queue.poll_visible(
            &session,
            access,
            visible,
            || ((self.ports)(), Box::new(StoredBlobs(self.store.clone()))),
            &self.waker,
            now_ms,
        )?;
        Ok(report.is_some_and(|report| !report.uploaded.is_empty() || !report.fetched.is_empty()))
    }

    /// Keep persisted bytes available to the editor, including on a later visit to the page.
    pub(crate) fn project(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        workspace: &mut WorkspaceData,
        visible: Option<&str>,
    ) -> Vec<(String, Arc<Vec<u8>>)> {
        let session = &mut bridge.session;
        let Some((doc, rev)) = visible.and_then(|doc| Some((doc, session.doc_revision(doc)?)))
        else {
            return Vec::new();
        };
        let fetched = session.fetched_blob_revision();
        if self
            .projected
            .as_ref()
            .is_some_and(|(id, seen, blobs)| id == doc && *seen == rev && *blobs == fetched)
        {
            return Vec::new();
        }
        self.projected = Some((doc.to_owned(), rev, fetched));
        let mut added = Vec::new();
        for (key, bytes) in session.displayable_doc_blobs(doc) {
            bridge.stored_blobs.insert(key.clone());
            if !workspace.local_blobs().contains_key(&key) {
                workspace.put_local_blob(&key, sniff_blob_mime(&bytes), bytes.clone());
                added.push((key, bytes));
            }
        }
        added
    }
}

#[cfg(not(target_family = "wasm"))]
struct StoredBlobs(SqliteSyncHost);

#[cfg(not(target_family = "wasm"))]
impl LocalBlobReader for StoredBlobs {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        Box::pin(async move { self.0.read_blob(key).await.ok().flatten() })
    }
}

impl MobileWorkspaceBridge {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn enable_blob_sync(&mut self) {
        self.cloud_blob_uploads = Some(CloudBlobUploads::default());
    }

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
        if let Some(uploads) = &mut self.cloud_blob_uploads {
            uploads.written.insert(key.clone());
        }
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
            if let Some(uploads) = &mut self.cloud_blob_uploads {
                uploads.written.insert(key.clone());
            }
            self.stored_blobs.insert(key);
        }
        Ok(())
    }

    /// Restore the durable queue on mount. Then read only the files that this mount added.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn restore_blob_uploads(
        &mut self,
        store: &SqliteWorkspaceStore,
        now_ms: i64,
    ) -> ClientResult<()> {
        let Some(uploads) = &mut self.cloud_blob_uploads else {
            return Ok(());
        };
        if !uploads.restored {
            store
                .restore_pending_blob_uploads(&mut self.session, now_ms)
                .await?;
            uploads.restored = true;
            uploads.written.clear();
        } else if !uploads.written.is_empty() {
            let server = self.session.auth().server_id();
            let address = self.session.doc_address(self.session.space_id());
            let peer = affine_store::sqlite::resolve_peer_key(
                address.as_ref().map(|address| &address.scope),
                None,
                server,
            );
            while let Some(key) = uploads.written.first() {
                if self.session.displayable_blob(key).is_none()
                    && store
                        .storage()
                        .get_blob_uploaded_at(&peer, key)
                        .await?
                        .is_none()
                    && let Some(blob) = store.get_blob(key).await?
                {
                    self.session
                        .restore_pending_upload(key, &blob.mime, blob.data, now_ms);
                }
                uploads.written.pop_first();
            }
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
            .flush_session_mutations_noting(&mut self.session, None, now_ms, &mut self.written_docs)
            .await
    }
}
