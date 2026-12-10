//! Upload and download of workspace blobs for the signed-in account.
//!
//! A blob key is the SHA-256 content hash of its bytes. The queue checks the hash before an
//! upload and after a download, and accepts only a receipt for the same account, workspace, and
//! key. Blob receipts are tracked apart from document receipts: a blob that is not uploaded keeps
//! [`WorkspaceSession::sync_status`] at `Syncing`.

use std::collections::BTreeMap;

use affine_store::{AccountScope, DocRoute, blob::matches_blob_sha256};

use crate::{
    ClientError, ClientResult,
    blob_ingest::BlobUploadState,
    remote::{AuthorizedBlobSource, BlobPort, BlobReceiptKind, RemoteError},
    session::WorkspaceSession,
};

const RETRY_BASE_MS: i64 = 500;
const RETRY_MAX_MS: i64 = 30_000;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BlobPassReport {
    pub uploaded: Vec<String>,
    /// Blobs whose bytes do not hash to their key. They are never uploaded, and the queue
    /// checks them again only at their retry time.
    pub corrupt: Vec<String>,
    /// Blobs that wait for their retry time.
    pub deferred: usize,
    /// The error that stopped the pass. Account errors go to the auth coordinator.
    pub stopped: Option<RemoteError>,
}

#[derive(Debug, Default)]
pub struct BlobSyncQueue {
    retry: BTreeMap<String, (u32, i64)>,
}

impl BlobSyncQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Upload every blob of `session` that is not uploaded and is due.
    pub async fn upload_pending(
        &mut self,
        session: &mut WorkspaceSession,
        port: &mut dyn BlobPort,
        now_ms: i64,
    ) -> ClientResult<BlobPassReport> {
        let scope = session
            .sync_scope
            .clone()
            .ok_or(ClientError::MissingDocumentPeer)?;
        let workspace_id = session.space_id.clone();
        let mut report = BlobPassReport::default();
        let keys: Vec<String> = session
            .blobs
            .iter()
            .filter(|(_, (record, _))| record.upload_state != BlobUploadState::Uploaded)
            .map(|(key, _)| key.clone())
            .collect();
        // A blob that left the session or finished starts without a wait when it comes back.
        self.retry.retain(|key, _| keys.binary_search(key).is_ok());
        for key in keys {
            if self.retry.get(&key).is_some_and(|(_, at)| now_ms < *at) {
                report.deferred += 1;
                continue;
            }
            let Some((record, bytes)) = session.blobs.get_mut(&key) else {
                continue;
            };
            if !matches_blob_sha256(&key, bytes) {
                record.upload_state = BlobUploadState::Failed;
                let at = now_ms.saturating_add(self.backoff_ms(&key));
                self.schedule(&key, at);
                report.corrupt.push(key);
                continue;
            }
            record.upload_state = BlobUploadState::Uploading;
            let mime = record.mime_type.clone();
            let bytes = bytes.as_ref().clone();
            let result = port.upload(&scope, &workspace_id, &key, &mime, bytes).await;
            let accepted = match result {
                Ok(receipt) => {
                    receipt.scope == scope
                        && receipt.workspace_id == workspace_id
                        && receipt.key == key
                        && receipt.kind == BlobReceiptKind::Uploaded
                }
                Err(err) => {
                    self.set_state(session, &key, BlobUploadState::Queued);
                    let retry_after = match &err {
                        RemoteError::RateLimited {
                            retry_after_ms: Some(ms),
                        } => i64::try_from(*ms).unwrap_or(RETRY_MAX_MS),
                        _ => self.backoff_ms(&key),
                    };
                    self.schedule(&key, now_ms.saturating_add(retry_after));
                    if matches!(
                        err,
                        RemoteError::Protocol(_) | RemoteError::UnsupportedServerVersion
                    ) {
                        self.set_state(session, &key, BlobUploadState::Failed);
                        continue;
                    }
                    report.stopped = Some(err);
                    break;
                }
            };
            if accepted {
                session.mark_blob_uploaded(&key);
                self.retry.remove(&key);
                report.uploaded.push(key);
            } else {
                self.set_state(session, &key, BlobUploadState::Failed);
                let at = now_ms.saturating_add(self.backoff_ms(&key));
                self.schedule(&key, at);
            }
        }
        Ok(report)
    }

    fn set_state(&self, session: &mut WorkspaceSession, key: &str, state: BlobUploadState) {
        if let Some((record, _)) = session.blobs.get_mut(key) {
            record.upload_state = state;
        }
    }

    fn backoff_ms(&self, key: &str) -> i64 {
        let attempts = self.retry.get(key).map_or(0, |(n, _)| *n).min(16);
        RETRY_BASE_MS
            .saturating_mul(1_i64 << attempts)
            .min(RETRY_MAX_MS)
    }

    fn schedule(&mut self, key: &str, at_ms: i64) {
        let entry = self.retry.entry(key.to_string()).or_insert((0, at_ms));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = at_ms;
    }

    /// Download a blob through a source that belongs to `scope` and check its content hash.
    pub async fn download_verified(
        port: &mut dyn BlobPort,
        scope: &AccountScope,
        source: &AuthorizedBlobSource,
        key: &str,
    ) -> ClientResult<Vec<u8>> {
        let address = match source {
            AuthorizedBlobSource::Current(address)
            | AuthorizedBlobSource::History { address, .. } => address,
        };
        if &address.scope != scope || !matches!(address.route, DocRoute::Workspace { .. }) {
            return Err(ClientError::SyncOriginMismatch);
        }
        let bytes = port.download(source, key).await?;
        if !matches_blob_sha256(key, &bytes) {
            return Err(RemoteError::Protocol("blob content does not match its key".into()).into());
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{DocAddress, WorkspaceResource};

    use super::*;
    use crate::{
        blob_ingest::{PickedMediaInput, prepare_ingested_blob},
        session::WorkspaceSyncStatus,
        space_sync::tests::cloud_session,
        test_ports::{MemoryBlobs, RecordingPeer, block_on, scope},
    };

    fn add_blob(session: &mut WorkspaceSession, bytes: &[u8], corrupt: bool) -> String {
        let input = PickedMediaInput {
            filename: "a.bin".into(),
            mime_type: "application/octet-stream".into(),
            bytes: bytes.to_vec(),
            dimensions: None,
            caption: String::new(),
        };
        let record = prepare_ingested_blob(&input, 0).unwrap();
        let key = record.key.clone();
        let stored = if corrupt {
            b"tampered".to_vec()
        } else {
            bytes.to_vec()
        };
        session
            .blobs
            .insert(key.clone(), (record, std::sync::Arc::new(stored)));
        key
    }

    #[test]
    fn uploads_retry_with_backoff_and_keep_the_workspace_syncing_until_done() {
        let peer = RecordingPeer::default();
        let mut session = cloud_session(&peer);
        let mut keys: Vec<String> = [b"one".as_slice(), b"two"]
            .into_iter()
            .map(|bytes| add_blob(&mut session, bytes, false))
            .collect();
        keys.sort();
        let corrupt = add_blob(&mut session, b"three", true);
        let mut port = MemoryBlobs::default();
        let mut queue = BlobSyncQueue::new();

        // The first upload fails and stops the pass.
        port.errors.push_back(RemoteError::TransientNetwork);
        let report = block_on(queue.upload_pending(&mut session, &mut port, 0)).unwrap();
        assert_eq!(report.stopped, Some(RemoteError::TransientNetwork));
        assert!(report.uploaded.is_empty());
        assert_eq!(
            session.sync_status(),
            WorkspaceSyncStatus::Syncing { pending_updates: 3 }
        );

        let report = block_on(queue.upload_pending(&mut session, &mut port, 100)).unwrap();
        assert_eq!(report.deferred, 1);
        assert_eq!(report.corrupt, vec![corrupt.clone()]);
        assert_eq!(report.uploaded.len(), 1);

        let report =
            block_on(queue.upload_pending(&mut session, &mut port, RETRY_BASE_MS)).unwrap();
        assert_eq!(report.uploaded.len(), 1);
        for key in &keys {
            assert_eq!(
                session.blob_record(key).map(|r| r.upload_state),
                Some(BlobUploadState::Uploaded)
            );
            assert!(port.stored.contains_key(&("ws-1".to_string(), key.clone())));
        }
        // A blob whose bytes do not match its hash never leaves the device.
        assert!(!port.stored.keys().any(|(_, key)| key == &corrupt));
        assert_eq!(
            session.sync_status(),
            WorkspaceSyncStatus::Syncing { pending_updates: 1 }
        );
    }

    #[test]
    fn a_corrupt_blob_waits_for_its_retry_and_a_removed_blob_drops_its_wait() {
        let peer = RecordingPeer::default();
        let mut session = cloud_session(&peer);
        let key = add_blob(&mut session, b"one", true);
        let mut port = MemoryBlobs::default();
        let mut queue = BlobSyncQueue::new();
        let pass = |queue: &mut BlobSyncQueue,
                    session: &mut WorkspaceSession,
                    port: &mut MemoryBlobs,
                    now_ms: i64| {
            block_on(queue.upload_pending(session, port, now_ms)).unwrap()
        };

        // The hash is checked once per retry time, not on each pass.
        let report = pass(&mut queue, &mut session, &mut port, 0);
        assert_eq!(report.corrupt, vec![key.clone()]);
        let report = pass(&mut queue, &mut session, &mut port, RETRY_BASE_MS - 1);
        assert_eq!((report.corrupt.len(), report.deferred), (0, 1));
        let report = pass(&mut queue, &mut session, &mut port, RETRY_BASE_MS);
        assert_eq!(report.corrupt, vec![key.clone()]);
        assert_eq!(queue.retry.get(&key).map(|(n, _)| *n), Some(2));

        // Repaired bytes go up at the retry time.
        session.blobs.get_mut(&key).unwrap().1 = std::sync::Arc::new(b"one".to_vec());
        let report = pass(&mut queue, &mut session, &mut port, RETRY_BASE_MS * 3);
        assert_eq!(report.uploaded, vec![key.clone()]);
        assert!(queue.retry.is_empty());

        // A blob removed while it waits loses its wait and goes up at once when it returns.
        let other = add_blob(&mut session, b"two", true);
        pass(&mut queue, &mut session, &mut port, 0);
        assert!(queue.retry.contains_key(&other));
        let (record, _) = session.blobs.remove(&other).unwrap();
        pass(&mut queue, &mut session, &mut port, 1);
        assert!(queue.retry.is_empty());
        session.blobs.insert(
            other.clone(),
            (record, std::sync::Arc::new(b"two".to_vec())),
        );
        let report = pass(&mut queue, &mut session, &mut port, 2);
        assert_eq!(report.uploaded, vec![other]);
    }

    #[test]
    fn a_receipt_for_another_blob_does_not_complete_the_upload() {
        let peer = RecordingPeer::default();
        let mut session = cloud_session(&peer);
        let key = add_blob(&mut session, b"one", false);
        let mut port = MemoryBlobs {
            wrong_receipt: true,
            ..Default::default()
        };
        let mut queue = BlobSyncQueue::new();
        let report = block_on(queue.upload_pending(&mut session, &mut port, 0)).unwrap();
        assert!(report.uploaded.is_empty());
        assert_eq!(
            session.blob_record(&key).map(|r| r.upload_state),
            Some(BlobUploadState::Failed)
        );
        port.wrong_receipt = false;
        let report =
            block_on(queue.upload_pending(&mut session, &mut port, RETRY_BASE_MS)).unwrap();
        assert_eq!(report.uploaded, vec![key]);
        assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
    }

    #[test]
    fn downloads_check_the_account_and_the_content_hash() {
        let alice = scope("alice");
        let key = affine_store::blob::compute_blob_key(b"image");
        let mut port = MemoryBlobs::default();
        port.stored
            .insert(("ws-1".into(), key.clone()), b"image".to_vec());
        port.stored
            .insert(("ws-1".into(), "bad".into()), b"image".to_vec());
        let source = |user: &str| {
            AuthorizedBlobSource::Current(DocAddress {
                scope: scope(user),
                route: DocRoute::Workspace {
                    id: "ws-1".into(),
                    resource: WorkspaceResource::Page("p1".into()),
                },
            })
        };
        let fetch = |port: &mut MemoryBlobs, user: &str, key: &str| {
            block_on(BlobSyncQueue::download_verified(
                port,
                &alice,
                &source(user),
                key,
            ))
        };
        assert_eq!(fetch(&mut port, "alice", &key), Ok(b"image".to_vec()));
        assert_eq!(
            fetch(&mut port, "bob", &key),
            Err(ClientError::SyncOriginMismatch)
        );
        assert!(matches!(
            fetch(&mut port, "alice", "bad"),
            Err(ClientError::Remote(RemoteError::Protocol(_)))
        ));
    }
}
