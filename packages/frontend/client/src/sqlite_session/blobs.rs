//! Queued upload blobs that the session holds and SQLite does not hold yet, and the blobs and
//! upload receipts that the blob sync of a cloud session brings.

#[cfg(feature = "cloud-sync")]
use std::sync::Arc;

use affine_store::sqlite::SetBlob;

use super::SqliteWorkspaceStore;
use crate::{ClientResult, session::WorkspaceSession};

/// The most blobs that one SQLite transaction of a flush stores.
const BLOB_BATCH_ITEMS: usize = 200;
/// The most payload bytes that one SQLite transaction of a flush copies, unless one blob is
/// larger. This bound keeps the copied payloads of a large queue out of memory at one time.
const BLOB_BATCH_BYTES: usize = 16 * 1024 * 1024;

impl SqliteWorkspaceStore {
    /// Store each queued blob before the flush writes the documents that refer to it, with an
    /// upload row when the session has a peer. Each batch is one transaction. A batch that fails
    /// stays queued with all the batches after it for the next flush.
    pub(super) async fn persist_queued_blobs(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
    ) -> ClientResult<()> {
        let (keys, stale): (Vec<String>, Vec<String>) = session
            .unpersisted_blob_keys()
            .map(str::to_owned)
            .partition(|key| session.blobs.contains_key(key));
        for key in &stale {
            session.unpersisted_blobs.remove(key);
        }
        let peer = Self::resolve_session_peer(session, peer);
        let mut rest = keys.as_slice();
        while !rest.is_empty() {
            let len = blob_batch_len(
                rest.iter()
                    .map(|key| session.blobs.get(key).map_or(0, |(_, data)| data.len())),
            );
            let (head, tail) = rest.split_at(len);
            let batch: Vec<SetBlob> = head
                .iter()
                .filter_map(|key| session.blobs.get(key))
                .map(|(record, data)| SetBlob {
                    key: record.key.clone(),
                    data: data.as_ref().clone(),
                    mime: record.mime_type.clone(),
                })
                .collect();
            if peer.trim().is_empty() {
                self.storage.set_blobs_batch(batch).await?;
            } else {
                self.storage.set_blobs_for_peer_batch(&peer, batch).await?;
            }
            for key in head {
                session.unpersisted_blobs.remove(key);
                #[cfg(feature = "cloud-sync")]
                if let Some((_, data)) = session.blobs.get(key) {
                    session.record_local_blob_present(key.clone(), data.len() as u64);
                }
            }
            rest = tail;
        }
        // A receipt can arrive before the bytes reach SQLite. Write the bytes first.
        #[cfg(feature = "cloud-sync")]
        self.persist_fetched_blobs(session, &peer).await?;
        Ok(())
    }
}

#[cfg(feature = "cloud-sync")]
impl SqliteWorkspaceStore {
    /// Write only received blob bytes and upload receipts. A document save has its own cadence.
    pub async fn flush_cloud_blob_results(
        &self,
        session: &mut WorkspaceSession,
    ) -> ClientResult<()> {
        let peer = Self::resolve_session_peer(session, None);
        self.persist_fetched_blobs(session, &peer).await
    }

    /// Store the blobs that the session fetched from the server as uploaded to `peer`, and
    /// record the upload receipts of the session in one atomic transaction. A failed write keeps
    /// them queued/staged for the next flush without losing staging accounting.
    async fn persist_fetched_blobs(
        &self,
        session: &mut WorkspaceSession,
        peer: &str,
    ) -> ClientResult<()> {
        let blobs = session.take_unpersisted_fetched_blobs();
        let prefetch_blobs = session.begin_prefetch_blob_persists();
        let receipts = session.take_unrecorded_blob_receipts();
        if blobs.is_empty() && prefetch_blobs.is_empty() && receipts.is_empty() {
            return Ok(());
        }
        let mut combined = Vec::with_capacity(blobs.len() + prefetch_blobs.len());
        combined.extend(blobs.iter().cloned());
        combined.extend(prefetch_blobs.iter().cloned());
        let written = self.write_fetched_blobs(&combined, &receipts, peer).await;
        if written.is_err() {
            session.requeue_blob_writes(&blobs, &receipts);
            session.rollback_prefetch_blob_persists(&prefetch_blobs);
        } else {
            for (key, bytes) in &blobs {
                session.record_local_blob_present(key.clone(), bytes.len() as u64);
            }
            session.confirm_prefetch_blob_persists(&prefetch_blobs);
        }
        written
    }

    async fn write_fetched_blobs(
        &self,
        blobs: &[(String, Arc<Vec<u8>>)],
        receipts: &[(String, i64)],
        peer: &str,
    ) -> ClientResult<()> {
        let batch: Vec<SetBlob> = blobs
            .iter()
            .map(|(key, data)| SetBlob {
                key: key.clone(),
                mime: crate::space_sync::sniff_blob_mime(data).to_owned(),
                data: data.as_ref().clone(),
            })
            .collect();
        self.storage
            .set_uploaded_blobs_for_peer_batch(peer, batch, receipts)
            .await?;
        Ok(())
    }

    /// Put each blob that this store holds and `peer` has not confirmed back into the upload
    /// queue of `session`, as a cold start does.
    pub async fn restore_pending_blob_uploads(
        &self,
        session: &mut WorkspaceSession,
        now_ms: i64,
    ) -> ClientResult<usize> {
        let peer = Self::resolve_session_peer(session, None);
        if peer.trim().is_empty() {
            return Ok(0);
        }
        let mut restored = 0;
        for pending in self.storage.list_pending_blob_uploads(&peer).await? {
            if let Some(blob) = self.storage.get_blob(&pending.key).await?
                && session.restore_pending_upload(&pending.key, &blob.mime, blob.data, now_ms)
            {
                restored += 1;
            }
        }
        Ok(restored)
    }
}

/// The number of leading blobs of `sizes` that go into one batch. It is at least one when
/// `sizes` is not empty.
fn blob_batch_len(sizes: impl IntoIterator<Item = usize>) -> usize {
    let (mut len, mut bytes) = (0, 0);
    for size in sizes {
        if len == BLOB_BATCH_ITEMS || (len > 0 && bytes + size > BLOB_BATCH_BYTES) {
            break;
        }
        len += 1;
        bytes += size;
    }
    len
}

#[cfg(test)]
mod tests {
    use affine_store::blob::compute_blob_key;

    use super::*;
    use crate::host::HostKind;

    #[tokio::test]
    async fn a_flush_stores_queued_blobs_as_pending_uploads() {
        for peer in [None, Some("cloud")] {
            let store = SqliteWorkspaceStore::open_in_memory("ws-queued-blobs")
                .await
                .expect("open store");
            let mut session = store
                .load_workspace_session("user", 3, HostKind::Native, "", "", 1_000)
                .await
                .expect("load session");
            let bytes = b"queued blob".to_vec();
            let key = compute_blob_key(&bytes);
            session
                .queue_blob_upload(&key, bytes.clone(), "image/png", 1_001)
                .expect("queue blob");
            store
                .flush_session_mutations(&mut session, peer, 1_002)
                .await
                .expect("flush");
            let stored = store.get_blob(&key).await.expect("read blob");
            assert_eq!(stored.map(|blob| blob.data), Some(bytes), "{peer:?}");
            let rows = store
                .pending_blob_uploads("cloud")
                .await
                .expect("pending uploads");
            assert_eq!(
                rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
                [key.as_str()],
                "{peer:?}"
            );
            assert_eq!(session.unpersisted_blob_keys().count(), 0);
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[tokio::test]
    async fn a_receipt_can_arrive_before_the_first_sqlite_flush() {
        let store = SqliteWorkspaceStore::open_in_memory("ws-early-blob-receipt")
            .await
            .expect("open store");
        let mut session = store
            .load_workspace_session("user", 3, HostKind::Native, "", "", 1_000)
            .await
            .expect("load session");
        let bytes = b"the server replied before SQLite wrote".to_vec();
        let key = compute_blob_key(&bytes);
        session
            .queue_blob_upload(&key, bytes.clone(), "application/octet-stream", 1_001)
            .expect("queue blob");
        session.record_blob_receipt(&key, 1_002);
        assert!(store.get_blob(&key).await.expect("read blob").is_none());
        store
            .flush_session_mutations(&mut session, Some("cloud"), 1_003)
            .await
            .expect("flush");
        assert_eq!(
            store.get_blob(&key).await.expect("read blob").unwrap().data,
            bytes
        );
        assert!(
            store
                .pending_blob_uploads("cloud")
                .await
                .expect("pending uploads")
                .is_empty()
        );
    }

    #[test]
    fn a_blob_batch_holds_at_most_200_blobs_and_16_mib_unless_one_blob_is_larger() {
        const MIB: usize = 1024 * 1024;
        let cases: [(&[usize], usize); 6] = [
            (&[], 0),
            (&[1; 250], 200),
            (&[6 * MIB; 4], 2),
            (&[8 * MIB, 8 * MIB, 1], 2),
            (&[20 * MIB, 1], 1),
            (&[1, 20 * MIB], 1),
        ];
        for (sizes, expected) in cases {
            assert_eq!(blob_batch_len(sizes.iter().copied()), expected, "{sizes:?}");
        }
    }

    #[tokio::test]
    async fn a_flush_drops_stale_keys_and_keeps_every_batch_queued_when_storage_fails() {
        for (peer, fail) in [(None, false), (Some("cloud"), false), (Some("cloud"), true)] {
            let store = SqliteWorkspaceStore::open_in_memory("ws-blob-batches")
                .await
                .expect("open store");
            let mut session = store
                .load_workspace_session("user", 3, HostKind::Native, "", "", 1_000)
                .await
                .expect("load session");
            let mut keys = Vec::new();
            for index in 0..250_u32 {
                let bytes = index.to_le_bytes().to_vec();
                let key = compute_blob_key(&bytes);
                session
                    .queue_blob_upload(&key, bytes, "image/png", 1_001)
                    .expect("queue blob");
                keys.push(key);
            }
            session.unpersisted_blobs.insert("stale".to_owned());
            if fail {
                store.close().await;
            }
            let result = store.persist_queued_blobs(&mut session, peer).await;
            assert_eq!(result.is_err(), fail, "{peer:?}");
            assert!(!session.unpersisted_blobs.contains("stale"), "{peer:?}");
            let queued = session.unpersisted_blob_keys().count();
            assert_eq!(queued, if fail { keys.len() } else { 0 }, "{peer:?}");
            if fail {
                continue;
            }
            for key in &keys {
                let stored = store.get_blob(key).await.expect("read blob");
                assert!(stored.is_some(), "{peer:?} {key}");
            }
            let pending = store.pending_blob_uploads("cloud").await.expect("pending");
            assert_eq!(pending.len(), keys.len(), "{peer:?}");
        }
    }
}
