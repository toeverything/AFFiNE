//! Queued upload blobs that the session holds and SQLite does not hold yet.

use std::sync::Arc;

use affine_store::sqlite::SetBlob;

use super::SqliteWorkspaceStore;
use crate::{ClientResult, session::WorkspaceSession};

impl SqliteWorkspaceStore {
    /// Store each queued blob before the flush writes the documents that refer to it, with an
    /// upload row when the session has a peer. A blob that fails stays queued for the next flush.
    pub(super) async fn persist_queued_blobs(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
    ) -> ClientResult<()> {
        let keys: Vec<String> = session.unpersisted_blob_keys().map(str::to_owned).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let peer = Self::resolve_session_peer(session, peer);
        for key in keys {
            if let Some((record, bytes)) = session
                .blobs
                .get(&key)
                .map(|(record, bytes)| (record.clone(), Arc::clone(bytes)))
            {
                if peer.trim().is_empty() {
                    self.storage
                        .set_blob(SetBlob {
                            key: record.key.clone(),
                            data: bytes.as_ref().clone(),
                            mime: record.mime_type.clone(),
                        })
                        .await?;
                } else {
                    self.persist_ingested_blob(&peer, &record, bytes.as_slice())
                        .await?;
                }
            }
            session.unpersisted_blobs.remove(&key);
        }
        Ok(())
    }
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
}
